//! # Scan
//!
//! Tier A for Rust, Python and JavaScript/TypeScript: a tree-sitter pass over
//! a file, reporting every named function that has a body. Until the
//! line-based parsers are replaced, these facts are attached to their
//! declarations by [`super::join`].

use super::engine::{analyze, analyze_method, definition_sha256, Boundary, TierA};
use super::profiles::text;
use super::Grammar;
use tree_sitter::{Node, Parser};

/// One import of a file: its path, the name it is bound to when the file
/// says so, and whether it is a dot import (its names are used bare).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Import {
    pub path: String,
    pub name: Option<String>,
    pub dot: bool,
}

/// What a file says about the names its functions use: its package and its
/// imports. One value per file, shared by that file's functions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileScope {
    pub package: String,
    pub imports: Vec<Import>,
}

/// The type a method belongs to and the name it gives its receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    /// The receiver variable (`""` when it has none or it is `_`).
    pub receiver: String,
    /// The receiver's type without `*` and type arguments.
    pub type_name: String,
}

/// A name a Go function binds, and the bytes it holds over: from the end of
/// its declaration to the end of the block it is declared in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Local {
    pub name: String,
    pub from: usize,
    pub until: usize,
}

/// One named function with a body, as the scan saw it.
#[derive(Debug, Clone)]
pub struct FunctionFacts {
    pub name: String,
    /// Repository-relative path of the file.
    pub file: String,
    /// 1-based line of the function's name (not of its first byte).
    pub name_line: usize,
    pub grammar: Grammar,
    pub tier_a: TierA,
    pub definition_sha256: Option<String>,
    /// Bound class of every loop in `tier_a.loops`, same order.
    pub loops: Vec<super::loops::LoopFact>,
    /// Syntax the findings need.
    pub evidence: super::findings::Evidence,
    /// An abstract method or a stub body (`...`, `raise NotImplementedError`,
    /// `todo!()`): it states no cost of its own.
    pub stub: bool,
    /// Go: the file's package and imports.
    pub scope: Option<std::sync::Arc<FileScope>>,
    /// Go: the type a method belongs to.
    pub owner: Option<Owner>,
    /// Go: every name the function binds itself (parameters, results,
    /// variables, range and type-switch variables) with the bytes it holds
    /// over, sorted. A call to a bound name is a call through a value.
    pub locals: Vec<Local>,
}

/// Facts for every named function with a body, in document order, and the
/// file's error nodes. The file is parsed from its bytes, so every hash is
/// over the bytes as they are.
pub fn scan_file(rel_path: &str, bytes: &[u8], grammar: Grammar) -> (Vec<FunctionFacts>, usize) {
    let (Some(lang), Some(profile)) = (grammar.language(), grammar.profile()) else {
        return (Vec::new(), 0);
    };
    let mut parser = Parser::new();
    if parser.set_language(&lang).is_err() {
        return (Vec::new(), 1);
    }
    let tree = if grammar == Grammar::Go {
        crate::parser::parse_go_tree(&mut parser, bytes)
    } else {
        parser.parse(bytes, None)
    };
    let Some(tree) = tree else {
        return (Vec::new(), 1);
    };
    let root = tree.root_node();
    let errors = if root.has_error() {
        count_errors(root)
    } else {
        0
    };
    let go_scope = (grammar == Grammar::Go)
        .then(|| std::sync::Arc::new(go_scope(root, bytes)));
    let mut out = Vec::new();
    let mut stack = vec![(root, false)];
    while let Some((n, inside_fn)) = stack.pop() {
        if let Some((name_node, def, body)) = named_function(n, grammar, inside_fn) {
            let name = text(name_node, bytes).to_string();
            let mut tier_a = match go_receiver(def, bytes) {
                Some(receiver) => analyze_method(body, bytes, &name, &receiver, profile),
                None => analyze(body, bytes, &name, profile),
            };
            tier_a.memoized = super::engine::detect_memo(def, body, bytes, &name, &tier_a, profile);
            tier_a.deferred |= is_async(def);
            let stub = is_stub(def, body, bytes, profile);
            out.push(FunctionFacts {
                loops: super::loops::classify_all(body, bytes, grammar, &tier_a.loops),
                evidence: super::findings::evidence(body, bytes, grammar, &tier_a.loops),
                tier_a,
                definition_sha256: Some(definition_sha256(def, bytes, profile)),
                name_line: name_node.start_position().row + 1,
                file: rel_path.to_string(),
                name,
                grammar,
                stub,
                scope: go_scope.clone(),
                owner: go_owner(def, bytes),
                locals: if grammar == Grammar::Go { go_locals(def, bytes) } else { Vec::new() },
            });
        }
        let enters_function =
            profile.boundary(n) != Boundary::None && !CONTAINERS.contains(&n.kind());
        let mut c = n.walk();
        let kids: Vec<Node> = n.children(&mut c).collect();
        for k in kids.into_iter().rev() {
            stack.push((k, inside_fn || enters_function));
        }
    }
    (out, errors)
}

