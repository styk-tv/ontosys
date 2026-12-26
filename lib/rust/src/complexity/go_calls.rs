//! # Go call resolution
//!
//! What a Go call site names, read from Go's own scoping rules and nothing
//! the syntax tree cannot show. A call links to one repository function only
//! when the source says which: a function of the same package, a method of
//! the receiver's own type, a function of an imported package that lives in
//! the repository. When the source does not say (a method on a value whose
//! type is not written at the call), the call names the repository's methods
//! of that name as candidates and links to none of them. A name nothing in
//! the repository carries is external.

use super::engine::{CallKind, CallSite};
use super::model::Target;
use super::scan::{Binding, FileScope, Import, Local, Owner, TypeDecl, TypeKind};
use crate::ontology::{Iri, TripleSet};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// The Go modules of a repository: where each one lives and the import path
/// it answers to. An import path maps to a directory of the repository through
/// the longest module path that is a prefix of it.
#[derive(Debug, Clone, Default)]
pub struct GoModules(Vec<(String, String)>, Vec<(String, Arc<FileScope>)>);

impl GoModules {
    /// `(directory, module path)` pairs; the directory is repository-relative
    /// with `""` for the root.
    pub fn new(modules: Vec<(String, String)>) -> Self {
        Self(modules, Vec::new())
    }

    /// The scope of every Go file of the repository, by path: what each file
    /// declares, whether or not it has a function.
    pub fn with_scopes(mut self, files: Vec<(String, Arc<FileScope>)>) -> Self {
        self.1 = files;
        self
    }

    /// The module a `go.mod` declares, as `(directory, module path)`.
    pub fn from_go_mod(dir: &str, text: &str) -> Option<(String, String)> {
        text.lines().find_map(|line| {
            let rest = line.trim().strip_prefix("module")?;
            if !rest.starts_with(char::is_whitespace) {
                return None;
            }
            let path = rest.split("//").next()?.trim().trim_matches(|c| c == '"' || c == '`');
            (!path.is_empty()).then(|| (dir.to_string(), path.to_string()))
        })
    }

    /// The modules, as `(directory, module path)`.
    pub fn modules(&self) -> &[(String, String)] {
        &self.0
    }

    /// The repository directory an import path names, when some module of
    /// the repository owns the path.
    pub fn dir_of(&self, import_path: &str) -> Option<String> {
        self.0
            .iter()
            .filter(|(_, m)| import_path == m || import_path.strip_prefix(m.as_str()).is_some_and(|r| r.starts_with('/')))
            .max_by_key(|(_, m)| m.len())
            .map(|(dir, m)| {
                let rest = import_path[m.len()..].trim_start_matches('/');
                match (dir.is_empty(), rest.is_empty()) {
                    (true, _) => rest.to_string(),
                    (false, true) => dir.clone(),
                    (false, false) => format!("{dir}/{rest}"),
                }
            })
    }
}

/// A Go function as the resolver needs to see it.
pub struct GoFn {
    /// Index in the model.
    pub idx: usize,
    pub file: String,
    pub name: String,
    pub scope: Arc<FileScope>,
    pub owner: Option<Owner>,
    /// Names the function binds itself and where each holds, sorted.
    pub locals: Vec<Local>,
    /// The types of its results, as written.
    pub results: Vec<String>,
}

impl GoFn {
    fn dir(&self) -> &str {
        self.file.rsplit_once('/').map_or("", |(d, _)| d)
    }

    /// Whether the function has bound `name` by the byte `at`.
    fn binds(&self, name: &str, at: usize) -> bool {
        let i = self.locals.partition_point(|l| l.name.as_str() < name);
        self.locals[i..]
            .iter()
            .take_while(|l| l.name == name)
            .any(|l| l.from <= at && at < l.until)
    }
}

/// An external package's name, as an import binds it when the file does not
/// name it: the last path element, without a version suffix.
pub(crate) fn default_binding(path: &str) -> String {
    let mut parts = path.rsplit('/');
    let mut last = parts.next().unwrap_or(path);
    let is_major = |s: &str| s.len() > 1 && s.starts_with('v') && s[1..].bytes().all(|b| b.is_ascii_digit());
    if is_major(last) {
        if let Some(prev) = parts.next() {
            last = prev;
        }
    }
    // `yaml.v3`, `check.v1`
    match last.rsplit_once('.') {
        Some((stem, v)) if is_major(v) => stem,
        _ => last,
    }
    .to_string()
}

pub struct Resolver<'a> {
    modules: &'a GoModules,
    /// (directory, package, name) of package-level functions.
    funcs: HashMap<(&'a str, &'a str, &'a str), Vec<usize>>,
    /// (directory, package, type, name) of methods.
    methods: HashMap<(&'a str, &'a str, &'a str, &'a str), Vec<usize>>,
    methods_by_name: HashMap<&'a str, Vec<usize>>,
    /// The packages a directory holds, test packages apart.
    packages: HashMap<&'a str, BTreeSet<&'a str>>,
    /// (directory, package, name) of the types the repository declares.
    types: HashMap<(String, String, String), TypeEntry<'a>>,
    /// The method names of each type.
    type_methods: HashMap<(&'a str, &'a str, &'a str), BTreeSet<&'a str>>,
    by_idx: HashMap<usize, &'a GoFn>,
}

/// A type as the source declares it, and where.
struct TypeEntry<'a> {
    decl: &'a TypeDecl,
    scope: &'a Arc<FileScope>,
    dir: &'a str,
}

/// A type as written, with the file it is written in: what its names mean
/// depends on that file's package and imports.
#[derive(Clone)]
struct Ty {
    text: String,
    dir: String,
    scope: Arc<FileScope>,
}

fn is_ident(s: &str) -> bool {
    !s.is_empty() && !s.starts_with(|c: char| c.is_ascii_digit()) && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// The text with the inside of every string and character literal emptied, so
/// that a bracket in a string is not read as one.
fn without_literals(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if matches!(c, '"' | '`' | '\'') {
            out.push(c);
            while let Some(d) = chars.next() {
                if d == '\\' && c != '`' {
                    chars.next();
                } else if d == c {
                    break;
                }
            }
            out.push(c);
        } else {
            out.push(c);
        }
    }
    out
}

