//! # Python scope
//!
//! What a Python file says about the names its functions use: what it
//! imports, which classes it defines (with their bases, methods and the
//! attributes whose type the source states), and, for each function, the names
//! it binds itself and what each is bound to. [`super::py_calls`] reads a
//! call against these.
//!
//! Nothing is inferred beyond what is written: a binding has a type only when
//! it is annotated or assigned a call (`x = Foo()`, `x: Foo`).

use super::profiles::text;
use std::sync::Arc;
use tree_sitter::Node;

/// One import: the name it binds, where it comes from and what it takes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyImport {
    /// The function it is written in (its qualified name); `None` at module level.
    pub owner: Option<String>,
    /// The name it binds.
    pub local: String,
    /// The module, as written: `os.path`, `.sibling`, `..pkg.mod`. For
    /// `import a.b.c` this is `a.b.c` and `local` is `a`.
    pub module: String,
    /// `from module import member`.
    pub member: Option<String>,
    /// `from module import *`: no name bound; every public name of the module.
    pub star: bool,
}

/// What a bound name holds, as far as the source says.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum PyTy {
    Unknown,
    /// An annotation, as written (`Foo`, `"Foo"`, `mod.Foo`, `Optional[Foo]`).
    Ann(String),
    /// The result of calling `path` (`Foo`, `mod.make`).
    Call(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyClass {
    /// `Outer.Inner` for a nested class.
    pub qual: String,
    /// The bases, as written, in order; a keyword argument is not one.
    pub bases: Vec<String>,
    pub methods: Vec<String>,
    /// `name: T` in the class body, `name = Foo()` in it, and `self.name = …`
    /// in any method: every binding the source gives the attribute.
    pub attrs: Vec<(String, PyTy)>,
}

/// What a file says about its names. One value per file, shared by its functions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PyScope {
    pub imports: Vec<PyImport>,
    pub classes: Vec<PyClass>,
    /// The qualified name of every `def` in the file (`f`, `C.m`, `f.inner`).
    pub defs: Vec<String>,
    /// The names bound at module level (also under `if` and `try`), with what
    /// each is bound to: every binding the source gives it.
    pub vars: Vec<(String, PyTy)>,
}

/// One function, as its calls need to see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PyFnInfo {
    /// `f`, `C.m`, `f.inner`.
    pub qual: String,
    /// The class whose body holds the `def` (a method).
    pub class: Option<String>,
    /// The enclosing functions, outermost first.
    pub outer: Vec<String>,
    pub scope: Arc<PyScope>,
    /// Parameters with their annotations.
    pub params: Vec<(String, Option<String>)>,
    /// The return annotation, as written.
    pub ret: Option<String>,
    /// Every name the function binds in its own scope, with what the source
    /// says it holds. A name may be bound more than once.
    pub locals: Vec<(String, PyTy)>,
    /// `global` and `nonlocal` names: bound elsewhere.
    pub free: Vec<String>,
    /// For a method that takes `self` or `cls`: its name and whether it is `cls`.
    pub receiver: Option<(String, bool)>,
    /// Decorated `@property` (or `@cached_property`): read as an attribute.
    pub property: bool,
}

fn name_of<'a>(n: Node<'a>, src: &'a [u8]) -> Option<&'a str> {
    n.child_by_field_name("name").map(|x| text(x, src))
}

