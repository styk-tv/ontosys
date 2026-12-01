//! # Python call resolution
//!
//! What a Python call names, read from Python's scoping and from what the
//! source writes, and nothing it does not. A call links to one repository
//! function only when the source says which: a name the function or its
//! module defines, a name an import brings from a module of the repository,
//! a method of the class `self` is, of a class the source names, or of a value
//! the source types (an annotation, `x = Foo()`). A method on a value whose
//! type the source does not state names the repository's methods of that name
//! as candidates and links to none. A name nothing in the repository defines is
//! external.
//!
//! Python is dynamic: `self.m()` runs the override of a subclass when there is
//! one, and a name can be rebound at run time. The edge is what the source
//! says the call names; an override is a candidate the type does not settle.

use super::engine::{CallKind, CallSite};
use super::model::Target;
use super::py_scan::{PyClass, PyFnInfo, PyScope, PyTy};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// The scope of every Python file of the repository, by path: what each file
/// imports and defines, whether or not it has a function.
#[derive(Debug, Clone, Default)]
pub struct PyFiles(pub Vec<(String, Arc<PyScope>)>);

/// A Python function as the resolver needs to see it.
pub struct PyFn {
    /// Index in the model.
    pub idx: usize,
    pub file: String,
    pub name: String,
    pub info: PyFnInfo,
}

/// The Python builtins whose names a call may use.
const BUILTINS: &[&str] = &[
    "abs", "all", "any", "ascii", "bin", "bool", "breakpoint", "bytearray", "bytes", "callable", "chr", "classmethod", "compile", "complex",
    "delattr", "dict", "dir", "divmod", "enumerate", "eval", "exec", "filter", "float", "format", "frozenset", "getattr", "globals", "hasattr",
    "hash", "help", "hex", "id", "input", "int", "isinstance", "issubclass", "iter", "len", "list", "locals", "map", "max", "memoryview", "min",
    "next", "object", "oct", "open", "ord", "pow", "print", "property", "range", "repr", "reversed", "round", "set", "setattr", "slice",
    "sorted", "staticmethod", "str", "sum", "super", "tuple", "type", "vars", "zip", "__import__",
];

/// What a name stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Found {
    /// Model indices of the `def`s of that name.
    Funcs(Vec<usize>),
    /// A class: (file, qualified name).
    Class(String, String),
    /// A module: the files that may be it.
    Module(Vec<String>),
    /// A name bound at module level: (file, name).
    Var(String, String),
    /// A namespace package (a directory with no `__init__.py`): its dotted path.
    Namespace(String),
}

/// What the source says a value is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Typed {
    Instance(String, String),
    /// The class itself (`Foo.m()`, `cls.m()`).
    ClassObj(String, String),
    Module(Vec<String>),
    /// `super()` inside the class.
    Super(String, String),
    /// A namespace package, by its dotted path.
    Namespace(String),
    /// Declared outside the repository, by its dotted path.
    External(String),
    Unknown,
}

pub struct PyResolver<'a> {
    files: BTreeMap<&'a str, &'a Arc<PyScope>>,
    fns: &'a [PyFn],
    /// (file, qualified name) → model indices.
    defs: HashMap<(&'a str, &'a str), Vec<usize>>,
    by_idx: HashMap<usize, &'a PyFn>,
    /// Methods by name: model indices.
    methods_by_name: HashMap<&'a str, Vec<usize>>,
    /// Every file under each tail of its path that starts the path or follows a
    /// `/` (`a/b/c.py` under `a/b/c.py`, `b/c.py` and `c.py`), in path order:
    /// the files a module path may name, in one lookup.
    by_tail: HashMap<&'a str, Vec<&'a str>>,
    /// Every run of whole directory names in a file's path (`a/b/c.py` gives
    /// `a`, `a/b` and `b`): whether a dotted path is a directory, in one lookup.
    dir_runs: std::collections::HashSet<&'a str>,
    /// How deep the type of a value is being worked out (a loop of bindings
    /// that refer to each other must end).
    depth: std::cell::Cell<usize>,
    /// What a function's expression was found to be, and the expressions being
    /// worked out now (`node = node.parent` refers to itself).
    memo: std::cell::RefCell<HashMap<(usize, String), Typed>>,
    working: std::cell::RefCell<std::collections::HashSet<(usize, String)>>,
}

/// The same thing found twice (`import a` and `import a.b` both bind `a`) is
/// found once.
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

fn dir_of(file: &str) -> &str {
    file.rsplit_once('/').map_or("", |(d, _)| d)
}

fn is_ident(s: &str) -> bool {
    !s.is_empty() && !s.starts_with(|c: char| c.is_ascii_digit()) && s.chars().all(|c| c.is_alphanumeric() || c == '_')
}

/// The text of a type annotation without what does not change what the value is:
/// quotes, `Optional[...]`, `X | None`.
fn annotation_core(text: &str) -> String {
    let mut t = text.trim().trim_matches(|c| c == '"' || c == '\'').trim().to_string();
    for _ in 0..3 {
        if let Some(inner) = t.strip_prefix("Optional[").or_else(|| t.strip_prefix("typing.Optional[")).and_then(|r| r.strip_suffix(']')) {
            t = inner.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
        }
    }
    let parts: Vec<&str> = t.split('|').map(str::trim).collect();
    if parts.len() == 2 && parts.contains(&"None") {
        t = parts.iter().find(|p| **p != "None").unwrap_or(&"").trim_matches(|c| c == '"' || c == '\'').to_string();
    }
    // `Box[T]` is `Box`: type arguments do not change which class it is.
    if t.ends_with(']') {
        if let Some(open) = t.find('[') {
            t.truncate(open);
        }
    }
    t
}

/// A dotted path of names, or nothing.
fn dotted(s: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = s.split('.').collect();
    parts.iter().all(|p| is_ident(p)).then_some(parts)
}