/// The name of a Go method's receiver variable (`""` when it has none or it
/// is `_`), or `None` when `def` is not a Go method.
fn go_receiver(def: Node, src: &[u8]) -> Option<String> {
    if def.kind() != "method_declaration" {
        return None;
    }
    let recv = def.child_by_field_name("receiver")?;
    let mut c = recv.walk();
    let decl = recv
        .named_children(&mut c)
        .find(|d| d.kind() == "parameter_declaration");
    let name = decl
        .and_then(|d| d.child_by_field_name("name"))
        .map(|n| text(n, src))
        .filter(|n| *n != "_");
    Some(name.unwrap_or("").to_string())
}

/// The type a Go method belongs to, and the name it gives its receiver;
/// `None` when `def` is not a Go method.
fn go_owner(def: Node, src: &[u8]) -> Option<Owner> {
    let receiver = go_receiver(def, src)?;
    let recv = def.child_by_field_name("receiver")?;
    let mut c = recv.walk();
    let decl = recv
        .named_children(&mut c)
        .find(|d| d.kind() == "parameter_declaration")?;
    let mut ty = decl.child_by_field_name("type")?;
    // `*Server[T]`: the pointer and the type arguments are not the type's name.
    loop {
        match ty.kind() {
            "pointer_type" | "parenthesized_type" => {
                let mut k = ty.walk();
                let inner = ty.named_children(&mut k).next();
                ty = inner?;
            }
            "generic_type" => ty = ty.child_by_field_name("type")?,
            _ => break,
        }
    }
    Some(Owner {
        receiver,
        type_name: text(ty, src).to_string(),
    })
}