/// The index of the bracket that opens the one `s` ends with.
fn matching_open(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s.char_indices().rev() {
        if c == close {
            depth += 1;
        } else if c == open {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// The rightmost `.` that is not inside brackets.
fn last_top_level_dot(s: &str) -> Option<usize> {
    let mut depth = 0i32;
    for (i, c) in s.char_indices().rev() {
        match c {
            ')' | ']' | '}' => depth += 1,
            '(' | '[' | '{' => depth -= 1,
            '.' if depth == 0 => return Some(i),
            _ => {}
        }
    }
    None
}

/// The element type text of a slice, array, map or channel type text:
/// `index` 0 is the index or key (an `int` for a slice), 1 the element.
fn elem_text(text: &str, index: usize) -> Option<String> {
    let s = text.trim().trim_start_matches('*').trim_start();
    let after_bracket = |from: usize| -> Option<(&str, &str)> {
        let close = matching_close(&s[from..], '[', ']')? + from;
        Some((&s[from + 1..close], s[close + 1..].trim_start()))
    };
    if s.starts_with('[') {
        let (_, rest) = after_bracket(0)?;
        return match index {
            0 => Some("int".to_string()),
            1 => Some(rest.to_string()),
            _ => None,
        };
    }
    if let Some(_) = s.strip_prefix("map") {
        if s[3..].starts_with('[') {
            let (key, value) = after_bracket(3)?;
            return match index {
                0 => Some(key.to_string()),
                1 => Some(value.to_string()),
                _ => None,
            };
        }
    }
    for prefix in ["chan ", "<-chan "] {
        if let (Some(rest), 0) = (s.strip_prefix(prefix), index) {
            return Some(rest.trim().to_string());
        }
    }
    None
}

/// The index of the bracket that closes the one `s` starts with.
fn matching_close(s: &str, open: char, close: char) -> Option<usize> {
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth = depth.checked_sub(1)?;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
}

/// What a value is, as far as the source says.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Typed {
    /// A type the repository declares: (directory, package, name).
    Repo(String, String, String),
    /// A type declared outside the repository, by its import path and name
    /// (`os.File`, `error`).
    External(String),
    Unknown,
}

fn target(mut v: Vec<usize>) -> Target {
    v.sort_unstable();
    v.dedup();
    if v.len() == 1 {
        Target::Repo(v[0])
    } else {
        Target::Ambiguous(v)
    }
}

impl<'a> Resolver<'a> {
    pub fn new(fns: &'a [GoFn], modules: &'a GoModules) -> Self {
        let mut r = Resolver {
            modules,
            funcs: HashMap::new(),
            methods: HashMap::new(),
            methods_by_name: HashMap::new(),
            packages: HashMap::new(),
            types: HashMap::new(),
            type_methods: HashMap::new(),
            by_idx: fns.iter().map(|f| (f.idx, f)).collect(),
        };
        // Every file's types: from the files the build scanned, and from the
        // functions' own scopes for a caller that scanned no more.
        let mut seen: BTreeSet<&str> = BTreeSet::new();
        let from_files = modules.1.iter().map(|(path, scope)| (path.as_str(), scope));
        let from_fns = fns.iter().map(|f| (f.file.as_str(), &f.scope));
        for (path, scope) in from_files.chain(from_fns) {
            if !seen.insert(path) {
                continue;
            }
            let dir = path.rsplit_once('/').map_or("", |(d, _)| d);
            r.packages.entry(dir).or_default().insert(scope.package.as_str());
            for decl in &scope.types {
                r.types.insert((dir.to_string(), scope.package.clone(), decl.name.clone()), TypeEntry { decl, scope, dir });
            }
        }
        for f in fns {
            let (dir, package) = (f.dir(), f.scope.package.as_str());
            r.packages.entry(dir).or_default().insert(package);
            match &f.owner {
                Some(o) => {
                    r.type_methods
                        .entry((dir, package, o.type_name.as_str()))
                        .or_default()
                        .insert(f.name.as_str());
                    r.methods
                        .entry((dir, package, o.type_name.as_str(), f.name.as_str()))
                        .or_default()
                        .push(f.idx);
                    r.methods_by_name.entry(f.name.as_str()).or_default().push(f.idx);
                }
                None => r.funcs.entry((dir, package, f.name.as_str())).or_default().push(f.idx),
            }
        }
        r
    }

    /// The packages of the repository an import names: the non-test packages
    /// of its directory.
    fn imported_packages(&self, import: &Import) -> Vec<(&'a str, &'a str)> {
        let Some(dir) = self.modules.dir_of(&import.path) else {
            return Vec::new();
        };
        self.packages
            .get_key_value(dir.as_str())
            .map(|(d, pkgs)| pkgs.iter().filter(|p| !p.ends_with("_test")).map(|p| (*d, *p)).collect())
            .unwrap_or_default()
    }

    /// The name an import is used by in its file.
    fn binding(&self, import: &Import) -> String {
        if let Some(n) = &import.name {
            return n.clone();
        }
        match self.imported_packages(import).as_slice() {
            [(_, only)] => (*only).to_string(),
            _ => default_binding(&import.path),
        }
    }

    // ---- what the source says a value is ----------------------------------

    /// The type a piece of type text names, read in the file whose imports and
    /// package give it meaning.
    fn type_from_text(&self, dir: &str, scope: &FileScope, text: &str) -> Typed {
        let mut t = text.trim();
        while let Some(rest) = t.strip_prefix('*') {
            t = rest.trim_start();
        }
        let structural = ["[", "map[", "chan ", "<-", "func(", "func ", "interface{", "interface {", "struct{", "struct {", "(", "..."];
        if t.is_empty() || structural.iter().any(|p| t.starts_with(p)) {
            return Typed::Unknown;
        }
        // `Box[T]` is `Box`.
        let t = t.split('[').next().unwrap_or(t).trim();
        match t.split_once('.') {
            Some((pkg, name)) => {
                let Some(import) = scope.imports.iter().find(|i| !i.dot && self.binding(i) == pkg) else {
                    return Typed::Unknown;
                };
                let in_repo = self.imported_packages(import);
                if in_repo.is_empty() {
                    return Typed::External(format!("{}.{name}", import.path));
                }
                match in_repo.into_iter().find(|(d, p)| self.type_entry(d, p, name).is_some()) {
                    Some((d, p)) => Typed::Repo(d.to_string(), p.to_string(), name.to_string()),
                    None => Typed::Unknown,
                }
            }
            None if self.type_entry(dir, scope.package.as_str(), t).is_some() => {
                Typed::Repo(dir.to_string(), scope.package.clone(), t.to_string())
            }
            None if super::profiles::go::PREDECLARED_TYPES.contains(&t) => Typed::External(t.to_string()),
            None => Typed::Unknown,
        }
    }

    fn type_entry(&self, dir: &str, package: &str, name: &str) -> Option<&TypeEntry<'a>> {
        self.types.get(&(dir.to_string(), package.to_string(), name.to_string()))
    }

    fn entry(&self, ty: &Typed) -> Option<&TypeEntry<'a>> {
        match ty {
            Typed::Repo(d, p, n) => self.type_entry(d, p, n),
            _ => None,
        }
    }

    /// An alias is the type it names.
    fn resolved(&self, ty: Typed, depth: usize) -> Typed {
        if let (Some(e), true) = (self.entry(&ty), depth < 4) {
            if let TypeKind::Alias(text) = &e.decl.kind {
                let next = self.type_from_text(e.dir, e.scope, text);
                return self.resolved(next, depth + 1);
            }
        }
        ty
    }

    /// The innermost binding of `name` that holds at byte `at`.
    fn binding_at<'g>(&self, f: &'g GoFn, name: &str, at: usize) -> Option<&'g Local> {
        let i = f.locals.partition_point(|l| l.name.as_str() < name);
        f.locals[i..]
            .iter()
            .take_while(|l| l.name == name)
            .filter(|l| l.from <= at && at < l.until)
            .max_by_key(|l| l.from)
    }

    fn ty_of(&self, ty: &Ty) -> Typed {
        self.type_from_text(&ty.dir, &ty.scope, &ty.text)
    }

    fn written_in(&self, g: &GoFn, text: &str) -> Ty {
        Ty { text: text.to_string(), dir: g.dir().to_string(), scope: g.scope.clone() }
    }

    /// The `index`th result type of the function a call resolved to.
    fn result_ty(&self, target: Option<Target>, index: usize) -> Option<Ty> {
        let Some(Target::Repo(i)) = target else { return None };
        let g = self.by_idx.get(&i)?;
        Some(self.written_in(g, g.results.get(index)?))
    }

    /// What a call to `base` (a name, `pkg.Name` or `value.Method`) names, when
    /// the source says.
    fn callee_target(&self, f: &GoFn, base: &str, at: usize, depth: usize) -> Option<Target> {
        let base = match (base.strip_suffix(']'), base.find('[')) {
            (Some(_), Some(open)) => &base[..open],
            _ => base,
        };
        let Some(dot) = last_top_level_dot(base) else {
            return if is_ident(base) && !f.binds(base, at) { self.package_function(f, base) } else { None };
        };
        let (recv, name) = (&base[..dot], &base[dot + 1..]);
        if !is_ident(name) {
            return None;
        }
        if is_ident(recv) && !f.binds(recv, at) {
            if let Some(import) = f.scope.imports.iter().find(|i| !i.dot && self.binding(i) == recv) {
                return self.imported_function(import, name);
            }
        }
        let ty = self.expr_ty(f, recv, at, depth + 1)?;
        self.method_on(self.ty_of(&ty), name, 0)
    }

    /// The type of an expression the source writes as a name, a chain of
    /// fields, a call, a literal, an index or a conversion to a pointer. `None`
    /// when it says nothing about the type.
    fn expr_ty(&self, f: &GoFn, expr: &str, at: usize, depth: usize) -> Option<Ty> {
        if depth > 8 {
            return None;
        }
        let clean = without_literals(expr);
        let mut e = clean.trim();
        // `(x)`
        while e.starts_with('(') && e.ends_with(')') && matching_open(e, '(', ')') == Some(0) {
            e = e[1..e.len() - 1].trim();
        }
        if let Some(rest) = e.strip_prefix('&') {
            let t = self.expr_ty(f, rest, at, depth + 1)?;
            return Some(Ty { text: format!("*{}", t.text), ..t });
        }
        if e.ends_with(')') {
            let open = matching_open(e, '(', ')')?;
            let base = e[..open].trim();
            if base == "new" {
                return Some(self.written_in(f, &format!("*{}", e[open + 1..e.len() - 1].trim())));
            }
            if base.is_empty() {
                return None;
            }
            let target = self.callee_target(f, base, at, depth);
            return self.result_ty(target, 0);
        }
        if e.ends_with('}') {
            let open = e.find('{')?;
            let ty = e[..open].trim();
            if ty.is_empty() || ["func", "struct", "interface"].iter().any(|k| ty.starts_with(k)) {
                return None;
            }
            return Some(self.written_in(f, ty));
        }
        if e.ends_with(']') {
            let open = matching_open(e, '[', ']')?;
            let base = self.expr_ty(f, &e[..open], at, depth + 1)?;
            return self.elem_ty(&base, 1);
        }
        if let Some(dot) = last_top_level_dot(e) {
            let name = &e[dot + 1..];
            if !is_ident(name) {
                return None;
            }
            let base = self.expr_ty(f, &e[..dot], at, depth + 1)?;
            return self.field_ty(&base, name, 0);
        }
        if !is_ident(e) {
            return None;
        }
        let local = self.binding_at(f, e, at)?;
        let before = local.from.saturating_sub(1);
        match &local.binding {
            Binding::Type(t) => Some(self.written_in(f, t)),
            Binding::Call { callee, index } => {
                let target = self.callee_target(f, callee, before, depth + 1);
                self.result_ty(target, *index)
            }
            Binding::Range { expr, index } => {
                let ranged = self.expr_ty(f, expr, before, depth + 1)?;
                self.elem_ty(&ranged, *index)
            }
            Binding::Unknown => None,
        }
    }

    /// The index (0) or element (1) type of a slice, array, map or channel,
    /// or of a type the repository defines as one.
    fn elem_ty(&self, t: &Ty, index: usize) -> Option<Ty> {
        if let Some(text) = elem_text(&t.text, index) {
            return Some(Ty { text, ..t.clone() });
        }
        let typed = self.resolved(self.ty_of(t), 0);
        let e = self.entry(&typed)?;
        let TypeKind::Defined(under) = &e.decl.kind else { return None };
        Some(Ty { text: elem_text(under, index)?, dir: e.dir.to_string(), scope: e.scope.clone() })
    }

    /// The type of field `name` of a struct type, through embedded fields.
    fn field_ty(&self, t: &Ty, name: &str, depth: usize) -> Option<Ty> {
        let typed = self.resolved(self.ty_of(t), 0);
        let e = self.entry(&typed)?;
        let TypeKind::Struct(fields) = &e.decl.kind else { return None };
        let here = |text: &str| Ty { text: text.to_string(), dir: e.dir.to_string(), scope: e.scope.clone() };
        if let Some(field) = fields.iter().find(|x| x.name == name) {
            return Some(here(&field.ty));
        }
        if depth < 3 {
            for embedded in fields.iter().filter(|x| x.embedded) {
                if let Some(found) = self.field_ty(&here(&embedded.ty), name, depth + 1) {
                    return Some(found);
                }
            }
        }
        None
    }

    /// The type of a receiver written as an expression.
    fn type_of_expr(&self, f: &GoFn, expr: &str, at: usize) -> Typed {
        match self.expr_ty(f, expr, at, 0) {
            Some(t) => self.ty_of(&t),
            None => Typed::Unknown,
        }
    }

    /// What a call to method `name` on a value of type `ty` names, when the
    /// type settles it.
    fn method_on(&self, ty: Typed, name: &str, depth: usize) -> Option<Target> {
        let ty = self.resolved(ty, 0);
        match &ty {
            Typed::External(t) => Some(Target::External(format!("{t}.{name}"))),
            Typed::Unknown => None,
            Typed::Repo(d, p, n) => {
                let e = self.entry(&ty)?;
                let key = (d.as_str(), p.as_str(), n.as_str());
                match &e.decl.kind {
                    TypeKind::Interface { .. } => self.interface_call(&ty, name),
                    TypeKind::Alias(_) => None,
                    kind => {
                        if let Some(v) = self.methods.get(&(key.0, key.1, key.2, name)) {
                            return Some(target(v.clone()));
                        }
                        let TypeKind::Struct(fields) = kind else { return None };
                        // A field that holds a function is a call through a value.
                        if fields.iter().any(|x| x.name == name && !x.embedded) {
                            return Some(Target::Indirect);
                        }
                        // A method promoted from an embedded type.
                        if depth >= 3 {
                            return None;
                        }
                        let mut outside = None;
                        for embedded in fields.iter().filter(|x| x.embedded) {
                            let inner = self.type_from_text(e.dir, e.scope, &embedded.ty);
                            match self.method_on(inner, name, depth + 1) {
                                Some(Target::External(x)) => outside = Some(Target::External(x)),
                                Some(t) => return Some(t),
                                None => {}
                            }
                        }
                        outside
                    }
                }
            }
        }
    }

    /// Every method name of an interface, embedded interfaces included;
    /// `None` when it embeds a type the repository does not declare (it may
    /// require more than is written).
    fn interface_methods(&self, ty: &Typed, depth: usize) -> Option<BTreeSet<String>> {
        let e = self.entry(ty)?;
        let TypeKind::Interface { methods, embeds } = &e.decl.kind else { return None };
        let mut all: BTreeSet<String> = methods.iter().cloned().collect();
        for embed in embeds {
            let inner = self.type_from_text(e.dir, e.scope, embed);
            if depth < 3 {
                if let Some(more) = self.interface_methods(&inner, depth + 1) {
                    all.extend(more);
                }
            }
        }
        Some(all)
    }

    /// A call on an interface: the methods of that name on the types that
    /// have every method the interface lists. Possible callees, never one.
    fn interface_call(&self, ty: &Typed, name: &str) -> Option<Target> {
        let required = self.interface_methods(ty, 0)?;
        if required.is_empty() || !required.contains(name) {
            return None;
        }
        let mut found: Vec<usize> = Vec::new();
        for (key, names) in &self.type_methods {
            if required.iter().all(|m| names.contains(m.as_str())) {
                if let Some(v) = self.methods.get(&(key.0, key.1, key.2, name)) {
                    found.extend(v);
                }
            }
        }
        let Typed::Repo(_, _, iface) = ty else { return None };
        if found.is_empty() {
            return Some(Target::External(format!("{iface}.{name}")));
        }
        Some(target_ambiguous(found))
    }

    /// A function of the caller's package, or of a package it dot-imports.
    fn package_function(&self, caller: &GoFn, name: &str) -> Option<Target> {
        let (dir, package) = (caller.dir(), caller.scope.package.as_str());
        if let Some(v) = self.funcs.get(&(dir, package, name)) {
            return Some(target(v.clone()));
        }
        let dotted: Vec<usize> = caller
            .scope
            .imports
            .iter()
            .filter(|i| i.dot)
            .flat_map(|i| self.imported_packages(i))
            .filter_map(|(d, p)| self.funcs.get(&(d, p, name)))
            .flatten()
            .copied()
            .collect();
        (!dotted.is_empty()).then(|| target(dotted))
    }

    /// A function of an imported package that lives in the repository.
    fn imported_function(&self, import: &Import, name: &str) -> Option<Target> {
        let found: Vec<usize> = self
            .imported_packages(import)
            .into_iter()
            .filter_map(|(d, p)| self.funcs.get(&(d, p, name)))
            .flatten()
            .copied()
            .collect();
        (!found.is_empty()).then(|| target(found))
    }

    /// `New[int](x)` and `pkg.Make[T](x)` with one argument parse as a
    /// conversion to a generic type. It is the call when the name is a
    /// function of the repository; otherwise it is left as it was.
    fn instantiation(&self, caller: &GoFn, text: &str, at: usize) -> Option<Target> {
        let head = text.split_once('[')?.0;
        let is_name = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_alphanumeric() || c == '_');
        match head.split_once('.') {
            None if is_name(head) && !caller.binds(head, at) => self.package_function(caller, head),
            Some((recv, name)) if is_name(recv) && is_name(name) => {
                let import = caller.scope.imports.iter().find(|i| !i.dot && self.binding(i) == recv)?;
                if caller.binds(recv, at) {
                    return None;
                }
                self.imported_function(import, name)
            }
            _ => None,
        }
    }

    pub fn resolve(&self, caller: &GoFn, call: &CallSite) -> Target {
        match call.kind {
            CallKind::Indirect => self.instantiation(caller, &call.callee, call.start_byte).unwrap_or(Target::Indirect),
            // A name the function binds is a value, whatever the package declares.
            CallKind::Direct if caller.binds(&call.callee, call.start_byte) => Target::Indirect,
            CallKind::Direct => self
                .package_function(caller, &call.callee)
                .unwrap_or_else(|| Target::External(call.callee.clone())),
            CallKind::Method | CallKind::Operator | CallKind::Macro => {
                let recv = call.receiver.as_deref().unwrap_or("");
                let name = call.callee.as_str();
                // A method of the type the caller is a method of.
                if let Some(o) = caller.owner.as_ref().filter(|o| !o.receiver.is_empty() && o.receiver == recv) {
                    let (dir, package) = (caller.dir(), caller.scope.package.as_str());
                    if let Some(v) = self.methods.get(&(dir, package, o.type_name.as_str(), name)) {
                        return target(v.clone());
                    }
                }
                // A function of an imported package.
                if let Some(import) = caller
                    .scope
                    .imports
                    .iter()
                    .find(|i| !i.dot && self.binding(i) == recv && !caller.binds(recv, call.start_byte))
                {
                    return self
                        .imported_function(import, name)
                        .unwrap_or_else(|| Target::External(format!("{}.{name}", import.path)));
                }
                // A value whose type the source declares.
                let ty = self.type_of_expr(caller, recv, call.start_byte);
                if let Some(t) = self.method_on(ty, name, 0) {
                    return t;
                }
                // A value whose type the call does not write.
                match self.methods_by_name.get(name) {
                    Some(v) => target_ambiguous(v.clone()),
                    None => Target::External(format!("*.{name}")),
                }
            }
        }
    }
}

