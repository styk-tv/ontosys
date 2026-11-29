//! # Rust scope
//!
//! What a Rust file says about the names its functions use: the modules it
//! declares, what it imports with `use`, the types, traits and impl blocks it
//! defines (a struct's fields with the types written, the methods of a trait),
//! and, for each function, where it stands (module, impl or trait, the
//! functions around it), its parameters, the names its body binds with what each
//! is bound to, and each call written in it. [`super::rs_calls`] reads a call
//! against these.
//!
//! Nothing is inferred beyond what is written: a binding has a type only when
//! it is annotated, or assigned a struct literal, a path call or a method call
//! whose type the resolver can follow.

use super::profiles::text;
use std::collections::HashMap;
use std::sync::Arc;
use tree_sitter::Node;

/// What a bound name holds, as far as the source says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RsTy {
    Unknown,
    /// A type written (`let x: Foo`, a parameter, `as Foo`, a struct literal).
    Ann(String),
    /// The result of calling a path (`Foo::new`, `make`).
    Call(String),
    /// The result of a method call: the receiver as written, and the method.
    Method(String, String),
    /// Another name or field path (`other`, `self.field`).
    Path(String),
    /// `expr?`: what the `Result` or `Option` holds.
    Try(Box<RsTy>),
}

/// A name `use` brings into a module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsUse {
    /// The inline modules of the file around the `use`.
    pub mod_path: Vec<String>,
    /// The name it is known by (`""` for a glob).
    pub local: String,
    /// The full path, segments only (`["crate", "a", "b"]`).
    pub path: Vec<String>,
    pub glob: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RsKind {
    Struct,
    Enum,
    Trait,
    Alias,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsType {
    pub mod_path: Vec<String>,
    pub name: String,
    pub kind: RsKind,
    /// Struct fields with the type as written (a tuple's by position).
    pub fields: Vec<(String, String)>,
    pub variants: Vec<String>,
    /// A trait's supertraits; an alias's aliased type.
    pub bounds: Vec<String>,
    /// A trait's methods, with and without a default body.
    pub methods: Vec<(String, bool)>,
    pub generics: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsImpl {
    pub mod_path: Vec<String>,
    /// The type written (`Foo<T>`, `&'a Foo`, `T`).
    pub self_ty: String,
    pub trait_: Option<String>,
    /// The impl's generic parameters with their bounds, `where` clauses merged in.
    pub generics: Vec<(String, Vec<String>)>,
    pub methods: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsMod {
    pub parent: Vec<String>,
    pub name: String,
    pub inline: bool,
    /// `#[path = "…"]`
    pub path_attr: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RsScope {
    pub uses: Vec<RsUse>,
    pub types: Vec<RsType>,
    pub impls: Vec<RsImpl>,
    pub mods: Vec<RsMod>,
    /// Free functions: (module path, name).
    pub fns: Vec<(Vec<String>, String)>,
    /// Constants and statics: (module path, name).
    pub values: Vec<(Vec<String>, String)>,
    /// `extern crate a as b;`: (module path, local, crate)
    pub extern_crates: Vec<(Vec<String>, String, String)>,
    /// The start byte of each impl block, to find it from a method.
    pub impl_at: HashMap<usize, usize>,
}

/// A call as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsCall {
    /// `Foo::new`, `a::b::f`, `f`, `<T as Tr>::m` (generic arguments left out), for a path call.
    pub path: Option<String>,
    /// The receiver text and the method, for a method call.
    pub method: Option<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RsFnInfo {
    /// Module path, owner and name: `a::b::impl#2::run`.
    pub qual: String,
    pub mod_path: Vec<String>,
    /// The impl block the function is in (an index into the scope's impls).
    pub impl_idx: Option<usize>,
    /// The trait whose body holds the function (a default method).
    pub trait_name: Option<String>,
    /// The functions around it (their quals), outermost first.
    pub outer: Vec<String>,
    pub scope: Arc<RsScope>,
    /// `self`, `&self`, `&mut self`: whether the function takes a receiver.
    pub has_self: bool,
    /// `self: Pin<&mut Self>`: the type `self` is written with, when it is.
    pub self_ty: Option<String>,
    pub is_async: bool,
    pub params: Vec<(String, String)>,
    pub ret: Option<String>,
    /// The function's generic parameters with their bounds, `where` clauses merged in.
    pub generics: Vec<(String, Vec<String>)>,
    /// Every name the body binds (params included), with what each holds.
    pub locals: Vec<(String, RsTy)>,
    /// The bytes over which each of `locals` is bound, same order.
    pub local_at: Vec<(usize, usize)>,
    /// Where each bound name is bound, as byte ranges: a `let` from the end of its
    /// statement (`let m = m();` calls the function) to the end of its block, a
    /// parameter throughout.
    pub bound: HashMap<String, Vec<(usize, usize)>>,
    /// `use` declarations inside the body.
    pub local_uses: Vec<RsUse>,
    /// Each call in the body, by the start byte of its argument list (two calls of
    /// a chain start at one byte; their arguments do not).
    pub calls: HashMap<usize, RsCall>,
}

fn one_line(n: Node, src: &[u8]) -> String {
    text(n, src).split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `a::<T>::b` → `a::b`
fn strip_generics(s: &str) -> String {
    let mut out = String::new();
    let mut depth = 0;
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'<' if depth > 0 || s[..i].ends_with("::") => depth += 1,
            b'>' if depth > 0 => depth -= 1,
            c if depth == 0 => out.push(c as char),
            _ => {}
        }
        i += 1;
    }
    out.trim_end_matches("::").to_string()
}

fn segments(s: &str) -> Vec<String> {
    strip_generics(s).split("::").map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect()
}

fn generics_of(n: Node, src: &[u8]) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    if let Some(list) = n.child_by_field_name("type_parameters") {
        let mut c = list.walk();
        for p in list.named_children(&mut c) {
            let name = match p.kind() {
                "type_parameter" => p.child_by_field_name("name").map(|x| text(x, src).to_string()),
                "const_parameter" => p.child_by_field_name("name").map(|x| text(x, src).to_string()),
                _ => None,
            };
            if let Some(name) = name {
                let bounds = match p.child_by_field_name("bounds") {
                    Some(b) => {
                        let mut k = b.walk();
                        let v: Vec<String> = b.named_children(&mut k).map(|x| one_line(x, src)).collect();
                        v
                    }
                    None => Vec::new(),
                };
                out.push((name, bounds));
            }
        }
    }
    // `where T: Tr + Send`
    let mut c = n.walk();
    for w in n.children(&mut c).filter(|k| k.kind() == "where_clause") {
        let mut k = w.walk();
        for pred in w.named_children(&mut k).filter(|x| x.kind() == "where_predicate") {
            let Some(left) = pred.child_by_field_name("left") else { continue };
            let name = text(left, src).to_string();
            let mut bounds = Vec::new();
            if let Some(b) = pred.child_by_field_name("bounds") {
                let mut m = b.walk();
                bounds.extend(b.named_children(&mut m).map(|x| one_line(x, src)));
            }
            match out.iter_mut().find(|(n, _)| *n == name) {
                Some((_, bs)) => bs.extend(bounds),
                None => out.push((name, bounds)),
            }
        }
    }
    out
}

// ---- use ---------------------------------------------------------------------

fn flatten_use(n: Node, src: &[u8], prefix: &[String], mod_path: &[String], out: &mut Vec<RsUse>) {
    let path_of = |x: Node| -> Vec<String> { segments(text(x, src)) };
    match n.kind() {
        "identifier" | "scoped_identifier" | "crate" | "self" | "super" => {
            let mut path: Vec<String> = prefix.to_vec();
            path.extend(path_of(n));
            if let Some(last) = path.last().cloned() {
                out.push(RsUse { mod_path: mod_path.to_vec(), local: last, path, glob: false });
            }
        }
        "use_as_clause" => {
            let mut path: Vec<String> = prefix.to_vec();
            if let Some(p) = n.child_by_field_name("path") {
                path.extend(path_of(p));
            }
            let alias = n.child_by_field_name("alias").map(|a| text(a, src).to_string());
            // `use a::b as _` brings the trait's methods but no name
            if let (Some(alias), false) = (alias, path.is_empty()) {
                if alias != "_" {
                    out.push(RsUse { mod_path: mod_path.to_vec(), local: alias, path, glob: false });
                }
            }
        }
        "use_wildcard" => {
            let mut path: Vec<String> = prefix.to_vec();
            let mut c = n.walk();
            if let Some(p) = n.named_children(&mut c).next() {
                path.extend(path_of(p));
            }
            out.push(RsUse { mod_path: mod_path.to_vec(), local: String::new(), path, glob: true });
        }
        "scoped_use_list" => {
            let mut path: Vec<String> = prefix.to_vec();
            if let Some(p) = n.child_by_field_name("path") {
                path.extend(path_of(p));
            }
            if let Some(list) = n.child_by_field_name("list") {
                flatten_use(list, src, &path, mod_path, out);
            }
        }
        "use_list" => {
            let mut c = n.walk();
            let kids: Vec<Node> = n.named_children(&mut c).collect();
            for k in kids {
                if k.kind() == "self" {
                    if let Some(last) = prefix.last().cloned() {
                        out.push(RsUse { mod_path: mod_path.to_vec(), local: last, path: prefix.to_vec(), glob: false });
                    }
                } else {
                    flatten_use(k, src, prefix, mod_path, out);
                }
            }
        }
        _ => {}
    }
}

// ---- the scope of a file -------------------------------------------------------

pub fn rs_scope(root: Node, src: &[u8]) -> RsScope {
    let mut scope = RsScope::default();
    items(root, src, &[], &mut scope, 0);
    scope
}

/// Add what code a macro holds declares (see [`crate::parser::rust_parser::macro_snippets`]).
/// Items in a function's macro are the function's, not the module's; functions at
/// the top of an impl's or a trait's macro are its methods.
pub fn add_snippet_items(scope: &mut RsScope, root: Node, snippet: &crate::parser::rust_parser::MacroSnippet) {
    use crate::parser::rust_parser::ChainSeg;
    if snippet.chain.iter().any(|c| matches!(c, ChainSeg::Fn(_))) {
        return;
    }
    let src = snippet.text.as_bytes();
    let mod_path: Vec<String> = snippet.chain.iter().filter_map(|c| if let ChainSeg::Mod(m) = c { Some(m.clone()) } else { None }).collect();
    match snippet.chain.last() {
        Some(ChainSeg::Impl(b)) => {
            let names = top_fn_names(root, src);
            if let Some(i) = scope.impl_at.get(b).copied() {
                scope.impls[i].methods.extend(names);
            }
        }
        Some(ChainSeg::Trait(t)) => {
            let mut c = root.walk();
            let fns: Vec<(String, bool)> = root
                .named_children(&mut c)
                .filter(|x| matches!(x.kind(), "function_item" | "function_signature_item"))
                .filter_map(|f| f.child_by_field_name("name").map(|n| (text(n, src).to_string(), f.kind() == "function_item")))
                .collect();
            if let Some(ty) = scope.types.iter_mut().find(|x| x.name == *t && x.kind == RsKind::Trait && x.mod_path == mod_path) {
                ty.methods.extend(fns);
            }
        }
        _ => items(root, src, &mod_path, scope, snippet.byte0),
    }
}

fn top_fn_names(root: Node, src: &[u8]) -> Vec<String> {
    let mut c = root.walk();
    let v: Vec<String> = root
        .named_children(&mut c)
        .filter(|x| matches!(x.kind(), "function_item" | "function_signature_item"))
        .filter_map(|f| f.child_by_field_name("name").map(|n| text(n, src).to_string()))
        .collect();
    v
}

fn items(n: Node, src: &[u8], mod_path: &[String], scope: &mut RsScope, byte0: usize) {
    let mut c = n.walk();
    let kids: Vec<Node> = n.named_children(&mut c).collect();
    for (i, k) in kids.iter().enumerate() {
        match k.kind() {
            "function_item" | "function_signature_item" => {
                if let Some(name) = k.child_by_field_name("name") {
                    scope.fns.push((mod_path.to_vec(), text(name, src).to_string()));
                }
            }
            "use_declaration" => {
                if let Some(arg) = k.child_by_field_name("argument") {
                    flatten_use(arg, src, &[], mod_path, &mut scope.uses);
                }
            }
            "mod_item" => {
                let Some(name) = k.child_by_field_name("name") else { continue };
                let name = text(name, src).to_string();
                let body = k.child_by_field_name("body");
                // `#[path = "x.rs"]` before the item
                let mut path_attr = None;
                let mut j = i;
                while j > 0 && kids[j - 1].kind() == "attribute_item" {
                    j -= 1;
                    let t = one_line(kids[j], src);
                    if let Some(rest) = t.strip_prefix("#[path = \"") {
                        path_attr = rest.strip_suffix("\"]").map(str::to_string);
                    }
                }
                scope.mods.push(RsMod { parent: mod_path.to_vec(), name: name.clone(), inline: body.is_some(), path_attr });
                if let Some(body) = body {
                    let mut inner = mod_path.to_vec();
                    inner.push(name);
                    items(body, src, &inner, scope, byte0);
                }
            }
            "struct_item" | "union_item" => {
                if let Some(name) = k.child_by_field_name("name") {
                    let mut fields = Vec::new();
                    if let Some(body) = k.child_by_field_name("body") {
                        let mut m = body.walk();
                        match body.kind() {
                            "field_declaration_list" => {
                                for f in body.named_children(&mut m).filter(|x| x.kind() == "field_declaration") {
                                    if let (Some(n), Some(t)) = (f.child_by_field_name("name"), f.child_by_field_name("type")) {
                                        fields.push((text(n, src).to_string(), one_line(t, src)));
                                    }
                                }
                            }
                            "ordered_field_declaration_list" => {
                                for t in body.named_children(&mut m).filter(|x| !matches!(x.kind(), "visibility_modifier" | "attribute_item" | "line_comment" | "block_comment")) {
                                    fields.push((fields.len().to_string(), one_line(t, src)));
                                }
                            }
                            _ => {}
                        }
                    }
                    scope.types.push(RsType {
                        mod_path: mod_path.to_vec(),
                        name: text(name, src).to_string(),
                        kind: RsKind::Struct,
                        fields,
                        variants: Vec::new(),
                        bounds: Vec::new(),
                        methods: Vec::new(),
                        generics: generics_of(*k, src).into_iter().map(|g| g.0).collect(),
                    });
                }
            }
            "enum_item" => {
                if let Some(name) = k.child_by_field_name("name") {
                    let mut variants = Vec::new();
                    if let Some(body) = k.child_by_field_name("body") {
                        let mut m = body.walk();
                        variants.extend(body.named_children(&mut m).filter(|x| x.kind() == "enum_variant").filter_map(|v| v.child_by_field_name("name")).map(|x| text(x, src).to_string()));
                    }
                    scope.types.push(RsType {
                        mod_path: mod_path.to_vec(),
                        name: text(name, src).to_string(),
                        kind: RsKind::Enum,
                        fields: Vec::new(),
                        variants,
                        bounds: Vec::new(),
                        methods: Vec::new(),
                        generics: generics_of(*k, src).into_iter().map(|g| g.0).collect(),
                    });
                }
            }
            "trait_item" => {
                if let Some(name) = k.child_by_field_name("name") {
                    let mut methods = Vec::new();
                    if let Some(body) = k.child_by_field_name("body") {
                        let mut m = body.walk();
                        for f in body.named_children(&mut m).filter(|x| matches!(x.kind(), "function_item" | "function_signature_item")) {
                            if let Some(n) = f.child_by_field_name("name") {
                                methods.push((text(n, src).to_string(), f.kind() == "function_item"));
                            }
                        }
                    }
                    let bounds = match k.child_by_field_name("bounds") {
                        Some(b) => {
                            let mut m = b.walk();
                            let v: Vec<String> = b.named_children(&mut m).map(|x| one_line(x, src)).collect();
                            v
                        }
                        None => Vec::new(),
                    };
                    scope.types.push(RsType {
                        mod_path: mod_path.to_vec(),
                        name: text(name, src).to_string(),
                        kind: RsKind::Trait,
                        fields: Vec::new(),
                        variants: Vec::new(),
                        bounds,
                        methods,
                        generics: generics_of(*k, src).into_iter().map(|g| g.0).collect(),
                    });
                }
            }
            "type_item" => {
                if let (Some(name), Some(t)) = (k.child_by_field_name("name"), k.child_by_field_name("type")) {
                    scope.types.push(RsType {
                        mod_path: mod_path.to_vec(),
                        name: text(name, src).to_string(),
                        kind: RsKind::Alias,
                        fields: Vec::new(),
                        variants: Vec::new(),
                        bounds: vec![one_line(t, src)],
                        methods: Vec::new(),
                        generics: generics_of(*k, src).into_iter().map(|g| g.0).collect(),
                    });
                }
            }
            "impl_item" => {
                let methods = match k.child_by_field_name("body") {
                    Some(body) => {
                        let mut m = body.walk();
                        let v: Vec<String> = body
                            .named_children(&mut m)
                            .filter(|x| matches!(x.kind(), "function_item" | "function_signature_item"))
                            .filter_map(|f| f.child_by_field_name("name"))
                            .map(|x| text(x, src).to_string())
                            .collect();
                        v
                    }
                    None => Vec::new(),
                };
                scope.impl_at.insert(byte0 + k.start_byte(), scope.impls.len());
                scope.impls.push(RsImpl {
                    mod_path: mod_path.to_vec(),
                    self_ty: k.child_by_field_name("type").map(|t| one_line(t, src)).unwrap_or_default(),
                    trait_: k.child_by_field_name("trait").map(|t| one_line(t, src)),
                    generics: generics_of(*k, src),
                    methods,
                });
            }
            "const_item" | "static_item" => {
                if let Some(name) = k.child_by_field_name("name") {
                    scope.values.push((mod_path.to_vec(), text(name, src).to_string()));
                }
            }
            "extern_crate_declaration" => {
                if let Some(name) = k.child_by_field_name("name") {
                    let local = k.child_by_field_name("alias").map(|a| text(a, src).to_string()).unwrap_or_else(|| text(name, src).to_string());
                    scope.extern_crates.push((mod_path.to_vec(), local, text(name, src).to_string()));
                }
            }
            _ => {}
        }
    }
}

// ---- one function ---------------------------------------------------------------

fn pattern_names(n: Node, src: &[u8], out: &mut Vec<String>) {
    match n.kind() {
        "identifier" | "shorthand_field_identifier" => {
            let t = text(n, src);
            // a binding, not a unit variant or a constant
            if t.starts_with(|c: char| c.is_lowercase() || c == '_') {
                out.push(t.to_string());
            }
        }
        // `x @ Some(_)`, `ref x`, `mut x`, `&x`, `(a, b)`, `[a, ..]`, `A | B`, `Foo(x)`, `Foo { x, y: z }`
        "captured_pattern" | "ref_pattern" | "mut_pattern" | "reference_pattern" | "tuple_pattern" | "slice_pattern" | "or_pattern" | "tuple_struct_pattern" | "struct_pattern" | "field_pattern" | "match_pattern" => {
            let mut c = n.walk();
            let kids: Vec<Node> = n.named_children(&mut c).collect();
            for k in kids {
                let is = |field: &str| n.child_by_field_name(field).is_some_and(|t| t.id() == k.id());
                // `Some(x)`: the path names no binding; `Foo { field: pat }`: the field name binds
                // nothing; a match guard (`p if cond`) is an expression
                if (matches!(n.kind(), "tuple_struct_pattern" | "struct_pattern") && is("type"))
                    || (n.kind() == "field_pattern" && is("name") && n.child_by_field_name("pattern").is_some())
                    || (n.kind() == "match_pattern" && is("condition"))
                {
                    continue;
                }
                pattern_names(k, src, out);
            }
        }
        _ => {}
    }
}

fn ty_of_value(v: Node, src: &[u8]) -> RsTy {
    match v.kind() {
        "struct_expression" => v.child_by_field_name("name").map_or(RsTy::Unknown, |n| RsTy::Ann(strip_generics(text(n, src)))),
        "call_expression" => match v.child_by_field_name("function") {
            Some(mut f) => {
                if f.kind() == "generic_function" {
                    f = f.child_by_field_name("function").unwrap_or(f);
                }
                match f.kind() {
                    "identifier" | "scoped_identifier" => RsTy::Call(strip_generics(text(f, src))),
                    "field_expression" => match (f.child_by_field_name("value"), f.child_by_field_name("field")) {
                        (Some(r), Some(m)) => RsTy::Method(one_line(r, src), text(m, src).to_string()),
                        _ => RsTy::Unknown,
                    },
                    _ => RsTy::Unknown,
                }
            }
            None => RsTy::Unknown,
        },
        "reference_expression" => v.child_by_field_name("value").map_or(RsTy::Unknown, |x| ty_of_value(x, src)),
        "parenthesized_expression" => {
            let mut c = v.walk();
            let inner = v.named_children(&mut c).next();
            inner.map_or(RsTy::Unknown, |x| ty_of_value(x, src))
        }
        "try_expression" => {
            let mut c = v.walk();
            let inner = v.named_children(&mut c).next();
            match inner.map(|x| ty_of_value(x, src)) {
                Some(RsTy::Unknown) | None => RsTy::Unknown,
                Some(t) => RsTy::Try(Box::new(t)),
            }
        }
        "type_cast_expression" => v.child_by_field_name("type").map_or(RsTy::Unknown, |t| RsTy::Ann(one_line(t, src))),
        "identifier" | "self" | "field_expression" | "await_expression" => RsTy::Path(one_line(v, src)),
        "unary_expression" => {
            let mut c = v.walk();
            let inner = v.named_children(&mut c).next();
            inner.map_or(RsTy::Unknown, |x| ty_of_value(x, src))
        }
        _ => RsTy::Unknown,
    }
}

/// Every name the body binds, with what each holds, and every call it writes.
/// The names a function binds: each with what it holds and the byte from which
/// it is bound.
#[derive(Default)]
struct Bindings {
    locals: Vec<(String, RsTy)>,
    at: Vec<(usize, usize)>,
    bound: HashMap<String, Vec<(usize, usize)>>,
}

impl Bindings {
    fn add(&mut self, name: String, ty: RsTy, from: usize, until: usize) {
        self.bound.entry(name.clone()).or_default().push((from, until));
        self.locals.push((name, ty));
        self.at.push((from, until));
    }
}

/// Where the block a node stands in ends (a `let` is bound to its end).
fn block_end(n: Node) -> usize {
    n.parent().filter(|p| p.kind() == "block").map_or(usize::MAX, |p| p.end_byte())
}

/// Where what an `if let` / `while let` binds stops being bound.
fn condition_end(n: Node) -> usize {
    let mut p = n.parent();
    while let Some(x) = p {
        if matches!(x.kind(), "if_expression" | "while_expression") {
            return x.end_byte();
        }
        p = x.parent();
    }
    usize::MAX
}

/// Every name the body binds, with what each holds, and every call it writes.
fn walk_body(body: Node, src: &[u8], b: &mut Bindings, uses: &mut Vec<RsUse>, calls: &mut HashMap<usize, RsCall>, mod_path: &[String]) {
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        match n.kind() {
            // another function, an impl, a nested module: not this function's
            "function_item" | "impl_item" | "trait_item" | "mod_item" => {
                if n.id() != body.id() {
                    if n.kind() == "function_item" {
                        if let Some(name) = n.child_by_field_name("name") {
                            b.add(text(name, src).to_string(), RsTy::Unknown, 0, usize::MAX);
                        }
                    }
                    continue;
                }
            }
            "let_declaration" => {
                if let Some(p) = n.child_by_field_name("pattern") {
                    let mut names = Vec::new();
                    pattern_names(p, src, &mut names);
                    let single = names.len() == 1 && matches!(p.kind(), "identifier" | "mut_pattern");
                    let ty = if let Some(t) = n.child_by_field_name("type") {
                        RsTy::Ann(one_line(t, src))
                    } else if let Some(v) = n.child_by_field_name("value") {
                        ty_of_value(v, src)
                    } else {
                        RsTy::Unknown
                    };
                    // bound after the statement: `let x = x.f();` reads the x before it
                    for name in names {
                        b.add(name, if single { ty.clone() } else { RsTy::Unknown }, n.end_byte(), block_end(n));
                    }
                }
            }
            "closure_parameters" => {
                let mut c = n.walk();
                for p in n.named_children(&mut c) {
                    let mut names = Vec::new();
                    match p.kind() {
                        "parameter" => {
                            if let Some(pat) = p.child_by_field_name("pattern") {
                                pattern_names(pat, src, &mut names);
                            }
                            let ty = p.child_by_field_name("type").map(|t| RsTy::Ann(one_line(t, src))).unwrap_or(RsTy::Unknown);
                            let until = n.parent().map_or(usize::MAX, |c| c.end_byte());
                            for name in names {
                                b.add(name, ty.clone(), p.start_byte(), until);
                            }
                        }
                        _ => {
                            pattern_names(p, src, &mut names);
                            let until = n.parent().map_or(usize::MAX, |c| c.end_byte());
                            for name in names {
                                b.add(name, RsTy::Unknown, p.start_byte(), until);
                            }
                        }
                    }
                }
            }
            "for_expression" | "match_arm" | "let_condition" => {
                if let Some(p) = n.child_by_field_name("pattern") {
                    let mut names = Vec::new();
                    pattern_names(p, src, &mut names);
                    let until = if n.kind() == "let_condition" { condition_end(n) } else { n.end_byte() };
                    for name in names {
                        b.add(name, RsTy::Unknown, p.start_byte(), until);
                    }
                }
            }
            "use_declaration" => {
                if let Some(arg) = n.child_by_field_name("argument") {
                    flatten_use(arg, src, &[], mod_path, uses);
                }
            }
            "call_expression" => {
                if let Some(mut f) = n.child_by_field_name("function") {
                    if f.kind() == "generic_function" {
                        f = f.child_by_field_name("function").unwrap_or(f);
                    }
                    let call = match f.kind() {
                        "identifier" | "scoped_identifier" => Some(RsCall { path: Some(strip_generics(&one_line(f, src))), method: None }),
                        "field_expression" => match (f.child_by_field_name("value"), f.child_by_field_name("field")) {
                            (Some(r), Some(m)) => Some(RsCall { path: None, method: Some((one_line(r, src), text(m, src).to_string())) }),
                            _ => None,
                        },
                        _ => None,
                    };
                    if let Some(call) = call {
                        let at = n.child_by_field_name("arguments").map_or(n.end_byte(), |a| a.start_byte());
                        calls.insert(at, call);
                    }
                }
            }
            _ => {}
        }
        let mut c = n.walk();
        let kids: Vec<Node> = n.named_children(&mut c).collect();
        stack.extend(kids);
    }
}

#[cfg_attr(not(test), allow(dead_code))]
pub fn rs_fn_info(def: Node, src: &[u8], scope: &Arc<RsScope>) -> RsFnInfo {
    rs_fn_info_at(def, src, scope, None)
}

/// As [`rs_fn_info`], for a function in code a macro holds: what stands around
/// the macro stands around the function.
pub fn rs_fn_info_at(def: Node, src: &[u8], scope: &Arc<RsScope>, snippet: Option<&crate::parser::rust_parser::MacroSnippet>) -> RsFnInfo {
    use crate::parser::rust_parser::ChainSeg;
    let byte0 = snippet.map_or(0, |s| s.byte0);
    // Where the function stands: the chain of modules, impl blocks, traits and
    // functions around it, innermost first.
    let mut mods: Vec<String> = Vec::new();
    let mut chain: Vec<(bool, String)> = Vec::new(); // (is a function, segment)
    let mut p = def.parent();
    while let Some(x) = p {
        match x.kind() {
            "mod_item" => {
                if let Some(n) = x.child_by_field_name("name") {
                    mods.push(text(n, src).to_string());
                    chain.push((false, text(n, src).to_string()));
                }
            }
            // an impl inside a function body is not in the file's scope: named by where it is
            "impl_item" => match scope.impl_at.get(&(byte0 + x.start_byte())) {
                Some(i) => chain.push((false, format!("impl#{i}"))),
                None => chain.push((false, format!("impl@{}", byte0 + x.start_byte()))),
            },
            "trait_item" => {
                if let Some(n) = x.child_by_field_name("name") {
                    chain.push((false, format!("trait#{}", text(n, src))));
                }
            }
            "function_item" => {
                if let Some(n) = x.child_by_field_name("name") {
                    chain.push((true, text(n, src).to_string()));
                }
            }
            _ => {}
        }
        p = x.parent();
    }
    mods.reverse();
    chain.reverse();
    // what stands around the macro the function is in
    let mut around: Vec<(bool, String)> = Vec::new();
    let mut around_mods: Vec<String> = Vec::new();
    for c in snippet.map(|s| s.chain.as_slice()).unwrap_or(&[]) {
        match c {
            ChainSeg::Mod(m) => {
                around_mods.push(m.clone());
                around.push((false, m.clone()));
            }
            ChainSeg::Impl(b) => match scope.impl_at.get(b) {
                Some(i) => around.push((false, format!("impl#{i}"))),
                None => around.push((false, format!("impl@{b}"))),
            },
            ChainSeg::Trait(t) => around.push((false, format!("trait#{t}"))),
            ChainSeg::Fn(f) => around.push((true, f.clone())),
        }
    }
    around_mods.extend(mods);
    let mods = around_mods;
    around.extend(chain);
    let chain = around;
    // the impl or trait that holds the function itself (not one around a function it is in)
    let at_top = def.parent().is_some_and(|p| p.kind() == "source_file");
    let holder = def.parent().filter(|b| b.kind() == "declaration_list").and_then(|b| b.parent());
    let mut impl_idx = holder.filter(|h| h.kind() == "impl_item").and_then(|h| scope.impl_at.get(&(byte0 + h.start_byte())).copied());
    let mut trait_name = holder.filter(|h| h.kind() == "trait_item").and_then(|h| h.child_by_field_name("name")).map(|n| text(n, src).to_string());
    if at_top {
        match snippet.and_then(|s| s.chain.last()) {
            Some(ChainSeg::Impl(b)) => impl_idx = scope.impl_at.get(b).copied(),
            Some(ChainSeg::Trait(t)) => trait_name = Some(t.clone()),
            _ => {}
        }
    }
    let name = def.child_by_field_name("name").map(|n| text(n, src).to_string()).unwrap_or_default();
    let segs: Vec<String> = chain.iter().map(|(_, s)| s.clone()).collect();
    let qual = segs.iter().cloned().chain(std::iter::once(name.clone())).collect::<Vec<_>>().join("::");
    // the quals of the functions around it
    let outer: Vec<String> = chain.iter().enumerate().filter(|(_, (is_fn, _))| *is_fn).map(|(k, _)| segs[..=k].join("::")).collect();
    let mut params = Vec::new();
    let mut has_self = false;
    let mut self_ty = None;
    let mut b = Bindings::default();
    if let Some(list) = def.child_by_field_name("parameters") {
        let mut c = list.walk();
        for prm in list.named_children(&mut c) {
            match prm.kind() {
                "self_parameter" => has_self = true,
                "parameter" => {
                    let ty = prm.child_by_field_name("type").map(|t| one_line(t, src)).unwrap_or_default();
                    if let Some(pat) = prm.child_by_field_name("pattern") {
                        // `self: Pin<&mut Self>`
                        if pat.kind() == "self" {
                            has_self = true;
                            self_ty = Some(ty);
                            continue;
                        }
                        let mut names = Vec::new();
                        pattern_names(pat, src, &mut names);
                        let single = names.len() == 1 && matches!(pat.kind(), "identifier" | "mut_pattern");
                        for n in names {
                            if single {
                                params.push((n.clone(), ty.clone()));
                                b.add(n, RsTy::Ann(ty.clone()), 0, usize::MAX);
                            } else {
                                b.add(n, RsTy::Unknown, 0, usize::MAX);
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }
    let mut local_uses = Vec::new();
    let mut calls = HashMap::new();
    if let Some(body) = def.child_by_field_name("body") {
        walk_body(body, src, &mut b, &mut local_uses, &mut calls, &mods);
    }
    let is_async = {
        let mut c = def.walk();
        let mods_node = def.children(&mut c).find(|k| k.kind() == "function_modifiers");
        mods_node.is_some_and(|m| {
            let mut k = m.walk();
            let a = m.children(&mut k).any(|x| x.kind() == "async");
            a
        })
    };
    RsFnInfo {
        qual,
        mod_path: mods,
        impl_idx,
        trait_name,
        outer,
        scope: scope.clone(),
        has_self,
        self_ty,
        is_async,
        params,
        ret: def.child_by_field_name("return_type").map(|r| one_line(r, src)),
        generics: generics_of(def, src),
        locals: b.locals,
        local_at: b.at,
        bound: b.bound,
        local_uses,
        calls,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tree_sitter::Parser;

    fn scan(src: &str) -> (Arc<RsScope>, Vec<RsFnInfo>) {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_rust::LANGUAGE.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        let scope = Arc::new(rs_scope(tree.root_node(), src.as_bytes()));
        let mut fns = Vec::new();
        let mut stack = vec![tree.root_node()];
        while let Some(n) = stack.pop() {
            if n.kind() == "function_item" && n.child_by_field_name("body").is_some() {
                fns.push(rs_fn_info(n, src.as_bytes(), &scope));
            }
            let mut c = n.walk();
            let kids: Vec<Node> = n.children(&mut c).collect();
            stack.extend(kids.into_iter().rev());
        }
        (scope, fns)
    }

    #[test]
    fn a_file_says_what_it_uses_declares_and_implements() {
        let src = "use std::{io, fmt::{self, Display as D}};\nuse crate::a::*;\nuse super::b as bb;\nuse x::Tr as _;\nmod inner { use self::c::d; pub fn g() {} }\n#[path = \"other.rs\"]\nmod ext;\npub struct P<T> { pub x: T, y: Vec<u8> }\nstruct Tup(i32, String);\nenum E { A, B(i32) }\npub trait Tr: Send { fn req(&self); fn dflt(&self) {} }\ntype Al = Vec<u8>;\nimpl<T: Clone> P<T> where T: Send { fn new() -> Self { todo!() } fn m(&self) {} }\nimpl Tr for P<u8> { fn req(&self) {} }\nconst K: u8 = 1;\nstatic S: u8 = 2;\nfn free() {}\n";
        let (scope, _) = scan(src);
        let uses: Vec<(String, Vec<&str>, bool)> = scope.uses.iter().map(|u| (u.local.clone(), u.path.iter().map(String::as_str).collect(), u.glob)).collect();
        assert_eq!(
            uses,
            vec![
                ("io".into(), vec!["std", "io"], false),
                ("fmt".into(), vec!["std", "fmt"], false),
                ("D".into(), vec!["std", "fmt", "Display"], false),
                ("".into(), vec!["crate", "a"], true),
                ("bb".into(), vec!["super", "b"], false),
                ("d".into(), vec!["self", "c", "d"], false),
            ],
            "`as _` brings no name"
        );
        assert_eq!(scope.uses[5].mod_path, vec!["inner"]);
        assert_eq!(scope.mods.iter().map(|m| (m.name.as_str(), m.inline, m.path_attr.as_deref())).collect::<Vec<_>>(), vec![("inner", true, None), ("ext", false, Some("other.rs"))]);
        let ty = |n: &str| scope.types.iter().find(|t| t.name == n).unwrap();
        assert_eq!(ty("P").fields, vec![("x".to_string(), "T".to_string()), ("y".to_string(), "Vec<u8>".to_string())]);
        assert_eq!(ty("Tup").fields.iter().map(|f| f.0.as_str()).collect::<Vec<_>>(), vec!["0", "1"]);
        assert_eq!(ty("E").variants, vec!["A", "B"]);
        assert_eq!((ty("Tr").kind, ty("Tr").bounds.clone(), ty("Tr").methods.clone()), (RsKind::Trait, vec!["Send".to_string()], vec![("req".to_string(), false), ("dflt".to_string(), true)]));
        assert_eq!(ty("Al").bounds, vec!["Vec<u8>"]);
        assert_eq!(scope.impls.len(), 2);
        assert_eq!((scope.impls[0].self_ty.as_str(), scope.impls[0].trait_.clone(), scope.impls[0].methods.clone()), ("P<T>", None, vec!["new".to_string(), "m".to_string()]));
        assert_eq!(scope.impls[0].generics, vec![("T".to_string(), vec!["Clone".to_string(), "Send".to_string()])], "the where clause joins the list");
        assert_eq!((scope.impls[1].trait_.as_deref(), scope.impls[1].self_ty.as_str()), (Some("Tr"), "P<u8>"));
        assert_eq!(scope.fns.iter().map(|f| (f.0.join("::"), f.1.clone())).collect::<Vec<_>>(), vec![("inner".to_string(), "g".to_string()), ("".into(), "req".into()), ("".into(), "dflt".into()), ("".into(), "free".into())].into_iter().filter(|f| f.1 == "g" || f.1 == "free").collect::<Vec<_>>());
        assert_eq!(scope.values.iter().map(|v| v.1.as_str()).collect::<Vec<_>>(), vec!["K", "S"]);
    }

    #[test]
    fn a_function_knows_where_it_stands_what_it_takes_and_what_it_binds() {
        let src = "mod m {\n    struct S;\n    impl S {\n        fn go(&self, a: &Foo, mut b: Vec<u8>, (c, d): (i32, i32)) -> Result<Foo, E> {\n            let x: Bar = make();\n            let y = Foo::new(1);\n            let z = Foo { n: 1 };\n            let w = self.field.method(a)?;\n            let (p, q) = pair();\n            let cl = |k: u8, j| k;\n            for item in list { }\n            if let Some(v) = opt { }\n            match r { Ok(ok) => 1, Err(e) if guard_fn(e) => 2, Err(g) if flag => 4, P { sx, fy: renamed } => 3 }\n            use std::io::Write;\n            fn inner() {}\n            helper(); Foo::build::<T>(1); self.run(2); a.b.c();\n            0\n        }\n    }\n}\ntrait T { fn dflt(&self) { x(); } }\nfn outer() { fn nested() { y(); } nested(); }\n";
        let (_, fns) = scan(src);
        let go = fns.iter().find(|f| f.qual == "m::impl#0::go").expect("method qual");
        assert_eq!((go.impl_idx, go.has_self, go.mod_path.clone()), (Some(0), true, vec!["m".to_string()]));
        assert_eq!(go.params, vec![("a".into(), "&Foo".into()), ("b".into(), "Vec<u8>".into())]);
        assert_eq!(go.ret.as_deref(), Some("Result<Foo, E>"));
        let ty = |n: &str| go.locals.iter().filter(|(l, _)| l == n).map(|(_, t)| t.clone()).collect::<Vec<_>>();
        assert_eq!(ty("x"), vec![RsTy::Ann("Bar".into())]);
        assert_eq!(ty("y"), vec![RsTy::Call("Foo::new".into())]);
        assert_eq!(ty("z"), vec![RsTy::Ann("Foo".into())]);
        assert_eq!(ty("w"), vec![RsTy::Try(Box::new(RsTy::Method("self.field".into(), "method".into())))]);
        assert_eq!(ty("a"), vec![RsTy::Ann("&Foo".into())]);
        for bound in ["p", "q", "c", "d", "cl", "k", "j", "item", "v", "ok", "e", "inner"] {
            assert!(!ty(bound).is_empty(), "{bound} is bound");
        }
        assert!(ty("Some").is_empty() && ty("Ok").is_empty(), "a variant in a pattern is no binding");
        assert!(ty("guard_fn").is_empty() && ty("flag").is_empty(), "a match guard binds nothing");
        assert!(!ty("sx").is_empty() && !ty("renamed").is_empty() && ty("fy").is_empty(), "`P {{ sx, fy: renamed }}` binds sx and renamed");
        assert_eq!(ty("k"), vec![RsTy::Ann("u8".into())]);
        assert_eq!(go.local_uses.iter().map(|u| u.local.as_str()).collect::<Vec<_>>(), vec!["Write"]);
        let mut calls: Vec<(String, String)> = go.calls.values().map(|c| match (&c.path, &c.method) {
            (Some(p), _) => ("path".to_string(), p.clone()),
            (_, Some((r, m))) => ("method".to_string(), format!("{r}.{m}")),
            _ => unreachable!(),
        }).collect();
        calls.sort();
        assert_eq!(
            calls.iter().filter(|(k, _)| k == "path").map(|c| c.1.as_str()).collect::<Vec<_>>(),
            vec!["Foo::build", "Foo::new", "guard_fn", "helper", "make", "pair"],
            "generic arguments are left out of a path"
        );
        assert!(calls.contains(&("method".into(), "self.run".into())) && calls.contains(&("method".into(), "a.b.c".into())));
        let dflt = fns.iter().find(|f| f.qual == "trait#T::dflt").unwrap();
        assert_eq!(dflt.trait_name.as_deref(), Some("T"));
        let nested = fns.iter().find(|f| f.qual == "outer::nested").unwrap();
        assert_eq!(nested.outer, vec!["outer"]);
        assert_eq!(nested.calls.len(), 1);
        let outer = fns.iter().find(|f| f.qual == "outer").unwrap();
        assert_eq!(outer.calls.len(), 1, "the nested function's call is the nested function's");
    }
}
