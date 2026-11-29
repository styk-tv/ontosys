//! # JavaScript and TypeScript call resolution
//!
//! What a call names, read from the module system and from what the source
//! writes, and nothing it does not. A call links to one repository function
//! only when the source says which: a name the function or its module
//! defines, a name an `import`/`require` brings from a module of the
//! repository (re-exports followed), a method of the class `this` is, of a
//! class an annotation, `new` or a cast names, or of a value whose type is one
//! of those. A method on a value whose type the source does not state names
//! the repository's methods of that name as candidates and links to none; so
//! does a method of an interface (its implementers are the candidates). A
//! name nothing in the repository defines is external.
//!
//! JavaScript is dynamic: `this.m()` runs the override of a subclass when
//! there is one, and a property can be reassigned. The edge is what the source
//! says the call names; an override is a candidate the type does not settle.

use super::engine::{CallKind, CallSite};
use super::js_scan::{ExportTarget, ImportKind, JsClass, JsFnInfo, JsImport, JsScope, JsTy};
use super::model::Target;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// The scope of every JavaScript or TypeScript file of the repository, by
/// path, and the packages the repository holds (a bare import names one).
#[derive(Debug, Clone, Default)]
pub struct JsFiles {
    pub scopes: Vec<(String, Arc<JsScope>)>,
    pub packages: Vec<JsPackage>,
}

/// A `package.json` of the repository: the name an import uses for the
/// directory, and the files it says are its entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsPackage {
    pub name: String,
    pub dir: String,
    pub entries: Vec<String>,
}

impl JsPackage {
    pub fn from_json(dir: &str, text: &str) -> Option<JsPackage> {
        let v: serde_json::Value = serde_json::from_str(text).ok()?;
        let name = v.get("name")?.as_str()?.to_string();
        let mut entries: Vec<String> = Vec::new();
        for key in ["source", "module", "main", "types", "typings"] {
            if let Some(s) = v.get(key).and_then(|x| x.as_str()) {
                entries.push(s.to_string());
            }
        }
        fn leaves(v: &serde_json::Value, out: &mut Vec<String>) {
            match v {
                serde_json::Value::String(s) => out.push(s.clone()),
                serde_json::Value::Object(m) => m.values().for_each(|x| leaves(x, out)),
                serde_json::Value::Array(a) => a.iter().for_each(|x| leaves(x, out)),
                _ => {}
            }
        }
        if let Some(e) = v.get("exports") {
            match e.get(".") {
                Some(dot) => leaves(dot, &mut entries),
                None if e.is_string() => leaves(e, &mut entries),
                None => {}
            }
        }
        Some(JsPackage { name, dir: dir.to_string(), entries })
    }
}

/// A JavaScript or TypeScript function as the resolver needs to see it.
pub struct JsFn {
    /// Index in the model.
    pub idx: usize,
    pub file: String,
    pub name: String,
    pub info: JsFnInfo,
}

/// What a name stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Found {
    /// Model indices of the functions of that name.
    Funcs(Vec<usize>),
    /// A class: (file, qualified name).
    Class(String, String),
    /// An interface: (file, name).
    Iface(String, String),
    /// A module: the files that may be it.
    Module(Vec<String>),
    /// A value bound at module level: (file, name).
    Var(String, String),
}

/// What the source says a value is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Typed {
    Instance(String, String),
    /// The class itself (`Foo.m()`).
    ClassObj(String, String),
    Iface(String, String),
    Module(Vec<String>),
    /// `super` inside the class.
    Super(String, String),
    Promise(Box<Typed>),
    /// An object literal of a file: the names its keys hold.
    Object(String, Vec<(String, String)>),
    /// Declared outside the repository, by its path.
    External(String),
    Unknown,
}

/// Interface (file, name) → classes (file, qualified name).
type Implementers = HashMap<(String, String), Vec<(String, String)>>;

pub struct JsResolver<'a> {
    files: BTreeMap<&'a str, &'a Arc<JsScope>>,
    packages: &'a [JsPackage],
    /// (file, qualified name) → model indices.
    defs: HashMap<(&'a str, &'a str), Vec<usize>>,
    by_idx: HashMap<usize, &'a JsFn>,
    methods_by_name: HashMap<&'a str, Vec<usize>>,
    depth: std::cell::Cell<usize>,
    memo: std::cell::RefCell<HashMap<(usize, String), Typed>>,
    working: std::cell::RefCell<HashSet<(usize, String)>>,
    /// Interface (file, name) → the classes that implement it.
    implementers: std::cell::OnceCell<Implementers>,
}

const EXTS: [&str; 8] = ["ts", "tsx", "js", "jsx", "mts", "cts", "mjs", "cjs"];

