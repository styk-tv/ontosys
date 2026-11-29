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

/// A field of a Go struct. An embedded field is named by its type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldDecl {
    pub name: String,
    /// The type as written, `*` included.
    pub ty: String,
    pub embedded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeKind {
    Struct(Vec<FieldDecl>),
    /// The methods an interface lists and the interfaces it embeds, as written.
    Interface { methods: Vec<String>, embeds: Vec<String> },
    /// `type A = B`.
    Alias(String),
    /// `type A B`: the underlying type, as written.
    Defined(String),
}

/// A type a Go file declares at its top level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDecl {
    pub name: String,
    pub kind: TypeKind,
}

/// What a file says about the names its functions use: its package, its
/// imports and the types it declares. One value per file, shared by that
/// file's functions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileScope {
    pub package: String,
    pub imports: Vec<Import>,
    pub types: Vec<TypeDecl>,
}

/// The type a method belongs to and the name it gives its receiver.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Owner {
    /// The receiver variable (`""` when it has none or it is `_`).
    pub receiver: String,
    /// The receiver's type without `*` and type arguments.
    pub type_name: String,
}

/// What the source says a bound name holds.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Binding {
    /// Nothing the source states: a range variable, a call to a method.
    Unknown,
    /// A declared type, as written (`*Client`, `http.Client`).
    Type(String),
    /// The `index`th result of calling `callee` (`NewClient`, `pkg.Open`).
    Call { callee: String, index: usize },
    /// The `index`th variable of `for ... := range expr`.
    Range { expr: String, index: usize },
}

/// A name a Go function binds, and the bytes it holds over: from the end of
/// its declaration to the end of the block it is declared in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Local {
    pub name: String,
    pub from: usize,
    pub until: usize,
    pub binding: Binding,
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
    /// Go: the types of the function's results, as written, one per value.
    pub results: Vec<String>,
    /// Python: where the function stands and what it binds.
    pub py: Option<super::py_scan::PyFnInfo>,
    /// JavaScript and TypeScript: where the function stands and what it binds.
    pub js: Option<super::js_scan::JsFnInfo>,
    /// Rust: where the function stands, what it binds and the calls it writes.
    pub rs: Option<super::rs_scan::RsFnInfo>,
}

/// Facts for every named function with a body, in document order, and the
/// file's error nodes. The file is parsed from its bytes, so every hash is
/// over the bytes as they are.
pub fn scan_file(rel_path: &str, bytes: &[u8], grammar: Grammar) -> (Vec<FunctionFacts>, usize) {
    let out = scan_file_full(rel_path, bytes, grammar);
    (out.facts, out.errors)
}

/// What a scan found in one file.
pub struct ScanOut {
    pub facts: Vec<FunctionFacts>,
    pub errors: usize,
    /// Go: the file's package, imports and types, also when it has no
    /// function (a file of types is where a field's type is declared).
    pub scope: Option<std::sync::Arc<FileScope>>,
    /// Python: the file's imports and classes, also when it has no function
    /// (an `__init__.py` that only re-exports is where a name comes from).
    pub py_scope: Option<std::sync::Arc<super::py_scan::PyScope>>,
    /// JavaScript and TypeScript: the file's imports, exports and classes.
    pub js_scope: Option<std::sync::Arc<super::js_scan::JsScope>>,
    /// Rust: the file's modules, uses, types and impl blocks.
    pub rs_scope: Option<std::sync::Arc<super::rs_scan::RsScope>>,
}

