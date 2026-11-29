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
use super::scan::{FileScope, Import, Local, Owner};
use crate::ontology::{Iri, TripleSet};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

/// The Go modules of a repository: where each one lives and the import path
/// it answers to. An import path maps to a directory of the repository through
/// the longest module path that is a prefix of it.
#[derive(Debug, Clone, Default)]
pub struct GoModules(Vec<(String, String)>);

impl GoModules {
    /// `(directory, module path)` pairs; the directory is repository-relative
    /// with `""` for the root.
    pub fn new(modules: Vec<(String, String)>) -> Self {
        Self(modules)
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
fn default_binding(path: &str) -> String {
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
        };
        for f in fns {
            let (dir, package) = (f.dir(), f.scope.package.as_str());
            r.packages.entry(dir).or_default().insert(package);
            match &f.owner {
                Some(o) => {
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
    use crate::ontology::{instance_iri, Triple, OC};
    use sha2::{Digest, Sha256};
    for f in m.fns.iter().filter(|f| f.grammar == super::Grammar::Go) {
        for d in &f.defs {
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
    use crate::complexity::scan::scan_file;
    use crate::complexity::Grammar;
    use crate::ontology::Iri;
    use std::collections::BTreeSet;

    /// A model of Go files; every function's IRI says its file, its owner
    /// type and its name, so a target can be read back as text.
    fn build(files: &[(&str, &str)], modules: &[(&str, &str)]) -> Model {
        let mut attached = Vec::new();
        for (path, src) in files {
            for f in scan_file(path, src.as_bytes(), Grammar::Go).0 {
                let owner = f.owner.as_ref().map(|o| format!("{}.", o.type_name)).unwrap_or_default();
                attached.push((Iri::new(format!("urn:t:{path}#{owner}{}", f.name)), f));
            }
        }
        let modules = GoModules::new(modules.iter().map(|(d, m)| (d.to_string(), m.to_string())).collect());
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
        m.fns[i].defs[0].targets.iter().map(|t| show(m, t)).collect()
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
