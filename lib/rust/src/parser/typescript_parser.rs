//! # TypeScript and JavaScript Parser
//!
//! A tree-sitter reading of TypeScript, TSX and JavaScript (`.ts`, `.tsx`,
//! `.js`, `.jsx`, `.mjs`, `.cjs`): classes, interfaces, type aliases and enums;
//! functions, methods, accessors, constructors and the functions that
//! variables, object properties and class fields hold; what a module imports
//! and re-exports; and the names it binds at its top level.
//!
//! A declaration starts on the line of its name and ends where its tree ends
//! (a function held by a variable ends where the function does), so the
//! complexity scan, which names a function by the line of its name token,
//! always finds the declaration it belongs to.

use super::ast_node::*;
use crate::pipeline::PipelineError;
use std::path::Path;
use tree_sitter::{Node, Parser};

/// Parser for TypeScript/JavaScript source code
pub struct TypeScriptParser {
    _marker: (),
}

impl TypeScriptParser {
    pub fn new() -> Result<Self, PipelineError> {
        Ok(Self { _marker: () })
    }

    pub fn parse_file(&self, path: &Path, source: &str) -> Result<Vec<AstNode>, PipelineError> {
        let mut parser = Parser::new();
        let lang = match path.extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
            Some("ts") => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Some("tsx") => tree_sitter_typescript::LANGUAGE_TSX.into(),
            _ => tree_sitter_javascript::LANGUAGE.into(),
        };
        parser
            .set_language(&lang)
            .map_err(|e| PipelineError::ParseError(format!("TypeScript grammar: {e}")))?;
        let tree = parser
            .parse(source, None)
            .ok_or_else(|| PipelineError::ParseError(format!("TypeScript parse failed: {}", path.display())))?;
        let mut file = TsFile { src: source.as_bytes(), path, out: Vec::new() };
        file.walk(tree.root_node(), Ctx::top());
        // JSDoc types are JavaScript's: TypeScript reads none of them in .ts
        if !matches!(path.extension().and_then(|e| e.to_str()), Some("ts" | "tsx" | "mts" | "cts")) {
            file.typedefs(tree.root_node());
        }
        Ok(file.out)
    }
}

/// Where a node is: inside a function, directly in the module, exported.
#[derive(Clone, Copy)]
struct Ctx {
    inside_fn: bool,
    top: bool,
    exported: bool,
    /// The members of a class body.
    in_class: bool,
}

impl Ctx {
    fn top() -> Self {
        Ctx { inside_fn: false, top: true, exported: false, in_class: false }
    }

    fn nested(self) -> Self {
        Ctx { top: false, exported: false, in_class: false, ..self }
    }
}

struct TsFile<'a> {
    src: &'a [u8],
    path: &'a Path,
    out: Vec<AstNode>,
}

/// What makes a function a function: a body that is a function's.
const FUNCTION_VALUES: &[&str] = &["arrow_function", "function_expression", "function", "generator_function"];