fn unique(mut v: Vec<Found>) -> Vec<Found> {
    let mut seen: Vec<Found> = Vec::new();
    v.retain(|x| {
        if seen.contains(x) {
            false
        } else {
            seen.push(x.clone());
            true
        }
    });
    v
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

/// Candidates are never a link, even when there is only one.
fn target_ambiguous(mut v: Vec<usize>) -> Target {
    v.sort_unstable();
    v.dedup();
    Target::Ambiguous(v)
}

fn dir_of(file: &str) -> &str {
    file.rsplit_once('/').map_or("", |(d, _)| d)
}

fn is_ident(s: &str) -> bool {
    !s.is_empty() && !s.starts_with(|c: char| c.is_ascii_digit()) && s.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$')
}

/// A dotted path of names, or nothing.
fn dotted(s: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = s.split('.').collect();
    parts.iter().all(|p| is_ident(p)).then_some(parts)
}

/// `a/./b/../c` → `a/c`.
fn normalize(path: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    out.join("/")
}

/// Where the top-level `sep` characters of `s` are (not inside `()[]{}<>`).
fn top_level(s: &str, sep: char) -> Vec<usize> {
    let mut depth = 0i32;
    let mut out = Vec::new();
    let mut prev = ' ';
    for (i, c) in s.char_indices() {
        match c {
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '>' if prev != '=' => depth -= 1,
            c if c == sep && depth == 0 => out.push(i),
            _ => {}
        }
        prev = c;
    }
    out
}

/// The index of the bracket that closes the one at `open`.
fn closing(s: &str, open: usize) -> Option<usize> {
    let b = s.as_bytes();
    let (o, c) = match b.get(open)? {
        b'(' => (b'(', b')'),
        b'[' => (b'[', b']'),
        b'{' => (b'{', b'}'),
        b'<' => (b'<', b'>'),
        _ => return None,
    };
    let mut depth = 0;
    let mut i = open;
    while i < b.len() {
        if b[i] == o {
            depth += 1;
        } else if b[i] == c && !(c == b'>' && i > 0 && b[i - 1] == b'=') {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
        i += 1;
    }
    None
}

/// The primitive and global type names whose methods are not the repository's.
const PRIMITIVES: &[&str] = &["string", "number", "boolean", "bigint", "symbol"];
const OPAQUE: &[&str] = &["any", "unknown", "never", "object", "void", "undefined", "null", "this"];
/// Type constructors that are what their first argument is.
const TRANSPARENT: &[&str] = &["NonNullable", "Readonly", "Required", "Awaited"];

impl<'a> JsResolver<'a> {
    pub fn new(fns: &'a [JsFn], files: &'a JsFiles) -> Self {
        let mut map: BTreeMap<&'a str, &'a Arc<JsScope>> = BTreeMap::new();
        for (path, scope) in &files.scopes {
            map.insert(path.as_str(), scope);
        }
        for f in fns {
            map.entry(f.file.as_str()).or_insert(&f.info.scope);
        }
        let mut r = JsResolver {
            files: map,
            packages: &files.packages,
            defs: HashMap::new(),
            by_idx: HashMap::new(),
            methods_by_name: HashMap::new(),
            depth: std::cell::Cell::new(0),
            memo: Default::default(),
            working: Default::default(),
            implementers: Default::default(),
        };
        for f in fns {
            r.defs.entry((f.file.as_str(), f.info.qual.as_str())).or_default().push(f.idx);
            r.by_idx.insert(f.idx, f);
            if f.info.class.is_some() {
                r.methods_by_name.entry(f.name.as_str()).or_default().push(f.idx);
            }
        }
        r
    }

    // ---- modules ---------------------------------------------------------------

    /// The first file a path names: the file itself, its `.ts` source when it
    /// names the built `.js`, the path with an extension, or its `index`.
    fn probe(&self, path: &str) -> Option<String> {
        let has = |p: &str| self.files.contains_key(p).then(|| p.to_string());
        if path.is_empty() {
            return EXTS.iter().find_map(|e| has(&format!("index.{e}")));
        }
        if let Some(f) = has(path) {
            return Some(f);
        }
        if let Some((stem, ext)) = path.rsplit_once('.') {
            let swaps: &[&str] = match ext {
                "js" => &["ts", "tsx"],
                "jsx" => &["tsx"],
                "mjs" => &["mts"],
                "cjs" => &["cts"],
                _ => &[],
            };
            for e in swaps {
                if let Some(f) = has(&format!("{stem}.{e}")) {
                    return Some(f);
                }
            }
        }
        for e in EXTS {
            if let Some(f) = has(&format!("{path}.{e}")) {
                return Some(f);
            }
        }
        for e in EXTS {
            let index = if path.is_empty() { format!("index.{e}") } else { format!("{path}/index.{e}") };
            if let Some(f) = has(&index) {
                return Some(f);
            }
        }
        None
    }

    /// The files a module specifier may name, from the file that writes it.
    fn find_module(&self, from: &str, spec: &str) -> Vec<String> {
        let joined = |base: &str, rel: &str| normalize(&if base.is_empty() { rel.to_string() } else { format!("{base}/{rel}") });
        if spec == "." || spec == ".." || spec.starts_with("./") || spec.starts_with("../") {
            return self.probe(&joined(dir_of(from), spec)).into_iter().collect();
        }
        // A bare specifier names a package of the repository, or nothing here.
        let pkg = self
            .packages
            .iter()
            .filter(|p| spec == p.name || spec.starts_with(&format!("{}/", p.name)))
            .max_by_key(|p| p.name.len());
        let Some(pkg) = pkg else { return Vec::new() };
        let rest = spec[pkg.name.len()..].trim_start_matches('/');
        let at = |tail: &str| joined(&pkg.dir, tail);
        if !rest.is_empty() {
            return self.probe(&at(rest)).or_else(|| self.probe(&at(&format!("src/{rest}")))).into_iter().collect();
        }
        for e in &pkg.entries {
            let full = at(e);
            if let Some(f) = self.probe(&full) {
                return vec![f];
            }
            // A built path (`build/src/index.js`) names a source one (`src/index.ts`).
            let segs: Vec<&str> = e.trim_start_matches("./").split('/').collect();
            for i in 1..segs.len() {
                if let Some(f) = self.probe(&at(&segs[i..].join("/"))) {
                    return vec![f];
                }
            }
        }
        ["src/index", "index", "lib/index"].iter().find_map(|t| self.probe(&at(t))).into_iter().collect()
    }

    // ---- names a module defines and exports --------------------------------------

    fn class(&self, file: &str, qual: &str) -> Option<&JsClass> {
        self.files.get(file)?.classes.iter().find(|c| c.qual == qual)
    }

    /// What `name` is at the top level of `file`: what the file declares, else
    /// what it imports.
    fn lookup_in_module(&self, file: &str, name: &str, depth: usize) -> Vec<Found> {
        if depth > 12 {
            return Vec::new();
        }
        let Some(scope) = self.files.get(file) else { return Vec::new() };
        let mut out: Vec<Found> = Vec::new();
        if let Some(v) = self.defs.get(&(file, name)) {
            out.push(Found::Funcs(v.clone()));
        }
        for c in scope.classes.iter().filter(|c| c.qual == name) {
            out.push(Found::Class(file.to_string(), c.qual.clone()));
        }
        if scope.interfaces.iter().any(|(n, _)| n == name) {
            out.push(Found::Iface(file.to_string(), name.to_string()));
        }
        if scope.vars.iter().any(|(n, _)| n == name) {
            out.push(Found::Var(file.to_string(), name.to_string()));
        }
        if !out.is_empty() {
            return unique(out);
        }
        for imp in scope.imports.iter().filter(|i| i.local == name) {
            out.extend(self.follow_import(file, imp, depth + 1));
        }
        unique(out)
    }

    fn follow_import(&self, file: &str, imp: &JsImport, depth: usize) -> Vec<Found> {
        let targets = self.find_module(file, &imp.module);
        let mut out = Vec::new();
        match &imp.kind {
            ImportKind::Namespace => {
                if !targets.is_empty() {
                    out.push(Found::Module(targets));
                }
            }
            ImportKind::Named(n) => {
                for t in &targets {
                    out.extend(self.export_lookup(t, n, depth + 1));
                }
            }
            ImportKind::Default => {
                for t in &targets {
                    let found = self.export_lookup(t, "default", depth + 1);
                    if found.is_empty() && self.files.get(t.as_str()).is_some_and(|s| s.commonjs) {
                        out.push(Found::Module(vec![t.clone()]));
                    }
                    out.extend(found);
                }
            }
        }
        out
    }

    /// What module `file` exports as `name`.
    fn export_lookup(&self, file: &str, name: &str, depth: usize) -> Vec<Found> {
        if depth > 12 {
            return Vec::new();
        }
        let Some(scope) = self.files.get(file) else { return Vec::new() };
        let mut out: Vec<Found> = Vec::new();
        for e in scope.exports.iter().filter(|e| e.name == name) {
            match &e.target {
                ExportTarget::Local(local) => match dotted(local) {
                    Some(parts) if parts.len() == 1 => out.extend(self.lookup_in_module(file, local, depth + 1)),
                    _ => {}
                },
                ExportTarget::From(spec, Some(orig)) => {
                    for t in self.find_module(file, spec) {
                        out.extend(self.export_lookup(&t, orig, depth + 1));
                    }
                }
                ExportTarget::From(spec, None) => {
                    let m = self.find_module(file, spec);
                    if !m.is_empty() {
                        out.push(Found::Module(m));
                    }
                }
            }
        }
        if out.is_empty() && name != "default" {
            for spec in &scope.star_exports {
                for t in self.find_module(file, spec) {
                    out.extend(self.export_lookup(&t, name, depth + 1));
                }
            }
        }
        unique(out)
    }

    /// The class a path names, read in `file`.
    fn class_of_path(&self, file: &str, path: &str, depth: usize) -> Option<(String, String)> {
        let parts = dotted(path)?;
        let mut cur: Vec<Found> = self.lookup_in_module(file, parts[0], 0);
        for seg in &parts[1..] {
            let mut next: Vec<Found> = Vec::new();
            for f in &cur {
                if let Found::Module(files) = f {
                    for mf in files {
                        next.extend(self.export_lookup(mf, seg, depth + 1));
                    }
                }
            }
            cur = next;
        }
        let mut classes: Vec<(String, String)> =
            cur.into_iter().filter_map(|f| if let Found::Class(f, q) = f { Some((f, q)) } else { None }).collect();
        classes.sort();
        classes.dedup();
        (classes.len() == 1).then(|| classes.remove(0))
    }

    /// The class `extends` names, read in the file of the class.
    fn base_of(&self, file: &str, c: &JsClass) -> Option<(String, String)> {
        c.extends.as_deref().and_then(|e| self.class_of_path(file, e, 0))
    }

    /// The methods named `name` that class `(file, qual)` has, itself first and
    /// then through its base; and whether a base is not in the repository.
    fn find_method(&self, file: &str, qual: &str, name: &str, depth: usize) -> (Vec<usize>, bool) {
        if depth > 8 {
            return (Vec::new(), true);
        }
        let Some(c) = self.class(file, qual) else { return (Vec::new(), true) };
        if c.methods.iter().any(|m| m == name) {
            if let Some(v) = self.defs.get(&(file, format!("{qual}.{name}").as_str())) {
                return (v.clone(), false);
            }
        }
        if c.extends.is_none() {
            return (Vec::new(), false);
        }
        match self.base_of(file, c) {
            Some((bf, bq)) => self.find_method(&bf, &bq, name, depth + 1),
            None => (Vec::new(), true),
        }
    }

    /// What `new Class()` runs: its constructor, found through its bases.
    fn construct(&self, file: &str, qual: &str) -> Target {
        let (found, _) = self.find_method(file, qual, "constructor", 0);
        if found.is_empty() {
            Target::External(qual.to_string())
        } else {
            target(found)
        }
    }

    /// The classes that implement interface `(file, name)`, directly, through an
    /// interface that extends it, or by extending a class that does.
    fn implementers_of(&self, iface: &(String, String)) -> Vec<(String, String)> {
        let index = self.implementers.get_or_init(|| {
            let mut direct: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
            // interface → the interfaces that extend it
            let mut extended_by: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
            for (file, scope) in &self.files {
                for (name, bases) in &scope.interfaces {
                    for b in bases {
                        if let Some(base) = self.iface_of_path(file, b) {
                            extended_by.entry(base).or_default().push((file.to_string(), name.clone()));
                        }
                    }
                }
            }
            for (file, scope) in &self.files {
                for c in &scope.classes {
                    for i in &c.implements {
                        if let Some(iface) = self.iface_of_path(file, i) {
                            direct.entry(iface).or_default().push((file.to_string(), c.qual.clone()));
                        }
                    }
                }
            }
            // class → the classes that extend it
            let mut subs: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
            for (file, scope) in &self.files {
                for c in &scope.classes {
                    if let Some(base) = self.base_of(file, c) {
                        subs.entry(base).or_default().push((file.to_string(), c.qual.clone()));
                    }
                }
            }
            // An interface is implemented by what implements the interfaces that extend it.
            let mut all: HashMap<(String, String), Vec<(String, String)>> = HashMap::new();
            let keys: Vec<(String, String)> =
                direct.keys().chain(extended_by.keys()).cloned().collect::<HashSet<_>>().into_iter().collect();
            for k in keys {
                let mut seen: HashSet<(String, String)> = HashSet::new();
                let mut stack = vec![k.clone()];
                let mut classes: Vec<(String, String)> = Vec::new();
                while let Some(i) = stack.pop() {
                    if !seen.insert(i.clone()) {
                        continue;
                    }
                    classes.extend(direct.get(&i).cloned().unwrap_or_default());
                    stack.extend(extended_by.get(&i).cloned().unwrap_or_default());
                }
                // And the classes that extend those.
                let mut i = 0;
                while i < classes.len() {
                    for sub in subs.get(&classes[i]).cloned().unwrap_or_default() {
                        if !classes.contains(&sub) {
                            classes.push(sub);
                        }
                    }
                    i += 1;
                }
                classes.sort();
                classes.dedup();
                all.insert(k, classes);
            }
            all
        });
        index.get(iface).cloned().unwrap_or_default()
    }

    /// The interface a path names, read in `file`.
    /// The type a name written in `file` is: a class, an interface, a type
    /// alias or an enum, as `(file, name)`, when exactly one answers to it.
    /// Imports, aliases, re-exports and `export *` are followed.
    pub fn type_named(&self, file: &str, path: &str) -> Option<(String, String)> {
        self.class_of_path(file, path, 0)
            .or_else(|| self.iface_of_path(file, path))
            .or_else(|| self.alias_of_path(file, path))
    }

    /// A type alias or enum a name written in `file` is.
    fn alias_of_path(&self, file: &str, path: &str) -> Option<(String, String)> {
        let parts = dotted(path)?;
        let scope = self.files.get(file)?;
        let mut found: Vec<(String, String)> = Vec::new();
        match parts.as_slice() {
            [name] => {
                if scope.aliases.iter().any(|a| a == name) {
                    return Some((file.to_string(), name.to_string()));
                }
                for imp in scope.imports.iter().filter(|i| i.local == *name) {
                    let exported = match &imp.kind {
                        ImportKind::Named(n) => n.as_str(),
                        ImportKind::Default => "default",
                        ImportKind::Namespace => continue,
                    };
                    for t in self.find_module(file, &imp.module) {
                        found.extend(self.alias_export(&t, exported, 0));
                    }
                }
            }
            [ns, name] => {
                for imp in scope.imports.iter().filter(|i| i.local == *ns && i.kind == ImportKind::Namespace) {
                    for t in self.find_module(file, &imp.module) {
                        found.extend(self.alias_export(&t, name, 0));
                    }
                }
            }
            _ => {}
        }
        found.sort();
        found.dedup();
        (found.len() == 1).then(|| found.remove(0))
    }

    /// The type alias or enum module `file` exports as `name`.
    fn alias_export(&self, file: &str, name: &str, depth: usize) -> Vec<(String, String)> {
        if depth > 12 {
            return Vec::new();
        }
        let Some(scope) = self.files.get(file) else { return Vec::new() };
        let mut out = Vec::new();
        for e in scope.exports.iter().filter(|e| e.name == name) {
            match &e.target {
                ExportTarget::Local(local) if scope.aliases.iter().any(|a| a == local) => out.push((file.to_string(), local.clone())),
                ExportTarget::Local(local) => {
                    // `export { Mode }` of an imported alias
                    for imp in scope.imports.iter().filter(|i| i.local == *local) {
                        if let ImportKind::Named(n) = &imp.kind {
                            for t in self.find_module(file, &imp.module) {
                                out.extend(self.alias_export(&t, n, depth + 1));
                            }
                        }
                    }
                }
                ExportTarget::From(spec, Some(orig)) => {
                    for t in self.find_module(file, spec) {
                        out.extend(self.alias_export(&t, orig, depth + 1));
                    }
                }
                ExportTarget::From(_, None) => {}
            }
        }
        if out.is_empty() && scope.exports.iter().all(|e| e.name != name) {
            for spec in &scope.star_exports {
                for t in self.find_module(file, spec) {
                    out.extend(self.alias_export(&t, name, depth + 1));
                }
            }
        }
        out
    }

    fn iface_of_path(&self, file: &str, text: &str) -> Option<(String, String)> {
        let base = match text.find('<') {
            Some(i) => text[..i].trim(),
            None => text.trim(),
        };
        let parts = dotted(base)?;
        let mut cur: Vec<Found> = self.lookup_in_module(file, parts[0], 0);
        for seg in &parts[1..] {
            let mut next = Vec::new();
            for f in &cur {
                if let Found::Module(files) = f {
                    for mf in files {
                        next.extend(self.export_lookup(mf, seg, 1));
                    }
                }
            }
            cur = next;
        }
        let mut found: Vec<(String, String)> =
            cur.into_iter().filter_map(|f| if let Found::Iface(f, n) = f { Some((f, n)) } else { None }).collect();
        found.sort();
        found.dedup();
        (found.len() == 1).then(|| found.remove(0))
    }

    // ---- what a value is ---------------------------------------------------------

    fn dummy_info(&self, file: &str, class: Option<&str>) -> JsFnInfo {
        JsFnInfo {
            qual: String::new(),
            class: class.map(str::to_string),
            is_static: false,
            outer: Vec::new(),
            scope: self.files.get(file).map(|s| (*s).clone()).unwrap_or_default(),
            params: Vec::new(),
            ret: None,
            locals: Vec::new(),
            is_arrow: false,
            plain: Vec::new(),
            type_params: class.and_then(|c| self.class(file, c)).map(|c| c.type_params.clone()).unwrap_or_default(),
            is_async: false,
        }
    }

    /// A function-shaped view of "module level of `file`" (or of a class body).
    fn probe_fn(&self, file: &str, class: Option<&str>) -> JsFn {
        JsFn { idx: usize::MAX, file: file.to_string(), name: String::new(), info: self.dummy_info(file, class) }
    }

    fn typed_of_found(&self, found: Vec<Found>) -> Typed {
        let mut it = found.into_iter();
        match (it.next(), it.next()) {
            (Some(Found::Class(f, q)), None) => Typed::ClassObj(f, q),
            (Some(Found::Module(m)), None) => Typed::Module(m),
            (Some(Found::Var(file, name)), None) => {
                let Some(scope) = self.files.get(file.as_str()) else { return Typed::Unknown };
                let probe = self.probe_fn(&file, None);
                let all: Vec<Typed> = scope.vars.iter().filter(|(n, _)| *n == name).map(|(_, t)| self.typed_of_binding(&probe, t)).collect();
                match all.first() {
                    Some(first) if all.iter().all(|t| t == first) => first.clone(),
                    _ => Typed::Unknown,
                }
            }
            _ => Typed::Unknown,
        }
    }

    /// What an import of a module outside the repository is called.
    fn external_of(&self, imp: &JsImport) -> String {
        match &imp.kind {
            ImportKind::Named(n) => format!("{}.{n}", imp.module),
            _ => imp.module.clone(),
        }
    }

    /// The type a type annotation names, read in the function's file.
    fn typed_of_annotation(&self, f: &JsFn, text: &str) -> Typed {
        let mut t = text.trim().trim_start_matches(':').trim().to_string();
        // `Foo | undefined | null` is `Foo`; two real members are no one type.
        let members: Vec<String> = {
            let cuts = top_level(&t, '|');
            let mut parts = Vec::new();
            let mut last = 0;
            for c in cuts.iter().copied().chain(std::iter::once(t.len())) {
                parts.push(t[last..c].trim().trim_start_matches('|').trim().to_string());
                last = c + 1;
            }
            parts.into_iter().filter(|p| !p.is_empty() && p != "null" && p != "undefined" && p != "void").collect()
        };
        match members.as_slice() {
            [one] => t = one.clone(),
            _ => return Typed::Unknown,
        }
        if !top_level(&t, '&').is_empty() || t.contains("=>") {
            return Typed::Unknown;
        }
        while t.starts_with('(') && closing(&t, 0) == Some(t.len() - 1) {
            t = t[1..t.len() - 1].trim().to_string();
        }
        if let Some(rest) = t.strip_prefix("readonly ") {
            t = rest.trim().to_string();
        }
        if t.ends_with("[]") {
            return Typed::External("Array".to_string());
        }
        if t.starts_with('{') || t.starts_with('[') || t.starts_with("typeof ") || t.starts_with("keyof ") || t.starts_with("import(") {
            return Typed::Unknown;
        }
        if t.starts_with(|c: char| c == '"' || c == '\'' || c == '`' || c.is_ascii_digit()) {
            return Typed::Unknown;
        }
        let (base, inner) = match (t.find('<'), t.ends_with('>')) {
            (Some(i), true) => (t[..i].trim().to_string(), Some(t[i + 1..t.len() - 1].trim().to_string())),
            _ => (t.clone(), None),
        };
        if let Some(inner) = &inner {
            if base == "Promise" || base == "PromiseLike" {
                return Typed::Promise(Box::new(self.typed_of_annotation(f, inner)));
            }
            if TRANSPARENT.contains(&base.as_str()) && top_level(inner, ',').is_empty() {
                return self.typed_of_annotation(f, inner);
            }
        }
        let Some(parts) = dotted(&base) else { return Typed::Unknown };
        if OPAQUE.contains(&parts[0]) {
            return if parts[0] == "this" && parts.len() == 1 {
                match &f.info.class {
                    Some(c) => Typed::Instance(f.file.clone(), c.clone()),
                    None => Typed::Unknown,
                }
            } else {
                Typed::Unknown
            };
        }
        if parts.len() == 1 && PRIMITIVES.contains(&parts[0]) {
            return Typed::External(parts[0].to_string());
        }
        if f.info.type_params.iter().any(|p| p == parts[0]) {
            return Typed::Unknown;
        }
        if let Some((cf, cq)) = self.class_of_path(&f.file, &base, 0) {
            return Typed::Instance(cf, cq);
        }
        if let Some((i_file, i_name)) = self.iface_of_path(&f.file, &base) {
            return Typed::Iface(i_file, i_name);
        }
        // A name the file declares or imports that is none of the above (a type
        // alias, an enum, a type from outside the repository).
        let scope = &f.info.scope;
        if let Some(imp) = scope.imports.iter().find(|i| i.local == parts[0]) {
            if self.find_module(&f.file, &imp.module).is_empty() {
                return Typed::External(format!("{}{}", self.external_of(imp), parts[1..].iter().map(|p| format!(".{p}")).collect::<String>()));
            }
            return Typed::Unknown;
        }
        if scope.aliases.iter().any(|a| a == parts[0]) || scope.classes.iter().any(|c| c.name == parts[0]) || scope.interfaces.iter().any(|(n, _)| n == parts[0]) {
            return Typed::Unknown;
        }
        // A global (`Map`, `Error`, `Date`).
        Typed::External(base)
    }

    fn typed_of_binding(&self, f: &JsFn, ty: &JsTy) -> Typed {
        match ty {
            JsTy::Unknown => Typed::Unknown,
            JsTy::Ann(a) => self.typed_of_annotation(f, a),
            JsTy::New(path) => self.typed_of_new(f, path),
            JsTy::Call(path) => self.typed_of_call(f, path, true),
            JsTy::Path(path) => self.type_of(f, path, 1, true),
            JsTy::Object(entries) => Typed::Object(f.file.clone(), entries.clone()),
            JsTy::This => match &f.info.class {
                Some(c) if f.info.is_static => Typed::ClassObj(f.file.clone(), c.clone()),
                Some(c) => Typed::Instance(f.file.clone(), c.clone()),
                None => Typed::Unknown,
            },
            JsTy::Await(inner) => match self.typed_of_binding(f, inner) {
                Typed::Promise(t) => *t,
                _ => Typed::Unknown,
            },
            JsTy::Required(module, member) => {
                let files = self.find_module(&f.file, module);
                if files.is_empty() {
                    return Typed::External(match member {
                        Some(m) => format!("{module}.{m}"),
                        None => module.clone(),
                    });
                }
                match member {
                    None => Typed::Module(files),
                    Some(m) => self.typed_of_found(files.iter().flat_map(|t| self.export_lookup(t, m, 1)).collect()),
                }
            }
        }
    }

    /// The type of `new path()`.
    fn typed_of_new(&self, f: &JsFn, path: &str) -> Typed {
        if let Some((cf, cq)) = self.class_of_path(&f.file, path, 0) {
            return Typed::Instance(cf, cq);
        }
        match dotted(path) {
            // An imported class from outside the repository, or a global.
            Some(parts) if !self.binds_value(f, parts[0]) => match f.info.scope.imports.iter().find(|i| i.local == parts[0]) {
                Some(imp) if self.find_module(&f.file, &imp.module).is_empty() => Typed::External(format!("{}{}", self.external_of(imp), parts[1..].iter().map(|p| format!(".{p}")).collect::<String>())),
                Some(_) => Typed::Unknown,
                None if self.lookup_in_module(&f.file, parts[0], 0).is_empty() => Typed::External(path.to_string()),
                None => Typed::Unknown,
            },
            _ => Typed::Unknown,
        }
    }

    /// The type of the value a call to `path` returns. `this_ok` is whether `this`
    /// is the class of the function where the call stands.
    fn typed_of_call(&self, f: &JsFn, path: &str, this_ok: bool) -> Typed {
        let Some(parts) = dotted(path) else { return Typed::Unknown };
        if parts.len() == 1 {
            let found = self.resolve_path(f, &parts);
            if self.binds_value(f, parts[0]) && !found.iter().any(|x| matches!(x, Found::Funcs(_))) {
                return Typed::Unknown;
            }
            return match found.as_slice() {
                [Found::Funcs(idx)] if idx.len() == 1 => self.typed_of_return(idx[0]),
                [Found::Class(cf, cq)] => Typed::Instance(cf.clone(), cq.clone()),
                _ => Typed::Unknown,
            };
        }
        let recv = self.type_of(f, &parts[..parts.len() - 1].join("."), 1, this_ok);
        let last = parts[parts.len() - 1];
        match recv {
            Typed::Instance(cf, cq) | Typed::ClassObj(cf, cq) => {
                let (found, _) = self.find_method(&cf, &cq, last, 0);
                match found.as_slice() {
                    [only] => self.typed_of_return_in(*only, &cf, &cq),
                    _ => Typed::Unknown,
                }
            }
            Typed::Module(files) => {
                let found: Vec<Found> = files.iter().flat_map(|t| self.export_lookup(t, last, 1)).collect();
                match unique(found).as_slice() {
                    [Found::Funcs(idx)] if idx.len() == 1 => self.typed_of_return(idx[0]),
                    [Found::Class(cf, cq)] => Typed::Instance(cf.clone(), cq.clone()),
                    _ => Typed::Unknown,
                }
            }
            _ => Typed::Unknown,
        }
    }

    fn typed_of_return(&self, idx: usize) -> Typed {
        match self.by_idx.get(&idx) {
            Some(g) => self.typed_of_return_in(idx, &g.file, g.info.class.as_deref().unwrap_or("")),
            None => Typed::Unknown,
        }
    }

    /// The type of what the function at `idx` returns; `this` is the class `(cf, cq)`.
    fn typed_of_return_in(&self, idx: usize, cf: &str, cq: &str) -> Typed {
        let Some(g) = self.by_idx.get(&idx) else { return Typed::Unknown };
        match &g.info.ret {
            Some(ret) => {
                if ret.trim() == "this" && !cq.is_empty() {
                    return Typed::Instance(cf.to_string(), cq.to_string());
                }
                self.typed_of_annotation(g, ret)
            }
            None if g.info.is_async => Typed::Promise(Box::new(Typed::Unknown)),
            None => Typed::Unknown,
        }
    }

    /// Whether the function (or one around it) binds `name` as a value.
    fn binds_value(&self, f: &JsFn, name: &str) -> bool {
        // `f` may be a probe: it binds nothing.
        if f.idx == usize::MAX {
            return false;
        }
        let mut chain: Vec<&JsFn> = vec![f];
        for o in f.info.outer.iter().rev() {
            if let Some(idx) = self.defs.get(&(f.file.as_str(), o.as_str())) {
                chain.extend(idx.iter().filter_map(|i| self.by_idx.get(i).copied()));
            }
        }
        chain.iter().any(|g| g.info.locals.iter().any(|(n, _)| n == name))
    }

    /// A name's path through the function's scopes: functions it declares,
    /// modules it requires, then the module's names.
    fn resolve_path(&self, f: &JsFn, parts: &[&str]) -> Vec<Found> {
        let name = parts[0];
        let mut cur: Vec<Found> = Vec::new();
        let chain: Vec<&str> = std::iter::once(f.info.qual.as_str()).chain(f.info.outer.iter().rev().map(String::as_str)).collect();
        for owner in &chain {
            if let Some(idx) = self.defs.get(&(f.file.as_str(), format!("{owner}.{name}").as_str())) {
                cur.push(Found::Funcs(idx.clone()));
                break;
            }
        }
        if cur.is_empty() {
            if let Some(imp) = self.required_here(f, name) {
                cur.extend(self.follow_import(&f.file, &imp, 0));
            } else if !self.binds_value(f, name) {
                cur = self.lookup_in_module(&f.file, name, 0);
            }
        }
        cur = unique(cur);
        for seg in &parts[1..] {
            let mut next: Vec<Found> = Vec::new();
            for found in &cur {
                if let Found::Module(files) = found {
                    for mf in files {
                        next.extend(self.export_lookup(mf, seg, 1));
                    }
                }
            }
            cur = unique(next);
        }
        cur
    }

    /// `name` as an import the function (or one around it) writes with `require` or `import()`.
    fn required_here(&self, f: &JsFn, name: &str) -> Option<JsImport> {
        if f.idx == usize::MAX {
            return None;
        }
        let mut chain: Vec<&JsFn> = vec![f];
        for o in f.info.outer.iter().rev() {
            if let Some(idx) = self.defs.get(&(f.file.as_str(), o.as_str())) {
                chain.extend(idx.iter().filter_map(|i| self.by_idx.get(i).copied()));
            }
        }
        let g = chain.iter().find(|g| g.info.locals.iter().any(|(n, _)| n == name))?;
        let all: Vec<&JsTy> = g.info.locals.iter().filter(|(n, _)| n == name).map(|(_, t)| t).collect();
        match all.as_slice() {
            [JsTy::Required(m, member)] => Some(JsImport {
                local: name.to_string(),
                module: m.clone(),
                kind: member.clone().map_or(ImportKind::Namespace, ImportKind::Named),
            }),
            _ => None,
        }
    }

    /// The type of the value a property of an instance of a class holds: every
    /// annotation the source gives it must agree; failing any, every binding.
    fn attr_typed(&self, file: &str, qual: &str, attr: &str, depth: usize) -> Typed {
        if depth > 6 {
            return Typed::Unknown;
        }
        let Some(c) = self.class(file, qual) else { return Typed::Unknown };
        let tys: Vec<&JsTy> = c.props.iter().filter(|(a, _)| a == attr).map(|(_, t)| t).collect();
        if !tys.is_empty() {
            let probe = self.probe_fn(file, Some(qual));
            let declared: Vec<&&JsTy> = tys.iter().filter(|t| matches!(t, JsTy::Ann(_))).collect();
            let used: Vec<&JsTy> = if declared.is_empty() { tys.clone() } else { declared.into_iter().copied().collect() };
            let all: Vec<Typed> = used.iter().map(|t| self.typed_of_binding(&probe, t)).collect();
            return match all.first() {
                Some(first) if all.iter().all(|t| t == first) => first.clone(),
                _ => Typed::Unknown,
            };
        }
        if let Some((bf, bq)) = self.base_of(file, c) {
            return self.attr_typed(&bf, &bq, attr, depth + 1);
        }
        Typed::Unknown
    }

    /// A property of a class that is only ever assigned one name (`public f = f;`,
    /// `this.f = f`) is that name's function, found through the class and its bases.
    fn alias_target(&self, file: &str, qual: &str, attr: &str, depth: usize) -> Option<Target> {
        if depth > 6 {
            return None;
        }
        let c = self.class(file, qual)?;
        let tys: Vec<&JsTy> = c.props.iter().filter(|(a, _)| a == attr).map(|(_, t)| t).collect();
        if let [JsTy::Path(p)] = tys.as_slice() {
            let probe = self.probe_fn(file, Some(qual));
            let parts = dotted(p)?;
            return self.found_target(self.resolve_path(&probe, &parts));
        }
        if tys.is_empty() {
            let (bf, bq) = self.base_of(file, c)?;
            return self.alias_target(&bf, &bq, attr, depth + 1);
        }
        None
    }

    /// The type of a receiver the call writes.
    fn type_of(&self, f: &JsFn, expr: &str, depth: usize, this_ok: bool) -> Typed {
        if depth > 6 || self.depth.get() > 24 {
            return Typed::Unknown;
        }
        let key = (f.idx, format!("{}|{}|{}", f.file, this_ok, expr.trim()));
        let remember = f.idx != usize::MAX;
        if remember {
            if let Some(t) = self.memo.borrow().get(&key) {
                return t.clone();
            }
            if !self.working.borrow_mut().insert(key.clone()) {
                return Typed::Unknown; // refers to itself
            }
        }
        self.depth.set(self.depth.get() + 1);
        let t = self.type_of_inner(f, expr, depth, this_ok);
        self.depth.set(self.depth.get() - 1);
        if remember {
            self.working.borrow_mut().remove(&key);
            self.memo.borrow_mut().insert(key, t.clone());
        }
        t
    }

    fn type_of_inner(&self, f: &JsFn, expr: &str, depth: usize, this_ok: bool) -> Typed {
        // Syntax that does not change which value it is: optional chaining, a
        // chain broken over lines (`a\n  .b()` is read as `a .b()`).
        let mut e = expr.trim().replace("?.", ".");
        while e.contains(" .") || e.contains(". ") {
            e = e.replace(" .", ".").replace(". ", ".");
        }
        if e.contains('!') {
            let mut out = String::new();
            let mut it = e.chars().peekable();
            while let Some(c) = it.next() {
                if c == '!' && it.peek() != Some(&'=') {
                    continue;
                }
                out.push(c);
            }
            e = out;
        }
        let e = e.trim();
        // `x as T`, `x satisfies T`
        if let Some(&at) = top_level(e, ' ').iter().rev().find(|&&i| e[i..].starts_with(" as ")) {
            return self.typed_of_annotation(f, e[at + 4..].trim());
        }
        if let Some(&at) = top_level(e, ' ').iter().rev().find(|&&i| e[i..].starts_with(" satisfies ")) {
            return self.type_of(f, &e[..at], depth + 1, this_ok);
        }
        if e.starts_with('(') && closing(e, 0) == Some(e.len() - 1) {
            return self.type_of(f, &e[1..e.len() - 1], depth + 1, this_ok);
        }
        if let Some(rest) = e.strip_prefix("await ") {
            return match self.type_of(f, rest, depth + 1, this_ok) {
                Typed::Promise(t) => *t,
                _ => Typed::Unknown,
            };
        }
        match e.chars().next() {
            Some('"' | '\'' | '`') => return Typed::External("string".to_string()),
            Some(c) if c.is_ascii_digit() => return Typed::External("number".to_string()),
            Some('[') => return Typed::External("Array".to_string()),
            Some('/') => return Typed::External("RegExp".to_string()),
            _ => {}
        }
        // `new Foo(...)`, then the rest of the chain.
        let (mut cur, rest) = if let Some(after) = e.strip_prefix("new ") {
            let Some(open) = after.find(['(', '<']) else { return Typed::Unknown };
            let path = after[..open].trim();
            let mut at = open;
            if after.as_bytes()[at] == b'<' {
                let Some(c) = closing(after, at) else { return Typed::Unknown };
                at = c + 1;
            }
            if after.as_bytes().get(at) != Some(&b'(') {
                return Typed::Unknown;
            }
            let Some(close) = closing(after, at) else { return Typed::Unknown };
            (self.typed_of_new(f, path), after[close + 1..].trim_start_matches('.').to_string())
        } else {
            let Some((head, rest)) = self.head_segment(e) else { return Typed::Unknown };
            (self.typed_of_head(f, &head, this_ok, depth), rest)
        };
        // The remaining segments: `.name` or `.name(...)`.
        let mut rest = rest.as_str();
        while !rest.is_empty() {
            let Some((seg, tail)) = self.next_segment(rest) else { return Typed::Unknown };
            cur = self.step(cur, &seg.0, seg.1);
            rest = tail;
        }
        cur
    }

    /// The first segment of a chain: its name, whether it is called, and the rest.
    fn head_segment(&self, e: &str) -> Option<((String, bool), String)> {
        let (seg, tail) = self.next_segment(e)?;
        Some((seg, tail.to_string()))
    }

    /// `name`, `name(...)` or `name<...>(...)` at the start of `s`, and what follows the next dot.
    fn next_segment<'s>(&self, s: &'s str) -> Option<((String, bool), &'s str)> {
        let end = s.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$')).unwrap_or(s.len());
        if end == 0 {
            return None;
        }
        let name = s[..end].to_string();
        let mut at = end;
        let mut called = false;
        if s[at..].starts_with('<') {
            at = closing(s, at)? + 1;
        }
        if s[at..].starts_with('(') {
            at = closing(s, at)? + 1;
            called = true;
        }
        let tail = &s[at..];
        if tail.is_empty() {
            return Some(((name, called), ""));
        }
        let tail = tail.strip_prefix('.')?;
        Some(((name, called), tail))
    }

    fn typed_of_head(&self, f: &JsFn, (name, called): &(String, bool), this_ok: bool, depth: usize) -> Typed {
        if *called {
            return match name.as_str() {
                "super" => Typed::Unknown,
                _ => self.typed_of_call(f, name, this_ok),
            };
        }
        match name.as_str() {
            "this" => {
                return match (&f.info.class, this_ok) {
                    (Some(c), true) if f.info.is_static => Typed::ClassObj(f.file.clone(), c.clone()),
                    (Some(c), true) => Typed::Instance(f.file.clone(), c.clone()),
                    _ => Typed::Unknown,
                };
            }
            "super" => {
                return match (&f.info.class, this_ok) {
                    (Some(c), true) => Typed::Super(f.file.clone(), c.clone()),
                    _ => Typed::Unknown,
                };
            }
            _ => {}
        }
        let _ = depth;
        // A name the function or one around it binds: typed only when every binding agrees.
        if let Some(imp) = self.required_here(f, name) {
            return self.typed_of_found(self.follow_import(&f.file, &imp, 0));
        }
        if self.binds_value(f, name) {
            let chain = self.binding_fns_dyn(f);
            let Some(g) = chain.iter().find(|g| g.info.locals.iter().any(|(n, _)| n == name)) else { return Typed::Unknown };
            let tys: Vec<Typed> = g.info.locals.iter().filter(|(n, _)| n == name).map(|(_, t)| self.typed_of_binding(g, t)).collect();
            // A declared type wins over what is assigned.
            let declared: Vec<Typed> = g
                .info
                .locals
                .iter()
                .filter(|(n, t)| n == name && matches!(t, JsTy::Ann(_)))
                .map(|(_, t)| self.typed_of_binding(g, t))
                .collect();
            let used = if declared.is_empty() { tys } else { declared };
            return match used.first() {
                Some(t) if used.iter().all(|x| x == t) => t.clone(),
                _ => Typed::Unknown,
            };
        }
        let found = self.lookup_in_module(&f.file, name, 0);
        if found.is_empty() {
            // An import from outside the repository, or a global.
            return match f.info.scope.imports.iter().find(|i| i.local == *name) {
                Some(imp) => Typed::External(self.external_of(imp)),
                None => Typed::External(name.clone()),
            };
        }
        self.typed_of_found(found)
    }

    fn binding_fns_dyn(&self, f: &JsFn) -> Vec<&JsFn> {
        let mut chain: Vec<&JsFn> = Vec::new();
        if f.idx != usize::MAX {
            if let Some(me) = self.by_idx.get(&f.idx) {
                chain.push(me);
            }
            for o in f.info.outer.iter().rev() {
                if let Some(idx) = self.defs.get(&(f.file.as_str(), o.as_str())) {
                    chain.extend(idx.iter().filter_map(|i| self.by_idx.get(i).copied()));
                }
            }
        }
        chain
    }

    /// The value one step of a chain gives: a property read or a method call.
    fn step(&self, cur: Typed, name: &str, called: bool) -> Typed {
        match cur {
            Typed::Instance(cf, cq) if !called => self.attr_typed(&cf, &cq, name, 0),
            Typed::Instance(cf, cq) | Typed::ClassObj(cf, cq) | Typed::Super(cf, cq) if called => {
                let (found, _) = self.find_method(&cf, &cq, name, 0);
                match found.as_slice() {
                    [only] => self.typed_of_return_in(*only, &cf, &cq),
                    _ => Typed::Unknown,
                }
            }
            Typed::Object(file, entries) => {
                let Some((_, path)) = entries.iter().find(|(k, _)| k == name) else { return Typed::Unknown };
                let probe = self.probe_fn(&file, None);
                if called { self.typed_of_call(&probe, path, true) } else { self.type_of(&probe, path, 1, true) }
            }
            Typed::Module(files) => {
                let found: Vec<Found> = files.iter().flat_map(|t| self.export_lookup(t, name, 1)).collect();
                let found = unique(found);
                if called {
                    match found.as_slice() {
                        [Found::Funcs(idx)] if idx.len() == 1 => self.typed_of_return(idx[0]),
                        [Found::Class(cf, cq)] => Typed::Instance(cf.clone(), cq.clone()),
                        _ => Typed::Unknown,
                    }
                } else {
                    self.typed_of_found(found)
                }
            }
            _ => Typed::Unknown,
        }
    }

    // ---- calls -----------------------------------------------------------------

    fn found_target(&self, found: Vec<Found>) -> Option<Target> {
        let mut funcs: Vec<usize> = Vec::new();
        let mut ctors: Vec<Target> = Vec::new();
        for f in found {
            match f {
                Found::Funcs(v) => funcs.extend(v),
                Found::Class(cf, cq) => ctors.push(self.construct(&cf, &cq)),
                // A module called is its default export (`module.exports = fn`).
                Found::Module(files) => {
                    for d in files.iter().flat_map(|t| self.export_lookup(t, "default", 1)) {
                        match d {
                            Found::Funcs(v) => funcs.extend(v),
                            Found::Class(cf, cq) => ctors.push(self.construct(&cf, &cq)),
                            _ => {}
                        }
                    }
                }
                Found::Iface(..) | Found::Var(..) => {}
            }
        }
        match (funcs.is_empty(), ctors.len()) {
            (false, 0) => Some(target(funcs)),
            (true, 1) => ctors.pop(),
            (true, 0) => None,
            _ => {
                let mut all = funcs;
                for t in ctors {
                    match t {
                        Target::Repo(i) => all.push(i),
                        Target::Ambiguous(v) => all.extend(v),
                        _ => {}
                    }
                }
                (!all.is_empty()).then(|| target_ambiguous(all))
            }
        }
    }

    pub fn resolve(&self, f: &JsFn, call: &CallSite) -> Target {
        let this_ok = !f.info.plain.iter().any(|(s, e)| *s <= call.start_byte && call.start_byte < *e);
        match call.kind {
            CallKind::Indirect => {
                // `super(...)` runs the constructor of the base class.
                if call.callee == "super" && this_ok {
                    if let Some(cq) = &f.info.class {
                        if let Some(c) = self.class(&f.file, cq) {
                            return match self.base_of(&f.file, c) {
                                Some((bf, bq)) => self.construct(&bf, &bq),
                                None => Target::External(c.extends.clone().unwrap_or_else(|| "super".to_string())),
                            };
                        }
                    }
                }
                Target::Indirect
            }
            CallKind::Direct => self.resolve_direct(f, &call.callee, this_ok),
            CallKind::Method | CallKind::Operator | CallKind::Macro => {
                let recv = call.receiver.as_deref().unwrap_or("");
                self.resolve_method(f, recv, &call.callee, this_ok)
            }
        }
    }

    fn resolve_direct(&self, f: &JsFn, name: &str, this_ok: bool) -> Target {
        let Some(parts) = dotted(name) else { return Target::Indirect };
        if parts.len() > 1 {
            // `new ns.Foo()`, `new this.Cls()`
            return self.resolve_method(f, &parts[..parts.len() - 1].join("."), parts[parts.len() - 1], this_ok);
        }
        let n = parts[0];
        let found = self.resolve_path(f, &parts);
        let required = self.required_here(f, n);
        // A name the function binds as a value hides the module's names (a nested
        // function declaration was found above).
        if !found.iter().any(|x| matches!(x, Found::Funcs(_)) && self.is_nested_def(f, n)) && required.is_none() && self.binds_value(f, n) {
            return Target::Indirect;
        }
        if !found.is_empty() && found.iter().all(|x| matches!(x, Found::Var(..))) {
            return Target::Indirect;
        }
        if let Some(t) = self.found_target(found) {
            return t;
        }
        if let Some(imp) = required {
            return Target::External(self.external_of(&imp));
        }
        match f.info.scope.imports.iter().find(|i| i.local == n) {
            Some(imp) => Target::External(self.external_of(imp)),
            None => Target::External(n.to_string()),
        }
    }

    /// Whether `name` is a function the function itself declares, or one around it.
    fn is_nested_def(&self, f: &JsFn, name: &str) -> bool {
        std::iter::once(f.info.qual.as_str())
            .chain(f.info.outer.iter().map(String::as_str))
            .any(|o| self.defs.contains_key(&(f.file.as_str(), format!("{o}.{name}").as_str())))
    }

    fn resolve_method(&self, f: &JsFn, recv: &str, name: &str, this_ok: bool) -> Target {
        let ty = self.type_of(f, recv, 0, this_ok);
        match ty {
            Typed::Instance(cf, cq) | Typed::ClassObj(cf, cq) => {
                let (found, _) = self.find_method(&cf, &cq, name, 0);
                if !found.is_empty() {
                    return target(found);
                }
                if let Some(t) = self.alias_target(&cf, &cq, name, 0) {
                    return t;
                }
                if self.attr_typed(&cf, &cq, name, 0) != Typed::Unknown
                    || self.class(&cf, &cq).is_some_and(|c| c.props.iter().any(|(a, _)| a == name))
                {
                    return Target::Indirect;
                }
                Target::External(format!("{cq}.{name}"))
            }
            Typed::Super(cf, cq) => {
                let Some(c) = self.class(&cf, &cq) else { return Target::External(name.to_string()) };
                if let Some((bf, bq)) = self.base_of(&cf, c) {
                    let (found, _) = self.find_method(&bf, &bq, name, 0);
                    if !found.is_empty() {
                        return target(found);
                    }
                }
                Target::External(format!("{cq}.super.{name}"))
            }
            Typed::Iface(i_file, i_name) => {
                let mut cands: Vec<usize> = Vec::new();
                for (cf, cq) in self.implementers_of(&(i_file, i_name.clone())) {
                    cands.extend(self.find_method(&cf, &cq, name, 0).0);
                }
                if cands.is_empty() {
                    Target::External(format!("{i_name}.{name}"))
                } else {
                    target_ambiguous(cands)
                }
            }
            Typed::Module(files) => {
                let found: Vec<Found> = files.iter().flat_map(|t| self.export_lookup(t, name, 1)).collect();
                self.found_target(unique(found)).unwrap_or_else(|| Target::External(format!("{recv}.{name}")))
            }
            Typed::Object(file, entries) => {
                let probe = self.probe_fn(&file, None);
                let named = entries.iter().find(|(k, _)| k == name).and_then(|(_, p)| dotted(p).map(|parts| self.resolve_path(&probe, &parts)));
                named.and_then(|found| self.found_target(found)).unwrap_or_else(|| Target::External(format!("{recv}.{name}")))
            }
            Typed::External(p) => Target::External(format!("{p}.{name}")),
            Typed::Promise(_) => Target::External(format!("Promise.{name}")),
            Typed::Unknown => match self.methods_by_name.get(name) {
                Some(v) => target_ambiguous(v.clone()),
                None => Target::External(format!("*.{name}")),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::complexity::go_calls::GoModules;
    use crate::complexity::model::{model_add_scanned_all, Model, Target};
    use crate::complexity::py_calls::PyFiles;
    use crate::complexity::scan::scan_file_full;
    use crate::complexity::Grammar;
    use crate::ontology::Iri;
    use std::collections::BTreeSet as Set;

    /// A model of JavaScript and TypeScript files; a function's IRI says its
    /// file and qualified name, so a target reads back as text.
    fn build_with(files: &[(&str, &str)], packages: Vec<JsPackage>) -> Model {
        let mut attached = Vec::new();
        let mut scopes = Vec::new();
        for (path, src) in files {
            let g = Grammar::for_path(path).expect("a JS or TS path");
            let out = scan_file_full(path, src.as_bytes(), g);
            scopes.extend(out.js_scope.map(|s| (path.to_string(), s)));
            let mut seen: Vec<String> = Vec::new();
            for f in out.facts {
                let q = f.js.as_ref().map(|p| p.qual.clone()).unwrap_or_else(|| f.name.clone());
                let iri = if seen.contains(&q) { format!("urn:t:{path}#{q}~L{}", f.name_line) } else { format!("urn:t:{path}#{q}") };
                seen.push(q);
                attached.push((Iri::new(iri), f));
            }
        }
        let mut m = Model::default();
        model_add_scanned_all(&mut m, attached, &Set::new(), &GoModules::default(), &PyFiles::default(), &JsFiles { scopes, packages }, &super::super::rs_calls::RsFiles::default());
        m
    }

    fn build(files: &[(&str, &str)]) -> Model {
        build_with(files, Vec::new())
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

    /// What each call in `caller` (`file#qual`) resolves to, in source order.
    fn calls(m: &Model, caller: &str) -> Vec<String> {
        let i = m.index_of(&format!("urn:t:{caller}")).unwrap_or_else(|| panic!("no function {caller}"));
        m.fns[i].defs[0].targets.iter().map(|t| show(m, t)).collect()
    }

    #[test]
    fn a_bare_call_is_the_function_of_the_module_and_a_global_is_external() {
        let m = build(&[("a.js", "function run(xs) {\n  helper();\n  return parseInt(xs);\n}\nfunction helper() {}\n")]);
        assert_eq!(calls(&m, "a.js#run"), vec!["a.js#helper", "external parseInt"]);
    }

    #[test]
    fn a_nested_function_is_called_by_its_name_inside_its_function_only() {
        let m = build(&[
            ("a.js", "function outer() {\n  function inner() { return 1; }\n  return inner();\n}\nfunction other() { inner(); }\n"),
            ("b.js", "function inner() {}\n"),
        ]);
        assert_eq!(calls(&m, "a.js#outer"), vec!["a.js#outer.inner"]);
        assert_eq!(calls(&m, "a.js#other"), vec!["external inner"], "not b's inner: nothing imports it");
    }

    #[test]
    fn a_name_the_function_binds_is_a_value_not_the_module_function() {
        let m = build(&[("a.js", "function run(cb, items) {\n  cb();\n  for (const helper of items) { helper(); }\n}\nfunction cb() {}\nfunction helper() {}\n")]);
        assert_eq!(calls(&m, "a.js#run"), vec!["indirect", "indirect"]);
    }

    #[test]
    fn an_imported_name_is_the_function_of_the_module_it_comes_from() {
        let m = build(&[
            ("src/a.ts", "import { helper, helper as h } from './util';\nimport * as u from './util';\nimport def from './util.js';\nexport function run() {\n  helper();\n  h();\n  u.helper();\n  def();\n}\n"),
            ("src/util.ts", "export function helper() {}\nexport default function main() {}\n"),
        ]);
        assert_eq!(calls(&m, "src/a.ts#run"), vec!["src/util.ts#helper", "src/util.ts#helper", "src/util.ts#helper", "src/util.ts#main"]);
    }

    #[test]
    fn a_name_re_exported_through_an_index_or_a_star_is_found_through_it() {
        let m = build(&[
            ("src/index.ts", "export * from './util';\nexport { alias as renamed } from './other';\nexport * as ns from './other';\n"),
            ("src/util.ts", "export function helper() {}\n"),
            ("src/other.ts", "export function alias() {}\n"),
            ("src/use.ts", "import { helper, renamed, ns } from '.';\nimport { helper as again } from './index';\nexport function run() {\n  helper();\n  renamed();\n  ns.alias();\n  again();\n}\n"),
        ]);
        assert_eq!(calls(&m, "src/use.ts#run"), vec!["src/util.ts#helper", "src/other.ts#alias", "src/other.ts#alias", "src/util.ts#helper"]);
    }

    #[test]
    fn require_binds_the_module_or_its_names_and_a_package_outside_is_external() {
        let m = build(&[
            ("lib/a.js", "const util = require('./util');\nconst { helper, other: o } = require('./util');\nconst fs = require('fs');\nfunction run() {\n  util.helper();\n  helper();\n  o();\n  fs.readFile();\n  const local = require('./util');\n  local.helper();\n}\nmodule.exports = { run };\n"),
            ("lib/util.js", "function helper() {}\nfunction other() {}\nmodule.exports = { helper, other };\n"),
        ]);
        assert_eq!(
            calls(&m, "lib/a.js#run"),
            vec!["lib/util.js#helper", "lib/util.js#helper", "lib/util.js#other", "external fs.readFile", "external require", "lib/util.js#helper"]
        );
    }

    #[test]
    fn this_static_new_and_super_reach_the_methods_of_the_class_and_its_bases() {
        let m = build(&[(
            "a.ts",
            "class Base {\n  constructor() {}\n  hello() {}\n  static make(): Base { return new Base(); }\n}\nclass Child extends Base {\n  constructor() { super(); this.hello(); }\n  run() {\n    this.hello();\n    this.own();\n    super.hello();\n    Child.make();\n    new Child();\n    this.missing();\n  }\n  own() {}\n}\nfunction build() { new Base(); return new Child(); }\n",
        )]);
        assert_eq!(calls(&m, "a.ts#Child.constructor"), vec!["a.ts#Base.constructor", "a.ts#Base.hello"]);
        assert_eq!(
            calls(&m, "a.ts#Child.run"),
            vec!["a.ts#Base.hello", "a.ts#Child.own", "a.ts#Base.hello", "a.ts#Base.make", "a.ts#Child.constructor", "external Child.missing"]
        );
        assert_eq!(calls(&m, "a.ts#build"), vec!["a.ts#Base.constructor", "a.ts#Child.constructor"]);
    }

    #[test]
    fn a_function_expression_has_a_this_of_its_own_an_arrow_keeps_the_methods() {
        let m = build(&[("a.ts", "class K {\n  go(items: number[]) {\n    items.forEach(function () { this.target(); });\n    items.forEach(() => this.target());\n  }\n  target() {}\n}\nclass Other { target() {} }\n")]);
        let c = calls(&m, "a.ts#K.go");
        assert_eq!((c[0].as_str(), c[2].as_str()), ("external Array.forEach", "external Array.forEach"), "{c:?}");
        assert_eq!(c[1], "one of [a.ts#K.target, a.ts#Other.target]", "a function expression's this is not the method's");
        assert_eq!(c[3], "a.ts#K.target");
    }

    #[test]
    fn a_method_on_an_annotated_or_constructed_value_is_the_method_of_its_class() {
        let m = build(&[
            ("dep.ts", "export class Dep {\n  run() {}\n  chain(): Dep { return this; }\n  async load(): Promise<Dep> { return this; }\n}\nexport function make(): Dep { return new Dep(); }\n"),
            (
                "svc.ts",
                "import { Dep, make } from './dep';\nimport type { Other } from './other';\nexport class Svc {\n  private dep: Dep = new Dep();\n  constructor(private readonly injected: Dep, plain: Other) { this.late = make(); }\n  go(param: Dep | undefined, any1: any) {\n    param.run();\n    const made = new Dep();\n    made.run();\n    const cast = any1 as Dep;\n    cast.run();\n    this.dep.run();\n    this.injected.run();\n    this.late.run();\n    make().run();\n    made.chain().chain().run();\n    (new Dep()).run();\n  }\n  async later(d: Dep) {\n    const x = await d.load();\n    x.run();\n    d.load().then();\n  }\n}\n",
            ),
            ("other.ts", "export class Other { run() {} }\n"),
        ]);
        let run = "dep.ts#Dep.run";
        // `new Dep()` runs a constructor the class does not write: external, as in Python.
        assert_eq!(
            calls(&m, "svc.ts#Svc.go"),
            // a chain lists the outer call before the inner ones: `make().run()` is run, make
            vec![run, "external Dep", run, run, run, run, run, run, "dep.ts#make", run, "dep.ts#Dep.chain", "dep.ts#Dep.chain", run, "external Dep"]
        );
        assert_eq!(calls(&m, "svc.ts#Svc.later"), vec!["dep.ts#Dep.load", run, "external Promise.then", "dep.ts#Dep.load"]);
    }

    #[test]
    fn a_receiver_of_an_interface_type_has_its_implementers_as_candidates_never_a_link() {
        let m = build(&[(
            "a.ts",
            "interface Shape { area(): number }\ninterface Solid extends Shape {}\nclass Sq implements Shape { area() { return 1; } }\nclass Cube implements Solid { area() { return 2; } }\nclass Big extends Sq {}\nclass Lone { area() { return 3; } }\ninterface Nobody { poke(): void }\nfunction total(s: Shape, n: Nobody) { s.area(); n.poke(); }\n",
        )]);
        assert_eq!(calls(&m, "a.ts#total"), vec!["one of [a.ts#Cube.area, a.ts#Sq.area]", "external Nobody.poke"]);
    }

    #[test]
    fn a_value_whose_type_the_source_does_not_state_keeps_its_candidates() {
        let m = build(&[
            ("a.ts", "export class A { run() {} }\nexport class B { run() {} }\nexport function go(x, y: T2, z: Unlisted) { x.run(); y.run(); console.log(1); Math.max(1); z.nothing(); }\ntype T2 = A | B;\n"),
        ]);
        let c = calls(&m, "a.ts#go");
        assert_eq!(c[0], "one of [a.ts#A.run, a.ts#B.run]");
        assert_eq!(c[1], "one of [a.ts#A.run, a.ts#B.run]", "a type alias is no class");
        assert_eq!(&c[2..4], ["external console.log", "external Math.max"]);
    }

    #[test]
    fn a_type_parameter_is_no_class_even_when_a_class_has_its_name() {
        let m = build(&[("a.ts", "class T { run() {} }\nfunction f<T>(x: T) { x.run(); }\nclass Box<T> { v: T; go() { this.v.run(); } }\n")]);
        assert_eq!(calls(&m, "a.ts#f"), vec!["one of [a.ts#T.run]"]);
        assert_eq!(calls(&m, "a.ts#Box.go"), vec!["one of [a.ts#T.run]"]);
    }

    #[test]
    fn a_bare_import_of_a_package_of_the_repository_finds_its_entry() {
        let pkg = |name: &str, dir: &str, json: &str| JsPackage::from_json(dir, &format!("{{\"name\":\"{name}\",{json}}}")).unwrap();
        let m = build_with(
            &[
                ("api/lib/entry.ts", "export { helper } from './util';\n"),
                ("api/lib/util.ts", "export function helper() {}\n"),
                ("api/src/deep/x.ts", "export function deep() {}\n"),
                ("sdk/src/use.ts", "import { helper } from '@o/api';\nimport { deep } from '@o/api/src/deep/x';\nimport * as lodash from 'lodash';\nexport function run() { helper(); deep(); lodash.map(); }\n"),
            ],
            vec![pkg("@o/api", "api", "\"main\":\"build/lib/entry.js\""), pkg("@o/sdk", "sdk", "\"main\":\"x.js\"")],
        );
        assert_eq!(calls(&m, "sdk/src/use.ts#run"), vec!["api/lib/util.ts#helper", "api/src/deep/x.ts#deep", "external lodash.map"]);
    }

    #[test]
    fn one_implementer_is_still_only_a_candidate() {
        let m = build(&[("a.ts", "interface Solo { m(): void }\nclass One implements Solo { m() {} }\nfunction f(s: Solo) { s.m(); }\n")]);
        assert_eq!(calls(&m, "a.ts#f"), vec!["one of [a.ts#One.m]"], "an object of another class may satisfy the interface too");
    }

    #[test]
    fn a_declared_property_type_beats_what_is_assigned_to_it() {
        let m = build(&[(
            "a.ts",
            "class Base { run() {} }\nclass Child extends Base { run() {} }\nclass Holder {\n  x: Base;\n  constructor() { this.x = new Child(); }\n  go() { this.x.run(); }\n}\n",
        )]);
        assert_eq!(calls(&m, "a.ts#Holder.go"), vec!["a.ts#Base.run"]);
    }

    #[test]
    fn a_commonjs_module_that_is_one_function_or_another_module_is_called_through_require() {
        let m = build(&[
            ("lib/express.js", "var Router = require('./router');\nfunction createApplication() {}\nexports = module.exports = createApplication;\nexports.Router = Router;\n"),
            ("lib/router.js", "function route() {}\nmodule.exports = route;\n"),
            ("index.js", "module.exports = require('./lib/express');\n"),
            ("test/a.js", "var express = require('..');\nfunction helper() { express(); express.Router(); }\n"),
        ]);
        assert_eq!(calls(&m, "test/a.js#helper"), vec!["lib/express.js#createApplication", "lib/router.js#route"]);
    }

    #[test]
    fn a_field_that_holds_a_function_by_name_is_that_function() {
        let m = build(&[
            ("util.ts", "export function getSpan() {}\nexport function other() {}\n"),
            (
                "api.ts",
                "import { getSpan, other } from './util';\nfunction local() {}\nexport class Api {\n  public getSpan = getSpan;\n  public mine = local;\n  constructor() { this.late = other; }\n  static get(): Api { return new Api(); }\n}\nexport const api = Api.get();\nexport function use() { api.getSpan(); api.mine(); api.late(); }\n",
            ),
        ]);
        assert_eq!(calls(&m, "api.ts#use"), vec!["util.ts#getSpan", "api.ts#local", "util.ts#other"]);
    }

    #[test]
    fn a_name_bound_to_this_is_the_class_inside_nested_functions_but_not_inside_a_function_expression() {
        let m = build(&[(
            "a.ts",
            "class P {\n  _m() {}\n  go() {\n    const plugin = this;\n    function inner() { plugin._m(); }\n    inner();\n    items.forEach(function () { const self = this; self._m(); });\n  }\n}\nclass Q { _m() {} }\n",
        )]);
        assert_eq!(calls(&m, "a.ts#P.go.inner"), vec!["a.ts#P._m"]);
        let c = calls(&m, "a.ts#P.go");
        assert_eq!(c[2], "one of [a.ts#P._m, a.ts#Q._m]", "a function expression has a this of its own: {c:?}");
    }

    #[test]
    fn a_chain_written_over_several_lines_is_read_like_one_line() {
        let m = build(&[(
            "a.ts",
            "class Prov { getTracer(): Tr { return new Tr(); } }\nclass Tr { start() {} }\nconst provider = new Prov();\nfunction go() {\n  const span = provider\n    .getTracer()\n    .start();\n}\n",
        )]);
        assert_eq!(calls(&m, "a.ts#go"), vec!["a.ts#Tr.start", "a.ts#Prov.getTracer"]);
    }

    #[test]
    fn a_module_value_that_is_an_object_of_names_has_those_names_as_its_methods() {
        let m = build(&[
            ("exp.ts", "export function _export() {}\nexport function other() {}\n"),
            ("index.ts", "import { _export, other } from './exp';\nexport const internal = { _export, renamed: other, literal: 1 };\n"),
            ("use.ts", "import { internal } from './index';\nexport function run() { internal._export(); internal.renamed(); internal.literal(); internal.nothing(); }\n"),
        ]);
        assert_eq!(calls(&m, "use.ts#run"), vec!["exp.ts#_export", "exp.ts#other", "external internal.literal", "external internal.nothing"]);
    }
}