/// Every name a Go function binds in its own text, and the bytes it holds
/// over: a parameter in the whole function, a variable from the end of its
/// declaration (`x := x.f()` calls the outer `x`) to the end of its block, a
/// range or type-switch variable in its statement. Sorted.
fn go_locals(def: Node, src: &[u8]) -> Vec<Local> {
    // The smallest construct a name declared inside `n` belongs to.
    fn scope_end(n: Node) -> usize {
        let mut p = n.parent();
        while let Some(x) = p {
            if matches!(
                x.kind(),
                "block"
                    | "if_statement"
                    | "for_statement"
                    | "expression_switch_statement"
                    | "type_switch_statement"
                    | "expression_case"
                    | "type_case"
                    | "default_case"
                    | "communication_case"
                    | "func_literal"
                    | "function_declaration"
                    | "method_declaration"
            ) {
                return x.end_byte();
            }
            p = x.parent();
        }
        n.end_byte()
    }
    let mut names: Vec<Local> = Vec::new();
    let mut stack = vec![def];
    while let Some(n) = stack.pop() {
        let mut add = |list: Node, from: usize, until: usize| {
            let mut ids = Vec::new();
            if list.kind() == "identifier" {
                ids.push(list);
            }
            let mut c = list.walk();
            ids.extend(list.named_children(&mut c).filter(|x| x.kind() == "identifier"));
            for id in ids {
                names.push(Local { name: text(id, src).to_string(), from, until });
            }
        };
        match n.kind() {
            "short_var_declaration" => {
                if let Some(left) = n.child_by_field_name("left") {
                    add(left, n.end_byte(), scope_end(n));
                }
            }
            // The variables of `for k, v := range xs` live in the statement.
            "range_clause" => {
                if let Some(left) = n.child_by_field_name("left") {
                    add(left, n.end_byte(), scope_end(n));
                }
            }
            "var_spec" | "const_spec" => {
                let mut c = n.walk();
                let ids: Vec<Node> = n.children_by_field_name("name", &mut c).collect();
                for id in ids {
                    add(id, n.end_byte(), scope_end(n));
                }
            }
            "parameter_declaration" | "variadic_parameter_declaration" => {
                let mut c = n.walk();
                let ids: Vec<Node> = n.children_by_field_name("name", &mut c).collect();
                for id in ids {
                    add(id, n.start_byte(), scope_end(n));
                }
            }
            "type_switch_statement" => {
                if let Some(alias) = n.child_by_field_name("alias") {
                    add(alias, alias.end_byte(), n.end_byte());
                }
            }
            _ => {}
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
    names.retain(|l| l.name != "_");
    names.sort();
    names
}

/// A Go file's package and what it imports.
fn go_scope(root: Node, src: &[u8]) -> FileScope {
    let mut scope = FileScope::default();
    let mut c = root.walk();
    for top in root.named_children(&mut c) {
        match top.kind() {
            "package_clause" => {
                let mut k = top.walk();
                let name = top
                    .named_children(&mut k)
                    .find(|n| n.kind() == "package_identifier");
                if let Some(n) = name {
                    scope.package = text(n, src).to_string();
                }
            }
            "import_declaration" => {
                let mut specs = Vec::new();
                let mut k = top.walk();
                for child in top.named_children(&mut k) {
                    match child.kind() {
                        "import_spec" => specs.push(child),
                        "import_spec_list" => {
                            let mut j = child.walk();
                            specs.extend(child.named_children(&mut j).filter(|s| s.kind() == "import_spec"));
                        }
                        _ => {}
                    }
                }
                for spec in specs {
                    let Some(path) = spec.child_by_field_name("path") else {
                        continue;
                    };
                    let path = text(path, src).trim_matches(|c| c == '"' || c == '`').to_string();
                    let mut import = Import { path, name: None, dot: false };
                    if let Some(name) = spec.child_by_field_name("name") {
                        match name.kind() {
                            "dot" => import.dot = true,
                            // `_` binds nothing.
                            "blank_identifier" => continue,
                            _ => import.name = Some(text(name, src).to_string()),
                        }
                    }
                    scope.imports.push(import);
                }
            }
            _ => {}
        }
    }
    scope
}

/// `async def`, `async function`, `async fn`: a call returns before the body runs.
fn is_async(def: Node) -> bool {
    let mut c = def.walk();
    let kids: Vec<Node> = def.children(&mut c).collect();
    kids.iter().any(|k| {
        k.kind() == "async"
            || (k.kind() == "function_modifiers" && {
                let mut c2 = k.walk();
                let found = k.children(&mut c2).any(|m| m.kind() == "async");
                found
            })
    })
}

/// An abstract method or a body that only stands in for one: a docstring
/// and then `...`, `raise NotImplementedError`, or `todo!()` /
/// `unimplemented!()`; or a function decorated `@abstractmethod`/`@overload`.
fn is_stub(def: Node, body: Node, src: &[u8], profile: &dyn super::engine::Profile) -> bool {
    let head_start = profile.definition_start(def).min(body.start_byte());
    let head = String::from_utf8_lossy(&src[head_start..body.start_byte()]);
    if head.contains("abstractmethod")
        || head.contains("@overload")
        || head.contains("typing.overload")
    {
        return true;
    }
    let mut c = body.walk();
    let stmts: Vec<Node> = body
        .named_children(&mut c)
        .filter(|s| !s.kind().contains("comment"))
        .collect();
    let docstring = |s: &Node| {
        s.kind() == "expression_statement" && s.named_child(0).is_some_and(|x| x.kind() == "string")
    };
    let rest: Vec<&Node> = stmts.iter().filter(|s| !docstring(s)).collect();
    let [only] = rest.as_slice() else {
        return false;
    };
    let t = text(**only, src).trim();
    t == "..."
        || t.starts_with("raise NotImplementedError")
        || t.starts_with("todo!")
        || t.starts_with("unimplemented!")
}

/// Named boundaries that hold functions rather than being one.
const CONTAINERS: &[&str] = &[
    "class_declaration",
    "class",
    "abstract_class_declaration",
    "class_definition",
    "impl_item",
    "trait_item",
    "mod_item",
];

const JS_FUNCTION_VALUES: &[&str] = &[
    "arrow_function",
    "function_expression",
    "function",
    "generator_function",
];

/// `(name node, definition node, body node)` when `n` is a named function
/// with a body. A JavaScript arrow or function expression is named only when
/// bound outside any function (module or class level, or an object
/// property); inside a function it is anonymous and counted in its parent.
fn named_function<'t>(
    n: Node<'t>,
    g: Grammar,
    inside_fn: bool,
) -> Option<(Node<'t>, Node<'t>, Node<'t>)> {
    let field = |x: Node<'t>, f: &str| x.child_by_field_name(f);
    match (g, n.kind()) {
        (Grammar::Rust, "function_item") | (Grammar::Python, "function_definition") => {
            Some((field(n, "name")?, n, field(n, "body")?))
        }
        (Grammar::Go, "function_declaration" | "method_declaration") => {
            Some((field(n, "name")?, n, field(n, "body")?))
        }
        (Grammar::C, _) | (Grammar::Rust, _) | (Grammar::Python, _) | (Grammar::Go, _) => None,
        (_, "function_declaration" | "generator_function_declaration" | "method_definition") => {
            Some((field(n, "name")?, n, field(n, "body")?))
        }
        (_, "variable_declarator" | "pair" | "public_field_definition" | "field_definition")
            if !inside_fn =>
        {
            let value = field(n, "value")?;
            if !JS_FUNCTION_VALUES.contains(&value.kind()) {
                return None;
            }
            let name = field(n, "name")
                .or_else(|| field(n, "key"))
                .or_else(|| field(n, "property"))?;
            Some((name, value, field(value, "body")?))
        }
        _ => None,
    }
}

fn count_errors(root: Node) -> usize {
    let mut n_err = 0;
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.is_error() || n.is_missing() {
            n_err += 1;
        }
        if n.has_error() {
            let mut c = n.walk();
            stack.extend(n.children(&mut c));
        }
    }
    n_err
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(g: Grammar, src: &str) -> Vec<(String, usize)> {
        scan_file("x", src.as_bytes(), g)
            .0
            .into_iter()
            .map(|f| (f.name, f.name_line))
            .collect()
    }

    #[test]
    fn named_functions_with_bodies_are_found_on_their_name_line() {
        let py = "@dec\ndef top(a):\n    def inner():\n        return 1\n    return inner()\n\nclass K:\n    def m(self):\n        return lambda x: x\n";
        assert_eq!(
            names(Grammar::Python, py),
            vec![("top".into(), 2), ("inner".into(), 3), ("m".into(), 8)]
        );
        let rs = "/// d\n#[inline]\nfn a() {}\nimpl S {\n    pub fn\n    b(&self) {}\n}\ntrait T { fn c(&self); fn d(&self) {} }\n";
        assert_eq!(
            names(Grammar::Rust, rs),
            vec![("a".into(), 3), ("b".into(), 6), ("d".into(), 8)]
        );
    }

    #[test]
    fn go_functions_and_methods_are_found_on_their_name_line() {
        let go = "package p\n\n// F does.\nfunc F() {\n\tg := func() {}\n\tg()\n}\n\nfunc (s *S) M(\n\ta int,\n) {\n}\n\nfunc decl() int\n";
        // The closure is anonymous, and a declaration with no body gets no facts.
        assert_eq!(
            names(Grammar::Go, go),
            vec![("F".into(), 4), ("M".into(), 9)]
        );
    }

    /// In Go a bare call to `Walk` from the method `T.Walk` is the package
    /// function, never a recursive call; the method calls itself as `t.Walk()`.
    #[test]
    fn go_methods_recurse_through_their_receiver_and_functions_by_name() {
        let go = "package p\n\nfunc (t *T) Walk() {\n\tWalk(t)\n}\n\nfunc (t *T) Visit() {\n\tt.Visit()\n\tother.Visit()\n}\n\nfunc (*T) Anon() {\n\tAnon()\n}\n\nfunc Rec(n int) int {\n\treturn Rec(n - 1)\n}\n";
        let facts = scan_file("x.go", go.as_bytes(), Grammar::Go).0;
        let selfs: Vec<(&str, usize)> = facts
            .iter()
            .map(|f| (f.name.as_str(), f.tier_a.self_calls))
            .collect();
        assert_eq!(
            selfs,
            vec![("Walk", 0), ("Visit", 1), ("Anon", 0), ("Rec", 1)]
        );
        // Recursion adds one to the cognitive cost.
        assert_eq!(facts[3].tier_a.cognitive, 1);
        assert_eq!(facts[0].tier_a.cognitive, 0);
    }

    /// What a call in a Go function can mean depends on where the function
    /// stands: its package, what the file imports, and the type it is a
    /// method of. The scan reports all three beside the facts.
    #[test]
    fn a_go_function_knows_its_package_imports_and_owner_type() {
        let go = "package demo\n\nimport (\n\t\"fmt\"\n\tstr \"strings\"\n\t. \"math\"\n\t_ \"embed\"\n\traw `os`\n)\n\nfunc Free() {}\n\nfunc (s *Server[T]) Start() {}\n\nfunc (Plain) Anon() {}\n\nfunc (v Value) Get() {}\n";
        let facts = scan_file("a/x.go", go.as_bytes(), Grammar::Go).0;
        let scope = facts[0].scope.as_ref().expect("a Go function has its file scope");
        assert_eq!(scope.package, "demo");
        let imports: Vec<(&str, Option<&str>, bool)> = scope
            .imports
            .iter()
            .map(|i| (i.path.as_str(), i.name.as_deref(), i.dot))
            .collect();
        assert_eq!(
            imports,
            vec![
                ("fmt", None, false),
                ("strings", Some("str"), false),
                ("math", None, true),
                ("os", Some("raw"), false),
            ],
            "a blank import binds nothing, so it is left out"
        );
        assert!(
            std::sync::Arc::ptr_eq(facts[0].scope.as_ref().unwrap(), facts[1].scope.as_ref().unwrap()),
            "one scope per file, shared"
        );
        let owners: Vec<Option<(&str, &str)>> = facts
            .iter()
            .map(|f| f.owner.as_ref().map(|o| (o.receiver.as_str(), o.type_name.as_str())))
            .collect();
        assert_eq!(
            owners,
            vec![
                None,
                Some(("s", "Server")),
                Some(("", "Plain")),
                Some(("v", "Value"))
            ]
        );
    }

    /// The scan reads the file on its own path: Go 1.26's `new(value)` must not
    /// cost it the loop that follows (measured: a test function lost its `for`).
    #[test]
    fn go_new_with_a_value_does_not_cost_the_function_its_loops() {
        let src = "package p\n\nfunc TestA(t *T) {\n\ttests := []S{\n\t\t{a: new(\"/app\")},\n\t\t{a: new(\"/\")},\n\t\t{a: new(1)},\n\t}\n\tfor _, tt := range tests {\n\t\tt.Run(tt.name, func(t *T) {\n\t\t\t_ = tt\n\t\t})\n\t}\n}\n\nfunc After() {}\n";
        let (facts, errors) = scan_file("x.go", src.as_bytes(), Grammar::Go);
        assert_eq!(errors, 0, "the renamed read is clean");
        let a = &facts.iter().find(|f| f.name == "TestA").unwrap().tier_a;
        assert_eq!((a.cyclomatic, a.loop_count), (2, 1));
        assert!(facts.iter().any(|f| f.name == "After"));
    }

    #[test]
    fn bodyless_declarations_get_no_facts() {
        let ts = "function over(a: string): void;\nfunction over(a: any) { return a; }\ndeclare function amb(): void;\nabstract class A { abstract m(): void; n() { return 1; } }\ninterface I { q(): void }\n";
        assert_eq!(
            names(Grammar::TypeScript, ts),
            vec![("over".into(), 2), ("n".into(), 4)]
        );
        let py = "def stub(): ...\n";
        let f = &scan_file("x", py.as_bytes(), Grammar::Python).0[0];
        assert_eq!(
            (f.name.as_str(), f.tier_a.cyclomatic),
            ("stub", 1),
            "a `...` body is a body"
        );
    }

    #[test]
    fn js_named_arrows_at_module_and_class_level_only() {
        let js = "const a = () => 1;\nexport const b = function () { const c = () => 2; return c(); };\nconst o = { d: () => 3 };\nclass K { e = () => 4; f() {} }\n";
        assert_eq!(
            names(Grammar::JavaScript, js),
            vec![
                ("a".into(), 1),
                ("b".into(), 2),
                ("d".into(), 3),
                ("e".into(), 4),
                ("f".into(), 4)
            ]
        );
    }

    #[test]
    fn hashes_cover_the_exact_bytes_and_errors_are_counted() {
        let (facts, errors) = scan_file(
            "x",
            b"def f(:\n    return 1\n\ndef g():\n    return 2\n",
            Grammar::Python,
        );
        assert!(errors > 0);
        let g = facts.iter().find(|f| f.name == "g").unwrap();
        assert_eq!(g.definition_sha256.as_deref().map(str::len), Some(64));
    }
}