fn clip(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

impl<'a> TsFile<'a> {
    fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.src).unwrap_or("")
    }

    fn one_line(&self, n: Node) -> String {
        self.text(n).split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Starts on the line of `name`, ends where `end` does.
    fn loc(&self, name: Node, end: Node) -> SourceLocation {
        let (s, e) = (name.start_position(), end.end_position());
        SourceLocation::new(self.path, s.row + 1, s.column, e.row + 1, e.column)
    }

    fn vis(exported: bool) -> Visibility {
        if exported {
            Visibility::Public
        } else {
            Visibility::Private
        }
    }

    // ---- the walk ------------------------------------------------------------

    fn walk(&mut self, n: Node<'a>, ctx: Ctx) {
        let mut c = n.walk();
        for child in n.named_children(&mut c) {
            self.node(child, ctx);
        }
    }

    fn node(&mut self, n: Node<'a>, ctx: Ctx) {
        match n.kind() {
            "export_statement" => {
                if n.child_by_field_name("source").is_some() {
                    self.reexport(n);
                    return;
                }
                let inner = n.child_by_field_name("declaration").or_else(|| n.child_by_field_name("value"));
                if let Some(d) = inner {
                    self.node(d, Ctx { exported: true, ..ctx });
                }
                // `export { a, b }`, decorators: nothing declared.
            }
            "import_statement" => self.import(n),
            "function_declaration" | "generator_function_declaration" | "function_signature" => {
                self.function_declaration(n, ctx);
                if let Some(b) = n.child_by_field_name("body") {
                    self.walk(b, Ctx { inside_fn: true, ..ctx.nested() });
                }
                self.parameter_defaults(n, ctx);
            }
            "class_declaration" | "abstract_class_declaration" => {
                self.class(n, ctx);
                if let Some(b) = n.child_by_field_name("body") {
                    self.walk(b, Ctx { in_class: true, ..ctx.nested() });
                }
            }
            "interface_declaration" => self.interface(n, ctx),
            "type_alias_declaration" => self.type_alias(n, ctx),
            "enum_declaration" => self.enumeration(n, ctx),
            "lexical_declaration" | "variable_declaration" => self.variables(n, ctx),
            "method_definition" => {
                self.method(n, ctx);
                if let Some(b) = n.child_by_field_name("body") {
                    self.walk(b, Ctx { inside_fn: true, ..ctx.nested() });
                }
            }
            "method_signature" | "abstract_method_signature" if ctx.in_class => self.method(n, ctx),
            "public_field_definition" | "field_definition" => self.field(n, ctx),
            "pair" => {
                if let (false, Some(value)) = (ctx.inside_fn, n.child_by_field_name("value")) {
                    if FUNCTION_VALUES.contains(&value.kind()) {
                        if let Some(key) = n.child_by_field_name("key") {
                            self.named_function(key, value, value, false, ctx);
                        }
                    }
                }
                self.walk(n, ctx.nested());
            }
            "arrow_function" | "function_expression" | "function" | "generator_function" => {
                self.parameter_defaults(n, ctx);
                if let Some(b) = n.child_by_field_name("body") {
                    if b.kind() == "statement_block" {
                        self.walk(b, Ctx { inside_fn: true, ..ctx.nested() });
                    } else {
                        self.node(b, Ctx { inside_fn: true, ..ctx.nested() });
                    }
                }
            }
            // Containers whose members are declarations of the module.
            // `declare const x: T;` and `declare function f(): void;` at the top of
            // a file declare the module's names; a `declare module "m" { }` body
            // is a place of its own.
            "ambient_declaration" => self.walk(n, ctx),
            "internal_module" | "module" | "namespace_export" => self.walk(n, ctx.nested()),
            "class_body" | "object" | "statement_block" => self.walk(n, ctx.nested()),
            _ => self.walk(n, ctx.nested()),
        }
    }

    /// Default values and the like are expressions that may hold functions.
    fn parameter_defaults(&mut self, _n: Node<'a>, _ctx: Ctx) {}

    // ---- documentation -------------------------------------------------------

    /// The JSDoc comment directly above a declaration (above its `export`):
    /// a declarator's is its whole declaration's.
    fn doc(&self, decl: Node<'a>) -> Option<String> {
        let mut anchor = decl;
        if anchor.kind() == "variable_declarator" {
            anchor = anchor.parent().unwrap_or(anchor);
        }
        if let Some(e) = anchor.parent().filter(|p| p.kind() == "export_statement") {
            anchor = e;
        }
        let prev = anchor.prev_named_sibling()?;
        if prev.kind() != "comment" {
            return None;
        }
        let text = self.text(prev);
        if !text.starts_with("/**") || prev.end_position().row + 1 < anchor.start_position().row {
            return None;
        }
        Some(clean_jsdoc(text)).filter(|d| !d.is_empty())
    }

    fn decorators(&self, n: Node<'a>) -> Vec<String> {
        let mut c = n.walk();
        let mut out: Vec<String> = n
            .children(&mut c)
            .filter(|d| d.kind() == "decorator")
            .map(|d| self.text(d).trim().to_string())
            .collect();
        // `@Injectable() export class`: the decorator is a sibling before `export`.
        if let Some(p) = n.parent().filter(|p| p.kind() == "export_statement") {
            let mut k = p.walk();
            out.extend(p.children(&mut k).filter(|d| d.kind() == "decorator").map(|d| self.text(d).trim().to_string()));
        }
        out
    }

    // ---- parts ---------------------------------------------------------------

    fn generics(&self, n: Node<'a>) -> Vec<GenericParam> {
        let Some(list) = n.child_by_field_name("type_parameters") else { return vec![] };
        let mut c = list.walk();
        list.named_children(&mut c)
            .filter(|p| p.kind() == "type_parameter")
            .filter_map(|p| {
                let name = p.child_by_field_name("name")?;
                let bound = p.child_by_field_name("constraint").map(|k| self.one_line(k).trim_start_matches("extends").trim().to_string());
                let default = p.child_by_field_name("value").map(|k| self.one_line(k).trim_start_matches('=').trim().to_string());
                Some(GenericParam { name: self.text(name).to_string(), kind: GenericKind::Type, bounds: bound.into_iter().collect(), default })
            })
            .collect()
    }

    fn type_text(&self, annotation: Node<'a>) -> String {
        self.one_line(annotation).trim_start_matches(':').trim().to_string()
    }

    fn parameters(&self, function: Node<'a>) -> Vec<ParameterNode> {
        let Some(list) = function.child_by_field_name("parameters").or_else(|| function.child_by_field_name("parameter")) else {
            return vec![];
        };
        // `x => …`: one bare identifier.
        if list.kind() == "identifier" {
            return vec![ParameterNode { name: self.text(list).to_string(), type_annotation: None, is_self: false, is_mutable: false, is_reference: false }];
        }
        let mut out = Vec::new();
        let mut c = list.walk();
        for p in list.named_children(&mut c) {
            let (pattern, ty) = match p.kind() {
                "required_parameter" | "optional_parameter" => (p.child_by_field_name("pattern"), p.child_by_field_name("type")),
                "identifier" => (Some(p), None),
                "assignment_pattern" => (p.child_by_field_name("left"), None),
                "rest_pattern" => {
                    let mut k = p.walk();
                    let inner = p.named_children(&mut k).next();
                    (inner, None)
                }
                "object_pattern" | "array_pattern" => (Some(p), None),
                _ => (None, None),
            };
            let Some(mut pat) = pattern else { continue };
            if pat.kind() == "rest_pattern" {
                let mut k = pat.walk();
                let inner = pat.named_children(&mut k).next();
                if let Some(inner) = inner {
                    pat = inner;
                }
            }
            let name = self.one_line(pat);
            if name.is_empty() {
                continue;
            }
            out.push(ParameterNode {
                is_self: name == "this",
                name,
                type_annotation: ty.map(|t| self.type_text(t)),
                is_mutable: false,
                is_reference: false,
            });
        }
        out
    }

    fn return_type(&self, function: Node<'a>) -> Option<String> {
        function.child_by_field_name("return_type").map(|t| self.type_text(t))
    }

    fn is_async(&self, function: Node<'a>) -> bool {
        let mut c = function.walk();
        let found = function.children(&mut c).any(|k| k.kind() == "async");
        found
    }

    // ---- declarations ----------------------------------------------------------

    fn function_node(&self, name: &str, value: Node<'a>, loc: SourceLocation, vis: Visibility, doc: Option<String>, attrs: Vec<String>) -> AstNode {
        AstNode::Function(FunctionNode {
            name: name.to_string(),
            visibility: vis,
            generics: self.generics(value),
            parameters: self.parameters(value),
            return_type: self.return_type(value),
            is_async: self.is_async(value),
            is_const: false,
            is_unsafe: false,
            is_extern: false,
            abi: None,
            body_calls: vec![],
            doc_comment: doc,
            attributes: attrs,
            location: Some(loc),
        })
    }

    fn function_declaration(&mut self, n: Node<'a>, ctx: Ctx) {
        let Some(name) = n.child_by_field_name("name") else { return };
        let node = self.function_node(self.text(name), n, self.loc(name, n), if ctx.top || ctx.exported { Self::vis(ctx.exported) } else { Visibility::Private }, self.doc(n), self.decorators(n));
        self.out.push(node);
    }

    /// A function a variable, an object property or a class field holds.
    fn named_function(&mut self, name: Node<'a>, value: Node<'a>, end: Node<'a>, _field: bool, ctx: Ctx) {
        let doc = self.doc(name.parent().unwrap_or(name));
        let vis = if ctx.top { Self::vis(ctx.exported) } else { Visibility::Private };
        let node = self.function_node(self.text(name), value, self.loc(name, end), vis, doc, vec![]);
        self.out.push(node);
    }

    fn member_visibility(&self, n: Node<'a>, name: Node<'a>) -> Visibility {
        if name.kind() == "private_property_identifier" {
            return Visibility::Private;
        }
        let mut c = n.walk();
        let modifier = n.children(&mut c).find(|k| k.kind() == "accessibility_modifier");
        match modifier.map(|m| self.text(m)) {
            Some("private") => Visibility::Private,
            Some("protected") => Visibility::Super,
            _ => Visibility::Public,
        }
    }

    fn method(&mut self, n: Node<'a>, ctx: Ctx) {
        let Some(name) = n.child_by_field_name("name") else { return };
        let vis = if ctx.in_class { self.member_visibility(n, name) } else { Visibility::Private };
        let node = self.function_node(self.text(name), n, self.loc(name, n), vis, self.doc(n), self.decorators(n));
        self.out.push(node);
    }

    fn field(&mut self, n: Node<'a>, ctx: Ctx) {
        let Some(value) = n.child_by_field_name("value") else { return };
        if ctx.inside_fn || !FUNCTION_VALUES.contains(&value.kind()) {
            // Not a function a scan names; but it may hold functions inside.
            self.node(value, ctx.nested());
            return;
        }
        let Some(name) = n.child_by_field_name("name").or_else(|| n.child_by_field_name("property")) else { return };
        let vis = if ctx.in_class { self.member_visibility(n, name) } else { Visibility::Private };
        let node = self.function_node(self.text(name), value, self.loc(name, value), vis, self.doc(n), self.decorators(n));
        self.out.push(node);
        self.node(value, ctx.nested());
    }

    /// Every JSDoc `@typedef` of the file: a type, with its `@property` lines
    /// as members, wherever the comment stands.
    fn typedefs(&mut self, root: Node<'a>) {
        let mut stack = vec![root];
        while let Some(n) = stack.pop() {
            if n.kind() == "comment" {
                let raw = self.text(n);
                if raw.starts_with("/**") && raw.contains("@typedef") {
                    let row0 = n.start_position().row + 1;
                    let at = |offset: usize| SourceLocation::new(self.path, row0 + offset, 0, row0 + offset, 0);
                    for td in jsdoc_typedefs(raw) {
                        let fields = td
                            .props
                            .iter()
                            .map(|p| FieldNode {
                                name: p.name.clone(),
                                type_annotation: p.ty.clone(),
                                visibility: Visibility::Public,
                                is_embedded: false,
                                doc_comment: p.desc.clone(),
                                attributes: Vec::new(),
                                location: Some(at(p.line)),
                                initializer: p.default.clone(),
                                is_optional: p.optional,
                            })
                            .collect();
                        self.out.push(AstNode::TypeAlias(TypeAliasNode {
                            name: td.name,
                            visibility: Visibility::Public,
                            generics: vec![],
                            aliased_type: td.ty.unwrap_or_else(|| "Object".to_string()),
                            doc_comment: Some(clean_jsdoc(raw)).filter(|d| !d.is_empty()),
                            location: Some(at(td.line)),
                            fields,
                        }));
                    }
                }
            }
            let mut c = n.walk();
            let kids: Vec<Node> = n.children(&mut c).collect();
            stack.extend(kids.into_iter().rev());
        }
    }

    /// An anonymous keyword token among `n`'s children (`?`, `readonly`, `static`).
    fn has_token(&self, n: Node<'a>, token: &str) -> bool {
        let mut c = n.walk();
        let found = n.children(&mut c).any(|k| !k.is_named() && k.kind() == token);
        found
    }

    /// A member a type declares: an interface's property, a class's field. A
    /// member that holds a function is that function, declared as one.
    fn member_field(&self, n: Node<'a>, in_class: bool) -> Option<FieldNode> {
        let name = n.child_by_field_name("name").or_else(|| n.child_by_field_name("property"))?;
        if name.kind() == "computed_property_name" {
            return None;
        }
        let value = n.child_by_field_name("value");
        if value.is_some_and(|v| FUNCTION_VALUES.contains(&v.kind())) {
            return None;
        }
        let mut attributes = self.decorators(n);
        for token in ["declare", "abstract", "static", "override", "readonly"] {
            if self.has_token(n, token) {
                attributes.push(token.to_string());
            }
        }
        let text = self.text(name);
        Some(FieldNode {
            name: if name.kind() == "string" { unquote(text) } else { text.to_string() },
            type_annotation: n.child_by_field_name("type").map(|t| self.type_text(t)),
            visibility: if in_class { self.member_visibility(n, name) } else { Visibility::Public },
            is_embedded: false,
            doc_comment: self.doc(n),
            attributes,
            location: Some(self.loc(name, n)),
            initializer: value.map(|v| self.text(v).to_string()),
            is_optional: self.has_token(n, "?"),
        })
    }

    /// The members a class body declares, and the ones its constructor
    /// assigns to `this` (`this.x = value`), typed by a JSDoc `@type {T}`.
    fn class_fields(&self, body: Node<'a>) -> Vec<FieldNode> {
        // Declarations first, wherever they stand: a field declared after the
        // constructor that assigns it is that one member.
        let mut c = body.walk();
        let members: Vec<Node> = body.named_children(&mut c).collect();
        let mut out: Vec<FieldNode> = members
            .iter()
            .filter(|m| matches!(m.kind(), "public_field_definition" | "field_definition"))
            .filter_map(|m| self.member_field(*m, true))
            .collect();
        for m in members {
            match m.kind() {
                "method_definition" if m.child_by_field_name("name").is_some_and(|n| self.text(n) == "constructor") => {
                    let Some(block) = m.child_by_field_name("body") else { continue };
                    let mut k = block.walk();
                    for stmt in block.named_children(&mut k).filter(|s| s.kind() == "expression_statement") {
                        let mut sk = stmt.walk();
                        let Some(assign) = stmt.named_children(&mut sk).next().filter(|a| a.kind() == "assignment_expression") else { continue };
                        let Some(left) = assign.child_by_field_name("left").filter(|l| l.kind() == "member_expression") else { continue };
                        if !left.child_by_field_name("object").is_some_and(|o| o.kind() == "this") {
                            continue;
                        }
                        let Some(prop) = left.child_by_field_name("property") else { continue };
                        let name = self.text(prop).to_string();
                        if out.iter().any(|f| f.name == name) {
                            continue;
                        }
                        let doc = self.doc(stmt);
                        let jsdoc_type = stmt
                            .prev_named_sibling()
                            .filter(|p| p.kind() == "comment" && self.text(*p).starts_with("/**"))
                            .and_then(|p| jsdoc_tag_type(self.text(p), "@type"));
                        out.push(FieldNode {
                            visibility: if prop.kind() == "private_property_identifier" { Visibility::Private } else { Visibility::Public },
                            name,
                            type_annotation: jsdoc_type,
                            is_embedded: false,
                            doc_comment: doc,
                            attributes: Vec::new(),
                            location: Some(self.loc(prop, stmt)),
                            initializer: assign.child_by_field_name("right").map(|r| self.text(r).to_string()),
                            is_optional: false,
                        });
                    }
                }
                _ => {}
            }
        }
        out
    }

    fn class(&mut self, n: Node<'a>, ctx: Ctx) {
        let Some(name) = n.child_by_field_name("name") else { return };
        let mut attributes = self.decorators(n);
        if n.kind() == "abstract_class_declaration" {
            attributes.push("abstract".to_string());
        }
        let fields = n.child_by_field_name("body").map(|b| self.class_fields(b)).unwrap_or_default();
        self.out.push(AstNode::Struct(StructNode {
            name: self.text(name).to_string(),
            visibility: Self::vis(ctx.exported),
            generics: self.generics(n),
            fields,
            is_tuple: false,
            is_unit: false,
            doc_comment: self.doc(n),
            attributes,
            location: Some(self.loc(name, n)),
        }));
    }

    fn interface(&mut self, n: Node<'a>, ctx: Ctx) {
        let Some(name) = n.child_by_field_name("name") else { return };
        let mut supertraits = Vec::new();
        let mut c = n.walk();
        for clause in n.children(&mut c).filter(|k| k.kind() == "extends_type_clause") {
            let mut k = clause.walk();
            supertraits.extend(clause.named_children(&mut k).map(|t| self.one_line(t)));
        }
        let mut items = Vec::new();
        if let Some(body) = n.child_by_field_name("body") {
            let mut k = body.walk();
            for m in body.named_children(&mut k).filter(|m| m.kind() == "property_signature") {
                items.extend(self.member_field(m, false).map(TraitItem::Field));
            }
        }
        self.out.push(AstNode::Trait(TraitNode {
            declared_type: None,
            name: self.text(name).to_string(),
            visibility: Self::vis(ctx.exported),
            generics: self.generics(n),
            supertraits,
            items,
            is_unsafe: false,
            is_auto: false,
            doc_comment: self.doc(n),
            attributes: vec![],
            location: Some(self.loc(name, n)),
        }));
    }

    fn type_alias(&mut self, n: Node<'a>, ctx: Ctx) {
        let Some(name) = n.child_by_field_name("name") else { return };
        self.out.push(AstNode::TypeAlias(TypeAliasNode {
            name: self.text(name).to_string(),
            visibility: Self::vis(ctx.exported),
            generics: self.generics(n),
            aliased_type: n.child_by_field_name("value").map(|v| clip(&self.one_line(v), 500)).unwrap_or_else(|| "unknown".to_string()),
            doc_comment: self.doc(n),
            location: Some(self.loc(name, n)), fields: vec![] }));
    }

    fn enumeration(&mut self, n: Node<'a>, ctx: Ctx) {
        let Some(name) = n.child_by_field_name("name") else { return };
        let mut c = n.walk();
        let is_const = n.children(&mut c).any(|k| k.kind() == "const");
        self.out.push(AstNode::Enum(EnumNode {
            name: self.text(name).to_string(),
            visibility: Self::vis(ctx.exported),
            generics: vec![],
            variants: vec![],
            doc_comment: self.doc(n),
            attributes: if is_const { vec!["const".to_string()] } else { vec![] },
            location: Some(self.loc(name, n)),
        }));
    }

    /// `const`, `let` and `var`: a function a name holds is a function; a
    /// module-level name is a constant (`const`) or a variable; `require` is an import.
    fn variables(&mut self, n: Node<'a>, ctx: Ctx) {
        let is_const = {
            let mut c = n.walk();
            let k = n.children(&mut c).any(|k| k.kind() == "const");
            k
        };
        let mut c = n.walk();
        let declarators: Vec<Node<'a>> = n.named_children(&mut c).filter(|d| d.kind() == "variable_declarator").collect();
        let single = declarators.len() == 1;
        for d in declarators {
            let value = d.child_by_field_name("value");
            let name = d.child_by_field_name("name");
            match (name, value) {
                (Some(name), Some(v)) if name.kind() == "identifier" && FUNCTION_VALUES.contains(&v.kind()) => {
                    self.named_function(name, v, v, false, ctx);
                    self.node(v, ctx.nested());
                }
                (Some(name), v) => {
                    if let Some(v) = v {
                        if let Some(module) = self.require_of(v) {
                            if ctx.top {
                                // `const { A, B: C } = require("m")`: one import per name
                                let mut bound: Vec<(Option<String>, Option<String>)> = Vec::new();
                                if name.kind() == "object_pattern" {
                                    let mut pc = name.walk();
                                    for prop in name.named_children(&mut pc) {
                                        match prop.kind() {
                                            "shorthand_property_identifier_pattern" => bound.push((Some(self.text(prop).to_string()), None)),
                                            "pair_pattern" => {
                                                let key = prop.child_by_field_name("key").map(|k| unquote(self.text(k)));
                                                let value = prop.child_by_field_name("value").filter(|v| v.kind() == "identifier").map(|v| self.text(v).to_string());
                                                if key.is_some() && value.is_some() {
                                                    bound.push((key, value));
                                                }
                                            }
                                            _ => {}
                                        }
                                    }
                                }
                                if bound.is_empty() {
                                    bound.push((None, (name.kind() == "identifier").then(|| self.text(name).to_string())));
                                }
                                // a name the `require` is bound to is a constant, which takes the
                                // doc; a destructured one takes it alone in its statement
                                let doc = if name.kind() == "identifier" || !single { None } else { self.doc(n) };
                                for (imported_name, alias) in bound {
                                    let key = imported_name.as_ref().map(|i| format!("{module}.{i}"));
                                    self.out.push(AstNode::Use(UseNode { path: module.clone(), alias, is_glob: false, visibility: Visibility::Private, location: Some(self.loc(n, n)), imported_name, key, doc_comment: doc.clone() }));
                                }
                            }
                        }
                    }
                    if ctx.top && name.kind() == "identifier" {
                        self.out.push(AstNode::Const(ConstNode {
                            name: self.text(name).to_string(),
                            visibility: Self::vis(ctx.exported),
                            type_annotation: d.child_by_field_name("type").map(|t| self.type_text(t)),
                            value: value.map(|v| self.text(v).to_string()),
                            is_variable: !is_const,
                            doc_comment: self.doc(d),
                            location: Some(self.loc(name, d)),
                        }));
                    }
                    if let Some(v) = value {
                        self.node(v, ctx.nested());
                    }
                }
                _ => {}
            }
        }
    }

    /// `require("m")` as written: the module.
    fn require_of(&self, v: Node<'a>) -> Option<String> {
        if v.kind() != "call_expression" {
            return None;
        }
        let f = v.child_by_field_name("function")?;
        if f.kind() != "identifier" || self.text(f) != "require" {
            return None;
        }
        let args = v.child_by_field_name("arguments")?;
        let mut c = args.walk();
        let first = args.named_children(&mut c).next()?;
        (first.kind() == "string").then(|| unquote(self.text(first)))
    }

    // ---- imports ---------------------------------------------------------------

    /// One import per name the statement binds: the default (`import X`,
    /// imported name `default`), a namespace (`import * as ns`), each named
    /// import (`import { A, B as C }`), `import x = require("m")`; a bare
    /// `import "m"` is one import that binds nothing.
    fn import(&mut self, n: Node<'a>) {
        let mut path = n.child_by_field_name("source").map(|s| unquote(self.text(s)));
        // (imported name, alias, glob)
        let mut names: Vec<(Option<String>, Option<String>, bool)> = Vec::new();
        let mut c = n.walk();
        for child in n.named_children(&mut c) {
            match child.kind() {
                "import_clause" => {
                    let mut k = child.walk();
                    for part in child.named_children(&mut k) {
                        match part.kind() {
                            "identifier" => names.push((Some("default".to_string()), Some(self.text(part).to_string()), false)),
                            "namespace_import" => {
                                let mut m = part.walk();
                                let ident = part.named_children(&mut m).next();
                                names.push((None, ident.map(|i| self.text(i).to_string()), true));
                            }
                            "named_imports" => {
                                let mut m = part.walk();
                                for spec in part.named_children(&mut m).filter(|s| s.kind() == "import_specifier") {
                                    let Some(name) = spec.child_by_field_name("name") else { continue };
                                    let alias = spec.child_by_field_name("alias").map(|a| self.text(a).to_string());
                                    names.push((Some(unquote(self.text(name))), alias, false));
                                }
                            }
                            _ => {}
                        }
                    }
                }
                // `import x = require("m")`
                "import_require_clause" => {
                    let mut k = child.walk();
                    let mut parts = child.named_children(&mut k);
                    let (a, s) = (parts.next(), parts.next());
                    names.push((None, a.map(|x| self.text(x).to_string()), false));
                    path = s.map(|x| unquote(self.text(x))).or(path);
                }
                _ => {}
            }
        }
        let Some(path) = path else { return };
        if names.is_empty() {
            names.push((None, None, false));
        }
        for (imported_name, alias, is_glob) in names {
            let key = imported_name.as_ref().map(|i| format!("{path}.{i}"));
            self.out.push(AstNode::Use(UseNode { path: path.clone(), alias, is_glob, visibility: Visibility::Private, location: Some(self.loc(n, n)), imported_name, key, doc_comment: self.doc(n) }));
        }
    }

    /// `export * from "m"`, `export * as ns from "m"`, `export { a } from "m"`.
    fn reexport(&mut self, n: Node<'a>) {
        let Some(source) = n.child_by_field_name("source") else { return };
        let mut c = n.walk();
        let star = n.children(&mut c).any(|k| k.kind() == "*");
        let mut k = n.walk();
        let ns = n.named_children(&mut k).find(|x| x.kind() == "namespace_export").and_then(|x| {
            let mut m = x.walk();
            let a = x.named_children(&mut m).next();
            a.map(|i| self.text(i).to_string())
        });
        let is_glob = star || ns.is_some();
        self.out.push(AstNode::Use(UseNode {
            path: unquote(self.text(source)),
            alias: ns,
            is_glob,
            visibility: Visibility::Public,
            location: Some(self.loc(n, n)), imported_name: None, key: None, doc_comment: self.doc(n) }));
    }
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches(|c| c == '"' || c == '\'' || c == '`').to_string()
}

/// The text of a JSDoc comment: delimiters and leading stars removed, blank
/// lines at both ends dropped.
/// A JSDoc `@property` of a `@typedef`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsProp {
    pub name: String,
    pub ty: Option<String>,
    /// `[name]` or `[name=default]`
    pub optional: bool,
    pub default: Option<String>,
    pub desc: Option<String>,
    /// The line within the comment, from 0
    pub line: usize,
}

