//! # JavaScript and TypeScript scope
//!
//! What a JS/TS file says about the names its functions use: what it imports
//! and exports, which classes and interfaces it declares (bases, methods, the
//! properties whose type the source states), the values it binds at module
//! level, and, for each function, the names it binds and what each is bound
//! to. [`super::js_calls`] reads a call against these.
//!
//! Nothing is inferred beyond what is written: a binding has a type only when
//! it is annotated, cast (`as Foo`), or assigned a `new` or a call.

use super::profiles::text;
use std::sync::Arc;
use tree_sitter::Node;

/// What a bound name holds, as far as the source says.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum JsTy {
    Unknown,
    /// An annotation or a cast, as written (`Foo`, `Foo<T>`, `Foo | undefined`, `ns.Foo`).
    Ann(String),
    /// `new Foo(...)`: an instance of `Foo` (a path).
    New(String),
    /// The result of calling `path` (`make`, `this.make`, `api.make`).
    Call(String),
    /// `await <call or new>`: the awaited result.
    Await(Box<JsTy>),
    /// `require('m')` / `import('m')` (the whole module, `None`) or one name of it.
    Required(String, Option<String>),
    /// A name or a dotted path (`getSpan`, `ns.Foo`): what that names.
    Path(String),
    /// `this` of the function the binding is in (`const self = this`).
    This,
    /// An object literal: each key whose value is a name or a dotted path.
    Object(Vec<(String, String)>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportKind {
    /// `import { a as b } from` / `const { a: b } = require()`: the exported name.
    Named(String),
    /// `import d from`.
    Default,
    /// `import * as ns from` / `const ns = require()`: the whole module.
    Namespace,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsImport {
    pub local: String,
    pub module: String,
    pub kind: ImportKind,
}

/// What a module makes available under a name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExportTarget {
    /// A name of this file.
    Local(String),
    /// `export { a as b } from 'm'` (`Some(a)`); `export * as b from 'm'` (`None`).
    From(String, Option<String>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsExport {
    /// The name it is exported as (`default` for the default export).
    pub name: String,
    pub target: ExportTarget,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsClass {
    pub name: String,
    /// The name with the classes and functions around the declaration (`f.K`).
    pub qual: String,
    pub type_params: Vec<String>,
    pub extends: Option<String>,
    pub implements: Vec<String>,
    pub methods: Vec<String>,
    /// Every binding the source gives a property: a declaration, a constructor
    /// parameter property, `this.x = …` anywhere in the class.
    pub props: Vec<(String, JsTy)>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct JsScope {
    pub imports: Vec<JsImport>,
    pub exports: Vec<JsExport>,
    /// `export * from 'm'`.
    pub star_exports: Vec<String>,
    pub classes: Vec<JsClass>,
    /// Interfaces and what each extends.
    pub interfaces: Vec<(String, Vec<String>)>,
    /// Type aliases and enums: names a type annotation may use that are no class.
    pub aliases: Vec<String>,
    /// The qualified name of every function (`f`, `C.m`, `f.inner`).
    pub defs: Vec<String>,
    /// Module-level values that are not functions, with what each holds.
    pub vars: Vec<(String, JsTy)>,
    /// `module.exports = …` / `exports.x = …` seen.
    pub commonjs: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsFnInfo {
    /// `f`, `C.m`, `f.inner`.
    pub qual: String,
    /// The class whose body holds the function (a method or a function-valued field).
    pub class: Option<String>,
    pub is_static: bool,
    /// The named functions around it, outermost first (their qualified names).
    pub outer: Vec<String>,
    pub scope: Arc<JsScope>,
    pub params: Vec<(String, Option<String>)>,
    pub ret: Option<String>,
    /// Every name bound in the function (including its callbacks), with what each holds.
    pub locals: Vec<(String, JsTy)>,
    /// An arrow function: `this` is the one around it.
    pub is_arrow: bool,
    /// Byte spans of the `function` expressions inside the body: each has a
    /// `this` of its own.
    pub plain: Vec<(usize, usize)>,
    /// The type parameters in scope (the function's, its class's, those around).
    pub type_params: Vec<String>,
    pub is_async: bool,
}

fn one_line(n: Node, src: &[u8]) -> String {
    text(n, src).split_whitespace().collect::<Vec<_>>().join(" ")
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches(|c| c == '"' || c == '\'' || c == '`').to_string()
}

/// A dotted path of names (`Foo`, `ns.Foo`, `this.make`).
fn path_of(n: Node, src: &[u8]) -> Option<String> {
    match n.kind() {
        "identifier" | "type_identifier" | "property_identifier" | "this" | "super" | "nested_type_identifier" => Some(text(n, src).to_string()),
        "member_expression" => {
            let o = path_of(n.child_by_field_name("object")?, src)?;
            Some(format!("{o}.{}", text(n.child_by_field_name("property")?, src)))
        }
        "non_null_expression" | "parenthesized_expression" => {
            let mut c = n.walk();
            let inner = n.named_children(&mut c).next()?;
            path_of(inner, src)
        }
        _ => None,
    }
}

/// What assigning `value` gives its target.
pub fn ty_of_value(value: Node, src: &[u8]) -> JsTy {
    match value.kind() {
        "new_expression" => value
            .child_by_field_name("constructor")
            .and_then(|c| path_of(c, src))
            .map_or(JsTy::Unknown, JsTy::New),
        "call_expression" => value
            .child_by_field_name("function")
            .and_then(|f| path_of(f, src))
            .map_or(JsTy::Unknown, JsTy::Call),
        "await_expression" => {
            let mut c = value.walk();
            let inner = value.named_children(&mut c).next();
            match inner.map(|i| ty_of_value(i, src)) {
                Some(JsTy::Unknown) | None => JsTy::Unknown,
                Some(t) => JsTy::Await(Box::new(t)),
            }
        }
        "as_expression" => {
            let mut c = value.walk();
            let ty = value.named_children(&mut c).last();
            ty.map_or(JsTy::Unknown, |t| JsTy::Ann(one_line(t, src)))
        }
        "parenthesized_expression" | "non_null_expression" => {
            let mut c = value.walk();
            let inner = value.named_children(&mut c).next();
            inner.map_or(JsTy::Unknown, |i| ty_of_value(i, src))
        }
        "this" => JsTy::This,
        "object" => {
            let mut entries = Vec::new();
            let mut c = value.walk();
            for prop in value.named_children(&mut c).take(300) {
                match prop.kind() {
                    "shorthand_property_identifier" => {
                        let n = text(prop, src).to_string();
                        entries.push((n.clone(), n));
                    }
                    "pair" => {
                        let key = prop.child_by_field_name("key").filter(|k| matches!(k.kind(), "property_identifier" | "identifier")).map(|k| text(k, src).to_string());
                        let val = prop.child_by_field_name("value").and_then(|v| path_of(v, src)).filter(|p| p != "this");
                        if let (Some(k), Some(v)) = (key, val) {
                            entries.push((k, v));
                        }
                    }
                    _ => {}
                }
            }
            if entries.is_empty() { JsTy::Unknown } else { JsTy::Object(entries) }
        }
        "identifier" | "member_expression" => path_of(value, src).filter(|p| p != "this" && p != "super").map_or(JsTy::Unknown, JsTy::Path),
        _ => JsTy::Unknown,
    }
}

fn annotation(n: Node, src: &[u8]) -> String {
    one_line(n, src).trim_start_matches(':').trim().to_string()
}

fn is_fn_value(kind: &str) -> bool {
    matches!(kind, "arrow_function" | "function_expression" | "function" | "generator_function")
}

/// The names a node binds as a pattern (a destructuring binds several, typeless).
fn pattern_names(n: Node, src: &[u8], out: &mut Vec<String>) {
    match n.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => out.push(text(n, src).to_string()),
        "object_pattern" | "array_pattern" | "rest_pattern" | "assignment_pattern" | "pair_pattern" => {
            let mut c = n.walk();
            let kids: Vec<Node> = n.named_children(&mut c).collect();
            for k in kids {
                // `{ a: b }` binds `b`; `{ a = 1 }` binds `a`.
                if n.kind() == "pair_pattern" && k.id() == n.child_by_field_name("key").map_or(0, |x| x.id()) {
                    continue;
                }
                if n.kind() == "assignment_pattern" && k.id() != n.child_by_field_name("left").map_or(0, |x| x.id()) {
                    continue;
                }
                pattern_names(k, src, out);
            }
        }
        _ => {}
    }
}

pub fn js_scope(root: Node, src: &[u8]) -> JsScope {
    let mut scope = JsScope::default();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "import_statement" => import(n, src, &mut scope),
            "export_statement" => export(n, src, &mut scope),
            "class_declaration" | "abstract_class_declaration" | "class" => {
                if let Some(c) = class(n, src) {
                    scope.classes.push(c);
                }
            }
            "interface_declaration" => {
                if let Some(name) = n.child_by_field_name("name") {
                    let mut c = n.walk();
                    let mut ext = Vec::new();
                    for clause in n.children(&mut c).filter(|k| k.kind() == "extends_type_clause") {
                        let mut k = clause.walk();
                        ext.extend(clause.named_children(&mut k).map(|t| one_line(t, src)));
                    }
                    scope.interfaces.push((text(name, src).to_string(), ext));
                }
            }
            "type_alias_declaration" | "enum_declaration" => {
                if let Some(name) = n.child_by_field_name("name") {
                    scope.aliases.push(text(name, src).to_string());
                }
            }
            // a JSDoc `@typedef` is a type the module offers to its importers
            "comment" => {
                let raw = text(n, src);
                if raw.starts_with("/**") && raw.contains("@typedef") {
                    for td in crate::parser::typescript_parser::jsdoc_typedefs(raw) {
                        scope.aliases.push(td.name.clone());
                        scope.exports.push(JsExport { name: td.name.clone(), target: ExportTarget::Local(td.name) });
                    }
                }
            }
            "function_declaration" | "generator_function_declaration" | "function_signature" => {
                if let Some(q) = qual_of(n, src) {
                    scope.defs.push(q);
                }
            }
            "method_definition" | "abstract_method_signature" => {
                if let Some(q) = qual_of(n, src) {
                    scope.defs.push(q);
                }
            }
            "variable_declarator" => {
                let top = is_module_level(n);
                if let (Some(name), value) = (n.child_by_field_name("name"), n.child_by_field_name("value")) {
                    if name.kind() == "identifier" {
                        match value {
                            Some(v) if is_fn_value(v.kind()) => {
                                if let Some(q) = qual_of_named(name, src, n) {
                                    scope.defs.push(q);
                                }
                            }
                            v => {
                                // `const r = require('m')` binds a module, not a value.
                                let required = v.is_some_and(|v| require_of(v, src).is_some());
                                if top && !required {
                                    let ty = match n.child_by_field_name("type") {
                                        Some(t) => JsTy::Ann(annotation(t, src)),
                                        None => v.map_or(JsTy::Unknown, |v| ty_of_value(v, src)),
                                    };
                                    scope.vars.push((text(name, src).to_string(), ty));
                                }
                            }
                        }
                    }
                    if top {
                        if let Some(v) = value {
                            if let Some(module) = require_of(v, src) {
                                require_binding(name, &module, src, &mut scope);
                            }
                        }
                    }
                }
            }
            "pair" | "public_field_definition" | "field_definition" => {
                if let (Some(v), Some(k)) = (n.child_by_field_name("value"), n.child_by_field_name("key").or_else(|| n.child_by_field_name("name")).or_else(|| n.child_by_field_name("property"))) {
                    if is_fn_value(v.kind()) {
                        if let Some(q) = qual_of_named(k, src, n) {
                            scope.defs.push(q);
                        }
                    }
                }
            }
            "assignment_expression" => commonjs_assign(n, src, &mut scope),
            _ => {}
        }
        let mut c = n.walk();
        let kids: Vec<Node> = n.children(&mut c).collect();
        stack.extend(kids.into_iter().rev());
    }
    scope.defs.sort();
    scope.classes.sort_by(|a, b| a.name.cmp(&b.name));
    scope.vars.sort();
    scope
}

fn is_module_level(n: Node) -> bool {
    let mut p = n.parent();
    while let Some(x) = p {
        match x.kind() {
            "program" => return true,
            "lexical_declaration" | "variable_declaration" | "export_statement" | "ambient_declaration" => p = x.parent(),
            _ => return false,
        }
    }
    false
}

/// The qualified name of a named function-like node: its enclosing classes and
/// named functions, then its own name.
fn qual_of(n: Node, src: &[u8]) -> Option<String> {
    let name = n.child_by_field_name("name")?;
    qual_of_named(name, src, n)
}

fn qual_of_named(name: Node, src: &[u8], def: Node) -> Option<String> {
    let mut parts: Vec<String> = ancestors(def, src);
    parts.push(text(name, src).to_string());
    Some(parts.join("."))
}

/// The classes and named functions around `n`, outermost first, each as
/// `(is a class, name)`.
fn ancestry(n: Node, src: &[u8]) -> Vec<(bool, String)> {
    let mut out = Vec::new();
    let mut p = n.parent();
    while let Some(x) = p {
        let found = match x.kind() {
            "class_declaration" | "abstract_class_declaration" => x.child_by_field_name("name").map(|y| (true, text(y, src).to_string())),
            "function_declaration" | "generator_function_declaration" | "method_definition" => {
                x.child_by_field_name("name").map(|y| (false, text(y, src).to_string()))
            }
            "variable_declarator" => {
                let holds_fn = x.child_by_field_name("value").is_some_and(|v| is_fn_value(v.kind()));
                x.child_by_field_name("name").filter(|y| holds_fn && y.kind() == "identifier").map(|y| (false, text(y, src).to_string()))
            }
            "pair" | "public_field_definition" | "field_definition" => {
                let holds_fn = x.child_by_field_name("value").is_some_and(|v| is_fn_value(v.kind()));
                x.child_by_field_name("key")
                    .or_else(|| x.child_by_field_name("name"))
                    .or_else(|| x.child_by_field_name("property"))
                    .filter(|_| holds_fn)
                    .map(|y| (false, text(y, src).to_string()))
            }
            _ => None,
        };
        if let Some(f) = found {
            out.push(f);
        }
        p = x.parent();
    }
    out.reverse();
    out
}

fn ancestors(n: Node, src: &[u8]) -> Vec<String> {
    ancestry(n, src).into_iter().map(|(_, n)| n).collect()
}

fn import(n: Node, src: &[u8], scope: &mut JsScope) {
    let Some(source) = n.child_by_field_name("source") else { return };
    let module = unquote(text(source, src));
    let mut c = n.walk();
    for child in n.named_children(&mut c) {
        match child.kind() {
            "import_clause" => {
                let mut k = child.walk();
                for part in child.named_children(&mut k) {
                    match part.kind() {
                        "identifier" => scope.imports.push(JsImport { local: text(part, src).to_string(), module: module.clone(), kind: ImportKind::Default }),
                        "namespace_import" => {
                            let mut m = part.walk();
                            let ident = part.named_children(&mut m).next();
                            if let Some(i) = ident {
                                scope.imports.push(JsImport { local: text(i, src).to_string(), module: module.clone(), kind: ImportKind::Namespace });
                            }
                        }
                        "named_imports" => {
                            let mut m = part.walk();
                            for spec in part.named_children(&mut m).filter(|s| s.kind() == "import_specifier") {
                                let imported = spec.child_by_field_name("name").map(|x| text(x, src).to_string()).unwrap_or_default();
                                let local = spec.child_by_field_name("alias").map(|x| text(x, src).to_string()).unwrap_or_else(|| imported.clone());
                                let kind = if imported == "default" { ImportKind::Default } else { ImportKind::Named(imported) };
                                scope.imports.push(JsImport { local, module: module.clone(), kind });
                            }
                        }
                        _ => {}
                    }
                }
            }
            // `import x = require('m')`
            "import_require_clause" => {
                let mut k = child.walk();
                let ident = child.named_children(&mut k).next();
                if let Some(i) = ident {
                    scope.imports.push(JsImport { local: text(i, src).to_string(), module: module.clone(), kind: ImportKind::Namespace });
                }
            }
            _ => {}
        }
    }
}

fn require_of(v: Node, src: &[u8]) -> Option<String> {
    let mut v = v;
    while matches!(v.kind(), "await_expression" | "parenthesized_expression") {
        let mut c = v.walk();
        v = v.named_children(&mut c).next()?;
    }
    if v.kind() != "call_expression" {
        return None;
    }
    let f = v.child_by_field_name("function")?;
    if !(f.kind() == "identifier" && text(f, src) == "require" || f.kind() == "import") {
        return None;
    }
    let args = v.child_by_field_name("arguments")?;
    let mut c = args.walk();
    let first = args.named_children(&mut c).next()?;
    (first.kind() == "string").then(|| unquote(text(first, src)))
}

/// The names `const <name> = require(...)` binds: `(local, member of the module)`.
fn required_bindings(name: Node, src: &[u8]) -> Vec<(String, Option<String>)> {
    match name.kind() {
        "identifier" => vec![(text(name, src).to_string(), None)],
        "object_pattern" => {
            let mut out = Vec::new();
            let mut c = name.walk();
            for p in name.named_children(&mut c) {
                match p.kind() {
                    "shorthand_property_identifier_pattern" => {
                        let n = text(p, src).to_string();
                        out.push((n.clone(), Some(n)));
                    }
                    "pair_pattern" => {
                        let key = p.child_by_field_name("key").map(|x| text(x, src).to_string());
                        let val = p.child_by_field_name("value").filter(|v| v.kind() == "identifier").map(|x| text(x, src).to_string());
                        if let (Some(k), Some(v)) = (key, val) {
                            out.push((v, Some(k)));
                        }
                    }
                    _ => {}
                }
            }
            out
        }
        _ => Vec::new(),
    }
}

/// `const x = require('m')`, `const { a, b: c } = require('m')`.
fn require_binding(name: Node, module: &str, src: &[u8], scope: &mut JsScope) {
    for (local, member) in required_bindings(name, src) {
        let kind = member.map_or(ImportKind::Namespace, ImportKind::Named);
        scope.imports.push(JsImport { local, module: module.to_string(), kind });
    }
}

fn export(n: Node, src: &[u8], scope: &mut JsScope) {
    let mut c = n.walk();
    let has_default = n.children(&mut c).any(|k| k.kind() == "default");
    if let Some(source) = n.child_by_field_name("source") {
        let module = unquote(text(source, src));
        let mut k = n.walk();
        let star = n.children(&mut k).any(|x| x.kind() == "*");
        let mut m = n.walk();
        for part in n.named_children(&mut m) {
            match part.kind() {
                "namespace_export" => {
                    let mut q = part.walk();
                    let ident = part.named_children(&mut q).next();
                    if let Some(i) = ident {
                        scope.exports.push(JsExport { name: text(i, src).to_string(), target: ExportTarget::From(module.clone(), None) });
                    }
                }
                "export_clause" => {
                    let mut q = part.walk();
                    for spec in part.named_children(&mut q).filter(|s| s.kind() == "export_specifier") {
                        let from = spec.child_by_field_name("name").map(|x| text(x, src).to_string()).unwrap_or_default();
                        let as_name = spec.child_by_field_name("alias").map(|x| text(x, src).to_string()).unwrap_or_else(|| from.clone());
                        scope.exports.push(JsExport { name: as_name, target: ExportTarget::From(module.clone(), Some(from)) });
                    }
                }
                _ => {}
            }
        }
        if star && !scope.exports.iter().any(|e| matches!(&e.target, ExportTarget::From(m, None) if *m == module)) {
            scope.star_exports.push(module);
        }
        return;
    }
    if let Some(d) = n.child_by_field_name("declaration") {
        let names: Vec<String> = match d.kind() {
            "lexical_declaration" | "variable_declaration" => {
                let mut k = d.walk();
                let mut v = Vec::new();
                let decls: Vec<Node> = d.named_children(&mut k).filter(|x| x.kind() == "variable_declarator").collect();
                for decl in decls {
                    if let Some(nm) = decl.child_by_field_name("name") {
                        pattern_names(nm, src, &mut v);
                    }
                }
                v
            }
            _ => d.child_by_field_name("name").map(|x| vec![text(x, src).to_string()]).unwrap_or_default(),
        };
        for name in names {
            let exported = if has_default { "default".to_string() } else { name.clone() };
            scope.exports.push(JsExport { name: exported, target: ExportTarget::Local(name) });
        }
        return;
    }
    if has_default {
        if let Some(v) = n.child_by_field_name("value") {
            if let Some(p) = path_of(v, src) {
                scope.exports.push(JsExport { name: "default".to_string(), target: ExportTarget::Local(p) });
            } else if matches!(v.kind(), "function_expression" | "class" | "arrow_function") {
                if let Some(nm) = v.child_by_field_name("name") {
                    scope.exports.push(JsExport { name: "default".to_string(), target: ExportTarget::Local(text(nm, src).to_string()) });
                }
            }
        }
        return;
    }
    // `export { a, b as c };`
    let mut k = n.walk();
    for part in n.named_children(&mut k).filter(|x| x.kind() == "export_clause") {
        let mut q = part.walk();
        for spec in part.named_children(&mut q).filter(|s| s.kind() == "export_specifier") {
            let local = spec.child_by_field_name("name").map(|x| text(x, src).to_string()).unwrap_or_default();
            let as_name = spec.child_by_field_name("alias").map(|x| text(x, src).to_string()).unwrap_or_else(|| local.clone());
            scope.exports.push(JsExport { name: as_name, target: ExportTarget::Local(local) });
        }
    }
}

/// `module.exports = X`, `module.exports = { a, b: c }`, `exports.f = g`.
fn commonjs_assign(n: Node, src: &[u8], scope: &mut JsScope) {
    let (Some(left), Some(right)) = (n.child_by_field_name("left"), n.child_by_field_name("right")) else { return };
    let Some(lpath) = path_of(left, src) else { return };
    // A statement of the module, also as a link of `exports = module.exports = x`.
    let top = {
        let mut p = n.parent();
        while let Some(x) = p.filter(|x| x.kind() == "assignment_expression") {
            p = x.parent();
        }
        p.is_some_and(|x| x.kind() == "expression_statement" && x.parent().is_some_and(|y| y.kind() == "program"))
    };
    if !top {
        return;
    }
    if lpath == "module.exports" || lpath == "exports" {
        scope.commonjs = true;
        if let Some(module) = require_of(right, src) {
            // `module.exports = require('m')` is `m`'s exports, whole.
            scope.exports.push(JsExport { name: "default".to_string(), target: ExportTarget::From(module.clone(), Some("default".to_string())) });
            scope.star_exports.push(module);
        } else if let Some(p) = path_of(right, src) {
            scope.exports.push(JsExport { name: "default".to_string(), target: ExportTarget::Local(p) });
        } else if right.kind() == "object" {
            let mut c = right.walk();
            for prop in right.named_children(&mut c) {
                match prop.kind() {
                    "shorthand_property_identifier" => {
                        let nm = text(prop, src).to_string();
                        scope.exports.push(JsExport { name: nm.clone(), target: ExportTarget::Local(nm) });
                    }
                    "pair" => {
                        let key = prop.child_by_field_name("key").map(|x| text(x, src).to_string());
                        let val = prop.child_by_field_name("value").and_then(|v| path_of(v, src));
                        if let (Some(k), Some(v)) = (key, val) {
                            scope.exports.push(JsExport { name: k, target: ExportTarget::Local(v) });
                        }
                    }
                    "method_definition" => {
                        if let Some(nm) = prop.child_by_field_name("name") {
                            // `module.exports = { f() {} }`: the method is `f`.
                            scope.exports.push(JsExport { name: text(nm, src).to_string(), target: ExportTarget::Local(text(nm, src).to_string()) });
                        }
                    }
                    _ => {}
                }
            }
        }
    } else if let Some(rest) = lpath.strip_prefix("exports.").or_else(|| lpath.strip_prefix("module.exports.")) {
        if !rest.contains('.') {
            scope.commonjs = true;
            if let Some(p) = path_of(right, src) {
                scope.exports.push(JsExport { name: rest.to_string(), target: ExportTarget::Local(p) });
            }
        }
    }
}

fn class(n: Node, src: &[u8]) -> Option<JsClass> {
    let name = n.child_by_field_name("name")?;
    let mut extends = None;
    let mut implements = Vec::new();
    let mut c = n.walk();
    for part in n.children(&mut c).filter(|k| k.kind() == "class_heritage") {
        let mut k = part.walk();
        for clause in part.named_children(&mut k) {
            match clause.kind() {
                "extends_clause" => {
                    let value = clause.child_by_field_name("value").or_else(|| {
                        let mut m = clause.walk();
                        let first = clause.named_children(&mut m).next();
                        first
                    });
                    extends = value.and_then(|v| path_of(v, src)).or(extends);
                }
                "implements_clause" => {
                    let mut m = clause.walk();
                    implements.extend(clause.named_children(&mut m).map(|t| one_line(t, src)));
                }
                // JavaScript: `class A extends B`
                _ => {
                    extends = path_of(clause, src).or(extends);
                }
            }
        }
    }
    let mut methods = Vec::new();
    let mut props: Vec<(String, JsTy)> = Vec::new();
    if let Some(body) = n.child_by_field_name("body") {
        let mut c = body.walk();
        for member in body.named_children(&mut c) {
            match member.kind() {
                "method_definition" | "method_signature" | "abstract_method_signature" => {
                    if let Some(nm) = member.child_by_field_name("name") {
                        methods.push(text(nm, src).to_string());
                    }
                    // constructor parameter properties, and `this.x = …` in the body
                    if let Some(params) = member.child_by_field_name("parameters") {
                        let mut k = params.walk();
                        for p in params.named_children(&mut k).filter(|p| matches!(p.kind(), "required_parameter" | "optional_parameter")) {
                            let mut m = p.walk();
                            let property = p.children(&mut m).any(|x| x.kind() == "accessibility_modifier" || x.kind() == "readonly");
                            if property {
                                if let (Some(pat), Some(ty)) = (p.child_by_field_name("pattern"), p.child_by_field_name("type")) {
                                    props.push((text(pat, src).to_string(), JsTy::Ann(annotation(ty, src))));
                                }
                            }
                        }
                    }
                    if let Some(b) = member.child_by_field_name("body") {
                        this_assignments(b, src, &mut props);
                    }
                }
                "public_field_definition" | "field_definition" => {
                    let name = member.child_by_field_name("name").or_else(|| member.child_by_field_name("property"));
                    if let Some(nm) = name {
                        let ty = match member.child_by_field_name("type") {
                            Some(t) => JsTy::Ann(annotation(t, src)),
                            None => member.child_by_field_name("value").map_or(JsTy::Unknown, |v| ty_of_value(v, src)),
                        };
                        // A field that holds a function is a method.
                        if member.child_by_field_name("value").is_some_and(|v| is_fn_value(v.kind())) {
                            methods.push(text(nm, src).to_string());
                        } else {
                            props.push((text(nm, src).to_string(), ty));
                        }
                    }
                }
                _ => {}
            }
        }
    }
    Some(JsClass {
        name: text(name, src).to_string(),
        qual: class_qual(n, src).unwrap_or_else(|| text(name, src).to_string()),
        type_params: type_params_of(n, src),
        extends,
        implements,
        methods,
        props,
    })
}

/// `this.x = <expr>` in a method body.
fn this_assignments(body: Node, src: &[u8], out: &mut Vec<(String, JsTy)>) {
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        if n.kind() == "assignment_expression" {
            if let (Some(left), Some(right)) = (n.child_by_field_name("left"), n.child_by_field_name("right")) {
                if left.kind() == "member_expression" && left.child_by_field_name("object").is_some_and(|o| o.kind() == "this") {
                    if let Some(p) = left.child_by_field_name("property") {
                        out.push((text(p, src).to_string(), ty_of_value(right, src)));
                    }
                }
            }
        }
        let mut c = n.walk();
        // A nested class has its own `this`.
        if !matches!(n.kind(), "class_declaration" | "class") {
            stack.extend(n.named_children(&mut c));
        }
    }
}

/// The parameters of a function-like node, with annotations.
fn parameters(def: Node, src: &[u8]) -> Vec<(String, Option<String>)> {
    let Some(list) = def.child_by_field_name("parameters").or_else(|| def.child_by_field_name("parameter")) else { return Vec::new() };
    if list.kind() == "identifier" {
        return vec![(text(list, src).to_string(), None)];
    }
    let mut out = Vec::new();
    let mut c = list.walk();
    for p in list.named_children(&mut c) {
        let (pat, ty) = match p.kind() {
            "required_parameter" | "optional_parameter" => (p.child_by_field_name("pattern"), p.child_by_field_name("type")),
            "identifier" => (Some(p), None),
            "assignment_pattern" => (p.child_by_field_name("left"), None),
            "rest_pattern" | "object_pattern" | "array_pattern" => (Some(p), None),
            _ => (None, None),
        };
        let Some(pat) = pat else { continue };
        let mut names = Vec::new();
        pattern_names(pat, src, &mut names);
        let one = names.len() == 1 && pat.kind() == "identifier";
        for name in names {
            out.push((name, if one { ty.map(|t| annotation(t, src)) } else { None }));
        }
    }
    out
}

pub fn js_fn_info(def: Node, src: &[u8], scope: &Arc<JsScope>, name: Node) -> JsFnInfo {
    // What holds the definition: a function-valued declarator, pair or field
    // holds its value; a declaration or method is its own holder.
    let holder = if is_fn_value(def.kind()) { def.parent().unwrap_or(def) } else { def };
    let around = ancestry(holder, src);
    let own = text(name, src).to_string();
    let qual = around.iter().map(|(_, n)| n.as_str()).chain(std::iter::once(own.as_str())).collect::<Vec<_>>().join(".");
    // The class whose body directly holds the definition, and its qualified name.
    let mut class = None;
    let mut is_static = false;
    if matches!(holder.kind(), "method_definition" | "public_field_definition" | "field_definition" | "method_signature" | "abstract_method_signature") {
        let mut c = holder.walk();
        is_static = holder.children(&mut c).any(|k| k.kind() == "static");
        if let Some(cl) = holder.parent().filter(|b| b.kind() == "class_body").and_then(|b| b.parent()) {
            class = class_qual(cl, src);
        }
    }
    // The named functions around the definition (not classes), each by its qualified name.
    let outer: Vec<String> = around
        .iter()
        .enumerate()
        .filter(|(_, (is_class, _))| !is_class)
        .map(|(i, _)| around[..=i].iter().map(|(_, n)| n.as_str()).collect::<Vec<_>>().join("."))
        .collect();
    let mut locals: Vec<(String, JsTy)> = Vec::new();
    for (n, ty) in parameters(def, src) {
        locals.push((n, ty.map_or(JsTy::Unknown, JsTy::Ann)));
    }
    let mut plain = Vec::new();
    if let Some(body) = def.child_by_field_name("body") {
        collect_locals(body, src, &mut locals, &mut plain);
    }
    locals.sort();
    // Type parameters in scope: the function's, those of the functions around
    // it and of its class.
    let mut type_params = type_params_of(def, src);
    let mut p = holder.parent();
    while let Some(x) = p {
        type_params.extend(type_params_of(x, src));
        p = x.parent();
    }
    type_params.sort();
    type_params.dedup();
    let ret = def.child_by_field_name("return_type").map(|r| annotation(r, src));
    JsFnInfo {
        qual,
        class,
        is_static,
        outer,
        scope: scope.clone(),
        params: parameters(def, src),
        ret,
        locals,
        is_arrow: def.kind() == "arrow_function",
        plain,
        type_params,
        is_async: {
            let mut c = def.walk();
            let a = def.children(&mut c).any(|k| k.kind() == "async");
            a
        },
    }
}

/// The type parameters a node declares (`<T, U extends X>`).
fn type_params_of(n: Node, src: &[u8]) -> Vec<String> {
    let Some(list) = n.child_by_field_name("type_parameters") else { return Vec::new() };
    let mut c = list.walk();
    list.named_children(&mut c)
        .filter(|t| t.kind() == "type_parameter")
        .filter_map(|t| t.child_by_field_name("name").map(|x| text(x, src).to_string()))
        .collect()
}

/// The qualified name of a class: its enclosing classes and functions, then its own name.
fn class_qual(cls: Node, src: &[u8]) -> Option<String> {
    let name = cls.child_by_field_name("name")?;
    qual_of_named(name, src, cls)
}

/// Every name a body binds, its callbacks' too (a callback's parameter hides a
/// module name in it, and counting it for the whole function errs on the safe
/// side). A nested declaration binds its name; its body is its own function's.
fn collect_locals(body: Node, src: &[u8], out: &mut Vec<(String, JsTy)>, plain: &mut Vec<(usize, usize)>) {
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "variable_declarator" => {
                if let Some(name) = n.child_by_field_name("name") {
                    let value = n.child_by_field_name("value");
                    if let Some(module) = value.and_then(|v| require_of(v, src)) {
                        for (local, member) in required_bindings(name, src) {
                            out.push((local, JsTy::Required(module.clone(), member)));
                        }
                    } else if name.kind() == "identifier" {
                        let mut ty = match n.child_by_field_name("type") {
                            Some(t) => JsTy::Ann(annotation(t, src)),
                            None => value.map_or(JsTy::Unknown, |v| ty_of_value(v, src)),
                        };
                        // `this` inside a function expression is not the function's own.
                        if ty == JsTy::This && plain.iter().any(|(s, e)| *s <= n.start_byte() && n.start_byte() < *e) {
                            ty = JsTy::Unknown;
                        }
                        out.push((text(name, src).to_string(), ty));
                    } else {
                        let mut names = Vec::new();
                        pattern_names(name, src, &mut names);
                        out.extend(names.into_iter().map(|x| (x, JsTy::Unknown)));
                    }
                }
            }
            "function_declaration" | "generator_function_declaration" | "class_declaration" | "abstract_class_declaration" => {
                if let Some(name) = n.child_by_field_name("name") {
                    out.push((text(name, src).to_string(), JsTy::Unknown));
                }
                continue;
            }
            "method_definition" => continue,
            "for_in_statement" | "for_of_statement" => {
                if let Some(left) = n.child_by_field_name("left") {
                    let mut names = Vec::new();
                    pattern_names(left, src, &mut names);
                    out.extend(names.into_iter().map(|x| (x, JsTy::Unknown)));
                }
            }
            "catch_clause" => {
                if let Some(p) = n.child_by_field_name("parameter") {
                    let mut names = Vec::new();
                    pattern_names(p, src, &mut names);
                    out.extend(names.into_iter().map(|x| (x, JsTy::Unknown)));
                }
            }
            "arrow_function" | "function_expression" | "function" | "generator_function" => {
                for (name, _) in parameters(n, src) {
                    out.push((name, JsTy::Unknown));
                }
                if n.kind() != "arrow_function" {
                    plain.push((n.start_byte(), n.end_byte()));
                }
            }
            _ => {}
        }
        let mut c = n.walk();
        stack.extend(n.named_children(&mut c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tree_sitter::Parser;

    fn scan(src: &str) -> (Arc<JsScope>, Vec<JsFnInfo>) {
        let mut p = Parser::new();
        p.set_language(&tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()).unwrap();
        let tree = p.parse(src, None).unwrap();
        let scope = Arc::new(js_scope(tree.root_node(), src.as_bytes()));
        let mut fns = Vec::new();
        let mut stack = vec![tree.root_node()];
        while let Some(n) = stack.pop() {
            let found = match n.kind() {
                "function_declaration" | "method_definition" => n.child_by_field_name("name").map(|nm| (n, nm)),
                "variable_declarator" => {
                    let v = n.child_by_field_name("value").filter(|v| is_fn_value(v.kind()));
                    v.zip(n.child_by_field_name("name"))
                }
                _ => None,
            };
            if let Some((def, name)) = found {
                fns.push(js_fn_info(def, src.as_bytes(), &scope, name));
            }
            let mut c = n.walk();
            let kids: Vec<Node> = n.children(&mut c).collect();
            stack.extend(kids.into_iter().rev());
        }
        (scope, fns)
    }

    #[test]
    fn a_file_says_what_it_imports_exports_and_how_its_classes_are_built() {
        let src = "import d, { a, b as c } from './m';\nimport * as ns from 'pkg';\nconst r = require('./r');\nconst { x, y: z } = require('./q');\nexport { a as aa };\nexport * from './all';\nexport { k as kk } from './k';\nexport default class Main extends Base implements I, J {\n  private dep: Dep = new Dep();\n  count = 0;\n  constructor(private svc: Svc, plain: string) { this.other = new Other(); }\n  run() {}\n  static make(): Main { return new Main(null as any, ''); }\n  h = () => 1;\n}\ninterface I extends J {}\nexport const v = new Thing();\n";
        let (scope, _) = scan(src);
        let imp = |i: usize| {
            let x = &scope.imports[i];
            (x.local.as_str(), x.module.as_str(), x.kind.clone())
        };
        assert_eq!(imp(0), ("d", "./m", ImportKind::Default));
        assert_eq!(imp(1), ("a", "./m", ImportKind::Named("a".into())));
        assert_eq!(imp(2), ("c", "./m", ImportKind::Named("b".into())));
        assert_eq!(imp(3), ("ns", "pkg", ImportKind::Namespace));
        assert_eq!(imp(4), ("r", "./r", ImportKind::Namespace), "a require binding");
        assert_eq!(imp(5), ("x", "./q", ImportKind::Named("x".into())));
        assert_eq!(imp(6), ("z", "./q", ImportKind::Named("y".into())));
        let ex = |n: &str| scope.exports.iter().filter(|e| e.name == n).map(|e| e.target.clone()).collect::<Vec<_>>();
        assert_eq!(ex("aa"), vec![ExportTarget::Local("a".into())]);
        assert_eq!(ex("kk"), vec![ExportTarget::From("./k".into(), Some("k".into()))]);
        assert_eq!(ex("default"), vec![ExportTarget::Local("Main".into())]);
        assert_eq!(ex("v"), vec![ExportTarget::Local("v".into())]);
        assert_eq!(scope.star_exports, vec!["./all"]);
        let main = scope.classes.iter().find(|c| c.name == "Main").unwrap();
        assert_eq!((main.extends.as_deref(), main.implements.clone()), (Some("Base"), vec!["I".to_string(), "J".to_string()]));
        assert_eq!(main.methods, vec!["constructor", "run", "make", "h"], "a function-valued field is a method");
        let prop = |n: &str| main.props.iter().filter(|(a, _)| a == n).map(|(_, t)| t.clone()).collect::<Vec<_>>();
        assert_eq!(prop("dep"), vec![JsTy::Ann("Dep".into())]);
        assert_eq!(prop("svc"), vec![JsTy::Ann("Svc".into())], "a constructor parameter property");
        assert_eq!(prop("other"), vec![JsTy::New("Other".into())], "this.x = new …");
        assert_eq!(scope.interfaces, vec![("I".to_string(), vec!["J".to_string()])]);
        assert_eq!(scope.vars, vec![("v".to_string(), JsTy::New("Thing".into()))]);
    }

    #[test]
    fn a_function_knows_its_class_its_parameters_and_what_it_binds() {
        let src = "class C {\n  static s() {}\n  m(a: Foo, b?: Bar | null, { c }: Opts): Baz {\n    const x = new Foo();\n    let y: Qux = make();\n    const z = await load();\n    const w = v as Wide;\n    for (const i of list) { }\n    const inner = () => 1;\n    try {} catch (e) {}\n    return list.map((q) => q);\n  }\n}\nfunction outer() {\n  function nested() {}\n  const f = () => 1;\n}\n";
        let (_, fns) = scan(src);
        let m = fns.iter().find(|f| f.qual == "C.m").unwrap();
        assert_eq!((m.class.as_deref(), m.is_static), (Some("C"), false));
        assert_eq!(m.ret.as_deref(), Some("Baz"));
        assert_eq!(m.params.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), vec!["a", "b", "c"]);
        let ty = |n: &str| m.locals.iter().filter(|(l, _)| l == n).map(|(_, t)| t.clone()).collect::<Vec<_>>();
        assert_eq!(ty("x"), vec![JsTy::New("Foo".into())]);
        assert_eq!(ty("y"), vec![JsTy::Ann("Qux".into())]);
        assert_eq!(ty("z"), vec![JsTy::Await(Box::new(JsTy::Call("load".into())))]);
        assert_eq!(ty("w"), vec![JsTy::Ann("Wide".into())]);
        assert_eq!(ty("a"), vec![JsTy::Ann("Foo".into())]);
        for bound in ["i", "inner", "e", "q", "c"] {
            assert!(!ty(bound).is_empty(), "{bound} is bound in the function");
        }
        assert!(fns.iter().find(|f| f.qual == "C.s").unwrap().is_static);
        let nested = fns.iter().find(|f| f.qual == "outer.nested").unwrap();
        assert_eq!(nested.outer, vec!["outer"]);
        assert_eq!(nested.class, None);
    }

    #[test]
    fn a_function_knows_its_this_its_type_parameters_and_the_modules_it_requires() {
        let src = "class Box<T> {\n  get<U>(x: U): T {\n    const fs = require('fs');\n    const { a, b: c } = require('./m');\n    const lazy = await import('./lazy');\n    items.forEach(function (i) { this.n(); });\n    items.forEach((j) => this.n());\n    return null as any;\n  }\n  n() {}\n}\nfunction f() { class Inner { m() {} } }\nconst arrow = async () => 1;\n";
        let (scope, fns) = scan(src);
        let get = fns.iter().find(|f| f.qual == "Box.get").unwrap();
        assert_eq!(get.type_params, vec!["T", "U"], "its own and its class's");
        let ty = |n: &str| get.locals.iter().filter(|(l, _)| l == n).map(|(_, t)| t.clone()).collect::<Vec<_>>();
        assert_eq!(ty("fs"), vec![JsTy::Required("fs".into(), None)]);
        assert_eq!(ty("a"), vec![JsTy::Required("./m".into(), Some("a".into()))]);
        assert_eq!(ty("c"), vec![JsTy::Required("./m".into(), Some("b".into()))]);
        assert_eq!(ty("lazy"), vec![JsTy::Required("./lazy".into(), None)], "a dynamic import");
        assert_eq!(get.plain.len(), 1, "only the function expression has a this of its own, not the arrow");
        let (s, e) = get.plain[0];
        assert!(src[s..e].starts_with("function (i)"));
        let inner = fns.iter().find(|f| f.qual == "f.Inner.m").unwrap();
        assert_eq!((inner.class.as_deref(), inner.outer.clone()), (Some("f.Inner"), vec!["f".to_string()]));
        assert!(fns.iter().find(|f| f.qual == "arrow").unwrap().is_async);
        assert!(scope.classes.iter().any(|c| c.qual == "f.Inner" && c.name == "Inner"));
        assert_eq!(scope.classes.iter().find(|c| c.name == "Box").unwrap().type_params, vec!["T"]);
    }

    #[test]
    fn commonjs_exports_may_be_chained_or_be_another_module() {
        let (scope, _) = scan("function f() {}\nexports = module.exports = f;\nexports.g = f;\nmodule.exports.h = f;\n");
        let names: Vec<(&str, &ExportTarget)> = scope.exports.iter().map(|e| (e.name.as_str(), &e.target)).collect();
        assert_eq!(names, vec![("default", &ExportTarget::Local("f".into())), ("g", &ExportTarget::Local("f".into())), ("h", &ExportTarget::Local("f".into()))]);
        let (scope, _) = scan("module.exports = require('./lib/x');\n");
        assert_eq!(scope.exports.iter().map(|e| e.target.clone()).collect::<Vec<_>>(), vec![ExportTarget::From("./lib/x".into(), Some("default".into()))]);
        assert_eq!(scope.star_exports, vec!["./lib/x"]);
    }
}