fn one_line(n: Node, src: &[u8]) -> String {
    text(n, src).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A dotted path written as names and dots: `Foo`, `mod.Foo`.
fn path_of(n: Node, src: &[u8]) -> Option<String> {
    match n.kind() {
        "identifier" => Some(text(n, src).to_string()),
        "attribute" => {
            let o = path_of(n.child_by_field_name("object")?, src)?;
            Some(format!("{o}.{}", text(n.child_by_field_name("attribute")?, src)))
        }
        _ => None,
    }
}

/// What assigning `value` gives its target: the result of a call, or nothing.
fn ty_of_value(value: Node, src: &[u8]) -> PyTy {
    if value.kind() == "call" {
        if let Some(p) = value.child_by_field_name("function").and_then(|f| path_of(f, src)) {
            return PyTy::Call(p);
        }
    }
    PyTy::Unknown
}

fn is_def(n: Node) -> bool {
    matches!(n.kind(), "function_definition" | "class_definition")
}

/// The definitions around `n`, outermost first, as (is_class, name).
fn ancestors<'a>(n: Node<'a>, src: &'a [u8]) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    let mut p = n.parent();
    while let Some(x) = p {
        if is_def(x) {
            if let Some(name) = name_of(x, src) {
                out.push((x.kind() == "class_definition", name.to_string()));
            }
        }
        p = x.parent();
    }
    out.reverse();
    out
}

/// The qualified name of a definition.
fn qual_of(n: Node, src: &[u8]) -> String {
    let mut parts: Vec<String> = ancestors(n, src).into_iter().map(|(_, name)| name).collect();
    parts.push(name_of(n, src).unwrap_or("").to_string());
    parts.join(".")
}

/// The function a node is written in, by qualified name (`None` at module
/// level or in a class body).
fn owner_function(n: Node, src: &[u8]) -> Option<String> {
    let mut p = n.parent();
    while let Some(x) = p {
        if x.kind() == "function_definition" {
            return Some(qual_of(x, src));
        }
        p = x.parent();
    }
    None
}

pub fn py_scope(root: Node, src: &[u8]) -> PyScope {
    let mut scope = PyScope::default();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "import_statement" => {
                let owner = owner_function(n, src);
                let mut c = n.walk();
                for name in n.children_by_field_name("name", &mut c) {
                    let (module, local) = match name.kind() {
                        "aliased_import" => {
                            let m = name.child_by_field_name("name").map(|x| text(x, src).to_string()).unwrap_or_default();
                            let l = name.child_by_field_name("alias").map(|x| text(x, src).to_string()).unwrap_or_default();
                            (m, l)
                        }
                        _ => {
                            let m = text(name, src).to_string();
                            (m.clone(), m.split('.').next().unwrap_or("").to_string())
                        }
                    };
                    if !local.is_empty() {
                        scope.imports.push(PyImport { owner: owner.clone(), local, module, member: None, star: false });
                    }
                }
            }
            "import_from_statement" | "future_import_statement" => {
                let owner = owner_function(n, src);
                let module = if n.kind() == "future_import_statement" {
                    "__future__".to_string()
                } else {
                    n.child_by_field_name("module_name").map(|m| text(m, src).split_whitespace().collect::<String>()).unwrap_or_default()
                };
                let mut c = n.walk();
                if n.children(&mut c).any(|k| k.kind() == "wildcard_import") {
                    scope.imports.push(PyImport { owner, local: String::new(), module, member: None, star: true });
                } else {
                    let mut k = n.walk();
                    for name in n.children_by_field_name("name", &mut k) {
                        let (member, local) = match name.kind() {
                            "aliased_import" => (
                                name.child_by_field_name("name").map(|x| text(x, src).to_string()).unwrap_or_default(),
                                name.child_by_field_name("alias").map(|x| text(x, src).to_string()).unwrap_or_default(),
                            ),
                            _ => (text(name, src).to_string(), text(name, src).to_string()),
                        };
                        if !local.is_empty() {
                            scope.imports.push(PyImport { owner: owner.clone(), local, module: module.clone(), member: Some(member), star: false });
                        }
                    }
                }
            }
            "assignment" if ancestors(n, src).is_empty() => {
                if let Some(left) = n.child_by_field_name("left").filter(|l| l.kind() == "identifier") {
                    let ty = match n.child_by_field_name("type") {
                        Some(t) => PyTy::Ann(one_line(t, src)),
                        None => n.child_by_field_name("right").map_or(PyTy::Unknown, |r| ty_of_value(r, src)),
                    };
                    scope.vars.push((text(left, src).to_string(), ty));
                }
            }
            "function_definition" => scope.defs.push(qual_of(n, src)),
            "class_definition" => scope.classes.push(py_class(n, src)),
            _ => {}
        }
        let mut c = n.walk();
        let kids: Vec<Node> = n.children(&mut c).collect();
        stack.extend(kids.into_iter().rev());
    }
    scope.defs.sort();
    scope.vars.sort();
    scope.classes.sort_by(|a, b| a.qual.cmp(&b.qual));
    scope
}

