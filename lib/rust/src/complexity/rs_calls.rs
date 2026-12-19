//! # Rust call resolution
//!
//! What a Rust call names, read from the module system and from what the source
//! writes, and nothing it does not. A call links to one repository function only
//! when the source says which: a name the function or its module defines, a name
//! `use` brings (globs and re-exports followed, `crate`, `self`, `super`, a
//! workspace crate by its name), an associated function of a type the path
//! names (`Foo::new`, `Self::helper`), a method of the type `self`, a typed
//! parameter, a field, a `let` annotation, a struct literal or a call with a
//! written return type is. A method of a generic parameter, `impl Trait` or
//! `dyn Trait` names the methods of that name that the repository's impls of the
//! trait have, as candidates, and links to none, even when there is one. A name
//! nothing in the repository defines is external.
//!
//! Rust is statically dispatched but not statically named: a trait method call
//! runs the impl of the receiver's type, and the text of the call does not say
//! the type. The edge is what the source says the call names.

use super::engine::{CallKind, CallSite};
use super::model::Target;
use super::rs_scan::{RsFnInfo, RsKind, RsScope, RsTy};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

/// A crate of the repository: the name `use` writes for it and the files that
/// are its roots (a library, a binary, an integration test).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsCrate {
    pub name: String,
    pub dir: String,
    pub roots: Vec<String>,
}

impl RsCrate {
    /// A crate from its `Cargo.toml`: the library's name (`-` is `_`), and the
    /// standard roots plus any path the manifest names.
    pub fn from_cargo_toml(dir: &str, text: &str, files: &[String]) -> Option<RsCrate> {
        let mut section = String::new();
        let mut package = None;
        let mut lib_name = None;
        let mut paths: Vec<String> = Vec::new();
        for line in text.lines() {
            let l = line.trim();
            if l.starts_with('[') {
                section = l.trim_matches(|c| c == '[' || c == ']').trim().to_string();
                continue;
            }
            let Some((k, v)) = l.split_once('=') else { continue };
            let (k, v) = (k.trim(), v.trim().trim_matches('"'));
            match (section.as_str(), k) {
                ("package", "name") => package = Some(v.to_string()),
                ("lib", "name") => lib_name = Some(v.to_string()),
                ("lib" | "bin", "path") => paths.push(v.to_string()),
                _ => {}
            }
        }
        let name = lib_name.or(package)?.replace('-', "_");
        let join = |tail: &str| if dir.is_empty() { tail.to_string() } else { format!("{dir}/{tail}") };
        let mut roots: Vec<String> = Vec::new();
        for r in ["src/lib.rs", "src/main.rs", "build.rs"] {
            roots.push(join(r));
        }
        roots.extend(paths.iter().map(|p| join(p.trim_start_matches("./"))));
        let prefixes = ["src/bin/", "tests/", "benches/", "examples/"].map(join);
        for f in files {
            // a file directly in tests/, benches/, examples/, src/bin/, or `dir/main.rs` of one
            for p in &prefixes {
                if let Some(rest) = f.strip_prefix(p.as_str()) {
                    if rest.ends_with(".rs") && !rest.contains('/') || rest.ends_with("/main.rs") && rest.matches('/').count() == 1 {
                        roots.push(f.clone());
                    }
                }
            }
        }
        roots.sort();
        roots.dedup();
        Some(RsCrate { name, dir: dir.to_string(), roots })
    }
}

/// The scope of every Rust file of the repository, by path, and its crates.
#[derive(Debug, Clone, Default)]
pub struct RsFiles {
    pub scopes: Vec<(String, Arc<RsScope>)>,
    pub crates: Vec<RsCrate>,
}

/// A Rust function as the resolver needs to see it.
pub struct RsFn {
    /// Index in the model.
    pub idx: usize,
    pub file: String,
    pub name: String,
    pub info: RsFnInfo,
}

type ModId = usize;

#[derive(Debug, Clone)]
struct Module {
    file: String,
    /// The inline modules of the file around it.
    mod_path: Vec<String>,
    parent: Option<ModId>,
    crate_ix: usize,
}

/// A type the repository defines: (file, module path, name).
type TypeRef = (String, Vec<String>, String);

/// What a name stands for.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Ent {
    Module(ModId),
    /// The functions of that name.
    Fn(Vec<usize>),
    Type(TypeRef),
    /// An enum variant, a tuple struct: a constructor, no function.
    Ctor,
    Value,
    /// Outside the repository, by its path.
    External(String),
}

pub struct RsResolver<'a> {
    files: BTreeMap<&'a str, &'a Arc<RsScope>>,
    crates: &'a [RsCrate],
    mods: Vec<Module>,
    /// (file, inline module path) → the modules it is.
    mod_of: HashMap<(String, Vec<String>), Vec<ModId>>,
    /// crate name → root module of the library (or of its only root).
    crate_root: HashMap<String, Vec<ModId>>,
    /// (file, qual) → model indices.
    defs: HashMap<(&'a str, &'a str), Vec<usize>>,
    by_idx: HashMap<usize, &'a RsFn>,
    methods_by_name: HashMap<&'a str, Vec<usize>>,
    depth: std::cell::Cell<usize>,
    memo: std::cell::RefCell<HashMap<(usize, String), Typed>>,
    working: std::cell::RefCell<HashSet<(usize, String)>>,
    /// Type → its impls, trait → the impls of it: (file, impl index). A type
    /// outside the repository is keyed by its last segment with an empty file.
    impls_of: std::cell::OnceCell<(ImplIndex, ImplIndex)>,
    /// How many (module, name, depth) lookups were worked out, not answered
    /// from memory.
    lookups_computed: std::cell::Cell<usize>,
    /// What `lookup` answered for (module, name, depth): the same question
    /// gets the same answer, so it is worked out once.
    lookup_memo: std::cell::RefCell<HashMap<(ModId, String, usize), Vec<Ent>>>,
}

type ImplIndex = HashMap<TypeRef, Vec<(String, usize)>>;

/// What the source says a value is.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Typed {
    /// A struct or enum of the repository.
    Adt(TypeRef),
    /// `T: Tr`, `impl Tr`, `dyn Tr`: the traits it is bound by.
    Bound(Vec<TypeRef>),
    /// `Box<T>`, `Rc<T>`, `Arc<T>`: a method not of the wrapper is `T`'s.
    Wrapped(String, Box<Typed>),
    /// A type outside the repository, with its arguments.
    Ext(String, Vec<Typed>),
    /// What calling an `async fn` gives: a future of what it returns.
    Future(Box<Typed>),
    Unknown,
}

/// Methods a smart pointer has of its own (or through a trait every type has).
const WRAPPER_METHODS: &[&str] = &[
    "clone", "as_ref", "as_mut", "borrow", "borrow_mut", "downgrade", "upgrade", "into_inner", "get_mut", "make_mut", "ptr_eq",
    "strong_count", "weak_count", "try_unwrap", "leak", "into_raw", "as_ptr", "deref", "deref_mut", "to_owned", "into", "eq", "ne",
    "cmp", "partial_cmp", "hash", "fmt", "to_string", "default",
    // Pin's own
    "get_ref", "set", "into_ref", "map_unchecked", "map_unchecked_mut", "get_unchecked_mut", "project", "project_ref",
];
/// What `Option<T>` and `Result<T, E>` give back as `T`.
const UNWRAPS: &[&str] = &["unwrap", "expect", "unwrap_or", "unwrap_or_else", "unwrap_or_default", "unwrap_unchecked"];
/// Type names every module sees.
const PRELUDE_TYPES: &[&str] = &["Option", "Result", "Vec", "String", "Box", "Rc", "Arc", "HashMap", "HashSet", "BTreeMap", "BTreeSet", "VecDeque", "Cell", "RefCell", "Mutex", "RwLock", "Path", "PathBuf", "OsString", "OsStr", "str", "u8", "u16", "u32", "u64", "u128", "usize", "i8", "i16", "i32", "i64", "i128", "isize", "f32", "f64", "bool", "char"];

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