/// Candidates are never a link, even when there is only one.
fn target_ambiguous(mut v: Vec<usize>) -> Target {
    v.sort_unstable();
    v.dedup();
    Target::Ambiguous(v)
}

/// The graph's statement of every Go call: `code:calls` from a function to
/// the repository function it names. A call the source does not settle goes to
/// a `code:ExternalSymbol`; when repository functions may be the one, the
/// symbol lists them as `code:candidates` and nothing links to them.
pub fn call_triples(project: &str, m: &super::model::Model, out: &mut TripleSet) {
    call_triples_of(project, m, 0..m.fns.len(), out);
}

/// As [`call_triples`], for the functions in `range` of the model's: ranges given in turn give the triples of the
/// whole, in its order.
pub fn call_triples_of(project: &str, m: &super::model::Model, range: std::ops::Range<usize>, out: &mut TripleSet) {
    use crate::ontology::{instance_iri, Triple, OC};
    use sha2::{Digest, Sha256};
    for i in range.filter(|i| matches!(m.fns[*i].grammar, super::Grammar::Go | super::Grammar::Python | super::Grammar::Rust | super::Grammar::JavaScript | super::Grammar::TypeScript | super::Grammar::Tsx)) {
        let f = &m.fns[i];
        for d in m.defs(i).iter() {
            for (call, t) in d.tier_a.calls.iter().zip(&d.targets) {
                let to = match t {
                    Target::Repo(i) => m.fns[*i].iri.clone(),
                    Target::External(label) | Target::Unattached(label) => symbol(project, label, label, out),
                    Target::Ambiguous(v) => {
                        let label = match call.kind {
                            CallKind::Method => format!("*.{}", call.callee),
                            _ => call.callee.clone(),
                        };
                        let mut cands: Vec<&str> = v.iter().map(|i| m.fns[*i].iri.as_str()).collect();
                        cands.sort_unstable();
                        let digest = Sha256::digest(cands.join("\n").as_bytes());
                        let tag: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
                        // The key tells apart two ambiguous calls of one name that
                        // may be different functions; the label is the name.
                        let sym = symbol(project, &format!("{label}~{tag}"), &label, out);
                        for c in v {
                            out.add(Triple::new(sym.clone(), OC.iri("candidates"), m.fns[*c].iri.clone()));
                        }
                        sym
                    }
                    Target::Indirect | Target::Macro(_) => continue,
                };
                out.add(Triple::new(f.iri.clone(), OC.iri("calls"), to));
            }
        }
    }

    fn symbol(project: &str, key: &str, label: &str, out: &mut TripleSet) -> Iri {
        let sym = instance_iri(project, "xsym", key);
        out.add(Triple::type_of(sym.clone(), OC.iri("ExternalSymbol")));
        out.add(Triple::label(sym.clone(), label));
        sym
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::complexity::model::{model_add_scanned_in, Model, Target};
    use crate::complexity::scan::scan_file_full;
    use crate::complexity::Grammar;
    use crate::ontology::Iri;
    use std::collections::BTreeSet;

    /// A model of Go files; every function's IRI says its file, its owner
    /// type and its name, so a target can be read back as text.
    fn build(files: &[(&str, &str)], modules: &[(&str, &str)]) -> Model {
        let mut attached = Vec::new();
        let mut scopes = Vec::new();
        for (path, src) in files {
            let out = scan_file_full(path, src.as_bytes(), Grammar::Go);
            scopes.extend(out.scope.map(|s| (path.to_string(), s)));
            for f in out.facts {
                let owner = f.owner.as_ref().map(|o| format!("{}.", o.type_name)).unwrap_or_default();
                attached.push((Iri::new(format!("urn:t:{path}#{owner}{}", f.name)), f));
            }
        }
        let modules = GoModules::new(modules.iter().map(|(d, m)| (d.to_string(), m.to_string())).collect()).with_scopes(scopes);
        let mut m = Model::default();
        model_add_scanned_in(&mut m, attached, &BTreeSet::new(), &modules);
        m
    }

    fn show(m: &Model, t: &Target) -> String {
        let name = |i: &usize| m.fns[*i].iri.as_str().trim_start_matches("urn:t:").to_string();
        match t {
            Target::Repo(i) => name(i),
            Target::Ambiguous(v) => {
                let mut n: Vec<String> = v.iter().map(name).collect();
                n.sort();
                format!("one of [{}]", n.join(", "))
            }
            Target::External(s) => format!("external {s}"),
            Target::Indirect => "indirect".to_string(),
            Target::Unattached(s) => format!("unattached {s}"),
            Target::Macro(_) => "macro".to_string(),
        }
    }

    /// What each call in `caller` (a `file#Owner.name`) resolves to, in order.
    fn calls(m: &Model, caller: &str) -> Vec<String> {
        let i = m.index_of(&format!("urn:t:{caller}")).unwrap_or_else(|| panic!("no function {caller}"));
        m.defs(i)[0].targets.iter().map(|t| show(m, t)).collect()
    }

    #[test]
    fn a_bare_call_is_the_function_of_the_same_package_in_any_of_its_files() {
        let m = build(
            &[
                ("a/one.go", "package a\n\nfunc Run() {\n\thelper()\n}\n"),
                ("a/two.go", "package a\n\nfunc helper() {}\n"),
                ("b/three.go", "package b\n\nfunc helper() {}\n"),
            ],
            &[],
        );
        assert_eq!(calls(&m, "a/one.go#Run"), vec!["a/two.go#helper"], "not b's helper");
    }

    #[test]
    fn a_bare_call_to_a_name_the_repository_does_not_declare_is_external() {
        let m = build(&[("a/one.go", "package a\n\nfunc Run(xs []int) int {\n\treturn len(xs)\n}\n")], &[]);
        assert_eq!(calls(&m, "a/one.go#Run"), vec!["external len"]);
    }

    #[test]
    fn the_same_name_declared_twice_in_one_package_is_ambiguous() {
        let m = build(
            &[
                ("a/run.go", "package a\n\nfunc Run() {\n\tplatform()\n}\n"),
                ("a/linux.go", "package a\n\nfunc platform() {}\n"),
                ("a/windows.go", "package a\n\nfunc platform() {}\n"),
            ],
            &[],
        );
        assert_eq!(
            calls(&m, "a/run.go#Run"),
            vec!["one of [a/linux.go#platform, a/windows.go#platform]"]
        );
    }

    #[test]
    fn a_call_on_the_receiver_is_the_method_of_its_own_type() {
        let m = build(
            &[
                (
                    "a/server.go",
                    "package a\n\nfunc (s *Server) Start() {\n\ts.Serve()\n}\n\nfunc (s *Server) Serve() {}\n",
                ),
                ("a/client.go", "package a\n\nfunc (c *Client) Serve() {}\n"),
            ],
            &[],
        );
        assert_eq!(calls(&m, "a/server.go#Server.Start"), vec!["a/server.go#Server.Serve"]);
    }

    #[test]
    fn a_method_on_a_value_of_unwritten_type_names_candidates_and_links_none() {
        let m = build(
            &[
                ("a/use.go", "package a\n\nfunc Use(h Handler) {\n\th.Serve()\n}\n\nfunc Serve() {}\n"),
                ("a/server.go", "package a\n\nfunc (s *Server) Serve() {}\n"),
                ("b/client.go", "package b\n\nfunc (c *Client) Serve() {}\n"),
            ],
            &[],
        );
        assert_eq!(
            calls(&m, "a/use.go#Use"),
            vec!["one of [a/server.go#Server.Serve, b/client.go#Client.Serve]"],
            "only methods are candidates, never the package function Serve"
        );
    }

    #[test]
    fn a_method_no_repository_type_has_is_external() {
        let m = build(&[("a/use.go", "package a\n\nfunc Use(f File) {\n\tf.Close()\n}\n")], &[]);
        assert_eq!(calls(&m, "a/use.go#Use"), vec!["external *.Close"]);
    }

    #[test]
    fn a_qualified_call_reaches_the_function_of_the_imported_package_in_the_repository() {
        let m = build(
            &[
                (
                    "cmd/main.go",
                    "package main\n\nimport (\n\t\"example.test/x/util\"\n\tfp \"example.test/x/internal/files\"\n\t\"fmt\"\n)\n\nfunc main() {\n\tutil.Do()\n\tfp.Read()\n\tfmt.Println()\n}\n",
                ),
                ("util/util.go", "package util\n\nfunc Do() {}\n"),
                ("internal/files/files.go", "package files\n\nfunc Read() {}\n"),
            ],
            &[("", "example.test/x")],
        );
        assert_eq!(
            calls(&m, "cmd/main.go#main"),
            vec!["util/util.go#Do", "internal/files/files.go#Read", "external fmt.Println"]
        );
    }

    #[test]
    fn an_imported_package_is_bound_by_its_clause_name_when_the_path_ends_otherwise() {
        let m = build(
            &[
                (
                    "cmd/main.go",
                    "package main\n\nimport \"example.test/x/go-yaml\"\n\nfunc main() {\n\tyaml.Load()\n}\n",
                ),
                ("go-yaml/y.go", "package yaml\n\nfunc Load() {}\n"),
                // Another package's Load: a name match alone cannot tell them apart.
                ("other/o.go", "package other\n\nfunc Load() {}\n"),
            ],
            &[("", "example.test/x")],
        );
        assert_eq!(calls(&m, "cmd/main.go#main"), vec!["go-yaml/y.go#Load"]);
    }

    #[test]
    fn the_longest_module_path_decides_which_directory_an_import_names() {
        let m = build(
            &[
                (
                    "main.go",
                    "package main\n\nimport \"example.test/x/api/v1\"\n\nfunc main() {\n\tv1.Get()\n}\n",
                ),
                // `example.test/x/api` is its own module: `v1` is api/v1, not <root>/api/v1.
                ("api/v1/v1.go", "package v1\n\nfunc Get() {}\n"),
                ("other/o.go", "package other\n\nfunc Get() {}\n"),
            ],
            &[("", "example.test/x"), ("api", "example.test/x/api")],
        );
        assert_eq!(calls(&m, "main.go#main"), vec!["api/v1/v1.go#Get"]);
    }

    #[test]
    fn a_qualified_name_the_imported_package_does_not_declare_is_external() {
        // `util.Config` here is a conversion or a variable, not a function.
        let m = build(
            &[
                (
                    "cmd/main.go",
                    "package main\n\nimport \"example.test/x/util\"\n\nfunc main() {\n\tutil.Config(1)\n}\n",
                ),
                ("util/util.go", "package util\n\ntype Config int\n"),
            ],
            &[("", "example.test/x")],
        );
        assert_eq!(calls(&m, "cmd/main.go#main"), vec!["external example.test/x/util.Config"]);
    }

    /// `New[int](x)` with one argument is, to the grammar, a conversion to a
    /// generic type. When the name is a function of the repository it is the
    /// call; when it is not, it stays what it was (indirect).
    #[test]
    fn a_generic_call_the_grammar_reads_as_a_conversion_is_a_call_when_the_name_is_a_function() {
        let m = build(
            &[
                (
                    "cmd/main.go",
                    "package main\n\nimport \"example.test/x/util\"\n\nfunc main() {\n\tNew[int](1)\n\tutil.Make[string](2)\n\tList[int](nil)\n\tutil.Set[int](nil)\n}\n",
                ),
                ("cmd/new.go", "package main\n\nfunc New[T any](v T) {}\n\ntype List[T any] []T\n"),
                ("util/u.go", "package util\n\nfunc Make[T any](v T) {}\n\ntype Set[T any] map[T]bool\n"),
                // The same names elsewhere must not capture the calls.
                ("other/o.go", "package other\n\nfunc New[T any](v T) {}\n\nfunc Make[T any](v T) {}\n"),
            ],
            &[("", "example.test/x")],
        );
        assert_eq!(
            calls(&m, "cmd/main.go#main"),
            vec!["cmd/new.go#New", "util/u.go#Make", "indirect", "indirect"],
            "List and util.Set are types: a conversion, not a call"
        );
    }

    /// A name the function binds itself (a variable, a parameter, a closure
    /// assigned to a variable) is that value, not the package function of the
    /// same name. Measured on helm: `writeFile := func(...)` and
    /// `objBody := func(...)` were linked to package functions.
    #[test]
    fn a_name_the_function_binds_is_a_value_and_not_the_package_function() {
        let m = build(
            &[
                (
                    "a/run.go",
                    "package a\n\nfunc Run(param func()) {\n\tclosure := func() {}\n\tclosure()\n\tparam()\n\tfor _, ranged := range fns {\n\t\tranged()\n\t}\n\tvar declared func()\n\tdeclared()\n\tplain()\n}\n",
                ),
                (
                    "a/names.go",
                    "package a\n\nfunc closure() {}\n\nfunc param() {}\n\nfunc ranged() {}\n\nfunc declared() {}\n\nfunc plain() {}\n",
                ),
            ],
            &[],
        );
        assert_eq!(
            calls(&m, "a/run.go#Run"),
            vec!["indirect", "indirect", "indirect", "indirect", "a/names.go#plain"]
        );
    }

    /// A local name hides the package's only from the end of its declaration:
    /// `funcMap := funcMap()` calls the function, and a `step` declared by a
    /// later loop does not hide the import `step` above it. Measured on
    /// helm, crossplane and cert-manager.
    #[test]
    fn a_local_name_binds_from_the_end_of_its_declaration() {
        let m = build(
            &[
                (
                    "cmd/main.go",
                    "package main\n\nimport \"example.test/x/step\"\n\nfunc Run(xs []int) {\n\tfuncMap := funcMap()\n\tfuncMap()\n\tstep.One()\n\tfor _, step := range xs {\n\t\tstep()\n\t}\n}\n\nfunc funcMap() func() { return nil }\n",
                ),
                ("step/s.go", "package step\n\nfunc One() {}\n"),
            ],
            &[("", "example.test/x")],
        );
        assert_eq!(
            calls(&m, "cmd/main.go#Run"),
            vec!["cmd/main.go#funcMap", "indirect", "step/s.go#One", "indirect"],
            "the function, the variable it was assigned to, the import, the loop variable"
        );
    }

    /// A local name stops hiding the package's where its block ends: a `step`
    /// that only a loop declares does not hide the import `step` after it.
    /// Measured on crossplane.
    #[test]
    fn a_local_name_stops_binding_where_its_block_ends() {
        let m = build(
            &[
                (
                    "cmd/main.go",
                    "package main\n\nimport \"example.test/x/step\"\n\nfunc Run(xs []int) {\n\tfor _, step := range xs {\n\t\tstep()\n\t}\n\tif step := 1; step > 0 {\n\t\t_ = step\n\t}\n\t{\n\t\tstep := 2\n\t\t_ = step\n\t}\n\tstep.One()\n}\n",
                ),
                ("step/s.go", "package step\n\nfunc One() {}\n"),
            ],
            &[("", "example.test/x")],
        );
        assert_eq!(calls(&m, "cmd/main.go#Run"), vec!["indirect", "step/s.go#One"]);
    }

    #[test]
    fn a_local_name_hides_an_import_of_the_same_name() {
        let m = build(
            &[
                (
                    "cmd/main.go",
                    "package main\n\nimport \"example.test/x/util\"\n\nfunc a() {\n\tutil.Do()\n}\n\nfunc b(util Thing) {\n\tutil.Do()\n}\n",
                ),
                ("util/u.go", "package util\n\nfunc Do() {}\n"),
            ],
            &[("", "example.test/x")],
        );
        assert_eq!(calls(&m, "cmd/main.go#a"), vec!["util/u.go#Do"]);
        assert_eq!(calls(&m, "cmd/main.go#b"), vec!["external *.Do"], "util is the parameter here");
    }

    #[test]
    fn a_call_through_a_function_value_stays_indirect() {
        let m = build(&[("a/x.go", "package a\n\nfunc Run(f func()) {\n\t(f)()\n}\n")], &[]);
        assert_eq!(calls(&m, "a/x.go#Run"), vec!["indirect"]);
    }

    const CLIENT: (&str, &str) = ("a/client.go", "package a\n\ntype Client struct{}\n\nfunc (c *Client) Do() {}\n");
    const OTHER: (&str, &str) = ("a/other.go", "package a\n\ntype Other struct{}\n\nfunc (o *Other) Do() {}\n");

    /// A value whose type the source writes is not a value of unwritten type:
    /// a parameter's declared type settles the method.
    #[test]
    fn a_method_on_a_parameter_is_the_method_of_its_declared_type() {
        let m = build(
            &[("a/use.go", "package a\n\nfunc Use(c *Client, o Other) {\n\tc.Do()\n\to.Do()\n}\n"), CLIENT, OTHER],
            &[],
        );
        assert_eq!(calls(&m, "a/use.go#Use"), vec!["a/client.go#Client.Do", "a/other.go#Other.Do"]);
    }

    #[test]
    fn a_field_chain_embedding_and_a_function_field_follow_the_declared_types() {
        let m = build(
            &[
                (
                    "a/server.go",
                    "package a\n\ntype Server struct {\n\tBase\n\tclient *Client\n\thandler func()\n}\n\nfunc (s *Server) Run() {\n\ts.client.Do()\n\ts.Start()\n\ts.handler()\n\ts.Name()\n}\n",
                ),
                ("a/base.go", "package a\n\ntype Base struct{}\n\nfunc (b *Base) Start() {}\n"),
                CLIENT,
                OTHER,
            ],
            &[],
        );
        assert_eq!(
            calls(&m, "a/server.go#Server.Run"),
            vec!["a/client.go#Client.Do", "a/base.go#Base.Start", "indirect", "external *.Name"],
            "a field's type, a promoted method, a field that is a function, a method nothing declares"
        );
    }

    #[test]
    fn a_local_is_typed_by_what_the_source_declares_or_constructs() {
        let m = build(
            &[
                (
                    "cmd/make.go",
                    "package main\n\nimport \"example.test/x/util\"\n\nfunc Make(f any) {\n\ta := &Client{}\n\ta.Do()\n\tvar b Client\n\tb.Do()\n\tc := NewClient()\n\tc.Do()\n\td := util.NewClient()\n\td.Do()\n\te := new(Client)\n\te.Do()\n\tg := f.(*Client)\n\tg.Do()\n\th, err := NewPair()\n\t_ = err\n\th.Do()\n}\n",
                ),
                (
                    "cmd/client.go",
                    "package main\n\ntype Client struct{}\n\nfunc (c *Client) Do() {}\n\nfunc NewClient() *Client { return nil }\n\nfunc NewPair() (*Client, error) { return nil, nil }\n",
                ),
                ("util/c.go", "package util\n\ntype Client struct{}\n\nfunc (c *Client) Do() {}\n\nfunc NewClient() *Client { return nil }\n"),
            ],
            &[("", "example.test/x")],
        );
        let own = "cmd/client.go#Client.Do".to_string();
        assert_eq!(
            calls(&m, "cmd/make.go#Make"),
            vec![
                &own,                         // a := &Client{}
                &own,                         // var b Client
                "cmd/client.go#NewClient",
                &own,                         // c := NewClient()
                "util/c.go#NewClient",
                "util/c.go#Client.Do",        // d := util.NewClient()
                "external new",
                &own,                         // e := new(Client)
                &own,                         // g := f.(*Client)
                "cmd/client.go#NewPair",
                &own,                         // h, err := NewPair()
            ]
        );
    }

    #[test]
    fn a_call_on_an_interface_names_the_types_that_have_all_its_methods() {
        let m = build(
            &[
                (
                    "a/use.go",
                    "package a\n\ntype Handler interface {\n\tServe()\n\tClose()\n}\n\nfunc Use(h Handler) {\n\th.Serve()\n}\n",
                ),
                ("a/ab.go", "package a\n\ntype A struct{}\n\nfunc (A) Serve() {}\n\nfunc (A) Close() {}\n\ntype B struct{}\n\nfunc (B) Serve() {}\n\nfunc (B) Close() {}\n"),
                ("a/c.go", "package a\n\ntype C struct{}\n\nfunc (C) Serve() {}\n"),
            ],
            &[],
        );
        assert_eq!(
            calls(&m, "a/use.go#Use"),
            vec!["one of [a/ab.go#A.Serve, a/ab.go#B.Serve]"],
            "C lacks Close, so it is not a Handler; and candidates stay candidates"
        );
    }

    #[test]
    fn a_method_of_a_type_declared_outside_the_repository_is_external_not_a_candidate() {
        let m = build(
            &[
                ("a/use.go", "package a\n\nimport \"os\"\n\nfunc Use(f *os.File, err error) {\n\tf.Close()\n\terr.Error()\n}\n"),
                ("a/mine.go", "package a\n\ntype Mine struct{}\n\nfunc (Mine) Close() {}\n\nfunc (Mine) Error() string { return \"\" }\n"),
            ],
            &[],
        );
        assert_eq!(calls(&m, "a/use.go#Use"), vec!["external os.File.Close", "external error.Error"]);
    }

    #[test]
    fn a_field_type_is_read_in_the_file_that_declares_it() {
        let m = build(
            &[
                ("a/holder.go", "package a\n\nimport \"example.test/x/util\"\n\ntype Holder struct {\n\tc *util.Client\n}\n"),
                ("a/use.go", "package a\n\nfunc (h *Holder) Use() {\n\th.c.Do()\n}\n"),
                ("util/c.go", "package util\n\ntype Client struct{}\n\nfunc (c *Client) Do() {}\n"),
                CLIENT,
            ],
            &[("", "example.test/x")],
        );
        assert_eq!(calls(&m, "a/use.go#Holder.Use"), vec!["util/c.go#Client.Do"], "not a.Client");
    }

    fn sorted(mut v: Vec<String>) -> Vec<String> {
        v.sort();
        v
    }

    #[test]
    fn a_range_variable_has_the_element_type_of_what_it_ranges_over() {
        let m = build(
            &[
                (
                    "a/use.go",
                    "package a\n\ntype Clients []*Client\n\ntype Pool struct {\n\tclients []*Client\n}\n\nfunc (p *Pool) Run(cs []*Client, m map[string]Other, named Clients) {\n\tfor _, c := range cs {\n\t\tc.Do()\n\t}\n\tfor k, o := range m {\n\t\to.Do()\n\t\t_ = k\n\t}\n\tfor _, c := range named {\n\t\tc.Do()\n\t}\n\tfor _, c := range p.clients {\n\t\tc.Do()\n\t}\n\tfor i := range cs {\n\t\t_ = i\n\t}\n\tfor _, x := range elsewhere() {\n\t\tx.Do()\n\t}\n}\n",
                ),
                CLIENT,
                OTHER,
            ],
            &[],
        );
        let c = "a/client.go#Client.Do";
        let both = "one of [a/client.go#Client.Do, a/other.go#Other.Do]";
        assert_eq!(
            calls(&m, "a/use.go#Pool.Run"),
            vec![c, "a/other.go#Other.Do", c, c, "external elsewhere", both],
            "a slice, a map's values, a named slice type, a field; an unknown range stays unknown"
        );
    }

    #[test]
    fn a_value_bound_from_a_method_call_has_the_declared_result_type() {
        let m = build(
            &[
                (
                    "a/use.go",
                    "package a\n\nfunc (s *Server) Use() {\n\tr := s.Make()\n\tr.Do()\n\tx, err := s.Pair()\n\t_ = err\n\tx.Do()\n}\n\ntype Server struct{}\n\nfunc (s *Server) Make() *Client { return nil }\n\nfunc (s *Server) Pair() (*Client, error) { return nil, nil }\n",
                ),
                CLIENT,
                OTHER,
            ],
            &[],
        );
        let c = "a/client.go#Client.Do";
        assert_eq!(
            calls(&m, "a/use.go#Server.Use"),
            vec!["a/use.go#Server.Make", c, "a/use.go#Server.Pair", c]
        );
    }

    #[test]
    fn a_receiver_that_is_a_call_a_literal_or_an_index_has_that_expression_s_type() {
        let m = build(
            &[
                (
                    "a/use.go",
                    "package a\n\nfunc (s *Server) Use(cs []*Client, m map[string]Other) {\n\tNewClient().Do()\n\ts.Make().Do()\n\tnew(Client).Do()\n\t(&Client{}).Do()\n\tClient{}.Do()\n\tcs[0].Do()\n\tm[\"k\"].Do()\n}\n\ntype Server struct{}\n\nfunc (s *Server) Make() *Client { return nil }\n\nfunc NewClient() *Client { return nil }\n",
                ),
                CLIENT,
                OTHER,
            ],
            &[],
        );
        let got: Vec<String> = calls(&m, "a/use.go#Server.Use").into_iter().filter(|c| c.ends_with(".Do") || c.starts_with("one of")).collect();
        let c = "a/client.go#Client.Do".to_string();
        let o = "a/other.go#Other.Do".to_string();
        assert_eq!(sorted(got), sorted(vec![c.clone(), c.clone(), c.clone(), c.clone(), c.clone(), c, o]));
    }

    #[test]
    fn a_name_rebound_in_an_inner_block_has_the_type_of_that_binding() {
        let m = build(
            &[
                ("a/use.go", "package a\n\nfunc Use(c *Client) {\n\t{\n\t\tc := &Other{}\n\t\tc.Do()\n\t}\n\tc.Do()\n}\n"),
                CLIENT,
                OTHER,
            ],
            &[],
        );
        assert_eq!(calls(&m, "a/use.go#Use"), vec!["a/other.go#Other.Do", "a/client.go#Client.Do"]);
    }

    #[test]
    fn a_value_whose_type_the_source_does_not_state_keeps_its_candidates() {
        let m = build(
            &[
                (
                    "a/use.go",
                    "package a\n\nfunc Use(v any) {\n\tx := compute()\n\tx.Do()\n\tfor _, y := range other() {\n\t\ty.Do()\n\t}\n\tswitch z := v.(type) {\n\tcase int:\n\t\tz.Do()\n\t}\n}\n",
                ),
                CLIENT,
                OTHER,
            ],
            &[],
        );
        let both = "one of [a/client.go#Client.Do, a/other.go#Other.Do]";
        assert_eq!(calls(&m, "a/use.go#Use"), vec!["external compute", both, "external other", both, both]);
    }

    /// Every term the call triples use is declared in the vocabulary file.
    #[test]
    fn the_terms_of_the_call_triples_are_declared_in_the_vocabulary() {
        let m = build(
            &[(
                "a/x.go",
                "package a\n\nfunc (s *S) Run(h H) {\n\ts.Run(h)\n\th.Close()\n\tfmt.Println()\n}\n\nfunc (c *C) Close() {}\n",
            )],
            &[],
        );
        let mut out = TripleSet::new();
        call_triples("p", &m, &mut out);
        let ttl = include_str!("../../ontology/code.ttl");
        let nt = out.to_ntriples();
        let used: BTreeSet<String> = nt
            .lines()
            .flat_map(|l| l.split(' ').take(3).map(str::to_string).collect::<Vec<_>>())
            .filter_map(|t| t.trim_matches(|c| c == '<' || c == '>').strip_prefix("https://ontosys.io/ns/code#").map(str::to_string))
            .collect();
        assert!(used.contains("calls") && used.contains("ExternalSymbol") && used.contains("candidates"), "{used:?}");
        for term in &used {
            assert!(ttl.contains(&format!("code:{term} a owl:")), "code:{term} is used but not declared in ontology/code.ttl");
        }
        assert_eq!(nt.matches("\"*.Close\"").count(), 1, "the label is the name, not the key: {nt}");
    }
}