fn py_class(n: Node, src: &[u8]) -> PyClass {
    let qual = qual_of(n, src);
    let mut bases = Vec::new();
    if let Some(args) = n.child_by_field_name("superclasses") {
        let mut c = args.walk();
        for b in args.named_children(&mut c).filter(|b| !matches!(b.kind(), "keyword_argument" | "comment")) {
            bases.push(one_line(b, src));
        }
    }
    let mut methods = Vec::new();
    let mut attrs: Vec<(String, PyTy)> = Vec::new();
    if let Some(body) = n.child_by_field_name("body") {
        // The class body: methods, and `name: T` / `name = Foo()` in it.
        let mut c = body.walk();
        for stmt in body.named_children(&mut c) {
            let def = if stmt.kind() == "decorated_definition" { stmt.child_by_field_name("definition") } else { Some(stmt) };
            match def {
                Some(d) if d.kind() == "function_definition" => {
                    if let Some(m) = name_of(d, src) {
                        methods.push(m.to_string());
                    }
                    self_attrs(d, src, &mut attrs);
                }
                Some(d) if d.kind() == "expression_statement" => {
                    let mut k = d.walk();
                    let assignment = d.named_children(&mut k).find(|x| x.kind() == "assignment");
                    if let Some(a) = assignment {
                        if let Some(left) = a.child_by_field_name("left").filter(|l| l.kind() == "identifier") {
                            let ty = match a.child_by_field_name("type") {
                                Some(t) => PyTy::Ann(one_line(t, src)),
                                None => a.child_by_field_name("right").map_or(PyTy::Unknown, |r| ty_of_value(r, src)),
                            };
                            attrs.push((text(left, src).to_string(), ty));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    PyClass { qual, bases, methods, attrs }
}

/// `self.name = …` and `self.name: T = …` in a method: bindings of an attribute.
fn self_attrs(method: Node, src: &[u8], out: &mut Vec<(String, PyTy)>) {
    let Some(params) = method.child_by_field_name("parameters") else { return };
    let mut c = params.walk();
    let Some(first) = params.named_children(&mut c).next() else { return };
    let me = text(first, src).to_string();
    let Some(body) = method.child_by_field_name("body") else { return };
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        if n.kind() == "assignment" {
            if let Some(left) = n.child_by_field_name("left").filter(|l| l.kind() == "attribute") {
                let on_self = left.child_by_field_name("object").is_some_and(|o| o.kind() == "identifier" && text(o, src) == me);
                if let (true, Some(attr)) = (on_self, left.child_by_field_name("attribute")) {
                    let ty = match n.child_by_field_name("type") {
                        Some(t) => PyTy::Ann(one_line(t, src)),
                        None => n.child_by_field_name("right").map_or(PyTy::Unknown, |r| ty_of_value(r, src)),
                    };
                    out.push((text(attr, src).to_string(), ty));
                }
            }
        }
        // A nested definition has its own `self`.
        if !is_def(n) || n == method {
            let mut k = n.walk();
            stack.extend(n.named_children(&mut k));
        }
    }
}

/// The names a function binds in its own scope.
fn py_locals(def: Node, src: &[u8]) -> (Vec<(String, PyTy)>, Vec<String>) {
    let mut locals: Vec<(String, PyTy)> = Vec::new();
    let mut free: Vec<String> = Vec::new();
    let Some(body) = def.child_by_field_name("body") else { return (locals, free) };
    // Parameters are bound by the caller: handled by the parameter list.
    let mut stack = vec![body];
    let ids = |n: Node, out: &mut Vec<String>| {
        let mut s = vec![n];
        while let Some(x) = s.pop() {
            if x.kind() == "identifier" {
                out.push(text(x, src).to_string());
            } else {
                let mut c = x.walk();
                s.extend(x.named_children(&mut c));
            }
        }
    };
    while let Some(n) = stack.pop() {
        match n.kind() {
            "function_definition" | "class_definition" => {
                if let Some(name) = name_of(n, src) {
                    locals.push((name.to_string(), PyTy::Unknown));
                }
                continue; // its body is its own scope
            }
            "assignment" => {
                if let Some(left) = n.child_by_field_name("left") {
                    let ty = match n.child_by_field_name("type") {
                        Some(t) => PyTy::Ann(one_line(t, src)),
                        None => n.child_by_field_name("right").map_or(PyTy::Unknown, |r| ty_of_value(r, src)),
                    };
                    if left.kind() == "identifier" {
                        locals.push((text(left, src).to_string(), ty));
                    } else {
                        let mut names = Vec::new();
                        ids(left, &mut names);
                        // `a.b = …` binds nothing; a tuple binds its names, typeless.
                        if left.kind() != "attribute" && left.kind() != "subscript" {
                            locals.extend(names.into_iter().map(|x| (x, PyTy::Unknown)));
                        }
                    }
                }
            }
            "augmented_assignment" => {
                if let Some(left) = n.child_by_field_name("left").filter(|l| l.kind() == "identifier") {
                    locals.push((text(left, src).to_string(), PyTy::Unknown));
                }
            }
            "for_statement" | "for_in_clause" => {
                if let Some(left) = n.child_by_field_name("left") {
                    let mut names = Vec::new();
                    ids(left, &mut names);
                    locals.extend(names.into_iter().map(|x| (x, PyTy::Unknown)));
                }
            }
            "as_pattern" => {
                if let Some(alias) = n.child_by_field_name("alias") {
                    let mut names = Vec::new();
                    ids(alias, &mut names);
                    locals.extend(names.into_iter().map(|x| (x, PyTy::Unknown)));
                }
            }
            "named_expression" => {
                if let Some(name) = n.child_by_field_name("name") {
                    locals.push((text(name, src).to_string(), PyTy::Unknown));
                }
            }
            "lambda" => {
                // A lambda's parameters are its own; counted here so that a call
                // to one is a call through a value (over-approximation, safe).
                if let Some(p) = n.child_by_field_name("parameters") {
                    let mut names = Vec::new();
                    ids(p, &mut names);
                    locals.extend(names.into_iter().map(|x| (x, PyTy::Unknown)));
                }
            }
            "import_statement" | "import_from_statement" => {
                let mut c = n.walk();
                for name in n.children_by_field_name("name", &mut c) {
                    let bound = match name.kind() {
                        "aliased_import" => name.child_by_field_name("alias").map(|x| text(x, src).to_string()),
                        _ => text(name, src).split('.').next().map(str::to_string),
                    };
                    if let Some(b) = bound {
                        locals.push((b, PyTy::Unknown));
                    }
                }
            }
            "global_statement" | "nonlocal_statement" => {
                let mut names = Vec::new();
                ids(n, &mut names);
                free.extend(names);
            }
            _ => {}
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    locals.sort();
    free.sort();
    free.dedup();
    (locals, free)
}

pub fn py_fn_info(def: Node, src: &[u8], scope: &Arc<PyScope>) -> PyFnInfo {
    let above = ancestors(def, src);
    let class = match above.last() {
        Some((true, _)) => Some(above.iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join(".")),
        _ => None,
    };
    let mut outer: Vec<String> = Vec::new();
    for (i, (is_class, _)) in above.iter().enumerate() {
        if !*is_class {
            outer.push(above[..=i].iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join("."));
        }
    }
    let mut params: Vec<(String, Option<String>)> = Vec::new();
    if let Some(list) = def.child_by_field_name("parameters") {
        let mut c = list.walk();
        for p in list.named_children(&mut c) {
            let (name_node, ty) = match p.kind() {
                "identifier" => (Some(p), None),
                "typed_parameter" => {
                    let mut k = p.walk();
                    let inner = p.named_children(&mut k).find(|x| x.kind() != "type");
                    (inner, p.child_by_field_name("type"))
                }
                "default_parameter" => (p.child_by_field_name("name"), None),
                "typed_default_parameter" => (p.child_by_field_name("name"), p.child_by_field_name("type")),
                "list_splat_pattern" | "dictionary_splat_pattern" => (Some(p), None),
                _ => (None, None),
            };
            let Some(mut nn) = name_node else { continue };
            if matches!(nn.kind(), "list_splat_pattern" | "dictionary_splat_pattern") {
                let mut k = nn.walk();
                let Some(inner) = nn.named_children(&mut k).next() else { continue };
                nn = inner;
            }
            params.push((text(nn, src).to_string(), ty.map(|t| one_line(t, src))));
        }
    }
    // A method's first parameter is its receiver, unless it is a staticmethod.
    let decorators: Vec<String> = match def.parent() {
        Some(d) if d.kind() == "decorated_definition" => {
            let mut c = d.walk();
            d.named_children(&mut c).filter(|x| x.kind() == "decorator").map(|x| one_line(x, src)).collect()
        }
        _ => Vec::new(),
    };
    let is_static = decorators.iter().any(|d| d.contains("staticmethod"));
    let is_classmethod = decorators.iter().any(|d| d.contains("classmethod"));
    let receiver = (class.is_some() && !is_static).then(|| params.first().map(|(n, _)| (n.clone(), is_classmethod))).flatten();
    let property = decorators.iter().any(|d| d == "@property" || d.ends_with(".cached_property") || d == "@cached_property" || d.ends_with("property"));
    let (mut locals, free) = py_locals(def, src);
    for (name, ann) in &params {
        locals.push((name.clone(), ann.clone().map_or(PyTy::Unknown, PyTy::Ann)));
    }
    locals.sort();
    PyFnInfo {
        qual: qual_of(def, src),
        class,
        outer,
        scope: scope.clone(),
        params,
        ret: def.child_by_field_name("return_type").map(|r| one_line(r, src)),
        locals,
        free,
        receiver,
        property,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tree_sitter::Parser;

    fn scan(src: &str) -> (Arc<PyScope>, Vec<PyFnInfo>) {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_python::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        let scope = Arc::new(py_scope(tree.root_node(), src.as_bytes()));
        let mut fns = Vec::new();
        let mut stack = vec![tree.root_node()];
        while let Some(n) = stack.pop() {
            if n.kind() == "function_definition" {
                fns.push(py_fn_info(n, src.as_bytes(), &scope));
            }
            let mut c = n.walk();
            let kids: Vec<Node> = n.children(&mut c).collect();
            stack.extend(kids.into_iter().rev());
        }
        (scope, fns)
    }

    #[test]
    fn a_file_says_what_it_imports_which_classes_it_has_and_how_they_are_built() {
        let src = "import os, a.b.c as abc\nimport x.y\nfrom m import n as o, p\nfrom . import sib\nfrom .. import *\n\nclass Base: pass\n\nclass K(Base, metaclass=M):\n    kind: str = 'k'\n    helper = make()\n    def __init__(self, dep: Dep):\n        self.dep = Dep()\n        self.named: Named = None\n    @staticmethod\n    def s(): pass\n    class Inner:\n        def m(self): pass\n";
        let (scope, _) = scan(src);
        let imp = |i: usize| {
            let x = &scope.imports[i];
            (x.local.as_str(), x.module.as_str(), x.member.as_deref(), x.star)
        };
        assert_eq!(imp(0), ("os", "os", None, false));
        assert_eq!(imp(1), ("abc", "a.b.c", None, false));
        assert_eq!(imp(2), ("x", "x.y", None, false), "`import x.y` binds `x`");
        assert_eq!(imp(3), ("o", "m", Some("n"), false));
        assert_eq!(imp(4), ("p", "m", Some("p"), false));
        assert_eq!(imp(5), ("sib", ".", Some("sib"), false));
        assert_eq!(imp(6), ("", "..", None, true));
        let k = scope.classes.iter().find(|c| c.qual == "K").unwrap();
        assert_eq!(k.bases, vec!["Base"], "a keyword is not a base");
        assert_eq!(k.methods, vec!["__init__", "s"]);
        let attr = |n: &str| k.attrs.iter().filter(|(a, _)| a == n).map(|(_, t)| t.clone()).collect::<Vec<_>>();
        assert_eq!(attr("kind"), vec![PyTy::Ann("str".into())]);
        assert_eq!(attr("helper"), vec![PyTy::Call("make".into())]);
        assert_eq!(attr("dep"), vec![PyTy::Call("Dep".into())]);
        assert_eq!(attr("named"), vec![PyTy::Ann("Named".into())]);
        assert!(scope.classes.iter().any(|c| c.qual == "K.Inner" && c.methods == vec!["m"]));
        assert_eq!(scope.defs, vec!["K.Inner.m", "K.__init__", "K.s"]);
    }

    #[test]
    fn a_function_knows_its_class_its_receiver_its_parameters_and_what_it_binds() {
        let src = "class C:\n    def m(self, a: Foo, b=1, *rest, **kw) -> Bar:\n        x = Foo()\n        y: Baz = make()\n        for i in a:\n            pass\n        with open(b) as fh:\n            pass\n        z, w = pair()\n        def inner(): pass\n        global G\n        import json\n        return lambda q: q\n    @classmethod\n    def k(cls): pass\n    @staticmethod\n    def s(a): pass\n";
        let (_, fns) = scan(src);
        let m = fns.iter().find(|f| f.qual == "C.m").unwrap();
        assert_eq!(m.class.as_deref(), Some("C"));
        assert_eq!(m.receiver, Some(("self".to_string(), false)));
        assert_eq!(m.ret.as_deref(), Some("Bar"));
        assert_eq!(m.params.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), vec!["self", "a", "b", "rest", "kw"]);
        let ty = |n: &str| m.locals.iter().filter(|(l, _)| l == n).map(|(_, t)| t.clone()).collect::<Vec<_>>();
        assert_eq!(ty("x"), vec![PyTy::Call("Foo".into())]);
        assert_eq!(ty("y"), vec![PyTy::Ann("Baz".into())]);
        assert_eq!(ty("a"), vec![PyTy::Ann("Foo".into())], "a parameter's annotation");
        for bound in ["i", "fh", "z", "w", "inner", "json", "q"] {
            assert!(!ty(bound).is_empty(), "{bound} is bound in the function");
        }
        assert_eq!(m.free, vec!["G"]);
        assert_eq!(fns.iter().find(|f| f.qual == "C.k").unwrap().receiver, Some(("cls".to_string(), true)));
        assert_eq!(fns.iter().find(|f| f.qual == "C.s").unwrap().receiver, None, "a staticmethod has no receiver");
        let inner = fns.iter().find(|f| f.qual == "C.m.inner").unwrap();
        assert_eq!(inner.outer, vec!["C.m"]);
        assert_eq!(inner.class, None, "a function in a method is not a method");
    }
}