/// A JSDoc `@typedef {T} Name` and its `@property` lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JsTypedef {
    pub name: String,
    pub ty: Option<String>,
    pub line: usize,
    pub props: Vec<JsProp>,
}

/// `{T} rest` → (T, rest), braces nested.
fn braced(s: &str) -> (Option<String>, &str) {
    let s = s.trim_start();
    if !s.starts_with('{') {
        return (None, s);
    }
    let mut depth = 0;
    for (i, c) in s.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return (Some(s[1..i].trim().to_string()).filter(|t| !t.is_empty()), &s[i + 1..]);
                }
            }
            _ => {}
        }
    }
    (None, s)
}

/// The `@typedef`s of a JSDoc comment, each with its `@property` (`@prop`)
/// lines: type, name, `[optional]`, `[name=default]`, and the description
/// after the name (a leading ` - ` dropped, continuation lines joined).
pub fn jsdoc_typedefs(raw: &str) -> Vec<JsTypedef> {
    let mut out: Vec<JsTypedef> = Vec::new();
    // which description continuation lines go to: (typedef index, prop index)
    let mut current: Option<(usize, usize)> = None;
    for (i, line) in raw.lines().enumerate() {
        let l = line.trim();
        let l = l.strip_prefix("/**").unwrap_or(l);
        let l = l.strip_suffix("*/").unwrap_or(l);
        let l = l.trim_start().strip_prefix('*').unwrap_or(l).trim();
        if let Some(rest) = l.strip_prefix("@typedef") {
            let (ty, rest) = braced(rest);
            let name = rest.split_whitespace().next().unwrap_or("").to_string();
            current = None;
            if !name.is_empty() {
                out.push(JsTypedef { name, ty, line: i, props: Vec::new() });
            }
            continue;
        }
        let prop = l.strip_prefix("@property").or_else(|| l.strip_prefix("@prop "));
        let last = out.len().saturating_sub(1);
        if let (Some(rest), Some(td)) = (prop, out.last_mut()) {
            let (ty, rest) = braced(rest);
            let rest = rest.trim_start();
            let (spec, desc) = if let Some(r) = rest.strip_prefix('[') {
                match r.find(']') {
                    Some(close) => (format!("[{}]", &r[..close]), &r[close + 1..]),
                    None => (rest.to_string(), ""),
                }
            } else {
                let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
                (rest[..end].to_string(), &rest[end..])
            };
            let optional = spec.starts_with('[');
            let inner = spec.trim_start_matches('[').trim_end_matches(']');
            let (name, default) = match inner.split_once('=') {
                Some((n, d)) => (n.trim().to_string(), Some(d.trim().to_string())),
                None => (inner.trim().to_string(), None),
            };
            let desc = desc.trim().trim_start_matches('-').trim();
            if !name.is_empty() {
                td.props.push(JsProp { name, ty, optional, default, desc: (!desc.is_empty()).then(|| desc.to_string()), line: i });
                current = Some((last, td.props.len() - 1));
            }
            continue;
        }
        if l.starts_with('@') {
            current = None;
            continue;
        }
        // a description that runs on
        if let (Some((t, p)), false) = (current, l.is_empty()) {
            let d = &mut out[t].props[p].desc;
            *d = Some(match d.take() {
                Some(prev) => format!("{prev}\n{l}"),
                None => l.to_string(),
            });
        }
    }
    out
}