fn join_path(dir: &str, tail: &str) -> String {
    if dir.is_empty() {
        tail.to_string()
    } else {
        format!("{dir}/{tail}")
    }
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

fn qual_of(mod_path: &[String], name: &str) -> String {
    mod_path.iter().map(String::as_str).chain(std::iter::once(name)).collect::<Vec<_>>().join("::")
}

impl<'a> RsResolver<'a> {
    pub fn new(fns: &'a [RsFn], files: &'a RsFiles) -> Self {
        let mut map: BTreeMap<&'a str, &'a Arc<RsScope>> = BTreeMap::new();
        for (path, scope) in &files.scopes {
            map.insert(path.as_str(), scope);
        }
        for f in fns {
            map.entry(f.file.as_str()).or_insert(&f.info.scope);
        }
        let mut r = RsResolver {
            files: map,
            crates: &files.crates,
            mods: Vec::new(),
            mod_of: HashMap::new(),
            crate_root: HashMap::new(),
            defs: HashMap::new(),
            by_idx: HashMap::new(),
            methods_by_name: HashMap::new(),
            depth: std::cell::Cell::new(0),
            memo: Default::default(),
            working: Default::default(),
            impls_of: Default::default(),
            lookups_computed: Default::default(),
            lookup_memo: Default::default(),
        };
        for f in fns {
            r.defs.entry((f.file.as_str(), f.info.qual.as_str())).or_default().push(f.idx);
            r.by_idx.insert(f.idx, f);
            if f.info.impl_idx.is_some() || f.info.trait_name.is_some() {
                r.methods_by_name.entry(f.name.as_str()).or_default().push(f.idx);
            }
        }
        r.build_modules();
        r
    }

    // ---- the module tree -----------------------------------------------------------

    fn build_modules(&mut self) {
        for (ci, c) in self.crates.iter().enumerate() {
            for root in &c.roots {
                if !self.files.contains_key(root.as_str()) {
                    continue;
                }
                let id = self.add_module(root, Vec::new(), None, ci, true);
                // the library answers to the crate's name; a binary or a test is its own world
                if root.ends_with("lib.rs") {
                    self.crate_root.entry(c.name.clone()).or_default().push(id);
                }
                // a root's modules are beside it (`src/lib.rs` → `src/x.rs`, `tests/t.rs` → `tests/x.rs`)
                self.expand(id, root, &[], &format!("{}/", dir_of(root)));
            }
        }
        // A file no crate reaches (a script, a fixture, a repository without a
        // Cargo.toml) is a root of its own: its names are still its names.
        let orphans: Vec<String> = self.files.keys().filter(|f| !self.mod_of.contains_key(&(f.to_string(), Vec::new()))).map(|f| f.to_string()).collect();
        for file in orphans {
            if self.mod_of.contains_key(&(file.clone(), Vec::new())) {
                continue; // reached as a module of an earlier orphan
            }
            let id = self.add_module(&file, Vec::new(), None, usize::MAX, true);
            self.expand(id, &file, &[], &format!("{}/", dir_of(&file)));
        }
    }

    fn add_module(&mut self, file: &str, mod_path: Vec<String>, parent: Option<ModId>, crate_ix: usize, root: bool) -> ModId {
        let id = self.mods.len();
        self.mod_of.entry((file.to_string(), mod_path.clone())).or_default().push(id);
        let _ = root;
        self.mods.push(Module { file: file.to_string(), mod_path, parent, crate_ix });
        id
    }

    /// The children of module `id` (in `file`, at inline path `mod_path`): their files are under `dir`.
    fn expand(&mut self, id: ModId, file: &str, mod_path: &[String], dir: &str) {
        let Some(scope) = self.files.get(file).map(|s| (*s).clone()) else { return };
        for m in scope.mods.iter().filter(|m| m.parent == mod_path) {
            let mut inner = mod_path.to_vec();
            inner.push(m.name.clone());
            if m.inline {
                let child = self.add_module(file, inner.clone(), Some(id), self.mods[id].crate_ix, false);
                let sub = join_path(dir.trim_end_matches('/'), &m.name);
                self.expand(child, file, &inner, &format!("{sub}/"));
                continue;
            }
            let base = dir.trim_end_matches('/');
            let candidates: Vec<String> = match &m.path_attr {
                Some(p) => vec![normalize(&join_path(dir_of(file), p))],
                None => vec![join_path(base, &format!("{}.rs", m.name)), join_path(base, &format!("{}/mod.rs", m.name))],
            };
            let Some(target) = candidates.into_iter().find(|c| self.files.contains_key(c.as_str())) else { continue };
            // a cycle through #[path] would not end
            if self.mods.iter().any(|x| x.file == target && x.parent == Some(id)) {
                continue;
            }
            let child = self.add_module(&target, Vec::new(), Some(id), self.mods[id].crate_ix, false);
            self.expand(child, &target, &[], &children_dir(&target));
        }
    }

    /// The modules a function's file and inline path are.
    fn ctx(&self, file: &str, mod_path: &[String]) -> Vec<ModId> {
        self.mod_of.get(&(file.to_string(), mod_path.to_vec())).cloned().unwrap_or_default()
    }

    fn scope(&self, m: ModId) -> Option<&'a Arc<RsScope>> {
        self.files.get(self.mods[m].file.as_str()).copied()
    }

    fn root_of(&self, m: ModId) -> ModId {
        let mut cur = m;
        while let Some(p) = self.mods[cur].parent {
            cur = p;
        }
        cur
    }

    /// The type a path written in `file`, inside inline modules `mod_path`,
    /// names: `(file, inline module path, name)` of its declaration, when
    /// exactly one answers to it (`use`s, globs, `crate::`, `super::`, the
    /// workspace's crates followed as calls are).
    pub fn type_named(&self, file: &str, mod_path: &[String], path: &str) -> Option<(String, Vec<String>, String)> {
        let segs: Vec<String> = path.split("::").map(|s| s.trim().to_string()).collect();
        if segs.iter().any(|s| s.is_empty()) {
            return None;
        }
        let ctxs = self.ctx(file, mod_path);
        if ctxs.is_empty() {
            return None;
        }
        let ents = self.resolve_segs(&ctxs, &[], &segs);
        // a cfg choice between a type of the repository and one outside it
        if ents.iter().any(|e| matches!(e, Ent::External(_))) {
            return None;
        }
        let mut found: Vec<TypeRef> = ents.into_iter().filter_map(|e| if let Ent::Type(t) = e { Some(t) } else { None }).collect();
        found.sort();
        found.dedup();
        (found.len() == 1).then(|| found.remove(0))
    }

    // ---- names -----------------------------------------------------------------------

    /// What `name` is in module `m`: what it declares, what it imports, its globs, the crates.
    /// The answer depends only on (m, name, depth), so each is worked out once:
    /// modules that glob-import each other otherwise walk the same chains again
    /// for every name, exponentially in the depth.
    fn lookup(&self, m: ModId, name: &str, depth: usize) -> Vec<Ent> {
        if depth > 10 {
            return Vec::new();
        }
        let key = (m, name.to_string(), depth);
        if let Some(found) = self.lookup_memo.borrow().get(&key) {
            return found.clone();
        }
        self.lookups_computed.set(self.lookups_computed.get() + 1);
        let found = self.lookup_uncached(m, name, depth);
        self.lookup_memo.borrow_mut().insert(key, found.clone());
        found
    }

    fn lookup_uncached(&self, m: ModId, name: &str, depth: usize) -> Vec<Ent> {
        let module = &self.mods[m];
        let Some(scope) = self.scope(m) else { return Vec::new() };
        let mp = &module.mod_path;
        let mut out: Vec<Ent> = Vec::new();
        if let Some(v) = self.defs.get(&(module.file.as_str(), qual_of(mp, name).as_str())) {
            out.push(Ent::Fn(v.clone()));
        } else if scope.fns.iter().any(|(p, n)| p == mp && n == name) {
            out.push(Ent::Fn(Vec::new()));
        }
        for t in scope.types.iter().filter(|t| t.mod_path == *mp && t.name == name) {
            out.push(Ent::Type((module.file.clone(), mp.clone(), t.name.clone())));
        }
        for child in self.mods.iter().enumerate().filter(|(_, x)| x.parent == Some(m)).map(|(i, _)| i) {
            let c = &self.mods[child];
            let declared = scope.mods.iter().any(|d| d.name == name && d.parent == *mp);
            let is_it = if c.file == module.file { c.mod_path.last().is_some_and(|l| l == name) } else { self.module_named(m, child, name, scope) };
            if declared && is_it {
                out.push(Ent::Module(child));
            }
        }
        if scope.values.iter().any(|(p, n)| p == mp && n == name) {
            out.push(Ent::Value);
        }
        // A name declared and imported in one module is in two namespaces (`mod
        // process; use process::process;`) or two cfg alternatives: both are found.
        for u in scope.uses.iter().filter(|u| u.mod_path == *mp && !u.glob && u.local == name) {
            out.extend(self.resolve_use_path(m, &u.path, depth + 1));
        }
        if out.is_empty() {
            for u in scope.uses.iter().filter(|u| u.mod_path == *mp && u.glob) {
                for e in self.resolve_use_path(m, &u.path, depth + 1) {
                    match e {
                        Ent::Module(g) if g != m => out.extend(self.lookup(g, name, depth + 1)),
                        Ent::Type((f, p, n)) => {
                            // `use Enum::*`
                            let is_variant = self.files.get(f.as_str()).is_some_and(|s| s.types.iter().any(|t| t.mod_path == p && t.name == n && t.kind == RsKind::Enum && t.variants.iter().any(|v| v == name)));
                            if is_variant {
                                out.push(Ent::Ctor);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if out.is_empty() {
            for (p, local, krate) in &scope.extern_crates {
                if p == mp && local == name {
                    out.extend(self.crate_ent(krate));
                }
            }
        }
        if out.is_empty() {
            out.extend(self.crate_ent(name));
        }
        dedup(out)
    }

    /// Whether module `child` (in another file) is the one `mod name;` of `parent` declares.
    fn module_named(&self, parent: ModId, child: ModId, name: &str, _scope: &Arc<RsScope>) -> bool {
        let c = &self.mods[child];
        let stem = c.file.rsplit('/').next().unwrap_or("").trim_end_matches(".rs");
        let by_stem = stem == name;
        let by_dir = stem == "mod" && dir_of(&c.file).rsplit('/').next() == Some(name);
        let _ = parent;
        by_stem || by_dir || self.files.get(self.mods[parent].file.as_str()).is_some_and(|s| s.mods.iter().any(|m| m.name == name && m.path_attr.is_some()))
    }

    fn crate_ent(&self, name: &str) -> Vec<Ent> {
        if let Some(v) = self.crate_root.get(name) {
            return v.iter().map(|m| Ent::Module(*m)).collect();
        }
        if matches!(name, "std" | "core" | "alloc") || self.crates.iter().any(|c| c.name == name) {
            return vec![Ent::External(name.to_string())];
        }
        Vec::new()
    }

    /// A path written in a `use` (or a path expression), read from module `m`.
    fn resolve_use_path(&self, m: ModId, segs: &[String], depth: usize) -> Vec<Ent> {
        let Some(first) = segs.first() else { return Vec::new() };
        let mut cur: Vec<Ent> = match first.as_str() {
            "crate" => vec![Ent::Module(self.root_of(m))],
            "self" => vec![Ent::Module(m)],
            "super" => self.mods[m].parent.map(Ent::Module).into_iter().collect(),
            f => self.lookup(m, f, depth),
        };
        for seg in &segs[1..] {
            let mut next: Vec<Ent> = Vec::new();
            for e in &cur {
                match e {
                    Ent::Module(g) if seg == "super" => next.extend(self.mods[*g].parent.map(Ent::Module)),
                    Ent::Module(g) if seg == "self" => next.push(Ent::Module(*g)),
                    Ent::Module(g) => next.extend(self.lookup(*g, seg, depth + 1)),
                    Ent::Type((f, p, n)) => {
                        let is_variant = self.files.get(f.as_str()).is_some_and(|s| s.types.iter().any(|t| t.mod_path == *p && t.name == *n && t.kind == RsKind::Enum && t.variants.iter().any(|v| v == seg)));
                        if is_variant {
                            next.push(Ent::Ctor);
                        }
                    }
                    Ent::External(p) => next.push(Ent::External(format!("{p}::{seg}"))),
                    _ => {}
                }
            }
            cur = dedup(next);
        }
        cur
    }
}

/// A module's files are under this directory: the directory of a root or a
/// `mod.rs`, the directory named for the file otherwise.
fn children_dir(file: &str) -> String {
    let stem = file.rsplit('/').next().unwrap_or("");
    if matches!(stem, "lib.rs" | "main.rs" | "mod.rs" | "build.rs") {
        format!("{}/", dir_of(file)).trim_start_matches('/').to_string()
    } else {
        format!("{}/", file.trim_end_matches(".rs"))
    }
}

fn dedup<T: PartialEq + Clone>(v: Vec<T>) -> Vec<T> {
    let mut out: Vec<T> = Vec::new();
    for x in v {
        if !out.contains(&x) {
            out.push(x);
        }
    }
    out
}

impl<'a> RsResolver<'a> {
    pub fn resolve(&self, f: &RsFn, call: &CallSite) -> Target {
        match call.kind {
            CallKind::Macro => Target::External(call.callee.clone()),
            CallKind::Indirect => Target::Indirect,
            _ => {
                // a call the engine read inside a macro's arguments is not in the table:
                // its own text says what it is
                let Some(c) = f.info.calls.get(&call.args_range.0) else {
                    let t = match (call.kind, call.receiver.as_deref()) {
                        (CallKind::Method, Some(recv)) => self.resolve_method(f, recv, &call.callee, call.start_byte),
                        (CallKind::Direct, _) => self.resolve_path_call_at(f, &call.callee, call.start_byte),
                        _ => Target::Indirect,
                    };
                    // a macro may rewrite what it is given (`delegate!(self.poll(cx))` calls
                    // the inner value's): the function itself is only a candidate
                    return match t {
                        Target::Repo(i) if i == f.idx => Target::Ambiguous(vec![i]),
                        t => t,
                    };
                };
                match (&c.path, &c.method) {
                    (Some(path), _) => self.resolve_path_call_at(f, path, call.start_byte),
                    (_, Some((recv, name))) => self.resolve_method(f, recv, name, call.start_byte),
                    _ => Target::Indirect,
                }
            }
        }
    }

    fn contexts(&self, f: &RsFn) -> Vec<ModId> {
        self.ctx(&f.file, &f.info.mod_path)
    }

    /// Whether the function binds `name` as a value where `at` stands (a nested
    /// `fn` sees none of the locals around it).
    fn binds_value(&self, f: &RsFn, name: &str, at: usize) -> bool {
        f.info.bound.get(name).is_some_and(|rs| rs.iter().any(|(from, until)| *from <= at && at < *until))
    }

    /// A function the function itself declares, or one around it.
    fn nested_fn(&self, f: &RsFn, name: &str) -> Option<Vec<usize>> {
        let mut quals: Vec<String> = vec![f.info.qual.clone()];
        quals.extend(f.info.outer.iter().rev().cloned());
        for q in quals {
            if let Some(v) = self.defs.get(&(f.file.as_str(), format!("{q}::{name}").as_str())) {
                return Some(v.clone());
            }
        }
        None
    }

    fn resolve_path_call(&self, f: &RsFn, path: &str) -> Target {
        self.resolve_path_call_at(f, path, usize::MAX)
    }

    fn resolve_path_call_at(&self, f: &RsFn, path: &str, at: usize) -> Target {
        let segs: Vec<String> = path.split("::").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if segs.is_empty() || path.starts_with('<') {
            return Target::Indirect;
        }
        let ctxs = self.contexts(f);
        if segs.len() == 1 {
            let name = &segs[0];
            if let Some(v) = self.nested_fn(f, name) {
                return target(v);
            }
            if self.binds_value(f, name, at) {
                return Target::Indirect;
            }
            let found = self.resolve_segs(&ctxs, &f.info.local_uses, std::slice::from_ref(name));
            return self.ents_target(dedup(found), name);
        }
        // a path: a module's function, an associated function
        let (prefix, name) = segs.split_at(segs.len() - 1);
        let name = &name[0];
        // `Self::f`, `T::f`: the type the function stands for, a type parameter
        if prefix.len() == 1 && (prefix[0] == "Self" || self.generics_of(f).iter().any(|(g, _)| *g == prefix[0])) {
            let ty = if prefix[0] == "Self" { self.self_typed(f) } else { self.type_of_text(f, &prefix[0]) };
            return self.method_target(ty, name, path);
        }
        let found = self.resolve_segs(&ctxs, &f.info.local_uses, prefix);
        let mut out: Vec<Target> = Vec::new();
        for e in found {
            match e {
                Ent::Module(g) => {
                    let ents = self.lookup(g, name, 0);
                    out.push(self.ents_target(ents, name));
                }
                Ent::Type(tr) => {
                    let ty = self.typed_of_ref(&tr, 0);
                    out.push(self.method_target(ty, name, path));
                }
                Ent::External(p) => out.push(Target::External(format!("{p}::{name}"))),
                _ => {}
            }
        }
        match out.len() {
            0 => Target::External(path.to_string()),
            1 => out.remove(0),
            _ => {
                let mut all: Vec<usize> = Vec::new();
                for t in out {
                    match t {
                        Target::Repo(i) => all.push(i),
                        Target::Ambiguous(v) => all.extend(v),
                        _ => {}
                    }
                }
                if all.is_empty() { Target::External(path.to_string()) } else { target_ambiguous(all) }
            }
        }
    }

    fn ents_target(&self, ents: Vec<Ent>, name: &str) -> Target {
        let mut fns: Vec<usize> = Vec::new();
        let mut ext: Option<String> = None;
        let mut value = false;
        for e in &ents {
            match e {
                Ent::Fn(v) => fns.extend(v),
                Ent::External(p) => ext = Some(p.clone()),
                Ent::Value => value = true,
                _ => {}
            }
        }
        if !fns.is_empty() {
            return target(fns);
        }
        if value {
            return Target::Indirect;
        }
        match ext {
            Some(p) => Target::External(p),
            None => Target::External(name.to_string()),
        }
    }

    fn resolve_method(&self, f: &RsFn, recv: &str, name: &str, at: usize) -> Target {
        let ty = self.type_of(f, recv, at, 0);
        self.method_target(ty, name, &format!("*.{name}"))
    }

    /// What calling `name` on a value of type `ty` runs.
    fn method_target(&self, ty: Typed, name: &str, label: &str) -> Target {
        self.method_target_pinned(ty, name, label, false)
    }

    /// `pinned`: the receiver is a `Pin` of the value (a method that takes
    /// `self: Pin<&mut Self>` is not a plain value's).
    fn method_target_pinned(&self, ty: Typed, name: &str, label: &str, pinned: bool) -> Target {
        match ty {
            Typed::Adt(tr) => {
                let found: Vec<usize> = self
                    .find_methods(&tr, name)
                    .into_iter()
                    .filter(|i| pinned || !self.by_idx.get(i).is_some_and(|g| g.info.self_ty.as_deref().is_some_and(|t| t.trim_start().starts_with("Pin<"))))
                    .collect();
                if found.is_empty() {
                    Target::External(format!("{}::{name}", tr.2))
                } else {
                    target(found)
                }
            }
            Typed::Bound(traits) => {
                let cands = self.trait_candidates(&traits, name);
                if cands.is_empty() {
                    let t = traits.first().map(|t| t.2.clone()).unwrap_or_default();
                    Target::External(format!("{t}::{name}"))
                } else {
                    target_ambiguous(cands)
                }
            }
            Typed::Wrapped(w, inner) => {
                if WRAPPER_METHODS.contains(&name) {
                    Target::External(format!("{w}::{name}"))
                } else {
                    self.method_target_pinned(*inner, name, label, w == "Pin")
                }
            }
            Typed::Ext(p, _) => {
                // a trait of the repository implemented for the outside type
                let key = (String::new(), Vec::new(), p.rsplit("::").next().unwrap_or(&p).to_string());
                // is a candidate only: the type's own methods, which the source does not show, come first
                let found = self.methods_of_impls(self.impls_index().0.get(&key).map(Vec::as_slice).unwrap_or(&[]), name, false);
                if found.is_empty() {
                    Target::External(format!("{p}::{name}"))
                } else {
                    target_ambiguous(found)
                }
            }
            Typed::Future(_) => Target::External(format!("Future::{name}")),
            Typed::Unknown => match self.methods_by_name.get(name) {
                Some(v) => target_ambiguous(v.clone()),
                None => Target::External(label.to_string()),
            },
        }
    }

    /// A path resolved where function `f` stands: a `use` in its body first, then its module.
    fn resolve_segs(&self, ctxs: &[ModId], local_uses: &[super::rs_scan::RsUse], segs: &[String]) -> Vec<Ent> {
        let mut found: Vec<Ent> = Vec::new();
        if let Some(first) = segs.first() {
            for u in local_uses.iter().filter(|u| !u.glob && u.local == *first) {
                let mut path = u.path.clone();
                path.extend(segs[1..].iter().cloned());
                for m in ctxs {
                    found.extend(self.resolve_use_path(*m, &path, 0));
                }
            }
        }
        // a glob in the block (`use crate::sync::semaphore::*;`) before the module's names
        if found.is_empty() {
            if let Some(first) = segs.first() {
                for u in local_uses.iter().filter(|u| u.glob) {
                    for m in ctxs {
                        for e in self.resolve_use_path(*m, &u.path, 0) {
                            if let Ent::Module(g) = e {
                                if !self.lookup(g, first, 0).is_empty() {
                                    let mut full = u.path.clone();
                                    full.extend(segs.iter().cloned());
                                    found.extend(self.resolve_use_path(*m, &full, 0));
                                }
                            }
                        }
                    }
                }
            }
        }
        if found.is_empty() {
            for m in ctxs {
                found.extend(self.resolve_use_path(*m, segs, 0));
            }
        }
        dedup(found)
    }

    // ---- types ------------------------------------------------------------------------

    fn type_decl(&self, tr: &TypeRef) -> Option<&'a super::rs_scan::RsType> {
        self.files.get(tr.0.as_str())?.types.iter().find(|t| t.mod_path == tr.1 && t.name == tr.2)
    }

    /// A type reference as a value's type: a struct or enum, a trait (bound), an alias followed.
    fn typed_of_ref(&self, tr: &TypeRef, depth: usize) -> Typed {
        match self.type_decl(tr).map(|t| t.kind) {
            Some(RsKind::Struct | RsKind::Enum) => Typed::Adt(tr.clone()),
            Some(RsKind::Trait) => Typed::Bound(vec![tr.clone()]),
            Some(RsKind::Alias) if depth < 6 => {
                let decl = self.type_decl(tr).unwrap();
                let ctxs = self.ctx(&tr.0, &tr.1);
                let text = decl.bounds.first().cloned().unwrap_or_default();
                self.typed_in(&ctxs, &text, &[], &Typed::Unknown, depth + 1)
            }
            _ => Typed::Unknown,
        }
    }

    fn generics_of(&self, f: &RsFn) -> Vec<(String, Vec<String>)> {
        let mut g = f.info.generics.clone();
        if let Some(i) = f.info.impl_idx {
            if let Some(imp) = f.info.scope.impls.get(i) {
                g.extend(imp.generics.iter().cloned());
            }
        }
        g
    }

    /// The type a function's `self` (and `Self`) is.
    fn self_typed(&self, f: &RsFn) -> Typed {
        if let Some(i) = f.info.impl_idx {
            let Some(imp) = f.info.scope.impls.get(i) else { return Typed::Unknown };
            let ctxs = self.ctx(&f.file, &imp.mod_path);
            let impl_ty = self.typed_in(&ctxs, &imp.self_ty, &imp.generics, &Typed::Unknown, 0);
            // `self: Pin<&mut Self>`, `self: Box<Self>`
            if let Some(t) = &f.info.self_ty {
                let fctx = self.contexts(f);
                return self.typed_in_uses(&fctx, &f.info.local_uses, t, &self.generics_of(f), &impl_ty, 0);
            }
            return impl_ty;
        }
        if let Some(t) = &f.info.trait_name {
            return Typed::Bound(vec![(f.file.clone(), f.info.mod_path.clone(), t.clone())]);
        }
        Typed::Unknown
    }

    /// A type written in function `f`.
    fn type_of_text(&self, f: &RsFn, text: &str) -> Typed {
        let ctxs = self.contexts(f);
        let self_ty = if text.contains("Self") { self.self_typed(f) } else { Typed::Unknown };
        self.typed_in_uses(&ctxs, &f.info.local_uses, text, &self.generics_of(f), &self_ty, 0)
    }

    fn typed_in(&self, ctxs: &[ModId], text: &str, generics: &[(String, Vec<String>)], self_ty: &Typed, depth: usize) -> Typed {
        self.typed_in_uses(ctxs, &[], text, generics, self_ty, depth)
    }

    /// A type written in a module (and a function's `use`s), with the generic parameters in scope there.
    fn typed_in_uses(&self, ctxs: &[ModId], local_uses: &[super::rs_scan::RsUse], text: &str, generics: &[(String, Vec<String>)], self_ty: &Typed, depth: usize) -> Typed {
        if depth > 8 {
            return Typed::Unknown;
        }
        let mut t = text.trim();
        // references and pointers do not change whose methods a value has
        loop {
            let before = t;
            if let Some(r) = t.strip_prefix('&') {
                t = r.trim_start();
                if t.starts_with('\'') {
                    t = t.split_once(' ').map_or("", |x| x.1).trim_start();
                }
            }
            for p in ["mut ", "*const ", "*mut ", "const "] {
                if let Some(r) = t.strip_prefix(p) {
                    t = r.trim_start();
                }
            }
            if t == before {
                break;
            }
        }
        if let Some(r) = t.strip_prefix("dyn ").or_else(|| t.strip_prefix("impl ")) {
            let traits: Vec<TypeRef> = split_top(r, '+').iter().filter_map(|b| self.trait_ref(ctxs, b)).collect();
            return if traits.is_empty() { Typed::Unknown } else { Typed::Bound(traits) };
        }
        if t.starts_with(['(', '[', '!']) || t.starts_with("fn(") || t.starts_with("fn ") || t.is_empty() {
            return Typed::Unknown;
        }
        let (base, args_text) = match t.find('<') {
            Some(i) if t.ends_with('>') => (&t[..i], split_top(&t[i + 1..t.len() - 1], ',')),
            _ => (t, Vec::new()),
        };
        let base = base.trim().trim_end_matches("::");
        if base == "Self" {
            return self_ty.clone();
        }
        if let Some((_, bounds)) = generics.iter().find(|(g, _)| g == base) {
            let traits: Vec<TypeRef> = bounds.iter().filter_map(|b| self.trait_ref(ctxs, b)).collect();
            return Typed::Bound(traits);
        }
        let args: Vec<Typed> = args_text
            .iter()
            .filter(|a| !a.trim().starts_with('\''))
            .map(|a| self.typed_in_uses(ctxs, local_uses, a, generics, self_ty, depth + 1))
            .collect();
        let segs: Vec<String> = base.split("::").map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
        let found = self.resolve_segs(ctxs, local_uses, &segs);
        let last = segs.last().cloned().unwrap_or_default();
        if let [Ent::Type(tr)] = found.as_slice() {
            return self.typed_of_ref(tr, depth + 1);
        }
        if found.iter().any(|e| matches!(e, Ent::Type(_))) {
            return Typed::Unknown;
        }
        let outside = found.iter().find_map(|e| if let Ent::External(p) = e { Some(p.clone()) } else { None });
        if outside.is_some() || (found.is_empty() && PRELUDE_TYPES.contains(&last.as_str())) {
            if matches!(last.as_str(), "Box" | "Rc" | "Arc" | "Pin") {
                if let Some(inner) = args.first() {
                    return Typed::Wrapped(last, Box::new(inner.clone()));
                }
            }
            return Typed::Ext(last, args);
        }
        Typed::Unknown
    }

    /// The trait a bound names.
    fn trait_ref(&self, ctxs: &[ModId], bound: &str) -> Option<TypeRef> {
        let b = bound.trim().trim_start_matches('?');
        let base = b.split('<').next().unwrap_or(b).trim();
        if base.starts_with('\'') || base.is_empty() {
            return None;
        }
        let segs: Vec<String> = base.split("::").map(|x| x.trim().to_string()).collect();
        let mut found: Vec<TypeRef> = Vec::new();
        for m in ctxs {
            for e in self.resolve_use_path(*m, &segs, 0) {
                if let Ent::Type(tr) = e {
                    if self.type_decl(&tr).is_some_and(|t| t.kind == RsKind::Trait) {
                        found.push(tr);
                    }
                }
            }
        }
        let found = dedup(found);
        (found.len() == 1).then(|| found[0].clone())
    }

    // ---- impls --------------------------------------------------------------------------

    fn impls_index(&self) -> &(ImplIndex, ImplIndex) {
        self.impls_of.get_or_init(|| {
            let mut by_type: ImplIndex = HashMap::new();
            let mut by_trait: ImplIndex = HashMap::new();
            for (file, scope) in &self.files {
                for (i, imp) in scope.impls.iter().enumerate() {
                    let ctxs = self.ctx(file, &imp.mod_path);
                    let base = imp.self_ty.trim_start_matches('&').trim().split('<').next().unwrap_or("").trim().to_string();
                    let blanket = imp.generics.iter().any(|(g, _)| *g == base);
                    if !blanket {
                        match self.typed_in(&ctxs, &imp.self_ty, &imp.generics, &Typed::Unknown, 0) {
                            Typed::Adt(tr) => by_type.entry(tr).or_default().push((file.to_string(), i)),
                            Typed::Ext(p, _) | Typed::Wrapped(p, _) => {
                                by_type.entry((String::new(), Vec::new(), p)).or_default().push((file.to_string(), i));
                            }
                            _ => {}
                        }
                    }
                    if let Some(t) = &imp.trait_ {
                        if let Some(tr) = self.trait_ref(&ctxs, t) {
                            by_trait.entry(tr).or_default().push((file.to_string(), i));
                        }
                    }
                }
            }
            (by_type, by_trait)
        })
    }

    fn impl_fn(&self, file: &str, i: usize, name: &str) -> Vec<usize> {
        let Some(imp) = self.files.get(file).and_then(|s| s.impls.get(i)) else { return Vec::new() };
        let mut q: Vec<String> = imp.mod_path.clone();
        q.push(format!("impl#{i}"));
        self.defs.get(&(file, qual_of(&q, name).as_str())).cloned().unwrap_or_default()
    }

    /// The methods named `name` that these impls give, or their traits give by default.
    fn methods_of_impls(&self, impls: &[(String, usize)], name: &str, inherent: bool) -> Vec<usize> {
        let mut out = Vec::new();
        for (file, i) in impls {
            let Some(imp) = self.files.get(file.as_str()).and_then(|s| s.impls.get(*i)) else { continue };
            if imp.trait_.is_none() != inherent {
                continue;
            }
            if imp.methods.iter().any(|m| m == name) {
                out.extend(self.impl_fn(file, *i, name));
            } else if let Some(t) = &imp.trait_ {
                let ctxs = self.ctx(file, &imp.mod_path);
                if let Some(tr) = self.trait_ref(&ctxs, t) {
                    out.extend(self.default_fn(&tr, name));
                }
            }
        }
        out
    }

    fn default_fn(&self, tr: &TypeRef, name: &str) -> Vec<usize> {
        let mut q = tr.1.clone();
        q.push(format!("trait#{}", tr.2));
        self.defs.get(&(tr.0.as_str(), qual_of(&q, name).as_str())).cloned().unwrap_or_default()
    }

    /// Rust's order: an inherent method first, then the type's trait impls.
    fn find_methods(&self, tr: &TypeRef, name: &str) -> Vec<usize> {
        let impls = self.impls_index().0.get(tr).cloned().unwrap_or_default();
        let inherent = self.methods_of_impls(&impls, name, true);
        if !inherent.is_empty() {
            return inherent;
        }
        self.methods_of_impls(&impls, name, false)
    }

    /// Every method named `name` the impls of these traits (and of their subtraits' supertraits) give.
    fn trait_candidates(&self, traits: &[TypeRef], name: &str) -> Vec<usize> {
        let mut out = Vec::new();
        let mut seen: Vec<TypeRef> = Vec::new();
        let mut stack: Vec<TypeRef> = traits.to_vec();
        while let Some(t) = stack.pop() {
            if seen.contains(&t) || seen.len() > 16 {
                continue;
            }
            seen.push(t.clone());
            let impls = self.impls_index().1.get(&t).cloned().unwrap_or_default();
            for (file, i) in &impls {
                out.extend(self.impl_fn(file, *i, name));
            }
            out.extend(self.default_fn(&t, name));
            if let Some(decl) = self.type_decl(&t) {
                let ctxs = self.ctx(&t.0, &t.1);
                stack.extend(decl.bounds.iter().filter_map(|b| self.trait_ref(&ctxs, b)));
            }
        }
        out
    }

    // ---- what a value is -------------------------------------------------------------------

    fn fn_ret(&self, idx: usize, recv: &Typed) -> Typed {
        let Some(g) = self.by_idx.get(&idx) else { return Typed::Unknown };
        let Some(ret) = &g.info.ret else {
            return if g.info.is_async { Typed::Future(Box::new(Typed::Unknown)) } else { Typed::Unknown };
        };
        let self_ty = match recv {
            Typed::Unknown | Typed::Bound(_) => self.self_typed(g),
            t => t.clone(),
        };
        let ctxs = self.contexts(g);
        let t = self.typed_in_uses(&ctxs, &g.info.local_uses, ret, &self.generics_of(g), &self_ty, 0);
        if g.info.is_async {
            Typed::Future(Box::new(t))
        } else {
            t
        }
    }

    fn method_ret(&self, recv: Typed, name: &str) -> Typed {
        match recv {
            Typed::Adt(tr) => match self.find_methods(&tr, name).as_slice() {
                [only] => self.fn_ret(*only, &Typed::Adt(tr.clone())),
                [] if matches!(name, "clone" | "to_owned") => Typed::Adt(tr),
                _ => Typed::Unknown,
            },
            Typed::Wrapped(w, inner) => match name {
                "clone" => Typed::Wrapped(w, inner),
                "as_ref" | "borrow" | "as_mut" | "borrow_mut" | "deref" | "deref_mut" => *inner,
                _ => self.method_ret(*inner, name),
            },
            Typed::Ext(p, args) if (p == "Option" || p == "Result") && UNWRAPS.contains(&name) => args.into_iter().next().unwrap_or(Typed::Unknown),
            Typed::Ext(p, args) if matches!(name, "clone" | "to_owned") => Typed::Ext(p, args),
            _ => Typed::Unknown,
        }
    }

    fn field_ty(&self, recv: Typed, field: &str) -> Typed {
        match recv {
            Typed::Adt(tr) => {
                let Some(decl) = self.type_decl(&tr) else { return Typed::Unknown };
                let Some((_, text)) = decl.fields.iter().find(|(n, _)| n == field) else { return Typed::Unknown };
                let ctxs = self.ctx(&tr.0, &tr.1);
                // the struct's own generic parameters are unknown here
                let generics: Vec<(String, Vec<String>)> = decl.generics.iter().map(|g| (g.clone(), Vec::new())).collect();
                match self.typed_in(&ctxs, text, &generics, &Typed::Adt(tr.clone()), 0) {
                    Typed::Bound(b) if b.is_empty() => Typed::Unknown,
                    t => t,
                }
            }
            Typed::Wrapped(_, inner) => self.field_ty(*inner, field),
            _ => Typed::Unknown,
        }
    }

    fn unwrap_try(t: Typed) -> Typed {
        match t {
            Typed::Ext(p, args) if p == "Option" || p == "Result" => args.into_iter().next().unwrap_or(Typed::Unknown),
            _ => Typed::Unknown,
        }
    }

    /// What calling `path` gives back, in function `f`.
    fn typed_of_call(&self, f: &RsFn, path: &str) -> Typed {
        let segs: Vec<String> = path.split("::").map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        if segs.is_empty() || path.starts_with('<') {
            return Typed::Unknown;
        }
        match self.resolve_path_call(f, path) {
            Target::Repo(i) => {
                let recv = if segs.len() > 1 {
                    let prefix = segs[..segs.len() - 1].join("::");
                    self.type_of_text(f, &prefix)
                } else {
                    Typed::Unknown
                };
                return self.fn_ret(i, &recv);
            }
            Target::Ambiguous(_) | Target::Indirect => return Typed::Unknown,
            _ => {}
        }
        // a tuple struct built by its name, `Some(x)`, `Ok(x)`, `Box::new(x)`
        match segs.as_slice() {
            [one] if one == "Some" || one == "None" => Typed::Ext("Option".into(), vec![Typed::Unknown]),
            [one] if one == "Ok" || one == "Err" => Typed::Ext("Result".into(), vec![Typed::Unknown]),
            [one] => match self.type_of_text(f, one) {
                t @ Typed::Adt(_) => t,
                _ => Typed::Unknown,
            },
            _ => Typed::Unknown,
        }
    }

    /// The type of `name` where `at` stands: the nearest binding before it (a
    /// `let` shadows what came before); bindings at one place must agree.
    fn local_typed(&self, f: &RsFn, name: &str, at: usize, depth: usize) -> Typed {
        let g = f;
        let here: Vec<(usize, &RsTy)> = g
            .info
            .locals
            .iter()
            .zip(g.info.local_at.iter())
            .filter(|((n, _), (from, until))| n == name && *from <= at && at < *until)
            .map(|((_, t), (from, _))| (*from, t))
            .collect();
        let Some(nearest) = here.iter().map(|(b, _)| *b).max() else { return Typed::Unknown };
        let used: Vec<(usize, &RsTy)> = here.into_iter().filter(|(b, _)| *b == nearest).collect();
        let all: Vec<Typed> = used.iter().map(|(b, t)| self.typed_of_binding(g, t, b.saturating_sub(1), depth)).collect();
        match all.first() {
            Some(first) if all.iter().all(|t| t == first) => first.clone(),
            _ => Typed::Unknown,
        }
    }

    /// The type a binding holds; `at` is where the binding's own expression stands.
    fn typed_of_binding(&self, f: &RsFn, ty: &RsTy, at: usize, depth: usize) -> Typed {
        match ty {
            RsTy::Unknown => Typed::Unknown,
            RsTy::Ann(t) => self.type_of_text(f, t),
            RsTy::Call(p) => self.typed_of_call(f, p),
            RsTy::Method(r, m) => {
                let recv = self.type_of(f, r, at, depth + 1);
                self.method_ret(recv, m)
            }
            RsTy::Path(e) => self.type_of(f, e, at, depth + 1),
            RsTy::Try(inner) => Self::unwrap_try(self.typed_of_binding(f, inner, at, depth + 1)),
        }
    }

    /// The type of a receiver as the call writes it.
    fn type_of(&self, f: &RsFn, expr: &str, at: usize, depth: usize) -> Typed {
        if depth > 8 || self.depth.get() > 32 {
            return Typed::Unknown;
        }
        let key = (f.idx, format!("{at}|{}", expr.trim()));
        if let Some(t) = self.memo.borrow().get(&key) {
            return t.clone();
        }
        if !self.working.borrow_mut().insert(key.clone()) {
            return Typed::Unknown; // refers to itself
        }
        self.depth.set(self.depth.get() + 1);
        let t = self.type_of_inner(f, expr, at, depth);
        self.depth.set(self.depth.get() - 1);
        self.working.borrow_mut().remove(&key);
        self.memo.borrow_mut().insert(key, t.clone());
        t
    }

    fn type_of_inner(&self, f: &RsFn, expr: &str, at: usize, depth: usize) -> Typed {
        let mut e = expr.trim();
        loop {
            let before = e;
            // an explicit deref (`*x`, `(**self)`) is another type: not followed
            if e.starts_with('*') {
                return Typed::Unknown;
            }
            for p in ["&mut ", "&", "mut "] {
                if let Some(r) = e.strip_prefix(p) {
                    e = r.trim_start();
                }
            }
            if e.starts_with('(') && closing(e, 0) == Some(e.len() - 1) {
                e = e[1..e.len() - 1].trim();
            }
            if e == before {
                break;
            }
        }
        // `x?` at the end
        if let Some(inner) = e.strip_suffix('?') {
            return Self::unwrap_try(self.type_of(f, inner, at, depth + 1));
        }
        if let Some(inner) = e.strip_suffix(".await") {
            return match self.type_of(f, inner, at, depth + 1) {
                Typed::Future(t) => *t,
                t => t,
            };
        }
        let parts = split_top(e, '.');
        let Some((head, rest)) = parts.split_first() else { return Typed::Unknown };
        let head = head.trim();
        let mut cur = if head == "self" {
            self.self_typed(f)
        } else if head.ends_with(')') {
            // `Foo::new(…)`, `make(…)`
            let Some(open) = head.find('(') else { return Typed::Unknown };
            let path = strip_turbofish(&head[..open]);
            self.typed_of_call(f, &path)
        } else if head.chars().all(|c| c.is_alphanumeric() || c == '_') && f.info.bound.contains_key(head) {
            self.local_typed(f, head, at, depth)
        } else {
            Typed::Unknown
        };
        for seg in rest {
            let seg = seg.trim();
            let (seg, tried) = match seg.strip_suffix('?') {
                Some(s) => (s, true),
                None => (seg, false),
            };
            cur = if seg == "await" {
                match cur {
                    Typed::Future(t) => *t,
                    t => t,
                }
            } else if let Some(open) = seg.find('(') {
                let name = strip_turbofish(&seg[..open]);
                self.method_ret(cur, &name)
            } else {
                self.field_ty(cur, seg)
            };
            if tried {
                cur = Self::unwrap_try(cur);
            }
        }
        cur
    }
}

/// `name::<T>` → `name`
fn strip_turbofish(s: &str) -> String {
    match s.find("::<") {
        Some(i) => s[..i].trim().to_string(),
        None => s.trim().to_string(),
    }
}

/// The pieces of `s` between top-level `sep`s (not inside `()[]{}<>` or a string).
fn split_top(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut depth = 0i32;
    let mut cur = String::new();
    let mut prev = ' ';
    let mut in_str = false;
    for c in s.chars() {
        if in_str {
            cur.push(c);
            if c == '"' && prev != '\\' {
                in_str = false;
            }
            prev = c;
            continue;
        }
        match c {
            '"' => in_str = true,
            '(' | '[' | '{' | '<' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            '>' if prev != '-' && prev != '=' => depth -= 1,
            _ => {}
        }
        if c == sep && depth == 0 {
            out.push(std::mem::take(&mut cur));
        } else {
            cur.push(c);
        }
        prev = c;
    }
    out.push(cur);
    out.into_iter().map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

/// The index of the bracket that closes the one at `open`.
fn closing(s: &str, open: usize) -> Option<usize> {
    let b = s.as_bytes();
    let (o, c) = match b.get(open)? {
        b'(' => (b'(', b')'),
        b'[' => (b'[', b']'),
        _ => return None,
    };
    let mut depth = 0;
    for (i, &x) in b.iter().enumerate().skip(open) {
        if x == o {
            depth += 1;
        } else if x == c {
            depth -= 1;
            if depth == 0 {
                return Some(i);
            }
        }
    }
    None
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

    /// A model of Rust files; a function's IRI says its file and qualified name.
    pub(super) fn build(files: &[(&str, &str)], crates: Vec<RsCrate>) -> Model {
        let mut attached = Vec::new();
        let mut scopes = Vec::new();
        for (path, src) in files {
            let out = scan_file_full(path, src.as_bytes(), Grammar::Rust);
            scopes.extend(out.rs_scope.map(|s| (path.to_string(), s)));
            for f in out.facts {
                let q = f.rs.as_ref().map(|p| p.qual.clone()).unwrap_or_else(|| f.name.clone());
                attached.push((Iri::new(format!("urn:t:{path}#{q}")), f));
            }
        }
        let mut m = Model::default();
        model_add_scanned_all(&mut m, attached, &Set::new(), &GoModules::default(), &PyFiles::default(), &super::super::js_calls::JsFiles::default(), &RsFiles { scopes, crates });
        m
    }

    pub(super) fn crate_at(dir: &str, name: &str, files: &[&str]) -> RsCrate {
        let files: Vec<String> = files.iter().map(|s| s.to_string()).collect();
        RsCrate::from_cargo_toml(dir, &format!("[package]\nname = \"{name}\"\n"), &files).unwrap()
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

    pub(super) fn calls(m: &Model, caller: &str) -> Vec<String> {
        let i = m.index_of(&format!("urn:t:{caller}")).unwrap_or_else(|| panic!("no function {caller}"));
        m.fns[i].defs[0].targets.iter().map(|t| show(m, t)).collect()
    }

    /// Modules that glob-import each other (`pub use crate::*` in each, the
    /// crate root re-exporting them all) make every lookup of a name walk the
    /// same chains again. Each (module, name, depth) is worked out once: the
    /// answers are the same, the work is not exponential.
    #[test]
    fn modules_that_glob_import_each_other_are_looked_up_once_per_name_and_depth() {
        let files: Vec<(&str, String)> = vec![
            ("src/lib.rs", "pub mod a;\npub mod b;\npub mod c;\npub use a::*;\npub use b::*;\npub use c::*;\n".to_string()),
            ("src/a.rs", "pub use crate::*;\npub use crate::b::*;\npub use crate::c::*;\n".to_string()),
            ("src/b.rs", "pub use crate::*;\npub use crate::a::*;\npub use crate::c::*;\n".to_string()),
            ("src/c.rs", "pub use crate::*;\npub use crate::a::*;\npub use crate::b::*;\npub struct Thing;\n".to_string()),
        ];
        let scopes: Vec<(String, Arc<RsScope>)> = files
            .iter()
            .filter_map(|(p, s)| scan_file_full(p, s.as_bytes(), Grammar::Rust).rs_scope.map(|sc| (p.to_string(), sc)))
            .collect();
        let crates = vec![crate_at("", "cyc", &files.iter().map(|(p, _)| *p).collect::<Vec<_>>())];
        let rs = RsFiles { scopes, crates };
        let r = RsResolver::new(&[], &rs);
        assert_eq!(r.type_named("src/lib.rs", &[], "Thing"), Some(("src/c.rs".to_string(), Vec::new(), "Thing".to_string())));
        assert_eq!(r.type_named("src/a.rs", &[], "Thing"), Some(("src/c.rs".to_string(), Vec::new(), "Thing".to_string())));
        assert_eq!(r.type_named("src/lib.rs", &[], "Missing"), None);
        assert_eq!(r.type_named("src/b.rs", &[], "Missing"), None);
        // 4 modules × a handful of names × 11 depths, not 3^10 walks.
        let computed = r.lookups_computed.get();
        assert!(computed < 500, "{computed} lookups computed");
    }

    /// A glob chain longer than the lookup's depth is cut where it always was:
    /// asked from the chain's start the name is out of reach, asked from its
    /// middle it is found, in either order. Remembering an answer never carries a
    /// cut made deep in one search into a shallower one.
    #[test]
    fn a_remembered_lookup_keeps_the_depth_it_was_asked_at() {
        let mut files: Vec<(String, String)> = vec![(
            "src/lib.rs".to_string(),
            (0..12).map(|i| format!("pub mod m{i};\n")).collect::<String>(),
        )];
        for i in 0..12 {
            let body = if i < 11 { format!("pub use crate::m{}::*;\n", i + 1) } else { "pub struct Thing;\n".to_string() };
            files.push((format!("src/m{i}.rs"), body));
        }
        let scopes: Vec<(String, Arc<RsScope>)> = files
            .iter()
            .filter_map(|(p, s)| scan_file_full(p, s.as_bytes(), Grammar::Rust).rs_scope.map(|sc| (p.clone(), sc)))
            .collect();
        let paths: Vec<&str> = files.iter().map(|(p, _)| p.as_str()).collect();
        let rs = RsFiles { scopes, crates: vec![crate_at("", "chain", &paths)] };
        let thing = Some(("src/m11.rs".to_string(), Vec::new(), "Thing".to_string()));
        let r = RsResolver::new(&[], &rs);
        assert_eq!(r.type_named("src/m0.rs", &[], "Thing"), None, "beyond the depth from the start");
        assert_eq!(r.type_named("src/m5.rs", &[], "Thing"), thing, "within it from the middle");
        let r = RsResolver::new(&[], &rs);
        assert_eq!(r.type_named("src/m5.rs", &[], "Thing"), thing);
        assert_eq!(r.type_named("src/m0.rs", &[], "Thing"), None);
    }

    #[test]
    fn a_name_a_module_defines_or_imports_is_its_function_a_prelude_name_is_external() {
        let m = build(
            &[
                ("src/lib.rs", "mod util;\nmod deep;\nuse util::helper;\nuse crate::deep::inner::{self, leaf as lf};\npub fn run() {\n    local();\n    helper();\n    util::other();\n    lf();\n    inner::leaf();\n    crate::util::other();\n    Some(1);\n    println!(\"x\");\n}\nfn local() {}\n"),
                ("src/util.rs", "pub fn helper() {}\npub fn other() { super::local(); }\n"),
                ("src/deep/mod.rs", "pub mod inner;\n"),
                ("src/deep/inner.rs", "pub fn leaf() {}\n"),
            ],
            vec![crate_at("", "demo", &[])],
        );
        assert_eq!(
            calls(&m, "src/lib.rs#run"),
            vec!["src/lib.rs#local", "src/util.rs#helper", "src/util.rs#other", "src/deep/inner.rs#leaf", "src/deep/inner.rs#leaf", "src/util.rs#other", "external Some", "external println!"]
        );
        assert_eq!(calls(&m, "src/util.rs#other"), vec!["src/lib.rs#local"]);
    }

    #[test]
    fn a_name_the_function_binds_is_a_value_and_a_nested_function_is_its_own() {
        let m = build(&[("src/lib.rs", "fn cb() {}\nfn helper() {}\nfn run(cb: fn()) {\n    cb();\n    let helper = || 1;\n    helper();\n    fn inner() {}\n    inner();\n}\nfn other() { inner(); }\nfn inner() {}\n")], vec![crate_at("", "demo", &[])]);
        assert_eq!(calls(&m, "src/lib.rs#run"), vec!["indirect", "indirect", "src/lib.rs#run::inner"]);
        assert_eq!(calls(&m, "src/lib.rs#other"), vec!["src/lib.rs#inner"]);
    }

    #[test]
    fn globs_inline_modules_and_workspace_crates_are_followed() {
        let m = build(
            &[
                ("a/src/lib.rs", "pub mod m { pub fn f() {} pub mod n { pub fn g() {} } }\npub use m::n::g as renamed;\n"),
                ("b/src/lib.rs", "use a::*;\nuse a::m::n;\nfn run() { f(); }\nfn run2() { renamed(); n::g(); a::m::f(); crate::inner::z(); std::mem::swap(); }\nmod inner { pub fn z() {} }\n"),
            ],
            vec![crate_at("a", "a", &[]), crate_at("b", "b", &[])],
        );
        assert_eq!(calls(&m, "b/src/lib.rs#run2"), vec!["a/src/lib.rs#m::n::g", "a/src/lib.rs#m::n::g", "a/src/lib.rs#m::f", "b/src/lib.rs#inner::z", "external std::mem::swap"]);
        // `f` is not in scope of `run`: a glob of the crate root brings `m`, not `f`
        assert_eq!(calls(&m, "b/src/lib.rs#run"), vec!["external f"]);
    }

    #[test]
    fn an_associated_function_and_a_method_of_self_or_a_typed_value_are_the_types() {
        let m = build(
            &[(
                "src/lib.rs",
                "pub struct Env { inner: Inner, list: Vec<Inner>, boxed: Box<Inner> }\npub struct Inner;\nimpl Inner { pub fn work(&self) -> u8 { 1 } fn make() -> Inner { Inner } }\nimpl Env {\n    pub fn new() -> Self { Self::helper(); Env::helper(); Env { inner: Inner, list: vec![], boxed: Box::new(Inner) } }\n    fn helper() {}\n    fn go(&self, other: &Inner, gen: impl Tr) {\n        self.inner.work();\n        other.work();\n        let e = Env::new();\n        e.go2();\n        let i: Inner = Inner::make();\n        i.work();\n        let j = Inner::make();\n        j.work();\n        self.boxed.work();\n        self.list.push(Inner);\n        self.go2();\n        gen.tr_m();\n        Inner::make().work();\n    }\n    fn go2(&self) {}\n}\npub trait Tr { fn tr_m(&self); fn dflt(&self) { self.tr_m(); } }\nimpl Tr for Inner { fn tr_m(&self) {} }\nimpl Tr for Env { fn tr_m(&self) {} }\n",
            )],
            vec![crate_at("", "demo", &[])],
        );
        assert_eq!(calls(&m, "src/lib.rs#impl#1::new"), vec!["src/lib.rs#impl#1::helper", "src/lib.rs#impl#1::helper", "external vec!", "external Box::new"]);
        let work = "src/lib.rs#impl#0::work";
        let make = "src/lib.rs#impl#0::make";
        assert_eq!(
            calls(&m, "src/lib.rs#impl#1::go"),
            vec![
                work, work, "src/lib.rs#impl#1::new", "src/lib.rs#impl#1::go2", make, work, make, work, work, "external Vec::push", "src/lib.rs#impl#1::go2",
                "one of [src/lib.rs#impl#2::tr_m, src/lib.rs#impl#3::tr_m]", work, make,
            ],
            "a trait-bound value gives the impls as candidates"
        );
        assert_eq!(calls(&m, "src/lib.rs#trait#Tr::dflt"), vec!["one of [src/lib.rs#impl#2::tr_m, src/lib.rs#impl#3::tr_m]"], "self in a default method is any implementer");
    }

    #[test]
    fn a_trait_method_on_a_concrete_type_is_its_impl_and_a_default_method_when_not_overridden() {
        let m = build(
            &[(
                "src/lib.rs",
                "pub trait Show { fn show(&self) {} fn name(&self) -> String; }\npub struct A; pub struct B;\nimpl Show for A { fn name(&self) -> String { String::new() } }\nimpl Show for B { fn show(&self) {} fn name(&self) -> String { String::new() } }\nimpl A { fn own(&self) {} }\nfn run(a: A, b: &B, t: &dyn Show) { a.show(); b.show(); a.name(); t.name(); A::own(&a); <A as Show>::name(&a); Show::name(&a); }\n",
            )],
            vec![crate_at("", "demo", &[])],
        );
        assert_eq!(
            calls(&m, "src/lib.rs#run"),
            vec![
                "src/lib.rs#trait#Show::show", "src/lib.rs#impl#1::show", "src/lib.rs#impl#0::name",
                "one of [src/lib.rs#impl#0::name, src/lib.rs#impl#1::name]", "src/lib.rs#impl#2::own", "indirect",
                "one of [src/lib.rs#impl#0::name, src/lib.rs#impl#1::name]",
            ]
        );
    }

    #[test]
    fn an_integration_test_finds_its_modules_beside_it_and_the_library_by_its_name() {
        let files = ["src/lib.rs", "tests/tests.rs", "tests/testenv/mod.rs"];
        let m = build(
            &[
                ("src/lib.rs", "pub fn api() {}\n"),
                ("tests/tests.rs", "mod testenv;\nuse crate::testenv::TestEnv;\nfn t() { TestEnv::new(); testenv::helper(); demo::api(); }\n"),
                ("tests/testenv/mod.rs", "pub struct TestEnv;\nimpl TestEnv { pub fn new() -> Self { TestEnv } }\npub fn helper() {}\n"),
            ],
            vec![crate_at("", "demo", &files)],
        );
        assert_eq!(calls(&m, "tests/tests.rs#t"), vec!["tests/testenv/mod.rs#impl#0::new", "tests/testenv/mod.rs#helper", "src/lib.rs#api"]);
    }

    #[test]
    fn a_let_binds_its_name_after_the_statement_and_a_nested_fn_sees_no_outer_local() {
        let m = build(
            &[("src/lib.rs", "fn matcher() -> u8 { 1 }\nfn run() {\n    let matcher = matcher();\n    matcher();\n    fn inner() { matcher(); }\n}\n")],
            vec![crate_at("", "demo", &[])],
        );
        assert_eq!(calls(&m, "src/lib.rs#run"), vec!["src/lib.rs#matcher", "indirect"]);
        assert_eq!(calls(&m, "src/lib.rs#run::inner"), vec!["src/lib.rs#matcher"], "a nested fn does not capture");
    }

    #[test]
    fn an_impl_inside_a_function_is_no_nested_function_and_an_outside_types_method_is_a_candidate() {
        let m = build(
            &[(
                "src/lib.rs",
                "pub trait Storage { fn iter(&self); }\nimpl Storage for Vec<u8> { fn iter(&self) {} }\nfn t(v: Vec<u8>) {\n    struct S;\n    impl Drop for S { fn drop(&mut self) {} }\n    drop(S);\n    v.iter();\n}\n",
            )],
            vec![crate_at("", "demo", &[])],
        );
        assert_eq!(
            calls(&m, "src/lib.rs#t"),
            vec!["external drop", "one of [src/lib.rs#impl#0::iter]"],
            "`Vec` has an `iter` of its own the source does not show: the repository's impl is only a candidate"
        );
    }

    #[test]
    fn code_a_macro_holds_is_read_modules_methods_and_their_calls() {
        let m = build(
            &[
                ("src/lib.rs", "cfg_rt! {\n    pub mod rt;\n}\nfn helper() {}\npub struct Foo;\nimpl Foo {\n    cfg_x! {\n        pub fn inner_m(&self) { helper(); }\n    }\n    fn caller(&self) { self.inner_m(); rt::spawn(); }\n}\n"),
                ("src/rt.rs", "pub fn spawn() {}\n"),
            ],
            vec![crate_at("", "demo", &[])],
        );
        assert_eq!(calls(&m, "src/lib.rs#impl#0::caller"), vec!["src/lib.rs#impl#0::inner_m", "src/rt.rs#spawn"]);
        assert_eq!(calls(&m, "src/lib.rs#impl#0::inner_m"), vec!["src/lib.rs#helper"]);
        let i = m.index_of("urn:t:src/lib.rs#impl#0::inner_m").unwrap();
        assert_eq!(m.fns[i].defs[0].tier_a.calls[0].line, 8, "a call in a macro has the file's line");
    }

    #[test]
    fn a_let_shadows_what_came_before_it_and_a_deref_or_a_future_is_not_the_value() {
        let m = build(
            &[(
                "src/lib.rs",
                "use std::pin::Pin;\npub struct A; pub struct B; pub struct G;\nimpl A { fn handle(&self) {} fn get_mut(&mut self) {} }\nimpl B { fn new(a: A) -> B { B } fn handle(&self) {} }\nimpl G { fn map(self) {} }\npub struct L;\nimpl L { async fn write(&self) -> G { G } fn fmt(&self) { (**self).fmt(); } fn pinned(self: Pin<&mut Self>) { self.get_mut(); } }\nfn push(jh: A) {\n    jh.handle();\n    let jh = B::new(jh);\n    jh.handle();\n}\nasync fn later(l: L) { l.write().map(); l.write().await.map(); }\nfn scoped() { use crate::A as Other; Other::handle(&A); }\n",
            )],
            vec![crate_at("", "demo", &[])],
        );
        assert_eq!(calls(&m, "src/lib.rs#push"), vec!["src/lib.rs#impl#0::handle", "src/lib.rs#impl#1::new", "src/lib.rs#impl#1::handle"]);
        assert_eq!(calls(&m, "src/lib.rs#later"), vec!["external Future::map", "src/lib.rs#impl#3::write", "src/lib.rs#impl#2::map", "src/lib.rs#impl#3::write"], "without .await an async fn's result is a future");
        assert_eq!(calls(&m, "src/lib.rs#impl#3::fmt"), vec!["one of [src/lib.rs#impl#3::fmt]"], "`(**self)` is not self");
        assert_eq!(calls(&m, "src/lib.rs#impl#3::pinned"), vec!["external Pin::get_mut"], "self: Pin<&mut Self> has Pin's get_mut");
        assert_eq!(calls(&m, "src/lib.rs#scoped"), vec!["src/lib.rs#impl#0::handle"], "a use inside the function");
    }

    #[test]
    fn a_block_scopes_its_lets_cfg_alternatives_are_ambiguous_and_a_local_glob_comes_first() {
        let m = build(
            &[
                (
                    "src/lib.rs",
                    "mod alt;\npub struct P; pub struct R;\nimpl P { fn adv(&self) {} }\nimpl R { fn adv(&self) {} fn uninit() -> R { R } }\nfn f(buf: &P) {\n    {\n        let buf = R::uninit();\n        buf.adv();\n    }\n    buf.adv();\n}\nmod inner { pub struct S; impl S { pub fn new() -> S { S } } }\nmod other { pub struct S; impl S { pub fn new() -> S { S } } }\nuse other::S;\nfn g() { use crate::inner::*; S::new(); }\nfn h() { alt::proceed(); }\npub fn coop() {}\n",
                ),
                ("src/alt.rs", "cfg_rt! { pub(crate) use crate::coop as proceed; }\npub fn proceed() {}\n"),
            ],
            vec![crate_at("", "demo", &[])],
        );
        assert_eq!(calls(&m, "src/lib.rs#f"), vec!["src/lib.rs#impl#1::uninit", "src/lib.rs#impl#1::adv", "src/lib.rs#impl#0::adv"]);
        assert_eq!(calls(&m, "src/lib.rs#g"), vec!["src/lib.rs#inner::impl#2::new"], "the block's glob shadows the module's use");
        assert_eq!(calls(&m, "src/lib.rs#h"), vec!["one of [src/alt.rs#proceed, src/lib.rs#coop]"], "a function declared and imported in one module: two cfg alternatives");
    }

    #[test]
    fn a_method_that_takes_a_pinned_self_is_not_a_plain_values() {
        let m = build(
            &[("src/lib.rs", "use std::pin::Pin;\npub struct Rd;\nimpl Rd { fn consume(self: Pin<&mut Self>) {} }\nfn t(r: Rd, p: Pin<&mut Rd>) { r.consume(); p.consume(); }\n")],
            vec![crate_at("", "demo", &[])],
        );
        assert_eq!(calls(&m, "src/lib.rs#t"), vec!["external Rd::consume", "src/lib.rs#impl#0::consume"]);
    }

    #[test]
    fn a_method_a_macros_arguments_call_on_its_own_function_is_only_a_candidate() {
        let m = build(
            &[("src/lib.rs", "pub struct E;\nimpl E {\n    fn poll(&self) {\n        delegate!(self.poll());\n    }\n}\n")],
            vec![crate_at("", "demo", &[])],
        );
        assert_eq!(calls(&m, "src/lib.rs#impl#0::poll"), vec!["external delegate!", "one of [src/lib.rs#impl#0::poll]"], "a delegating macro rewrites what it is given");
    }

    #[test]
    fn one_impl_of_a_bound_trait_is_still_only_a_candidate() {
        let m = build(&[("src/lib.rs", "pub trait Tr { fn m(&self); }\npub struct A;\nimpl Tr for A { fn m(&self) {} }\nfn t<T: Tr>(x: T, y: &dyn Tr) { x.m(); y.m(); }\n")], vec![crate_at("", "demo", &[])]);
        assert_eq!(calls(&m, "src/lib.rs#t"), vec!["one of [src/lib.rs#impl#0::m]", "one of [src/lib.rs#impl#0::m]"], "another type may implement the trait");
    }
}