/// As [`scan_file`], with the file's scope.
pub fn scan_file_full(rel_path: &str, bytes: &[u8], grammar: Grammar) -> ScanOut {
    let none = |errors| ScanOut { facts: Vec::new(), errors, scope: None, py_scope: None, js_scope: None, rs_scope: None };
    let (Some(lang), Some(profile)) = (grammar.language(), grammar.profile()) else {
        return none(0);
    };
    let mut parser = Parser::new();
    if parser.set_language(&lang).is_err() {
        return none(1);
    }
    let tree = if grammar == Grammar::Go {
        crate::parser::parse_go_tree(&mut parser, bytes)
    } else {
        parser.parse(bytes, None)
    };
    let Some(tree) = tree else {
        return none(1);
    };
    let root = tree.root_node();
    let errors = if root.has_error() {
        count_errors(root)
    } else {
        0
    };
    let go_scope = (grammar == Grammar::Go)
        .then(|| std::sync::Arc::new(go_scope(root, bytes)));
    let py_scope = (grammar == Grammar::Python)
        .then(|| std::sync::Arc::new(super::py_scan::py_scope(root, bytes)));
    // Rust: code a macro holds is read too (the parser declares its items), and
    // its items join the file's scope before any function's view of it is taken.
    let snippets: Vec<(crate::parser::rust_parser::MacroSnippet, tree_sitter::Tree)> = if grammar == Grammar::Rust {
        std::str::from_utf8(bytes)
            .map(crate::parser::rust_parser::macro_snippets)
            .unwrap_or_default()
            .into_iter()
            .filter_map(|sn| crate::parser::rust_parser::parse_tree(&sn.text).map(|t| (sn, t)))
            .collect()
    } else {
        Vec::new()
    };
    let rs_scope = (grammar == Grammar::Rust).then(|| {
        let mut sc = super::rs_scan::rs_scope(root, bytes);
        for (sn, t) in &snippets {
            super::rs_scan::add_snippet_items(&mut sc, t.root_node(), sn);
        }
        std::sync::Arc::new(sc)
    });
    let js_scope = matches!(grammar, Grammar::JavaScript | Grammar::TypeScript | Grammar::Tsx)
        .then(|| std::sync::Arc::new(super::js_scan::js_scope(root, bytes)));
    let collect = |root: Node, bytes: &[u8], snippet: Option<&crate::parser::rust_parser::MacroSnippet>| -> Vec<FunctionFacts> {
        let mut out = Vec::new();
        let mut stack = vec![(root, false)];
        while let Some((n, inside_fn)) = stack.pop() {
            // a template's `fn $name` names nothing (the parser declares none)
            let found = named_function(n, grammar, inside_fn).filter(|(name, _, _)| !text(*name, bytes).starts_with('$'));
            if let Some((name_node, def, body)) = found {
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
                    results: if grammar == Grammar::Go { go_results(def, bytes) } else { Vec::new() },
                    py: py_scope.as_ref().map(|sc| super::py_scan::py_fn_info(def, bytes, sc)),
                    js: js_scope.as_ref().map(|sc| super::js_scan::js_fn_info(def, bytes, sc, name_node)),
                    rs: rs_scope.as_ref().map(|sc| super::rs_scan::rs_fn_info_at(def, bytes, sc, snippet)),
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
        out
    };
    let mut out = collect(root, bytes, None);
    for (sn, t) in &snippets {
        for mut f in collect(t.root_node(), sn.text.as_bytes(), Some(sn)) {
            shift_lines(&mut f, sn.row0);
            out.push(f);
        }
    }
    ScanOut { facts: out, errors, scope: go_scope, py_scope, js_scope, rs_scope }
}

/// Facts read from code a macro holds name lines of that code: make them the file's.
fn shift_lines(f: &mut FunctionFacts, rows: usize) {
    f.name_line += rows;
    for c in &mut f.tier_a.calls {
        c.line += rows;
    }
    for l in &mut f.tier_a.loops {
        l.line += rows;
    }
    for l in &mut f.loops {
        l.site.line += rows;
    }
    for c in &mut f.evidence.concat_in_loops {
        c.0 += rows;
    }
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
        // The identifiers of a name list, in order (a blank one keeps its place).
        fn idents(list: Node) -> Vec<Node> {
            if list.kind() == "identifier" {
                return vec![list];
            }
            let mut c = list.walk();
            let v: Vec<Node> = list.named_children(&mut c).filter(|x| x.kind() == "identifier").collect();
            v
        }
        let mut add = |ids: &[Node], from: usize, until: usize, bindings: Vec<Binding>| {
            for (id, binding) in ids.iter().zip(bindings) {
                names.push(Local { name: text(*id, src).to_string(), from, until, binding });
            }
        };
        match n.kind() {
            "short_var_declaration" => {
                if let Some(left) = n.child_by_field_name("left") {
                    let ids = idents(left);
                    let b = go_bindings(ids.len(), n.child_by_field_name("right"), src);
                    add(&ids, n.end_byte(), scope_end(n), b);
                }
            }
            // The variables of `for k, v := range xs` live in the statement.
            "range_clause" => {
                if let Some(left) = n.child_by_field_name("left") {
                    let ids = idents(left);
                    let expr = n.child_by_field_name("right").map(|r| compact_text(r, src));
                    let b = (0..ids.len())
                        .map(|index| match &expr {
                            Some(expr) => Binding::Range { expr: expr.clone(), index },
                            None => Binding::Unknown,
                        })
                        .collect();
                    add(&ids, n.end_byte(), scope_end(n), b);
                }
            }
            "var_spec" | "const_spec" => {
                let mut c = n.walk();
                let ids: Vec<Node> = n.children_by_field_name("name", &mut c).collect();
                let b = match n.child_by_field_name("type") {
                    Some(t) => vec![Binding::Type(compact_text(t, src)); ids.len()],
                    None if n.kind() == "var_spec" => go_bindings(ids.len(), n.child_by_field_name("value"), src),
                    None => vec![Binding::Unknown; ids.len()],
                };
                add(&ids, n.end_byte(), scope_end(n), b);
            }
            "parameter_declaration" | "variadic_parameter_declaration" => {
                let mut c = n.walk();
                let ids: Vec<Node> = n.children_by_field_name("name", &mut c).collect();
                let ty = n.child_by_field_name("type").map(|t| compact_text(t, src));
                let b = match (ty, n.kind()) {
                    (Some(t), "variadic_parameter_declaration") => vec![Binding::Type(format!("[]{t}")); ids.len()],
                    (Some(t), _) => vec![Binding::Type(t); ids.len()],
                    (None, _) => vec![Binding::Unknown; ids.len()],
                };
                add(&ids, n.start_byte(), scope_end(n), b);
            }
            "type_switch_statement" => {
                if let Some(alias) = n.child_by_field_name("alias") {
                    let ids = idents(alias);
                    let b = vec![Binding::Unknown; ids.len()];
                    add(&ids, alias.end_byte(), n.end_byte(), b);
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

/// The types of a Go function's results, as written, one per value.
fn go_results(def: Node, src: &[u8]) -> Vec<String> {
    let Some(result) = def.child_by_field_name("result") else {
        return Vec::new();
    };
    if result.kind() != "parameter_list" {
        return vec![compact_text(result, src)];
    }
    let mut out = Vec::new();
    let mut c = result.walk();
    for decl in result.named_children(&mut c).filter(|d| matches!(d.kind(), "parameter_declaration" | "variadic_parameter_declaration")) {
        let Some(ty) = decl.child_by_field_name("type") else { continue };
        let mut k = decl.walk();
        let names = decl.children_by_field_name("name", &mut k).count().max(1);
        for _ in 0..names {
            out.push(compact_text(ty, src));
        }
    }
    out
}

/// A node's text on one line.
fn compact_text(n: Node, src: &[u8]) -> String {
    text(n, src).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The types a Go file declares at its top level.
fn go_types(decl: Node, src: &[u8], out: &mut Vec<TypeDecl>) {
    let mut c = decl.walk();
    for spec in decl.children(&mut c).filter(|c| matches!(c.kind(), "type_spec" | "type_alias")) {
        let (Some(name), Some(ty)) = (spec.child_by_field_name("name"), spec.child_by_field_name("type")) else {
            continue;
        };
        let kind = match ty.kind() {
            _ if spec.kind() == "type_alias" => TypeKind::Alias(compact_text(ty, src)),
            "struct_type" => TypeKind::Struct(go_fields(ty, src)),
            "interface_type" => go_interface(ty, src),
            _ => TypeKind::Defined(compact_text(ty, src)),
        };
        out.push(TypeDecl { name: text(name, src).to_string(), kind });
    }
}

fn go_fields(struct_type: Node, src: &[u8]) -> Vec<FieldDecl> {
    let mut out = Vec::new();
    let mut c = struct_type.walk();
    let Some(list) = struct_type.children(&mut c).find(|c| c.kind() == "field_declaration_list") else {
        return out;
    };
    let mut k = list.walk();
    for decl in list.children(&mut k).filter(|d| d.kind() == "field_declaration") {
        let Some(ty) = decl.child_by_field_name("type") else { continue };
        let ty_text = compact_text(ty, src);
        let mut nc = decl.walk();
        let names: Vec<&str> = decl.children_by_field_name("name", &mut nc).map(|x| text(x, src)).collect();
        if names.is_empty() {
            // An embedded field is named by its type; the grammar keeps the
            // `*` of an embedded pointer outside the type node.
            let ty_text = if decl.children(&mut nc).any(|c| c.kind() == "*") { format!("*{ty_text}") } else { ty_text };
            let base = ty_text.trim_start_matches('*');
            let base = base.split('[').next().unwrap_or(base);
            let name = base.rsplit('.').next().unwrap_or(base).to_string();
            out.push(FieldDecl { name, ty: ty_text, embedded: true });
        } else {
            for name in names.into_iter().filter(|n| *n != "_") {
                out.push(FieldDecl { name: name.to_string(), ty: ty_text.clone(), embedded: false });
            }
        }
    }
    out
}

fn go_interface(interface_type: Node, src: &[u8]) -> TypeKind {
    let (mut methods, mut embeds) = (Vec::new(), Vec::new());
    let mut c = interface_type.walk();
    for elem in interface_type.named_children(&mut c) {
        match elem.kind() {
            "method_elem" => {
                if let Some(n) = elem.child_by_field_name("name") {
                    methods.push(text(n, src).to_string());
                }
            }
            "type_elem" => {
                let mut k = elem.walk();
                let mut kids = elem.named_children(&mut k);
                if let (Some(only), None) = (kids.next(), kids.next()) {
                    if matches!(only.kind(), "type_identifier" | "qualified_type" | "generic_type") {
                        embeds.push(compact_text(only, src));
                    }
                }
            }
            _ => {}
        }
    }
    TypeKind::Interface { methods, embeds }
}

/// What the source says a value bound from `e` holds, taking the
/// `index`th of its values.
fn go_binding(e: Node, index: usize, src: &[u8]) -> Binding {
    match e.kind() {
        "parenthesized_expression" => {
            let mut c = e.walk();
            let inner = e.named_children(&mut c).next();
            inner.map_or(Binding::Unknown, |i| go_binding(i, index, src))
        }
        "unary_expression" if index == 0 => {
            let is_address = e.child_by_field_name("operator").is_some_and(|o| text(o, src) == "&");
            match e.child_by_field_name("operand") {
                Some(op) if is_address && op.kind() == "composite_literal" => op
                    .child_by_field_name("type")
                    .map_or(Binding::Unknown, |t| Binding::Type(format!("*{}", compact_text(t, src)))),
                _ => Binding::Unknown,
            }
        }
        "composite_literal" if index == 0 => e
            .child_by_field_name("type")
            .map_or(Binding::Unknown, |t| Binding::Type(compact_text(t, src))),
        "type_assertion_expression" if index == 0 => e
            .child_by_field_name("type")
            .map_or(Binding::Unknown, |t| Binding::Type(compact_text(t, src))),
        "call_expression" => {
            let Some(mut f) = e.child_by_field_name("function") else { return Binding::Unknown };
            if f.kind() == "index_expression" {
                match f.child_by_field_name("operand") {
                    Some(o) => f = o,
                    None => return Binding::Unknown,
                }
            }
            match f.kind() {
                "identifier" if text(f, src) == "new" => {
                    let arg = e.child_by_field_name("arguments").and_then(|a| {
                        let mut c = a.walk();
                        let first = a.named_children(&mut c).next();
                        first
                    });
                    match arg {
                        Some(t) if index == 0 => Binding::Type(format!("*{}", compact_text(t, src))),
                        _ => Binding::Unknown,
                    }
                }
                "identifier" | "selector_expression" => Binding::Call { callee: compact_text(f, src), index },
                _ => Binding::Unknown,
            }
        }
        _ => Binding::Unknown,
    }
}

/// The bindings of the names on the left of `left := right` (or `var left = right`).
fn go_bindings(count: usize, right: Option<Node>, src: &[u8]) -> Vec<Binding> {
    let exprs: Vec<Node> = right
        .map(|r| {
            if r.kind() == "expression_list" {
                let mut c = r.walk();
                r.named_children(&mut c).collect()
            } else {
                vec![r]
            }
        })
        .unwrap_or_default();
    (0..count)
        .map(|i| {
            if exprs.len() == count {
                go_binding(exprs[i], 0, src)
            } else if exprs.len() == 1 {
                go_binding(exprs[0], i, src)
            } else {
                Binding::Unknown
            }
        })
        .collect()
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
            "type_declaration" => go_types(top, src, &mut scope.types),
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