impl<'a> PyResolver<'a> {
    pub fn new(fns: &'a [PyFn], files: &'a PyFiles) -> Self {
        let mut map: BTreeMap<&'a str, &'a Arc<PyScope>> = BTreeMap::new();
        for (path, scope) in &files.0 {
            map.insert(path.as_str(), scope);
        }
        for f in fns {
            map.entry(f.file.as_str()).or_insert(&f.info.scope);
        }
        let mut by_tail: HashMap<&'a str, Vec<&'a str>> = HashMap::new();
        let mut dir_runs = std::collections::HashSet::new();
        for &f in map.keys() {
            let slashes: Vec<usize> = f.match_indices('/').map(|(i, _)| i).collect();
            for p in std::iter::once(0).chain(slashes.iter().map(|i| i + 1)) {
                by_tail.entry(&f[p..]).or_default().push(f);
                for &q in slashes.iter().filter(|&&q| q >= p) {
                    dir_runs.insert(&f[p..q]);
                }
            }
        }
        let mut r = PyResolver {
            files: map,
            fns,
            defs: HashMap::new(),
            by_idx: HashMap::new(),
            methods_by_name: HashMap::new(),
            by_tail,
            dir_runs,
            depth: std::cell::Cell::new(0),
            memo: Default::default(),
            working: Default::default(),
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

    // ---- modules and the names they define ------------------------------------

    /// The files a module path may name, from the file that writes it.
    fn find_module(&self, from: &str, module: &str) -> Vec<String> {
        let dots = module.chars().take_while(|c| *c == '.').count();
        let rest = &module[dots..];
        let seg = rest.replace('.', "/");
        let mut found: Vec<String> = Vec::new();
        if dots > 0 {
            let mut base = dir_of(from).to_string();
            for _ in 1..dots {
                base = dir_of(&base).to_string();
            }
            let join = |tail: &str| if base.is_empty() { tail.to_string() } else { format!("{base}/{tail}") };
            let cands = if seg.is_empty() { vec![join("__init__.py")] } else { vec![join(&format!("{seg}.py")), join(&format!("{seg}/__init__.py"))] };
            found.extend(cands.into_iter().filter(|c| self.files.contains_key(c.as_str())));
            return found;
        }
        if seg.is_empty() {
            return found;
        }
        let (a, b) = (format!("{seg}.py"), format!("{seg}/__init__.py"));
        // A module is found under a source root: a directory that is not itself
        // a package (`src/flask/` holds `json/`, but `import json` is not it).
        let under_a_root = |f: &str| -> bool {
            let tail = if f.ends_with(&a) { &a } else { &b };
            let prefix = f[..f.len() - tail.len()].trim_end_matches('/');
            prefix.is_empty() || !self.files.contains_key(format!("{prefix}/__init__.py").as_str())
        };
        // The files that are `a` or `b`, or end in `/a` or `/b`, in path order.
        let tail = |t: &str| self.by_tail.get(t).map(Vec::as_slice).unwrap_or(&[]);
        let mut hits: Vec<&str> = tail(&a).iter().chain(tail(&b)).copied().filter(|f| under_a_root(f)).collect();
        hits.sort_unstable();
        hits.dedup();
        // The nearest root: the fewest path elements before the module.
        if let Some(min) = hits.iter().map(|f| f.len()).min() {
            found.extend(hits.into_iter().filter(|f| f.len() == min).map(str::to_string));
        }
        found
    }

    /// Whether a dotted path is a directory of the repository that is no package
    /// (the part of `opentelemetry.*` that is shared by many distributions).
    fn is_namespace(&self, dotted_path: &str) -> bool {
        // A path that begins `seg/` or holds `/seg/`.
        self.dir_runs.contains(dotted_path.replace('.', "/").as_str())
    }

    /// What `name` is inside a namespace package: a module, or a deeper namespace.
    fn in_namespace(&self, ns: &str, name: &str) -> Vec<Found> {
        let path = format!("{ns}.{name}");
        let files = self.find_module("", &path);
        if !files.is_empty() {
            vec![Found::Module(files)]
        } else if self.is_namespace(&path) {
            vec![Found::Namespace(path)]
        } else {
            Vec::new()
        }
    }

    /// The submodule `name` of the package at `file`, if it is an `__init__.py`.
    fn submodule(&self, file: &str, name: &str) -> Option<String> {
        if !file.ends_with("/__init__.py") && file != "__init__.py" {
            return None;
        }
        let d = dir_of(file);
        let join = |tail: String| if d.is_empty() { tail } else { format!("{d}/{tail}") };
        [join(format!("{name}.py")), join(format!("{name}/__init__.py"))].into_iter().find(|c| self.files.contains_key(c.as_str()))
    }

    /// What the module-level name `name` of `file` is: a function or class it
    /// defines, a name it imports, or a submodule.
    fn lookup_in_module(&self, file: &str, name: &str, depth: usize) -> Vec<Found> {
        if depth > 6 {
            return Vec::new();
        }
        let Some(scope) = self.files.get(file) else { return Vec::new() };
        let mut out: Vec<Found> = Vec::new();
        if let Some(idx) = self.defs.get(&(file, name)) {
            out.push(Found::Funcs(idx.clone()));
        }
        if scope.classes.iter().any(|c| c.qual == name) {
            out.push(Found::Class(file.to_string(), name.to_string()));
        }
        // A name defined in one branch (`else:`) and imported in another is both.
        for imp in scope.imports.iter().filter(|i| i.owner.is_none() && !i.star && i.local == name) {
            out.extend(self.follow_import(file, imp.module.as_str(), imp.member.as_deref(), &imp.local, depth));
        }
        let mut out = unique(out);
        if !out.is_empty() {
            return out;
        }
        if scope.vars.iter().any(|(n, _)| n == name) {
            return vec![Found::Var(file.to_string(), name.to_string())];
        }
        if let Some(sub) = self.submodule(file, name) {
            return vec![Found::Module(vec![sub])];
        }
        for imp in scope.imports.iter().filter(|i| i.owner.is_none() && i.star) {
            for m in self.find_module(file, &imp.module) {
                out.extend(self.lookup_in_module(&m, name, depth + 1));
            }
        }
        out
    }

    /// What an import binds.
    fn follow_import(&self, file: &str, module: &str, member: Option<&str>, local: &str, depth: usize) -> Vec<Found> {
        match member {
            Some(member) => {
                let mut out: Vec<Found> = Vec::new();
                for mf in self.find_module(file, module) {
                    out.extend(self.lookup_in_module(&mf, member, depth + 1));
                    if out.is_empty() {
                        if let Some(sub) = self.submodule(&mf, member) {
                            out.push(Found::Module(vec![sub]));
                        }
                    }
                }
                // `from . import sib` where `.` is the package itself.
                if out.is_empty() && module.chars().all(|c| c == '.') {
                    let pkg = self.find_module(file, module);
                    out.extend(pkg.iter().filter_map(|p| self.submodule(p, member)).map(|s| Found::Module(vec![s])));
                    if out.is_empty() {
                        // A sibling module of a package whose `__init__` is absent.
                        let d = {
                            let mut base = dir_of(file).to_string();
                            for _ in 1..module.len() {
                                base = dir_of(&base).to_string();
                            }
                            base
                        };
                        let cand = if d.is_empty() { format!("{member}.py") } else { format!("{d}/{member}.py") };
                        if self.files.contains_key(cand.as_str()) {
                            out.push(Found::Module(vec![cand]));
                        }
                    }
                }
                out
            }
            None => {
                // `import a.b.c` binds `a`; `import a.b.c as x` binds the module itself.
                let target = if local == module || module.starts_with(&format!("{local}.")) { local } else { module };
                let files = self.find_module(file, target);
                if !files.is_empty() {
                    vec![Found::Module(files)]
                } else if self.is_namespace(target) {
                    vec![Found::Namespace(target.to_string())]
                } else {
                    Vec::new()
                }
            }
        }
    }

    // ---- for readers of type annotations ----------------------------------------

    /// The class a dotted name written in `file` is, as `(file, qualified
    /// name)`, when exactly one class answers to it: its own classes, its
    /// imports (aliases and re-exports followed), submodules.
    pub fn class_named(&self, file: &str, path: &str) -> Option<(String, String)> {
        self.class_of_path(file, path, 0)
    }

    /// What the module-level import binding `local` in `file` imports:
    /// `(module, member)` as written (`.common`, `Some("Address")`).
    pub fn import_binding(&self, file: &str, local: &str) -> Option<(String, Option<String>)> {
        let scope = self.files.get(file)?;
        let mut hits = scope.imports.iter().filter(|i| i.owner.is_none() && !i.star && i.local == local);
        let first = hits.next()?;
        // bound twice (two branches): the source does not say which
        hits.next().is_none().then(|| (first.module.clone(), first.member.clone()))
    }

    // ---- classes ---------------------------------------------------------------

    fn class(&self, file: &str, qual: &str) -> Option<&PyClass> {
        self.files.get(file)?.classes.iter().find(|c| c.qual == qual)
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
                        next.extend(self.lookup_in_module(mf, seg, depth + 1));
                    }
                } else if let Found::Namespace(ns) = f {
                    next.extend(self.in_namespace(ns, seg));
                } else if let Found::Class(cf, cq) = f {
                    // `Outer.Inner`
                    if self.class(cf, &format!("{cq}.{seg}")).is_some() {
                        next.push(Found::Class(cf.clone(), format!("{cq}.{seg}")));
                    }
                }
            }
            cur = next;
        }
        let mut classes: Vec<(String, String)> = cur
            .into_iter()
            .filter_map(|f| if let Found::Class(f, q) = f { Some((f, q)) } else { None })
            .collect();
        classes.sort();
        classes.dedup();
        (classes.len() == 1).then(|| classes.remove(0))
    }

    /// The methods named `name` that class `(file, qual)` has, itself first and
    /// then through its bases; and whether a base is not in the repository.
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
        let mut unresolved = false;
        for base in &c.bases {
            let core = annotation_core(base);
            match self.class_of_path(file, &core, 0) {
                Some((bf, bq)) => {
                    let (found, un) = self.find_method(&bf, &bq, name, depth + 1);
                    if !found.is_empty() {
                        return (found, false);
                    }
                    unresolved |= un;
                }
                None => unresolved = true,
            }
        }
        (Vec::new(), unresolved)
    }

    /// What calling the class does: its `__init__` (or `__new__`).
    fn construct(&self, file: &str, qual: &str) -> Target {
        for name in ["__init__", "__new__"] {
            let (found, _) = self.find_method(file, qual, name, 0);
            if !found.is_empty() {
                return target(found);
            }
        }
        Target::External(qual.to_string())
    }

    // ---- what a value is ---------------------------------------------------------

    fn typed_of_found(&self, found: Vec<Found>) -> Typed {
        let mut it = found.into_iter();
        match (it.next(), it.next()) {
            (Some(Found::Class(f, q)), None) => Typed::ClassObj(f, q),
            (Some(Found::Module(m)), None) => Typed::Module(m),
            (Some(Found::Namespace(ns)), None) => Typed::Namespace(ns),
            (Some(Found::Var(file, name)), None) => {
                let Some(scope) = self.files.get(file.as_str()) else { return Typed::Unknown };
                let probe = PyFn { idx: usize::MAX, file: file.clone(), name: String::new(), info: self.dummy_info(&file) };
                let all: Vec<Typed> = scope.vars.iter().filter(|(n, _)| *n == name).map(|(_, t)| self.typed_of_binding(&probe, t)).collect();
                match all.first() {
                    Some(first) if all.iter().all(|t| t == first) => first.clone(),
                    _ => Typed::Unknown,
                }
            }
            _ => Typed::Unknown,
        }
    }

    /// The type an annotation names, read in `file`.
    fn typed_of_annotation(&self, file: &str, text: &str) -> Typed {
        let core = annotation_core(text);
        match self.class_of_path(file, &core, 0) {
            Some((f, q)) => Typed::Instance(f, q),
            None => Typed::Unknown,
        }
    }

    /// The type of the value a call to `path` returns.
    fn typed_of_call(&self, f: &PyFn, path: &str) -> Typed {
        if let Some((cf, cq)) = self.class_of_path(&f.file, path, 0) {
            return Typed::Instance(cf, cq);
        }
        // A function with a return annotation.
        if let Some(parts) = dotted(path) {
            let found = self.resolve_path(f, &parts);
            if let [Found::Funcs(idx)] = found.as_slice() {
                if let [only] = idx.as_slice() {
                    return self.typed_of_return(*only);
                }
            }
            // A method of a value the source types: its return annotation.
            if parts.len() > 1 {
                let recv = self.type_of(f, &parts[..parts.len() - 1].join("."), 1);
                if let Typed::Instance(cf, cq) | Typed::ClassObj(cf, cq) = recv {
                    let (found, _) = self.find_method(&cf, &cq, parts[parts.len() - 1], 0);
                    if let [only] = found.as_slice() {
                        return self.typed_of_return_in(*only, &cf, &cq);
                    }
                }
            }
        }
        Typed::Unknown
    }

    /// The type of what the function at model index `idx` returns.
    fn typed_of_return(&self, idx: usize) -> Typed {
        match self.by_idx.get(&idx) {
            Some(g) => self.typed_of_return_in(idx, &g.file, g.info.class.as_deref().unwrap_or("")),
            None => Typed::Unknown,
        }
    }

    /// As [`Self::typed_of_return`]; `Self` is the class `(file, cq)`.
    fn typed_of_return_in(&self, idx: usize, cf: &str, cq: &str) -> Typed {
        let Some(g) = self.by_idx.get(&idx) else { return Typed::Unknown };
        let Some(ret) = &g.info.ret else { return Typed::Unknown };
        let core = annotation_core(ret);
        if core == "Self" && !cq.is_empty() {
            return Typed::Instance(cf.to_string(), cq.to_string());
        }
        self.typed_of_annotation(&g.file, ret)
    }

    /// The type of a binding.
    fn typed_of_binding(&self, f: &PyFn, ty: &PyTy) -> Typed {
        match ty {
            PyTy::Unknown => Typed::Unknown,
            PyTy::Ann(a) => self.typed_of_annotation(&f.file, a),
            PyTy::Call(c) => self.typed_of_call(f, c),
        }
    }

    /// The function's bindings of `name`, or the enclosing function's.
    fn bindings<'f>(&self, f: &'f PyFn, name: &str) -> Vec<&'f PyTy> {
        f.info.locals.iter().filter(|(n, _)| n == name).map(|(_, t)| t).collect()
    }

    /// A name's path through the function's scopes: nested functions and
    /// imports of the function and of those around it, then the module.
    fn resolve_path(&self, f: &PyFn, parts: &[&str]) -> Vec<Found> {
        let name = parts[0];
        let mut chain: Vec<&str> = vec![f.info.qual.as_str()];
        chain.extend(f.info.outer.iter().rev().map(String::as_str));
        let mut cur: Vec<Found> = Vec::new();
        'scopes: for owner in &chain {
            if let Some(idx) = self.defs.get(&(f.file.as_str(), format!("{owner}.{name}").as_str())) {
                cur.push(Found::Funcs(idx.clone()));
                break 'scopes;
            }
            let scope = &f.info.scope;
            for imp in scope.imports.iter().filter(|i| i.owner.as_deref() == Some(*owner) && !i.star && i.local == name) {
                cur.extend(self.follow_import(&f.file, &imp.module, imp.member.as_deref(), &imp.local, 0));
            }
            if !cur.is_empty() {
                break 'scopes;
            }
        }
        if cur.is_empty() {
            cur = self.lookup_in_module(&f.file, name, 0);
        }
        cur = unique(cur);
        for seg in &parts[1..] {
            let mut next: Vec<Found> = Vec::new();
            for found in &cur {
                match found {
                    Found::Module(files) => {
                        for mf in files {
                            next.extend(self.lookup_in_module(mf, seg, 1));
                        }
                    }
                    Found::Class(cf, cq) => {
                        if self.class(cf, &format!("{cq}.{seg}")).is_some() {
                            next.push(Found::Class(cf.clone(), format!("{cq}.{seg}")));
                        }
                    }
                    Found::Namespace(ns) => next.extend(self.in_namespace(ns, seg)),
                    Found::Funcs(_) | Found::Var(..) => {}
                }
            }
            cur = unique(next);
        }
        cur
    }

    /// Whether the function, or one around it, imports `name` in its own body.
    fn imported_here(&self, f: &PyFn, name: &str) -> bool {
        let chain: Vec<&str> = std::iter::once(f.info.qual.as_str()).chain(f.info.outer.iter().map(String::as_str)).collect();
        f.info.scope.imports.iter().any(|i| i.local == name && i.owner.as_deref().is_some_and(|o| chain.contains(&o)))
    }

    /// Whether the function (or one around it) binds `name` as a value.
    fn binds_value(&self, f: &PyFn, name: &str) -> bool {
        let mut fns: Vec<&PyFn> = vec![f];
        for o in f.info.outer.iter().rev() {
            if let Some(idx) = self.defs.get(&(f.file.as_str(), o.as_str())) {
                fns.extend(idx.iter().filter_map(|i| self.by_idx.get(i).copied()));
            }
        }
        fns.iter().any(|g| g.info.locals.iter().any(|(n, _)| n == name) && !g.info.free.iter().any(|n| n == name))
    }

    /// The receiver (`self` or `cls`) of the method `f` is, or is inside.
    fn receiver_class(&self, f: &PyFn, name: &str) -> Option<(String, bool)> {
        let mut fns: Vec<&PyFn> = vec![f];
        for o in f.info.outer.iter().rev() {
            if let Some(idx) = self.defs.get(&(f.file.as_str(), o.as_str())) {
                fns.extend(idx.iter().filter_map(|i| self.by_idx.get(i).copied()));
            }
        }
        for g in fns {
            if let (Some((n, is_cls)), Some(c)) = (&g.info.receiver, &g.info.class) {
                if n == name {
                    return Some((c.clone(), *is_cls));
                }
            }
            // Rebinding the name in a function hides an outer receiver.
            if g.info.params.iter().any(|(p, _)| p == name) && g.info.receiver.as_ref().map(|r| r.0.as_str()) != Some(name) {
                return None;
            }
        }
        None
    }

    /// The type of an attribute of an instance of a class: every binding the
    /// source gives it must agree.
    fn attr_typed(&self, file: &str, qual: &str, attr: &str, depth: usize) -> Typed {
        if depth > 6 {
            return Typed::Unknown;
        }
        let Some(c) = self.class(file, qual) else { return Typed::Unknown };
        let tys: Vec<&PyTy> = c.attrs.iter().filter(|(a, _)| a == attr).map(|(_, t)| t).collect();
        if !tys.is_empty() {
            let probe = PyFn { idx: usize::MAX, file: file.to_string(), name: String::new(), info: self.dummy_info(file) };
            let all: Vec<Typed> = tys.iter().map(|t| self.typed_of_binding(&probe, t)).collect();
            return match all.first() {
                Some(first) if all.iter().all(|t| t == first) => first.clone(),
                _ => Typed::Unknown,
            };
        }
        // A property: read as an attribute, it is what its annotation says.
        let (found, _) = self.find_method(file, qual, attr, 0);
        if let [only] = found.as_slice() {
            if self.by_idx.get(only).is_some_and(|g| g.info.property) {
                return self.typed_of_return_in(*only, file, qual);
            }
        }
        for base in &c.bases {
            if let Some((bf, bq)) = self.class_of_path(file, &annotation_core(base), 0) {
                let t = self.attr_typed(&bf, &bq, attr, depth + 1);
                if t != Typed::Unknown {
                    return t;
                }
            }
        }
        Typed::Unknown
    }

    fn dummy_info(&self, file: &str) -> PyFnInfo {
        PyFnInfo {
            qual: String::new(),
            class: None,
            outer: Vec::new(),
            scope: self.files.get(file).map(|s| (*s).clone()).unwrap_or_default(),
            params: Vec::new(),
            ret: None,
            locals: Vec::new(),
            free: Vec::new(),
            receiver: None,
            property: false,
        }
    }

    /// The type of an expression the call writes as a name, a chain of
    /// attributes or a call.
    fn type_of(&self, f: &PyFn, expr: &str, depth: usize) -> Typed {
        if depth > 6 || self.depth.get() > 24 {
            return Typed::Unknown;
        }
        // A probe (module- or class-level) has no index to remember it by.
        let key = (f.idx, format!("{}|{}", f.file, expr.trim()));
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
        let t = self.type_of_inner(f, expr, depth);
        self.depth.set(self.depth.get() - 1);
        if remember {
            self.working.borrow_mut().remove(&key);
            self.memo.borrow_mut().insert(key, t.clone());
        }
        t
    }

    fn type_of_inner(&self, f: &PyFn, expr: &str, depth: usize) -> Typed {
        let e = expr.trim();
        if e == "super()" {
            return match &f.info.class.clone().or_else(|| f.info.outer.last().and_then(|_| self.method_class_of_outer(f))) {
                Some(c) => Typed::Super(f.file.clone(), c.clone()),
                None => Typed::Unknown,
            };
        }
        if e.ends_with(')') {
            let Some(open) = e.find('(') else { return Typed::Unknown };
            let Some(path) = dotted(&e[..open]) else { return Typed::Unknown };
            if path.len() == 1 && self.binds_value(f, path[0]) {
                return Typed::Unknown;
            }
            return self.typed_of_call(f, &path.join("."));
        }
        let Some(parts) = dotted(e) else { return Typed::Unknown };
        let first = parts[0];
        let mut cur = if let Some((c, is_cls)) = self.receiver_class(f, first) {
            if is_cls { Typed::ClassObj(f.file.clone(), c) } else { Typed::Instance(f.file.clone(), c) }
        } else if self.imported_here(f, first) {
            self.typed_of_found(self.resolve_path(f, &parts[..1]))
        } else if self.binds_value(f, first) {
            // A name the function binds: typed only when every binding agrees.
            let mut tys: Vec<Typed> = Vec::new();
            let mut chain: Vec<&PyFn> = vec![f];
            for o in f.info.outer.iter().rev() {
                if let Some(idx) = self.defs.get(&(f.file.as_str(), o.as_str())) {
                    chain.extend(idx.iter().filter_map(|i| self.by_idx.get(i).copied()));
                }
            }
            if let Some(g) = chain.iter().find(|g| g.info.locals.iter().any(|(n, _)| n == first)) {
                tys = self.bindings(g, first).into_iter().map(|t| self.typed_of_binding(g, t)).collect();
            }
            match tys.first() {
                Some(t) if tys.iter().all(|x| x == t) => t.clone(),
                _ => Typed::Unknown,
            }
        } else {
            self.typed_of_found(self.resolve_path(f, &parts[..1]))
        };
        for seg in &parts[1..] {
            cur = match cur {
                Typed::Instance(cf, cq) => self.attr_typed(&cf, &cq, seg, 0),
                Typed::Module(files) => {
                    let mut found: Vec<Found> = Vec::new();
                    for mf in &files {
                        found.extend(self.lookup_in_module(mf, seg, 1));
                    }
                    self.typed_of_found(found)
                }
                Typed::ClassObj(cf, cq) => {
                    if self.class(&cf, &format!("{cq}.{seg}")).is_some() {
                        Typed::ClassObj(cf, format!("{cq}.{seg}"))
                    } else {
                        Typed::Unknown
                    }
                }
                Typed::Namespace(ns) => self.typed_of_found(self.in_namespace(&ns, seg)),
                _ => Typed::Unknown,
            };
        }
        cur
    }

    /// The class of the nearest enclosing method.
    fn method_class_of_outer(&self, f: &PyFn) -> Option<String> {
        for o in f.info.outer.iter().rev() {
            if let Some(idx) = self.defs.get(&(f.file.as_str(), o.as_str())) {
                if let Some(g) = idx.first().and_then(|i| self.by_idx.get(i)) {
                    if let Some(c) = &g.info.class {
                        return Some(c.clone());
                    }
                }
            }
        }
        None
    }

    // ---- calls -----------------------------------------------------------------

    fn found_target(&self, found: Vec<Found>, name: &str) -> Option<Target> {
        let mut funcs: Vec<usize> = Vec::new();
        let mut ctors: Vec<Target> = Vec::new();
        for f in found {
            match f {
                Found::Funcs(v) => funcs.extend(v),
                Found::Class(cf, cq) => ctors.push(self.construct(&cf, &cq)),
                Found::Module(_) | Found::Var(..) | Found::Namespace(_) => {}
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
                let _ = name;
                (!all.is_empty()).then(|| target_ambiguous(all))
            }
        }
    }

    pub fn resolve(&self, f: &PyFn, call: &CallSite) -> Target {
        match call.kind {
            CallKind::Indirect => Target::Indirect,
            CallKind::Direct => self.resolve_direct(f, &call.callee),
            CallKind::Method | CallKind::Operator | CallKind::Macro => {
                let recv = call.receiver.as_deref().unwrap_or("");
                self.resolve_method(f, recv, &call.callee, call.kind == CallKind::Operator)
            }
        }
    }

    fn resolve_direct(&self, f: &PyFn, name: &str) -> Target {
        // A function the function itself defines, or one around it.
        let found = self.resolve_path(f, &[name]);
        let nested = found.iter().any(|x| matches!(x, Found::Funcs(_)))
            && f.info.scope.defs.iter().any(|d| d.ends_with(&format!(".{name}")) && !d.contains(".<"));
        let _ = nested;
        // A value the function binds hides the module's names (a nested `def`
        // is one of its bindings, and was found above).
        let nested_def = {
            let mut chain: Vec<&str> = vec![f.info.qual.as_str()];
            chain.extend(f.info.outer.iter().rev().map(String::as_str));
            chain.iter().any(|o| self.defs.contains_key(&(f.file.as_str(), format!("{o}.{name}").as_str())))
        };
        let imported_locally = f
            .info
            .scope
            .imports
            .iter()
            .any(|i| i.local == name && i.owner.as_deref().is_some_and(|o| o == f.info.qual || f.info.outer.iter().any(|x| x == o)));
        if !nested_def && !imported_locally && self.binds_value(f, name) {
            return Target::Indirect;
        }
        let only_values = !found.is_empty() && found.iter().all(|x| matches!(x, Found::Var(..)));
        if only_values {
            return Target::Indirect;
        }
        if let Some(t) = self.found_target(found, name) {
            return t;
        }
        // A name an import brings from a module the repository does not hold.
        let chain: Vec<&str> = std::iter::once(f.info.qual.as_str()).chain(f.info.outer.iter().rev().map(String::as_str)).collect();
        let imp = f
            .info
            .scope
            .imports
            .iter()
            .filter(|i| !i.star && i.local == name)
            .find(|i| i.owner.is_none() || chain.contains(&i.owner.as_deref().unwrap_or("")));
        if let Some(i) = imp {
            let path = match &i.member {
                Some(m) if i.module.ends_with('.') => format!("{}{m}", i.module),
                Some(m) => format!("{}.{m}", i.module),
                None => i.module.clone(),
            };
            return Target::External(path);
        }
        if BUILTINS.contains(&name) {
            return Target::External(name.to_string());
        }
        Target::External(name.to_string())
    }

    fn resolve_method(&self, f: &PyFn, recv: &str, name: &str, operator: bool) -> Target {
        let ty = self.type_of(f, recv, 0);
        match ty {
            Typed::Instance(cf, cq) | Typed::ClassObj(cf, cq) => {
                let (found, unresolved_base) = self.find_method(&cf, &cq, name, 0);
                if !found.is_empty() {
                    return target(found);
                }
                if let Some(c) = self.class(&cf, &cq) {
                    if c.attrs.iter().any(|(a, _)| a == name) {
                        return Target::Indirect;
                    }
                }
                if unresolved_base || operator {
                    Target::External(format!("{cq}.{name}"))
                } else {
                    Target::External(format!("{cq}.{name}"))
                }
            }
            Typed::Super(cf, cq) => {
                let Some(c) = self.class(&cf, &cq) else { return Target::External(name.to_string()) };
                for base in &c.bases {
                    if let Some((bf, bq)) = self.class_of_path(&cf, &annotation_core(base), 0) {
                        let (found, _) = self.find_method(&bf, &bq, name, 0);
                        if !found.is_empty() {
                            return target(found);
                        }
                    }
                }
                Target::External(format!("{cq}.super.{name}"))
            }
            Typed::Module(files) => {
                let mut found: Vec<Found> = Vec::new();
                for mf in &files {
                    found.extend(self.lookup_in_module(mf, name, 0));
                }
                self.found_target(found, name).unwrap_or_else(|| Target::External(format!("{}.{name}", recv)))
            }
            Typed::External(p) => Target::External(format!("{p}.{name}")),
            Typed::Namespace(ns) => Target::External(format!("{ns}.{name}")),
            Typed::Unknown => {
                // An import the repository does not hold: its calls are external,
                // named by the module the import says, not by the alias.
                if let Some(parts) = dotted(recv) {
                    if !self.binds_value(f, parts[0]) || self.imported_here(f, parts[0]) {
                        let chain: Vec<&str> =
                            std::iter::once(f.info.qual.as_str()).chain(f.info.outer.iter().map(String::as_str)).collect();
                        let imp = f
                            .info
                            .scope
                            .imports
                            .iter()
                            .filter(|i| !i.star && i.local == parts[0])
                            .find(|i| i.owner.is_none() || chain.contains(&i.owner.as_deref().unwrap_or("")));
                        if let Some(i) = imp {
                            if self.resolve_path(f, &parts[..1]).is_empty() {
                                let base = match &i.member {
                                    Some(m) => format!("{}.{m}", i.module.trim_end_matches('.')),
                                    // `import a.b.c` binds `a`: the rest of the path is the attribute chain.
                                    None if i.module.starts_with(&format!("{}.", i.local)) || i.module == i.local => i.local.clone(),
                                    None => i.module.clone(),
                                };
                                let rest: Vec<&str> = parts[1..].to_vec();
                                let mut path = vec![base.as_str()];
                                path.extend(rest);
                                return Target::External(format!("{}.{name}", path.join(".")));
                            }
                        }
                    }
                }
                if operator {
                    return Target::External(name.to_string());
                }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::complexity::go_calls::GoModules;
    use crate::complexity::model::{model_add_scanned_py, Model, Target};
    use crate::complexity::scan::scan_file_full;
    use crate::complexity::Grammar;
    use crate::ontology::Iri;
    use std::collections::BTreeSet as Set;

    /// A model of Python files; a function's IRI says its file and qualified
    /// name, so a target reads back as text.
    fn build(files: &[(&str, &str)]) -> Model {
        let mut attached = Vec::new();
        let mut scopes = Vec::new();
        for (path, src) in files {
            let out = scan_file_full(path, src.as_bytes(), Grammar::Python);
            scopes.extend(out.py_scope.map(|s| (path.to_string(), s)));
            let mut seen: Vec<String> = Vec::new();
            for f in out.facts {
                let q = f.py.as_ref().map(|p| p.qual.clone()).unwrap_or_else(|| f.name.clone());
                // Two definitions of one name in a file are told apart by their line.
                let iri = if seen.contains(&q) { format!("urn:t:{path}#{q}~L{}", f.name_line) } else { format!("urn:t:{path}#{q}") };
                seen.push(q);
                attached.push((Iri::new(iri), f));
            }
        }
        let mut m = Model::default();
        model_add_scanned_py(&mut m, attached, &Set::new(), &GoModules::default(), &PyFiles(scopes));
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

    /// What each call in `caller` (`file#qual`) resolves to, in source order.
    fn calls(m: &Model, caller: &str) -> Vec<String> {
        let i = m.index_of(&format!("urn:t:{caller}")).unwrap_or_else(|| panic!("no function {caller}"));
        m.fns[i].defs[0].targets.iter().map(|t| show(m, t)).collect()
    }

    #[test]
    fn a_bare_call_is_the_function_of_the_module_a_builtin_is_external() {
        let m = build(&[("a.py", "def run(xs):\n    helper()\n    return len(xs)\n\ndef helper():\n    pass\n")]);
        assert_eq!(calls(&m, "a.py#run"), vec!["a.py#helper", "external len"]);
    }

    #[test]
    fn a_nested_function_is_called_by_its_name_inside_its_function_only() {
        let m = build(&[
            ("a.py", "def outer():\n    def inner():\n        return 1\n    return inner()\n\ndef other():\n    inner()\n"),
            ("b.py", "def inner():\n    pass\n"),
        ]);
        assert_eq!(calls(&m, "a.py#outer"), vec!["a.py#outer.inner"]);
        assert_eq!(calls(&m, "a.py#other"), vec!["external inner"], "not b's inner: nothing imports it");
    }

    #[test]
    fn a_name_the_function_binds_is_a_value_not_the_module_function() {
        let m = build(&[("a.py", "def run(cb, items):\n    cb()\n    for helper in items:\n        helper()\n\ndef cb():\n    pass\n\ndef helper():\n    pass\n")]);
        assert_eq!(calls(&m, "a.py#run"), vec!["indirect", "indirect"]);
    }

    #[test]
    fn an_imported_name_is_the_function_of_the_module_it_comes_from() {
        let m = build(&[
            ("pkg/__init__.py", ""),
            ("pkg/a.py", "from .util import helper\nfrom .util import helper as h\nfrom . import util\nimport pkg.util as u\n\ndef run():\n    helper()\n    h()\n    util.helper()\n    u.helper()\n"),
            ("pkg/util.py", "def helper():\n    pass\n"),
            ("pkg/other.py", "def helper():\n    pass\n"),
        ]);
        let h = "pkg/util.py#helper";
        assert_eq!(calls(&m, "pkg/a.py#run"), vec![h, h, h, h], "not pkg/other.py's helper");
    }

    #[test]
    fn an_absolute_import_finds_its_module_under_any_source_root() {
        let m = build(&[
            ("src/pkg/a.py", "from pkg.util import helper\nimport pkg.util\n\ndef run():\n    helper()\n    pkg.util.helper()\n"),
            ("src/pkg/util.py", "def helper():\n    pass\n"),
            ("src/pkg/__init__.py", ""),
            ("src/other/util.py", "def helper():\n    pass\n"),
        ]);
        let h = "src/pkg/util.py#helper";
        assert_eq!(calls(&m, "src/pkg/a.py#run"), vec![h, h]);
    }

    #[test]
    fn a_name_re_exported_by_a_package_is_found_through_it() {
        let m = build(&[
            ("pkg/__init__.py", "from .core import helper\nfrom .shapes import *\n"),
            ("pkg/core.py", "def helper():\n    pass\n"),
            ("pkg/shapes.py", "def draw():\n    pass\n"),
            ("elsewhere.py", "def helper():\n    pass\n\ndef draw():\n    pass\n"),
            ("app.py", "from pkg import helper, draw\nimport pkg\n\ndef run():\n    helper()\n    draw()\n    pkg.helper()\n"),
        ]);
        assert_eq!(calls(&m, "app.py#run"), vec!["pkg/core.py#helper", "pkg/shapes.py#draw", "pkg/core.py#helper"]);
    }

    const CLIENT: (&str, &str) = ("pkg/client.py", "class Client:\n    def do(self): pass\n");
    const OTHER: (&str, &str) = ("pkg/other.py", "class Other:\n    def do(self): pass\n");

    #[test]
    fn a_method_on_an_annotated_parameter_is_the_method_of_its_class() {
        let m = build(&[
            CLIENT,
            OTHER,
            (
                "pkg/use.py",
                "from typing import Optional\nfrom .client import Client\nfrom . import client as cl\n\ndef a(c: Client):\n    c.do()\n\ndef b(c: Optional[Client]):\n    c.do()\n\ndef c(c: 'Client'):\n    c.do()\n\ndef d(c: cl.Client):\n    c.do()\n\ndef e(c: Client | None = None):\n    c.do()\n",
            ),
        ]);
        let c = "pkg/client.py#Client.do";
        for f in ["a", "b", "c", "d", "e"] {
            assert_eq!(calls(&m, &format!("pkg/use.py#{f}")), vec![c], "{f}");
        }
    }

    #[test]
    fn a_local_is_typed_by_what_is_assigned_to_it_when_every_assignment_agrees() {
        let m = build(&[
            CLIENT,
            OTHER,
            (
                "pkg/use.py",
                "from .client import Client\nfrom .other import Other\n\ndef make() -> Client:\n    return Client()\n\ndef a():\n    x = Client()\n    x.do()\n\ndef b():\n    x = make()\n    x.do()\n\ndef c(flag):\n    x = Client()\n    if flag:\n        x = Other()\n    x.do()\n\ndef d():\n    x: Client = unknown()\n    x.do()\n",
            ),
        ]);
        let c = "pkg/client.py#Client.do";
        let both = "one of [pkg/client.py#Client.do, pkg/other.py#Other.do]";
        assert_eq!(calls(&m, "pkg/use.py#a"), vec!["external Client", c], "Client has no __init__ in the repository");
        assert_eq!(calls(&m, "pkg/use.py#b"), vec!["pkg/use.py#make", c]);
        assert_eq!(calls(&m, "pkg/use.py#c").last().map(String::as_str), Some(both), "two classes: candidates");
        assert_eq!(calls(&m, "pkg/use.py#d"), vec!["external unknown", c], "the annotation types it");
    }

    #[test]
    fn an_attribute_of_self_has_the_type_the_class_gives_it() {
        let m = build(&[
            CLIENT,
            OTHER,
            (
                "pkg/use.py",
                "from .client import Client\nfrom .other import Other\n\nclass Holder:\n    named: Other\n\n    def __init__(self):\n        self.client = Client()\n        self.mixed = Client()\n\n    def reset(self):\n        self.mixed = Other()\n\n    def run(self):\n        self.client.do()\n        self.named.do()\n        self.mixed.do()\n",
            ),
        ]);
        let both = "one of [pkg/client.py#Client.do, pkg/other.py#Other.do]";
        assert_eq!(
            calls(&m, "pkg/use.py#Holder.run"),
            vec!["pkg/client.py#Client.do", "pkg/other.py#Other.do", both],
            "an attribute with two different types has neither"
        );
    }

    #[test]
    fn a_value_whose_type_the_source_does_not_state_keeps_its_candidates() {
        let m = build(&[
            CLIENT,
            OTHER,
            ("pkg/use.py", "def run(x):\n    x.do()\n    x.nothing()\n    other().go()\n"),
        ]);
        let both = "one of [pkg/client.py#Client.do, pkg/other.py#Other.do]";
        assert_eq!(calls(&m, "pkg/use.py#run"), vec![both, "external *.nothing", "external *.go", "external other"]);
    }

    #[test]
    fn two_imports_or_two_definitions_of_one_name_are_ambiguous() {
        let m = build(&[
            ("a.py", "def helper():\n    pass\n"),
            ("b.py", "def helper():\n    pass\n"),
            ("use.py", "try:\n    from a import helper\nexcept ImportError:\n    from b import helper\n\nif FLAG:\n    def cond(): pass\nelse:\n    def cond(): pass\n\ndef run():\n    helper()\n    cond()\n"),
        ]);
        assert_eq!(calls(&m, "use.py#run"), vec!["one of [a.py#helper, b.py#helper]", "one of [use.py#cond, use.py#cond~L9]"]);
    }

    #[test]
    fn a_closure_inside_a_method_uses_the_methods_self() {
        let m = build(&[(
            "a.py",
            "class K:\n    def target(self): pass\n    def run(self):\n        def inner():\n            self.target()\n        inner()\n        return lambda: self.target()\n",
        )]);
        assert_eq!(calls(&m, "a.py#K.run.inner"), vec!["a.py#K.target"]);
        assert_eq!(calls(&m, "a.py#K.run"), vec!["a.py#K.run.inner", "a.py#K.target"]);
    }

    /// `import json` is the top-level module, never `flask/json/__init__.py`:
    /// a package directory is not a source root.
    #[test]
    fn an_absolute_import_is_found_only_under_a_directory_that_is_not_a_package() {
        let m = build(&[
            ("src/flask/__init__.py", ""),
            ("src/flask/json/__init__.py", "import json as _json\n\ndef dump(o):\n    return _json.dump(o)\n"),
            ("lib/json/__init__.py", "def dump(o):\n    pass\n"),
        ]);
        assert_eq!(calls(&m, "src/flask/json/__init__.py#dump"), vec!["lib/json/__init__.py#dump"], "lib/ is a root, src/flask/ is a package");
        let m = build(&[
            ("src/flask/__init__.py", ""),
            ("src/flask/json/__init__.py", "import json as _json\n\ndef dump(o):\n    return _json.dump(o)\n"),
        ]);
        assert_eq!(calls(&m, "src/flask/json/__init__.py#dump"), vec!["external json.dump"]);
    }

    #[test]
    fn a_module_imported_inside_a_function_is_that_module() {
        let m = build(&[
            ("pkg/__init__.py", ""),
            ("pkg/db.py", "def init_app(app):\n    pass\n"),
            ("pkg/main.py", "def create(app):\n    from . import db\n    db.init_app(app)\n    import pkg.db as other\n    other.init_app(app)\n"),
            ("pkg/elsewhere.py", "def init_app(app):\n    pass\n"),
        ]);
        assert_eq!(calls(&m, "pkg/main.py#create"), vec!["pkg/db.py#init_app", "pkg/db.py#init_app"]);
    }

    #[test]
    fn a_module_level_value_has_the_type_the_module_gives_it() {
        let m = build(&[
            CLIENT,
            OTHER,
            ("pkg/state.py", "from .client import Client\nfrom .other import Other\n\nclient = Client()\ntyped: Client = make()\nmixed = Client()\nmixed = Other()\n"),
            ("pkg/use.py", "from .state import client, typed, mixed\nfrom . import state\n\ndef run():\n    client.do()\n    typed.do()\n    mixed.do()\n    state.client.do()\n    client()\n"),
        ]);
        let c = "pkg/client.py#Client.do";
        let both = "one of [pkg/client.py#Client.do, pkg/other.py#Other.do]";
        assert_eq!(calls(&m, "pkg/use.py#run"), vec![c, c, both, c, "indirect"]);
    }

    #[test]
    fn a_generic_base_or_annotation_is_the_class_without_its_type_arguments() {
        let m = build(&[(
            "a.py",
            "from typing import Generic, TypeVar\nT = TypeVar('T')\n\nclass Base(Generic[T]):\n    def fail(self): pass\n\nclass Child(Base[int]):\n    def run(self, other: Base[str]):\n        self.fail()\n        other.fail()\n",
        )]);
        assert_eq!(calls(&m, "a.py#Child.run"), vec!["a.py#Base.fail", "a.py#Base.fail"]);
    }

    #[test]
    fn two_imports_that_bind_one_package_name_are_one_package() {
        let m = build(&[
            ("src/pkg/__init__.py", "from .term import bar as bar\n"),
            ("src/pkg/term.py", "def bar():\n    pass\n"),
            ("src/pkg/_impl.py", ""),
            ("tests/t.py", "import pkg\nimport pkg._impl\n\ndef run():\n    pkg.bar()\n"),
        ]);
        assert_eq!(calls(&m, "tests/t.py#run"), vec!["src/pkg/term.py#bar"]);
    }

    #[test]
    fn the_result_of_a_method_and_a_property_have_their_annotated_types() {
        let m = build(&[
            CLIENT,
            (
                "pkg/use.py",
                "from .client import Client\n\nclass Holder:\n    def make(self) -> Client:\n        return Client()\n\n    def me(self) -> 'Holder':\n        return self\n\n    def again(self) -> Self:\n        return self\n\n    @property\n    def client(self) -> Client:\n        return Client()\n\n    def run(self):\n        self.make().do()\n        self.me().make()\n        self.again().make()\n        self.client.do()\n",
            ),
        ]);
        let c = "pkg/client.py#Client.do";
        assert_eq!(
            calls(&m, "pkg/use.py#Holder.run").iter().filter(|x| x.ends_with(".do") || x.ends_with(".make")).cloned().collect::<Vec<_>>(),
            // the call to `make` inside the first line, then `make` through `me()` and `again()`
            vec![c, "pkg/use.py#Holder.make", "pkg/use.py#Holder.make", "pkg/use.py#Holder.make", c].iter().map(|s| s.to_string()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_name_defined_in_one_branch_and_imported_in_another_is_both() {
        let m = build(&[
            ("pkg/__init__.py", ""),
            ("pkg/win.py", "def stream():\n    pass\n"),
            ("pkg/compat.py", "if WIN:\n    from .win import stream\nelse:\n    def stream():\n        pass\n\ndef run():\n    stream()\n"),
        ]);
        assert_eq!(calls(&m, "pkg/compat.py#run"), vec!["one of [pkg/compat.py#stream, pkg/win.py#stream]"]);
    }

    /// The rule `find_module` keeps for an absolute module, written as a scan of
    /// every file: the reference the resolver's lookups are checked against.
    fn find_module_by_scan(files: &[&str], module: &str) -> Vec<String> {
        let seg = module.replace('.', "/");
        if seg.is_empty() {
            return Vec::new();
        }
        let (a, b) = (format!("{seg}.py"), format!("{seg}/__init__.py"));
        let under_a_root = |f: &str| -> bool {
            let tail = if f.ends_with(&a) { &a } else { &b };
            let prefix = f[..f.len() - tail.len()].trim_end_matches('/');
            prefix.is_empty() || !files.contains(&format!("{prefix}/__init__.py").as_str())
        };
        let mut sorted: Vec<&str> = files.to_vec();
        sorted.sort();
        let hits: Vec<&str> = sorted
            .into_iter()
            .filter(|f| (*f == a || f.ends_with(&format!("/{a}")) || *f == b || f.ends_with(&format!("/{b}"))) && under_a_root(f))
            .collect();
        let min = hits.iter().map(|f| f.len()).min();
        hits.into_iter().filter(|f| Some(f.len()) == min).map(str::to_string).collect()
    }

    /// The rule `is_namespace` keeps, written as a scan of every file.
    fn is_namespace_by_scan(files: &[&str], dotted: &str) -> bool {
        let seg = dotted.replace('.', "/");
        files.iter().any(|f| f.starts_with(&format!("{seg}/")) || f.contains(&format!("/{seg}/")))
    }

    /// Finding a module and telling a namespace directory are lookups, not scans
    /// of every file, and they answer exactly as the scans do: every root, the
    /// nearest root, a package that is not a root, `x.py` beside `x/__init__.py`,
    /// a module named `__init__`, namespace directories at any depth.
    #[test]
    fn module_and_namespace_lookups_answer_as_a_scan_of_every_file_does() {
        let files = [
            "a.py",
            "__init__.py",
            "__init__/__init__.py",
            "x/__init__/__init__.py",
            "util.py",
            "pkg/__init__.py",
            "pkg/util.py",
            "pkg/util/__init__.py",
            "pkg/sub/__init__.py",
            "pkg/sub/deep.py",
            "src/pkg/__init__.py",
            "src/pkg/util.py",
            "src/other/util.py",
            "src/flask/__init__.py",
            "src/flask/json/__init__.py",
            "lib/json/__init__.py",
            "dist-a/src/ns/a/mod.py",
            "dist-b/src/ns/b/user.py",
            "deep/a/b/__init__.py",
            "deep/a/b/c/d.py",
            "a/b.py",
            "c/a/b.py",
            // `m` is a package under one root and a module under another, at
            // paths of one length: both are found, in path order.
            "a/m/__init__.py",
            "zzzzzzzzzz/m.py",
            "tests/t.py",
        ];
        let scopes = PyFiles(files.iter().map(|f| (f.to_string(), Arc::new(PyScope::default()))).collect());
        let r = PyResolver::new(&[], &scopes);
        // Every dotted tail of every path, as a module and as a namespace, and
        // names no file has.
        let mut names: Set<String> = ["", "nope", "pkg.nope", "__init__", "a.b.c.d", "ns.c", "src", "json"].iter().map(|s| s.to_string()).collect();
        for f in files {
            let stem = f.strip_suffix("/__init__.py").or_else(|| f.strip_suffix(".py")).unwrap_or(f);
            let parts: Vec<&str> = stem.split('/').collect();
            for i in 0..parts.len() {
                for j in i + 1..=parts.len() {
                    names.insert(parts[i..j].join("."));
                }
            }
        }
        let mut found_some = 0;
        let mut namespaces = 0;
        for n in &names {
            let want = find_module_by_scan(&files, n);
            found_some += usize::from(!want.is_empty());
            assert_eq!(r.find_module("", n), want, "find_module({n:?})");
            let ns = is_namespace_by_scan(&files, n);
            namespaces += usize::from(ns);
            assert_eq!(r.is_namespace(n), ns, "is_namespace({n:?})");
        }
        // The fixture reaches both answers of both lookups.
        assert!(found_some > 10 && found_some < names.len(), "{found_some} of {}", names.len());
        assert!(namespaces > 10 && namespaces < names.len(), "{namespaces} of {}", names.len());
    }

    /// `opentelemetry` is a directory shared by many distributions, with no
    /// `__init__.py`: `import a.b.c` still reaches the module.
    #[test]
    fn a_namespace_package_leads_to_the_module_under_it() {
        let m = build(&[
            ("dist-a/src/ns/a/mod.py", "def f():\n    pass\n"),
            ("dist-b/src/ns/b/user.py", "import ns.a.mod\n\ndef run():\n    ns.a.mod.f()\n"),
        ]);
        assert_eq!(calls(&m, "dist-b/src/ns/b/user.py#run"), vec!["dist-a/src/ns/a/mod.py#f"]);
    }

    #[test]
    fn a_standard_library_or_third_party_module_is_external() {
        let m = build(&[("a.py", "import os\nfrom json import dumps\n\ndef run():\n    os.path.join('a')\n    dumps({})\n")]);
        assert_eq!(calls(&m, "a.py#run"), vec!["external os.path.join", "external json.dumps"]);
    }

    #[test]
    fn calling_a_class_runs_its_init_found_through_its_bases() {
        let m = build(&[(
            "a.py",
            "class Base:\n    def __init__(self):\n        pass\n\nclass Child(Base):\n    pass\n\nclass Plain:\n    pass\n\ndef run():\n    Base()\n    Child()\n    Plain()\n",
        )]);
        assert_eq!(calls(&m, "a.py#run"), vec!["a.py#Base.__init__", "a.py#Base.__init__", "external Plain"]);
    }

    #[test]
    fn self_and_super_and_a_class_name_reach_methods_through_the_class_and_its_bases() {
        let m = build(&[(
            "a.py",
            "class Base:\n    def a(self): pass\n    def b(self): pass\n    @staticmethod\n    def s(): pass\n\nclass K(Base):\n    def b(self): pass\n    def run(self):\n        self.a()\n        self.b()\n        super().b()\n        K.s()\n        Base.s()\n        self.missing()\n",
        )]);
        assert_eq!(
            calls(&m, "a.py#K.run"),
            vec!["a.py#Base.a", "a.py#K.b", "a.py#Base.b", "external super", "a.py#Base.s", "a.py#Base.s", "external K.missing"]
        );
    }
}