/// The type of a JSDoc tag (`@type {T}`, `@property {T}`): the text between
/// its braces, nested braces included.
pub fn jsdoc_tag_type(raw: &str, tag: &str) -> Option<String> {
    let at = raw.find(&format!("{tag} {{")).or_else(|| raw.find(&format!("{tag}{{")))?;
    let rest = &raw[at + tag.len()..];
    let open = rest.find('{')?;
    let mut depth = 0;
    for (i, c) in rest[open..].char_indices() {
        match c {
            '{' => depth += 1,
            '}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(rest[open + 1..open + i].trim().to_string()).filter(|t| !t.is_empty());
                }
            }
            _ => {}
        }
    }
    None
}

pub fn clean_jsdoc(raw: &str) -> String {
    let body = raw.trim().trim_start_matches("/**").trim_end_matches("*/");
    let lines: Vec<String> = body.lines().map(|l| l.trim().trim_start_matches('*').trim().to_string()).collect();
    let mut lines = lines;
    while lines.first().is_some_and(|l| l.is_empty()) {
        lines.remove(0);
    }
    while lines.last().is_some_and(|l| l.is_empty()) {
        lines.pop();
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_as(file: &str, src: &str) -> Vec<AstNode> {
        TypeScriptParser::new().unwrap().parse_file(Path::new(file), src).unwrap()
    }

    fn ts(src: &str) -> Vec<AstNode> {
        parse_as("a.ts", src)
    }

    fn functions(nodes: &[AstNode]) -> Vec<&FunctionNode> {
        nodes.iter().filter_map(|n| if let AstNode::Function(f) = n { Some(f) } else { None }).collect()
    }

    fn lines(l: &Option<SourceLocation>) -> (usize, Option<usize>) {
        let l = l.as_ref().unwrap();
        (l.start_line, l.end_line)
    }

    #[test]
    fn non_ascii_inside_generics_is_read_by_character() {
        let nodes = ts("export interface Labelled<T = \"\u{e9}t\u{e9}\u{e9}\", U> {\n}\n");
        let AstNode::Trait(t) = &nodes[0] else { panic!("{nodes:?}") };
        let names: Vec<&str> = t.generics.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(names, vec!["T", "U"]);
        assert_eq!(t.generics[0].default.as_deref(), Some("\"\u{e9}t\u{e9}\u{e9}\""));
    }

    #[test]
    fn an_interface_has_its_generics_bases_doc_and_span() {
        let nodes = ts("/**\n * A user.\n */\nexport interface User<T extends Base = Default> extends A, B<number> {\n  name: string;\n}\n");
        let AstNode::Trait(t) = &nodes[0] else { panic!("{nodes:?}") };
        assert_eq!(t.name, "User");
        assert_eq!(t.visibility, Visibility::Public);
        assert_eq!(t.supertraits, vec!["A", "B<number>"]);
        assert_eq!(t.generics[0].bounds, vec!["Base"]);
        assert_eq!(t.generics[0].default.as_deref(), Some("Default"));
        assert_eq!(t.doc_comment.as_deref(), Some("A user."));
        assert_eq!(lines(&t.location), (4, Some(6)));
    }

    #[test]
    fn a_class_has_methods_accessors_a_constructor_and_functions_held_by_fields() {
        let src = "@Injectable()\nexport abstract class Svc<T> {\n  private x = 1;\n  /** Make. */\n  constructor(private a: string, b?: number) {}\n  get size(): number { return 1; }\n  static create<U>(u: U): Svc<U> { return null as any; }\n  protected async run(...rest: string[]): Promise<void> {}\n  #secret() {}\n  abstract area(): number;\n  handler = (e: Event) => { this.x; };\n}\n";
        let nodes = ts(src);
        let AstNode::Struct(c) = &nodes[0] else { panic!("{nodes:?}") };
        assert_eq!((c.name.as_str(), c.visibility.clone()), ("Svc", Visibility::Public));
        assert_eq!(c.attributes, vec!["@Injectable()", "abstract"]);
        assert_eq!(lines(&c.location), (2, Some(12)));
        let f = functions(&nodes);
        let names: Vec<&str> = f.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["constructor", "size", "create", "run", "#secret", "area", "handler"]);
        assert_eq!(f[0].doc_comment.as_deref(), Some("Make."));
        assert_eq!(f[0].parameters.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), vec!["a", "b"]);
        assert_eq!(f[2].return_type.as_deref(), Some("Svc<U>"));
        assert_eq!(f[2].generics[0].name, "U");
        assert!(f[3].is_async);
        assert_eq!(f[3].visibility, Visibility::Super);
        assert_eq!(f[3].parameters[0].name, "rest", "a rest parameter is named without its dots");
        assert_eq!(f[4].visibility, Visibility::Private, "a #private member");
        assert_eq!(lines(&f[6].location), (11, Some(11)), "a field that holds a function ends where the function does");
    }

    #[test]
    fn a_function_a_name_holds_is_a_function_and_other_top_level_names_are_constants_or_variables() {
        let src = "export const add = (a: number, b: number): number => a + b;\nconst twice = function (x) { return x * 2; };\nexport const LIMIT: number = 10;\nlet count = 0;\nvar legacy;\nconst { a, b } = obj;\nfunction helper() {\n  const local = 1;\n  const inner = () => local;\n}\n";
        let nodes = ts(src);
        let f: Vec<&str> = functions(&nodes).iter().map(|f| f.name.as_str()).collect();
        assert_eq!(f, vec!["add", "twice", "helper", "inner"]);
        let consts: Vec<(String, bool, Option<String>, Option<String>)> = nodes
            .iter()
            .filter_map(|n| if let AstNode::Const(c) = n { Some((c.name.clone(), c.is_variable, c.type_annotation.clone(), c.value.clone())) } else { None })
            .collect();
        assert_eq!(
            consts,
            vec![
                ("LIMIT".to_string(), false, Some("number".to_string()), Some("10".to_string())),
                ("count".to_string(), true, None, Some("0".to_string())),
                ("legacy".to_string(), true, None, None),
            ],
            "a function-local `const local` is not a module constant, and a destructuring binds no one name"
        );
        let add = functions(&nodes)[0];
        assert_eq!(add.return_type.as_deref(), Some("number"));
        assert_eq!(add.visibility, Visibility::Public);
        assert_eq!(functions(&nodes)[1].visibility, Visibility::Private);
    }

    #[test]
    fn every_imported_name_is_one_use_and_a_require_is_an_import() {
        let src = "import React, { useState } from 'react';\nimport * as fs from \"fs\";\nimport type { T } from './types';\nimport './side';\nimport legacy = require('legacy');\nexport * from './all';\nexport * as ns from './ns';\nexport { a } from './a';\nconst x = require('x');\nconst { y } = require('y');\nconst inner = () => { const z = require('z'); };\n";
        let nodes = ts(src);
        let uses: Vec<(String, Option<String>, bool)> =
            nodes.iter().filter_map(|n| if let AstNode::Use(u) = n { Some((u.path.clone(), u.alias.clone(), u.is_glob)) } else { None }).collect();
        let w = |p: &str, a: Option<&str>, g: bool| (p.to_string(), a.map(str::to_string), g);
        assert_eq!(
            uses,
            vec![
                w("react", Some("React"), false),
                w("react", None, false),
                w("fs", Some("fs"), true),
                w("./types", None, false),
                w("./side", None, false),
                w("legacy", Some("legacy"), false),
                w("./all", None, true),
                w("./ns", Some("ns"), true),
                w("./a", None, false),
                w("x", Some("x"), false),
                w("y", None, false),
            ]
        );
    }

    #[test]
    fn type_aliases_enums_and_overloads_are_declared() {
        let nodes = ts("export type Pair<A, B = A> = [A, B];\nexport const enum Dir { Up, Down }\nenum Plain { A }\nexport function f(a: string): void;\nexport function f(a: number): void;\nexport function f(a: any) {}\ndeclare function ambient(x: number): string;\n");
        let AstNode::TypeAlias(t) = &nodes[0] else { panic!() };
        assert_eq!((t.name.as_str(), t.aliased_type.as_str(), t.generics.len()), ("Pair", "[A, B]", 2));
        let enums: Vec<(&str, Vec<String>)> = nodes.iter().filter_map(|n| if let AstNode::Enum(e) = n { Some((e.name.as_str(), e.attributes.clone())) } else { None }).collect();
        assert_eq!(enums, vec![("Dir", vec!["const".to_string()]), ("Plain", vec![])]);
        let f: Vec<&str> = functions(&nodes).iter().map(|f| f.name.as_str()).collect();
        assert_eq!(f, vec!["f", "f", "f", "ambient"], "overload signatures and ambient declarations are declared");
    }

    #[test]
    fn object_methods_and_properties_that_hold_functions_are_functions_outside_functions_only() {
        let src = "export default {\n  start() {},\n  stop: () => {},\n  async tick() {},\n  plain: 1,\n};\nfunction f() {\n  return { inner() {}, held: () => 1 };\n}\n";
        let nodes = ts(src);
        let f: Vec<&str> = functions(&nodes).iter().map(|f| f.name.as_str()).collect();
        assert_eq!(f, vec!["start", "stop", "tick", "f", "inner"], "a property inside a function is not named; its method is");
    }

    #[test]
    fn javascript_and_jsx_are_read_with_the_javascript_grammar() {
        let nodes = parse_as("a.jsx", "/** Hi. */\nexport function App({ title }) {\n  return <h1>{title}</h1>;\n}\nconst el = <div/>;\nmodule.exports = { App };\n");
        let f = functions(&nodes);
        assert_eq!(f[0].name, "App");
        assert_eq!(f[0].doc_comment.as_deref(), Some("Hi."));
        assert_eq!(f[0].parameters[0].name, "{ title }");
        assert_eq!(lines(&f[0].location), (2, Some(4)));
        let tsx = parse_as("b.tsx", "export const C = (p: Props) => <div>{p.x}</div>;\n");
        assert_eq!(functions(&tsx)[0].name, "C");
    }

    #[test]
    fn a_syntax_error_costs_only_the_broken_part() {
        let nodes = ts("function good() {}\nfunction broken( {\nfunction also() {}\n");
        let f: Vec<&str> = functions(&nodes).iter().map(|f| f.name.as_str()).collect();
        assert!(f.contains(&"good"), "{f:?}");
    }

    #[test]
    fn jsdoc_is_cleaned_of_its_delimiters_and_stars() {
        assert_eq!(clean_jsdoc("/**\n * First.\n *\n * Second.\n * @param x the x\n */"), "First.\n\nSecond.\n@param x the x");
        assert_eq!(clean_jsdoc("/** One line. */"), "One line.");
    }

    /// A JSDoc above an exported `const` or `let` documents each name it
    /// declares, a function it holds included, as above one not exported.
    #[test]
    fn a_jsdoc_above_an_exported_declaration_documents_each_name() {
        let nodes = ts("/** One. */\nexport const a = 1;\n/** Let. */\nexport let b = 2;\n/** Arrow. */\nexport const g = () => 1;\n/** Both. */\nexport const c = 1, d = 2;\n/** Plain. */\nconst e = 1;\nimport z from \"z\";\n");
        let docs: Vec<(String, Option<String>)> = nodes
            .iter()
            .filter_map(|n| match n {
                AstNode::Const(c) => Some((c.name.clone(), c.doc_comment.clone())),
                AstNode::Function(f) => Some((f.name.clone(), f.doc_comment.clone())),
                _ => None,
            })
            .collect();
        let doc = |s: &str| Some(s.to_string());
        assert_eq!(docs, [("a".into(), doc("One.")), ("b".into(), doc("Let.")), ("g".into(), doc("Arrow.")), ("c".into(), doc("Both.")), ("d".into(), doc("Both.")), ("e".into(), doc("Plain."))]);
    }

    /// A JSDoc above an import, a re-export or a destructured `require`
    /// documents each import the statement makes; a plain comment documents
    /// none, and a `require` bound to one name leaves it to the constant. A
    /// destructured `require` beside another declarator takes none.
    #[test]
    fn a_jsdoc_above_an_import_documents_each_of_its_imports() {
        let nodes = ts("/**\n * Theming.\n */\nimport { a, b } from \"m\";\n// plain\nimport c from \"n\";\n/** Again. */\nexport * from \"o\";\n/** Destructured. */\nconst { r, s: t } = require(\"q\");\n/** The constant's. */\nconst u = require(\"v\");\n/** Mixed. */\nconst w = require(\"x\"), { y } = require(\"z\");\n");
        let docs: Vec<(String, Option<String>)> = nodes
            .iter()
            .filter_map(|n| match n {
                AstNode::Use(u) => Some((u.imported_name.clone().unwrap_or_else(|| u.path.clone()), u.doc_comment.clone())),
                _ => None,
            })
            .collect();
        let doc = |s: &str| Some(s.to_string());
        assert_eq!(docs, [("a".into(), doc("Theming.")), ("b".into(), doc("Theming.")), ("default".into(), None), ("o".into(), doc("Again.")), ("r".into(), doc("Destructured.")), ("s".into(), doc("Destructured.")), ("v".into(), None), ("x".into(), None), ("y".into(), None)]);
    }
}
