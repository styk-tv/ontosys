//! # Rust Parser
//!
//! A tree-sitter reading of Rust source: structs with their fields, enums with
//! their variants, traits, impl blocks, functions and methods with their real
//! spans, parameters, return types, doc comments and attributes, every `use`,
//! `mod`, `const`, `static`, type alias and `macro_rules!`.
//!
//! Names and kinds are those the line-based reader this replaced produced, so
//! an entity keeps its IRI: a `fn` anywhere (a free function, a method, a trait
//! method, a function nested in another) is a `Function` named for itself, an
//! impl block is an `Implementation` named for the trait and the type, a `use`
//! anywhere is a `Use`. The items of a macro invocation that stands where an
//! item stands (`cfg_net! { pub fn f() {} }`, `thread_local! { … }`) are read
//! too when the tokens inside parse as items.
//!
//! A declaration starts on the line of its name and ends where its tree ends, so
//! the complexity scan, which names a function by the line of its name token,
//! always finds the declaration it belongs to.

use super::ast_node::*;
use crate::pipeline::PipelineError;
use std::path::Path;
use tree_sitter::{Node, Parser};

/// Parser for Rust source code
pub struct RustParser {
    _marker: (),
}

impl RustParser {
    /// Create a new Rust parser
    pub fn new() -> Result<Self, PipelineError> {
        Ok(Self { _marker: () })
    }

    /// Parse a Rust source file
    pub fn parse_file(&self, path: &Path, source: &str) -> Result<Vec<AstNode>, PipelineError> {
        let mut file = RsFile { src: source.as_bytes(), path, out: Vec::new(), row0: 0, col0: 0 };
        let tree = parse_tree(source)
            .ok_or_else(|| PipelineError::ParseError(format!("Rust parse failed: {}", path.display())))?;
        // The `//!` and `/*! */` comments at the top are the file's doc.
        if let Some((text, location)) = file.inner_docs(tree.root_node()) {
            file.out.push(AstNode::FileDoc(FileDocNode { text, location: Some(location) }));
        }
        file.walk(tree.root_node());
        Ok(file.out)
    }
}

pub fn parse_tree(source: &str) -> Option<tree_sitter::Tree> {
    let mut parser = Parser::new();
    parser.set_language(&tree_sitter_rust::LANGUAGE.into()).ok()?;
    parser.parse(source, None)
}

struct RsFile<'a> {
    src: &'a [u8],
    path: &'a Path,
    out: Vec<AstNode>,
    /// Where the text read starts in the file: a macro body is read on its own.
    row0: usize,
    col0: usize,
}


impl<'a> RsFile<'a> {
    fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.src).unwrap_or("")
    }

    /// The name of an item, unless it is a macro fragment (`fn $name`): a
    /// template does not declare what it leaves to its caller to name.
    fn name_of(&self, n: Node<'a>) -> Option<Node<'a>> {
        n.child_by_field_name("name").filter(|x| !self.text(*x).starts_with('$'))
    }

    fn one_line(&self, n: Node) -> String {
        self.text(n).split_whitespace().collect::<Vec<_>>().join(" ")
    }

    fn at(&self, p: tree_sitter::Point) -> (usize, usize) {
        (p.row + self.row0 + 1, if p.row == 0 { p.column + self.col0 } else { p.column })
    }

    /// Starts on the line of `name`, ends where `end` does.
    fn loc(&self, name: Node, end: Node) -> SourceLocation {
        let (sr, sc) = self.at(name.start_position());
        let (er, ec) = self.at(end.end_position());
        SourceLocation::new(self.path, sr, sc, er, ec)
    }

    fn vis(&self, n: Node) -> Visibility {
        let mut c = n.walk();
        let v = n.children(&mut c).find(|k| k.kind() == "visibility_modifier");
        match v {
            Some(v) => Visibility::from_tree_sitter(Some(&self.one_line(v))),
            None => Visibility::Private,
        }
    }

    fn has_child(&self, n: Node, kind: &str) -> bool {
        let mut c = n.walk();
        let found = n.children(&mut c).any(|k| k.kind() == kind);
        found
    }

    // ---- doc comments and attributes ------------------------------------------

    /// The doc comment and attributes written right before an item: the
    /// siblings before it that are attributes, comments or both, nearest last.
    fn preamble(&self, n: Node) -> (Option<String>, Vec<String>) {
        let mut docs: Vec<String> = Vec::new();
        let mut attrs: Vec<String> = Vec::new();
        let mut prev = n.prev_sibling();
        while let Some(p) = prev {
            match p.kind() {
                "attribute_item" => attrs.push(self.one_line(p)),
                // a visibility the grammar refuses (`pub(super) impl`, which an extension macro allows)
                "ERROR" if p.named_child_count() == 1 && p.named_child(0).is_some_and(|v| v.kind() == "visibility_modifier") => {}
                "line_comment" | "block_comment" => {
                    if let Some(d) = self.doc_of(p) {
                        docs.push(d);
                    } else if self.is_inner_doc(p) {
                        // `//!` belongs to the enclosing item, not to this one
                        break;
                    }
                }
                _ => break,
            }
            prev = p.prev_sibling();
        }
        docs.reverse();
        attrs.reverse();
        (if docs.is_empty() { None } else { Some(docs.join("\n")) }, attrs)
    }

    fn is_inner_doc(&self, comment: Node) -> bool {
        let mut c = comment.walk();
        let inner = comment.children(&mut c).any(|k| k.kind() == "inner_doc_comment_marker");
        inner
    }

    /// The text of an outer doc comment (`///`, `/** */`), or none.
    fn doc_of(&self, comment: Node) -> Option<String> {
        self.doc_text(comment, "outer_doc_comment_marker")
    }

    /// The inner docs (`//!`, `/*! */`) that open a file or a `mod` body,
    /// before its first item (only comments and inner attributes come
    /// before them), joined as outer docs are, with where they stand.
    fn inner_docs(&self, list: Node<'a>) -> Option<(String, SourceLocation)> {
        let mut docs: Vec<String> = Vec::new();
        let mut span: Option<(Node<'a>, Node<'a>)> = None;
        let mut c = list.walk();
        let kids: Vec<Node<'a>> = list.named_children(&mut c).collect();
        for k in kids {
            match k.kind() {
                "line_comment" | "block_comment" => {
                    if let Some(d) = self.doc_text(k, "inner_doc_comment_marker") {
                        docs.push(d);
                        span = Some((span.map_or(k, |(first, _)| first), k));
                    }
                }
                "inner_attribute_item" | "shebang" => {}
                _ => break,
            }
        }
        let (first, last) = span?;
        Some((docs.join("\n"), self.loc(first, last)))
    }

    /// The text of a doc comment whose marker is `marker`, without its
    /// markers, or none.
    fn doc_text(&self, comment: Node, marker: &str) -> Option<String> {
        let mut c = comment.walk();
        let kids: Vec<Node> = comment.children(&mut c).collect();
        if !kids.iter().any(|k| k.kind() == marker) {
            return None;
        }
        let body = kids.iter().find(|k| k.kind() == "doc_comment").map(|k| self.text(*k)).unwrap_or("");
        if comment.kind() == "line_comment" {
            return Some(body.trim().to_string());
        }
        // `/** … */`: drop the leading `*` of each line
        let lines: Vec<&str> = body.lines().map(|l| l.trim().trim_start_matches('*').trim()).collect();
        Some(lines.join("\n").trim().to_string())
    }

    // ---- the walk ------------------------------------------------------------

    fn walk(&mut self, n: Node<'a>) {
        let mut c = n.walk();
        let kids: Vec<Node<'a>> = n.named_children(&mut c).collect();
        for child in kids {
            self.item(child);
        }
    }

    fn item(&mut self, n: Node<'a>) {
        match n.kind() {
            "function_item" | "function_signature_item" => {
                self.function(n, None);
                if let Some(body) = n.child_by_field_name("body") {
                    self.walk(body);
                }
            }
            "struct_item" | "union_item" => self.struct_item(n),
            "enum_item" => self.enum_item(n),
            "trait_item" => {
                self.trait_item(n);
                // Its methods are the trait's (trait_item); what their bodies
                // define, and the rest of the body, is the file's.
                if let Some(body) = n.child_by_field_name("body") {
                    let mut c = body.walk();
                    let kids: Vec<Node<'a>> = body.named_children(&mut c).collect();
                    for k in kids {
                        match k.kind() {
                            "function_item" | "function_signature_item" => {
                                if let Some(b) = k.child_by_field_name("body") {
                                    self.walk(b);
                                }
                            }
                            _ => self.item(k),
                        }
                    }
                }
            }
            "impl_item" => {
                self.impl_item(n);
                if let Some(body) = n.child_by_field_name("body") {
                    self.walk(body);
                }
            }
            "use_declaration" => self.use_item(n),
            "mod_item" => {
                self.mod_item(n);
                if let Some(body) = n.child_by_field_name("body") {
                    self.walk(body);
                }
            }
            "const_item" => self.const_item(n),
            "static_item" => self.static_item(n),
            "type_item" => {
                // an associated type of an impl is no entity of its own
                if !n.parent().and_then(|p| p.parent()).is_some_and(|g| g.kind() == "impl_item") {
                    self.type_item(n);
                }
            }
            "macro_definition" => self.macro_definition(n),
            "macro_invocation" => self.macro_items(n),
            "foreign_mod_item" => {
                let abi = self.abi_of(n);
                if let Some(body) = n.child_by_field_name("body") {
                    let mut c = body.walk();
                    let kids: Vec<Node<'a>> = body.named_children(&mut c).collect();
                    for k in kids {
                        match k.kind() {
                            "function_signature_item" | "function_item" => self.function(k, Some(abi.clone())),
                            _ => self.item(k),
                        }
                    }
                }
            }
            // a closure, a block, a match arm: items may stand inside
            "line_comment" | "block_comment" | "string_literal" | "raw_string_literal" | "token_tree" | "attribute_item" => {}
            _ => self.walk(n),
        }
    }

    /// `extern "C" { … }`: the ABI, `C` when the block names none.
    fn abi_of(&self, n: Node) -> String {
        let mut c = n.walk();
        let m = n.children(&mut c).find(|k| k.kind() == "extern_modifier");
        match m {
            Some(m) => self.abi_in(m),
            None => "C".to_string(),
        }
    }

    fn abi_in(&self, extern_modifier: Node) -> String {
        let mut c = extern_modifier.walk();
        let s = extern_modifier.children(&mut c).find(|k| k.kind() == "string_literal");
        match s {
            Some(s) => {
                let mut k = s.walk();
                let content = s.named_children(&mut k).find(|x| x.kind() == "string_content");
                content.map(|x| self.text(x).to_string()).unwrap_or_else(|| "C".to_string())
            }
            None => "C".to_string(),
        }
    }

    // ---- items ---------------------------------------------------------------

    fn generics(&self, n: Node) -> Vec<GenericParam> {
        let Some(list) = n.child_by_field_name("type_parameters") else { return Vec::new() };
        let mut out = Vec::new();
        let mut c = list.walk();
        for p in list.named_children(&mut c) {
            let bounds_of = |p: Node| -> Vec<String> {
                match p.child_by_field_name("bounds") {
                    Some(b) => {
                        let mut k = b.walk();
                        let v: Vec<String> = b.named_children(&mut k).map(|x| self.one_line(x)).collect();
                        v
                    }
                    None => Vec::new(),
                }
            };
            match p.kind() {
                "lifetime_parameter" => out.push(GenericParam {
                    name: p.child_by_field_name("name").map(|x| self.one_line(x)).unwrap_or_default(),
                    kind: GenericKind::Lifetime,
                    bounds: Vec::new(),
                    default: None,
                }),
                "type_parameter" | "optional_type_parameter" => out.push(GenericParam {
                    name: p.child_by_field_name("name").map(|x| self.one_line(x)).unwrap_or_default(),
                    kind: GenericKind::Type,
                    bounds: bounds_of(p),
                    default: p.child_by_field_name("default_type").map(|x| self.one_line(x)),
                }),
                "const_parameter" => out.push(GenericParam {
                    name: p.child_by_field_name("name").map(|x| self.one_line(x)).unwrap_or_default(),
                    kind: GenericKind::Const,
                    bounds: Vec::new(),
                    default: p.child_by_field_name("value").map(|x| self.one_line(x)),
                }),
                _ => {}
            }
        }
        out
    }

    fn parameters(&self, f: Node) -> Vec<ParameterNode> {
        let Some(list) = f.child_by_field_name("parameters") else { return Vec::new() };
        let mut out = Vec::new();
        let mut c = list.walk();
        for p in list.named_children(&mut c) {
            match p.kind() {
                "self_parameter" => out.push(ParameterNode {
                    name: "self".to_string(),
                    type_annotation: None,
                    is_self: true,
                    is_mutable: self.has_child(p, "mutable_specifier"),
                    is_reference: self.has_child(p, "&"),
                }),
                "parameter" => out.push(ParameterNode {
                    name: p.child_by_field_name("pattern").map(|x| self.one_line(x)).unwrap_or_default(),
                    type_annotation: p.child_by_field_name("type").map(|x| self.one_line(x)),
                    is_self: false,
                    is_mutable: self.has_child(p, "mutable_specifier"),
                    is_reference: false,
                }),
                "variadic_parameter" => out.push(ParameterNode {
                    name: "...".to_string(),
                    type_annotation: None,
                    is_self: false,
                    is_mutable: false,
                    is_reference: false,
                }),
                _ => {}
            }
        }
        out
    }

    fn function(&mut self, n: Node<'a>, foreign_abi: Option<String>) {
        if let Some(node) = self.function_node(n, foreign_abi) {
            self.out.push(AstNode::Function(node));
        }
    }

    fn function_node(&self, n: Node<'a>, foreign_abi: Option<String>) -> Option<FunctionNode> {
        let name = self.name_of(n)?;
        let (doc, attrs) = self.preamble(n);
        let (mut is_async, mut is_const, mut is_unsafe, mut is_extern, mut abi) = (false, false, false, foreign_abi.is_some(), foreign_abi);
        let mut c = n.walk();
        for m in n.children(&mut c).filter(|k| k.kind() == "function_modifiers") {
            let mut k = m.walk();
            for x in m.children(&mut k) {
                match x.kind() {
                    "async" => is_async = true,
                    "const" => is_const = true,
                    "unsafe" => is_unsafe = true,
                    "extern_modifier" => {
                        is_extern = true;
                        abi = Some(self.abi_in(x));
                    }
                    _ => {}
                }
            }
        }
        let node = FunctionNode {
            name: self.text(name).to_string(),
            visibility: self.vis(n),
            generics: self.generics(n),
            parameters: self.parameters(n),
            return_type: n.child_by_field_name("return_type").map(|r| self.one_line(r)),
            is_async,
            is_const,
            is_unsafe,
            is_extern,
            abi,
            body_calls: Vec::new(),
            doc_comment: doc,
            attributes: attrs,
            location: Some(self.loc(name, n)),
        };
        Some(node)
    }

    fn fields(&self, body: Node) -> Vec<FieldNode> {
        let mut out = Vec::new();
        let mut c = body.walk();
        match body.kind() {
            "field_declaration_list" => {
                for f in body.named_children(&mut c).filter(|k| k.kind() == "field_declaration") {
                    let (doc, attrs) = self.preamble(f);
                    let name = f.child_by_field_name("name");
                    out.push(FieldNode {
                        name: name.map(|x| self.text(x).to_string()).unwrap_or_default(),
                        type_annotation: f.child_by_field_name("type").map(|x| self.one_line(x)),
                        visibility: self.vis(f),
                        is_embedded: false,
                        doc_comment: doc,
                        attributes: attrs,
                        location: Some(self.loc(name.unwrap_or(f), f)),
                        initializer: None,
                        is_optional: false,
                    });
                }
            }
            // a tuple: fields are named by their position
            "ordered_field_declaration_list" => {
                let mut vis = Visibility::Private;
                let mut attrs: Vec<String> = Vec::new();
                // the doc comments written since the field before, past plain comments
                let mut docs: Vec<String> = Vec::new();
                for k in body.named_children(&mut c) {
                    match k.kind() {
                        "visibility_modifier" => vis = Visibility::from_tree_sitter(Some(&self.one_line(k))),
                        "attribute_item" => attrs.push(self.one_line(k)),
                        "line_comment" | "block_comment" => docs.extend(self.doc_of(k)),
                        _ => {
                            out.push(FieldNode {
                                name: out.len().to_string(),
                                type_annotation: Some(self.one_line(k)),
                                visibility: std::mem::take(&mut vis),
                                is_embedded: false,
                                doc_comment: (!docs.is_empty()).then(|| docs.join("\n")),
                                attributes: std::mem::take(&mut attrs),
                                location: Some(self.loc(k, k)),
                                initializer: None,
                                is_optional: false,
                            });
                            docs.clear();
                        }
                    }
                }
            }
            _ => {}
        }
        out
    }

    fn struct_item(&mut self, n: Node<'a>) {
        let Some(name) = self.name_of(n) else { return };
        let (doc, attrs) = self.preamble(n);
        let body = n.child_by_field_name("body");
        let node = StructNode {
            name: self.text(name).to_string(),
            visibility: self.vis(n),
            generics: self.generics(n),
            fields: body.map(|b| self.fields(b)).unwrap_or_default(),
            is_tuple: body.is_some_and(|b| b.kind() == "ordered_field_declaration_list"),
            is_unit: body.is_none(),
            doc_comment: doc,
            attributes: attrs,
            location: Some(self.loc(name, n)),
        };
        self.out.push(AstNode::Struct(node));
    }

    fn enum_item(&mut self, n: Node<'a>) {
        let Some(name) = self.name_of(n) else { return };
        let (doc, attrs) = self.preamble(n);
        let mut variants = Vec::new();
        if let Some(body) = n.child_by_field_name("body") {
            let mut c = body.walk();
            for v in body.named_children(&mut c).filter(|k| k.kind() == "enum_variant") {
                let (vdoc, _) = self.preamble(v);
                variants.push(EnumVariant {
                    name: v.child_by_field_name("name").map(|x| self.text(x).to_string()).unwrap_or_default(),
                    fields: v.child_by_field_name("body").map(|b| self.fields(b)).unwrap_or_default(),
                    discriminant: v.child_by_field_name("value").map(|x| self.one_line(x)),
                    doc_comment: vdoc,
                    location: v.child_by_field_name("name").map(|x| self.loc(x, v)),
                });
            }
        }
        let node = EnumNode {
            name: self.text(name).to_string(),
            visibility: self.vis(n),
            generics: self.generics(n),
            variants,
            doc_comment: doc,
            attributes: attrs,
            location: Some(self.loc(name, n)),
        };
        self.out.push(AstNode::Enum(node));
    }

    fn trait_item(&mut self, n: Node<'a>) {
        let Some(name) = self.name_of(n) else { return };
        let (doc, attrs) = self.preamble(n);
        let supertraits = match n.child_by_field_name("bounds") {
            Some(b) => {
                let mut c = b.walk();
                let v: Vec<String> = b.named_children(&mut c).map(|x| self.one_line(x)).collect();
                v
            }
            None => Vec::new(),
        };
        // Its methods and associated types are the trait's; its constants are
        // entities of the file's (flat, as before).
        let mut items = Vec::new();
        if let Some(body) = n.child_by_field_name("body") {
            let mut c = body.walk();
            let methods: Vec<Node<'a>> = body
                .named_children(&mut c)
                .filter(|k| matches!(k.kind(), "function_item" | "function_signature_item"))
                .collect();
            for m in methods {
                if let Some(f) = self.function_node(m, None) {
                    items.push(TraitItem::Method(f));
                }
            }
            let mut c = body.walk();
            for t in body.named_children(&mut c).filter(|k| k.kind() == "associated_type") {
                items.push(TraitItem::Type(AssociatedType {
                    name: t.child_by_field_name("name").map(|x| self.text(x).to_string()).unwrap_or_default(),
                    bounds: match t.child_by_field_name("bounds") {
                        Some(b) => {
                            let mut k = b.walk();
                            let v: Vec<String> = b.named_children(&mut k).map(|x| self.one_line(x)).collect();
                            v
                        }
                        None => Vec::new(),
                    },
                    default: t.child_by_field_name("default_type").map(|x| self.one_line(x)),
                    doc_comment: self.preamble(t).0,
                    location: t.child_by_field_name("name").map(|x| self.loc(x, t)),
                }));
            }
        }
        let node = TraitNode {
            declared_type: None,
            name: self.text(name).to_string(),
            visibility: self.vis(n),
            generics: self.generics(n),
            supertraits,
            items,
            is_unsafe: self.has_child(n, "unsafe"),
            is_auto: false,
            doc_comment: doc,
            attributes: attrs,
            location: Some(self.loc(name, n)),
        };
        self.out.push(AstNode::Trait(node));
    }

    /// A type's name as the graph spells it: the text before its generic arguments.
    fn type_base(&self, t: Node) -> String {
        self.one_line(t).split('<').next().unwrap_or("").trim().to_string()
    }

    fn impl_item(&mut self, n: Node<'a>) {
        let mut items = Vec::new();
        if let Some(body) = n.child_by_field_name("body") {
            let mut c = body.walk();
            for t in body.named_children(&mut c).filter(|k| k.kind() == "type_item") {
                items.push(ImplItem::Type(AssociatedType {
                    name: t.child_by_field_name("name").map(|x| self.text(x).to_string()).unwrap_or_default(),
                    bounds: Vec::new(),
                    default: t.child_by_field_name("type").map(|x| self.one_line(x)),
                    doc_comment: self.preamble(t).0,
                    location: t.child_by_field_name("name").map(|x| self.loc(x, t)),
                }));
            }
        }
        let node = ImplNode {
            self_type: n.child_by_field_name("type").map(|t| self.type_base(t)),
            trait_name: n.child_by_field_name("trait").map(|t| self.type_base(t)),
            generics: self.generics(n),
            items,
            is_unsafe: self.has_child(n, "unsafe"),
            is_negative: self.has_child(n, "!"),
            doc_comment: self.preamble(n).0,
            location: Some(self.loc(n, n)),
        };
        self.out.push(AstNode::Impl(node));
    }

    fn use_item(&mut self, n: Node<'a>) {
        let Some(arg) = n.child_by_field_name("argument") else { return };
        let (target, alias) = match arg.kind() {
            "use_as_clause" => (
                arg.child_by_field_name("path").map(|p| self.one_line(p)).unwrap_or_default(),
                arg.child_by_field_name("alias").map(|a| self.one_line(a)),
            ),
            _ => (self.one_line(arg), None),
        };
        // `a::{\n    b,\n    c,\n}` reads as `a::{b, c}`
        let path = target.replace("{ ", "{").replace(" }", "}").replace(",}", "}");
        // the item a plain `use a::b::C [as D]` names: `C`
        let imported_name = (!path.contains('{') && !path.ends_with('*')).then(|| path.rsplit("::").next().unwrap_or(&path).to_string());
        let node = UseNode {
            is_glob: path.ends_with("::*") || path == "*",
            path,
            alias,
            visibility: self.vis(n),
            location: Some(self.loc(n, n)), imported_name, key: None, doc_comment: self.preamble(n).0 };
        self.out.push(AstNode::Use(node));
    }

    fn mod_item(&mut self, n: Node<'a>) {
        let Some(name) = self.name_of(n) else { return };
        // Its outer doc, then the inner doc that opens its body.
        let (outer, _) = self.preamble(n);
        let inner = n.child_by_field_name("body").and_then(|b| self.inner_docs(b)).map(|(text, _)| text);
        let doc = match (outer, inner) {
            (Some(outer), Some(inner)) => Some(format!("{outer}\n{inner}")),
            (outer, inner) => outer.or(inner),
        };
        let node = ModuleNode {
            name: self.text(name).to_string(),
            visibility: self.vis(n),
            is_inline: n.child_by_field_name("body").is_some(),
            items: Vec::new(),
            doc_comment: doc,
            location: Some(self.loc(name, n)),
            is_generated: false,
        };
        self.out.push(AstNode::Module(node));
    }

    fn const_item(&mut self, n: Node<'a>) {
        let Some(name) = self.name_of(n) else { return };
        let (doc, _) = self.preamble(n);
        let node = ConstNode {
            name: self.text(name).to_string(),
            visibility: self.vis(n),
            type_annotation: n.child_by_field_name("type").map(|t| self.one_line(t)),
            value: n.child_by_field_name("value").map(|v| self.text(v).to_string()),
            is_variable: false,
            doc_comment: doc,
            location: Some(self.loc(name, n)),
        };
        self.out.push(AstNode::Const(node));
    }

    fn static_item(&mut self, n: Node<'a>) {
        let Some(name) = self.name_of(n) else { return };
        let (doc, _) = self.preamble(n);
        let node = StaticNode {
            name: self.text(name).to_string(),
            visibility: self.vis(n),
            type_annotation: n.child_by_field_name("type").map(|t| self.one_line(t)),
            is_mutable: self.has_child(n, "mutable_specifier"),
            doc_comment: doc,
            location: Some(self.loc(name, n)),
        };
        self.out.push(AstNode::Static(node));
    }

    fn type_item(&mut self, n: Node<'a>) {
        let Some(name) = self.name_of(n) else { return };
        let (doc, _) = self.preamble(n);
        let node = TypeAliasNode {
            name: self.text(name).to_string(),
            visibility: self.vis(n),
            generics: self.generics(n),
            aliased_type: n.child_by_field_name("type").map(|t| self.one_line(t)).unwrap_or_default(),
            doc_comment: doc,
            location: Some(self.loc(name, n)), fields: vec![] };
        self.out.push(AstNode::TypeAlias(node));
    }

    fn macro_definition(&mut self, n: Node<'a>) {
        let Some(name) = self.name_of(n) else { return };
        let (doc, _) = self.preamble(n);
        let node = MacroNode {
            name: self.text(name).to_string(),
            is_declarative: true,
            is_proc_macro: false,
            doc_comment: doc,
            location: Some(self.loc(name, n)),
        };
        self.out.push(AstNode::Macro(node));
        // What the template declares, where it does not name it by a fragment.
        let mut c = n.walk();
        let rules: Vec<Node<'a>> = n.named_children(&mut c).filter(|k| k.kind() == "macro_rule").collect();
        for rule in rules {
            if let Some(body) = rule.child_by_field_name("right") {
                self.read_group(body);
            }
        }
    }

    /// The tokens of a macro call, read as code. A macro invoked where an item
    /// stands (`cfg_rt! { pub fn spawn() {} }`) expands to items; one given a
    /// closure (`rgtest!(name, |dir| { const X: u8 = 1; })`) holds code in its
    /// braces. When the tokens read as code, what they declare is the file's;
    /// when they do not, each delimited group inside is tried the same way.
    fn macro_items(&mut self, n: Node<'a>) {
        let mut c = n.walk();
        let tokens = n.children(&mut c).find(|k| k.kind() == "token_tree");
        if let Some(tokens) = tokens {
            self.read_group(tokens);
        }
    }

    fn read_group(&mut self, group: Node<'a>) {
        let Some(inner) = delimited_inner(self.text(group)) else { return };
        let (row, col) = {
            let p = group.start_position();
            (p.row + self.row0, if p.row == 0 { p.column + self.col0 } else { p.column })
        };
        if let Some((tree, text)) = parse_code(inner) {
            let mut sub = RsFile { src: text.as_bytes(), path: self.path, out: std::mem::take(&mut self.out), row0: row, col0: col + 1 };
            sub.walk(tree.root_node());
            self.out = sub.out;
            return;
        }
        let mut c = group.walk();
        let groups: Vec<Node<'a>> = group.named_children(&mut c).filter(|k| k.kind() == "token_tree").collect();
        for g in groups {
            self.read_group(g);
        }
    }
}

/// `source` read as code that has no syntax error, with the text it was read
/// from. Two things a macro writes are not in the grammar and are blanked
/// (every position kept): the empty generic list of `impl<> T {}`, and the
/// fragments of a `macro_rules!` template (`$name`, `$($t)*`).
pub fn parse_code(source: &str) -> Option<(tree_sitter::Tree, String)> {
    let tree = parse_tree(source)?;
    if !tree.root_node().has_error() {
        return Some((tree, source.to_string()));
    }
    let mut blanked = source.to_string();
    if blanked.contains("<>") {
        blanked = blanked.replace("<>", "  ");
    }
    if blanked.contains('$') {
        blanked = blank_fragments(&blanked);
    }
    if blanked == source {
        return None;
    }
    let tree = parse_tree(&blanked)?;
    (!tree.root_node().has_error()).then_some((tree, blanked))
}

/// `source` with every `$name`, `$crate` and `$( … ) sep rep` replaced by spaces
/// (newlines stay, so no position moves).
fn blank_fragments(source: &str) -> String {
    let b = source.as_bytes();
    let mut out: Vec<u8> = b.to_vec();
    let blank = |out: &mut Vec<u8>, from: usize, to: usize| {
        for byte in out.iter_mut().take(to).skip(from) {
            if *byte != b'\n' {
                *byte = b' ';
            }
        }
    };
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'$' {
            i += 1;
            continue;
        }
        match b.get(i + 1) {
            Some(b'(') => {
                // the matching `)`, then an optional separator and `*`, `+` or `?`
                let mut depth = 0;
                let mut j = i + 1;
                while j < b.len() {
                    match b[j] {
                        b'(' => depth += 1,
                        b')' => {
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                        _ => {}
                    }
                    j += 1;
                }
                // an optional separator of up to two punctuation marks (`,` `;` `::`),
                // then the repetition mark
                let mut end = (j + 1).min(b.len());
                let after = (0..=2).find(|k| {
                    let (sep, mark) = (&b[end.min(b.len())..(end + k).min(b.len())], b.get(end + k));
                    mark.is_some_and(|m| matches!(m, b'*' | b'+' | b'?'))
                        && sep.iter().all(|c| c.is_ascii_punctuation() && !matches!(c, b'*' | b'+' | b'?' | b'(' | b')' | b'[' | b']' | b'{' | b'}'))
                });
                if let Some(k) = after {
                    end += k + 1;
                }
                blank(&mut out, i, end);
                i = end;
            }
            Some(c) if c.is_ascii_alphabetic() || *c == b'_' => {
                let mut j = i + 1;
                while j < b.len() && (b[j].is_ascii_alphanumeric() || b[j] == b'_') {
                    j += 1;
                }
                blank(&mut out, i, j);
                i = j;
            }
            _ => i += 1,
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| source.to_string())
}

/// The text between a token tree's delimiters, when it has both (a broken file
/// may leave one open).
fn delimited_inner(whole: &str) -> Option<&str> {
    let close = match whole.as_bytes().first()? {
        b'(' => b')',
        b'[' => b']',
        b'{' => b'}',
        _ => return None,
    };
    (whole.len() >= 2 && whole.as_bytes()[whole.len() - 1] == close).then(|| &whole[1..whole.len() - 1])
}

/// What stands around code a macro holds, outermost first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChainSeg {
    Mod(String),
    /// An impl block, by its start byte in the file.
    Impl(usize),
    Trait(String),
    Fn(String),
}

/// Code a macro holds that reads as code: the same the parser declares items from.
#[derive(Debug, Clone)]
pub struct MacroSnippet {
    /// The code (template fragments blanked, positions kept).
    pub text: String,
    /// Where `text` starts in the file: byte, 0-based row, column.
    pub byte0: usize,
    pub row0: usize,
    #[allow(dead_code)]
    pub col0: usize,
    pub chain: Vec<ChainSeg>,
}

/// Every piece of code a macro of `source` holds, nested ones too, read by the
/// rules the parser reads them by (see [`RsFile::read_group`]).
pub fn macro_snippets(source: &str) -> Vec<MacroSnippet> {
    let mut out = Vec::new();
    if let Some(tree) = parse_tree(source) {
        snippets_in(tree.root_node(), source.as_bytes(), (0, 0, 0), &mut Vec::new(), &mut out);
    }
    out
}

fn snippets_in(n: Node, src: &[u8], base: (usize, usize, usize), chain: &mut Vec<ChainSeg>, out: &mut Vec<MacroSnippet>) {
    let text = |x: Node| x.utf8_text(src).unwrap_or("").to_string();
    let mut c = n.walk();
    let kids: Vec<Node> = n.named_children(&mut c).collect();
    for k in kids {
        match k.kind() {
            "line_comment" | "block_comment" | "string_literal" | "raw_string_literal" | "attribute_item" => {}
            "macro_invocation" => {
                let mut m = k.walk();
                let tokens = k.children(&mut m).find(|x| x.kind() == "token_tree");
                if let Some(t) = tokens {
                    group_snippets(t, src, base, chain, out);
                }
            }
            "macro_definition" => {
                let mut m = k.walk();
                let rules: Vec<Node> = k.named_children(&mut m).filter(|x| x.kind() == "macro_rule").collect();
                for r in rules {
                    if let Some(body) = r.child_by_field_name("right") {
                        group_snippets(body, src, base, chain, out);
                    }
                }
            }
            "token_tree" => {}
            kind => {
                let seg = match kind {
                    "mod_item" => k.child_by_field_name("name").map(|x| ChainSeg::Mod(text(x))),
                    "impl_item" => Some(ChainSeg::Impl(base.0 + k.start_byte())),
                    "trait_item" => k.child_by_field_name("name").map(|x| ChainSeg::Trait(text(x))),
                    "function_item" => k.child_by_field_name("name").map(|x| ChainSeg::Fn(text(x))),
                    _ => None,
                };
                let pushed = seg.is_some();
                chain.extend(seg);
                snippets_in(k, src, base, chain, out);
                if pushed {
                    chain.pop();
                }
            }
        }
    }
}

fn group_snippets(group: Node, src: &[u8], base: (usize, usize, usize), chain: &mut Vec<ChainSeg>, out: &mut Vec<MacroSnippet>) {
    let Some(inner) = delimited_inner(group.utf8_text(src).unwrap_or("")) else { return };
    let p = group.start_position();
    let byte0 = base.0 + group.start_byte() + 1;
    let row0 = p.row + base.1;
    let col0 = (if p.row == 0 { p.column + base.2 } else { p.column }) + 1;
    if let Some((tree, code)) = parse_code(inner) {
        let here = (byte0, row0, col0);
        snippets_in(tree.root_node(), code.as_bytes(), here, chain, out);
        out.push(MacroSnippet { text: code, byte0, row0, col0, chain: chain.clone() });
        return;
    }
    let mut c = group.walk();
    let groups: Vec<Node> = group.named_children(&mut c).filter(|k| k.kind() == "token_tree").collect();
    for g in groups {
        group_snippets(g, src, base, chain, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn parse(source: &str) -> Vec<AstNode> {
        RustParser::new().unwrap().parse_file(Path::new("lib.rs"), source).unwrap()
    }

    fn doc_of(nodes: &[AstNode], name: &str) -> Option<String> {
        nodes
            .iter()
            .find_map(|n| match n {
                AstNode::Module(m) if m.name == name => Some(m.doc_comment.clone()),
                AstNode::Function(f) if f.name == name => Some(f.doc_comment.clone()),
                AstNode::Struct(s) if s.name == name => Some(s.doc_comment.clone()),
                _ => None,
            })
            .flatten()
    }

    fn file_doc(nodes: &[AstNode]) -> Option<String> {
        nodes.iter().find_map(|n| if let AstNode::FileDoc(d) = n { Some(d.text.clone()) } else { None })
    }

    #[test]
    fn inner_docs_document_the_file_and_the_module() {
        let n = parse("//! The crate.\n//! More.\nmod m {\n    //! Inside m.\n}\n/// Outer.\nmod k {\n    //! Inner.\n}\n");
        assert_eq!(file_doc(&n).as_deref(), Some("The crate.\nMore."));
        assert_eq!(doc_of(&n, "m").as_deref(), Some("Inside m."));
        assert_eq!(doc_of(&n, "k").as_deref(), Some("Outer.\nInner."));
    }

    /// A block inner doc loses its markers as a block outer doc does, and an
    /// inner attribute or a plain comment before it does not hide it.
    #[test]
    fn a_block_inner_doc_documents_the_file() {
        let n = parse("#![allow(dead_code)]\n// plain\n/*!\n * The crate.\n * More.\n */\nfn f() {}\n");
        assert_eq!(file_doc(&n).as_deref(), Some("The crate.\nMore."));
    }

    /// Only `//!` and `/*! */` document the file: plain comments and outer
    /// docs do not.
    #[test]
    fn a_file_without_inner_docs_has_no_file_doc() {
        let n = parse("// plain\n/// Outer.\nfn f() {}\n");
        assert_eq!(file_doc(&n), None);
        assert_eq!(doc_of(&n, "f").as_deref(), Some("Outer."));
    }

    fn generic_names(source: &str) -> Vec<(String, Vec<String>)> {
        parse(source)
            .iter()
            .filter_map(|n| match n {
                AstNode::Function(f) => Some((f.name.clone(), f.generics.iter().map(|g| g.name.clone()).collect())),
                AstNode::Struct(s) => Some((s.name.clone(), s.generics.iter().map(|g| g.name.clone()).collect())),
                _ => None,
            })
            .collect()
    }

    /// pgRDF: a return type opening `<` on one line and closing on the next
    /// (`-> TableIterator<`), whose only `>` is the arrow's, used to panic.
    #[test]
    fn return_type_continuing_on_the_next_line_does_not_panic() {
        let found = generic_names("pub fn graph_inventory() -> TableIterator<\n    'static,\n    (name!(g, i64),),\n> {\n}\n");
        assert_eq!(found, vec![("graph_inventory".to_string(), vec![])]);
    }

    /// Generics are the item's own list right after its name, never the
    /// parameters of a type in its signature.
    #[test]
    fn generics_are_the_items_own_list_only() {
        let found = generic_names("fn pick<T: Clone, 'a>(x: &'a T) -> Vec<Option<U>> {}\nfn plain(x: Vec<u8>) -> HashMap<K, V> {}\nstruct Wrapper<T, F: Fn(u8) -> T> { f: F }\n");
        assert_eq!(found, vec![
            ("pick".to_string(), vec!["T".to_string(), "'a".to_string()]),
            ("plain".to_string(), vec![]),
            ("Wrapper".to_string(), vec!["T".to_string(), "F".to_string()]),
        ]);
    }

    #[test]
    fn parse_simple_struct() {
        let source = "\n/// A point in 2D space\n#[derive(Debug, Clone)]\npub struct Point {\n    pub x: f64,\n    pub y: f64,\n}\n";
        let nodes = parse(source);
        let Some(AstNode::Struct(s)) = nodes.iter().find(|n| matches!(n, AstNode::Struct(_))) else { panic!("no struct") };
        assert_eq!(s.name, "Point");
        assert!(matches!(s.visibility, Visibility::Public));
        assert_eq!(s.doc_comment.as_deref(), Some("A point in 2D space"));
        assert_eq!(s.attributes, vec!["#[derive(Debug, Clone)]"]);
        assert_eq!(s.fields.iter().map(|f| (f.name.as_str(), f.type_annotation.as_deref())).collect::<Vec<_>>(), vec![("x", Some("f64")), ("y", Some("f64"))]);
        let loc = s.location.as_ref().unwrap();
        assert_eq!((loc.start_line, loc.end_line), (4, Some(7)), "from the line of its name to its closing brace");
    }

    #[test]
    fn parse_function() {
        let nodes = parse("\npub async fn fetch_data(url: &str) -> Result<String, Error> {\n    // implementation\n}\n");
        let Some(AstNode::Function(f)) = nodes.iter().find(|n| matches!(n, AstNode::Function(_))) else { panic!("no fn") };
        assert_eq!(f.name, "fetch_data");
        assert!(f.is_async);
        assert!(matches!(f.visibility, Visibility::Public));
        assert_eq!(f.return_type.as_deref(), Some("Result<String, Error>"));
        assert_eq!(f.parameters.iter().map(|p| (p.name.as_str(), p.type_annotation.as_deref())).collect::<Vec<_>>(), vec![("url", Some("&str"))]);
        assert_eq!(f.location.as_ref().unwrap().end_line, Some(4));
    }

    #[test]
    fn parse_trait() {
        let nodes = parse("\npub trait Parser: Clone + Send {\n    fn parse(&self, input: &str) -> Result<AST, Error>;\n}\n");
        let Some(AstNode::Trait(t)) = nodes.iter().find(|n| matches!(n, AstNode::Trait(_))) else { panic!("no trait") };
        assert_eq!(t.name, "Parser");
        assert_eq!(t.supertraits, vec!["Clone", "Send"]);
        // the method is the trait's, as a Go interface's is, not the file's
        assert!(t.items.iter().any(|i| matches!(i, TraitItem::Method(f) if f.name == "parse")), "{:?}", t.items);
        assert!(!nodes.iter().any(|n| matches!(n, AstNode::Function(_))));
    }

    /// What a default method's body defines is the file's, as any function's is.
    #[test]
    fn a_default_methods_nested_items_stay_with_the_file() {
        let nodes = parse("trait T {\n    const N: u8;\n    fn d(&self) -> u8 {\n        fn inner() -> u8 { 1 }\n        inner()\n    }\n}\n");
        let Some(AstNode::Trait(t)) = nodes.iter().find(|n| matches!(n, AstNode::Trait(_))) else { panic!("no trait") };
        let methods: Vec<&str> = t.items.iter().filter_map(|i| if let TraitItem::Method(f) = i { Some(f.name.as_str()) } else { None }).collect();
        assert_eq!(methods, vec!["d"]);
        let d = t.items.iter().find_map(|i| if let TraitItem::Method(f) = i { Some(f) } else { None }).unwrap();
        assert!(d.location.as_ref().unwrap().end_line.is_some(), "a method holds what its body defines");
        assert!(nodes.iter().any(|n| matches!(n, AstNode::Function(f) if f.name == "inner")));
        assert!(nodes.iter().any(|n| matches!(n, AstNode::Const(c) if c.name == "N")));
    }

    #[test]
    fn parse_impl() {
        let nodes = parse("\nimpl Parser for JsonParser {\n    fn parse(&self, input: &str) -> Result<AST, Error> {\n        todo!()\n    }\n}\n");
        let Some(AstNode::Impl(i)) = nodes.iter().find(|n| matches!(n, AstNode::Impl(_))) else { panic!("no impl") };
        assert_eq!(i.trait_name, Some("Parser".to_string()));
        assert_eq!(i.self_type, Some("JsonParser".to_string()));
        let Some(AstNode::Function(m)) = nodes.iter().find(|n| matches!(n, AstNode::Function(_))) else { panic!("no method") };
        assert_eq!(m.parameters[0].name, "self");
        assert!(m.parameters[0].is_self && m.parameters[0].is_reference);
    }

    #[test]
    fn an_impl_with_generics_is_named_for_its_trait_and_type() {
        let nodes = parse("impl<T: Clone> Foo<T> { }\nimpl<T> Tr<T> for Foo<T> { }\nimpl fmt::Display for &'a Bar<'a> { }\nunsafe impl Send for Raw {}\nimpl !Sync for Raw {}\n");
        let impls: Vec<(Option<&str>, Option<&str>, bool, bool)> = nodes
            .iter()
            .filter_map(|n| match n {
                AstNode::Impl(i) => Some((i.trait_name.as_deref(), i.self_type.as_deref(), i.is_unsafe, i.is_negative)),
                _ => None,
            })
            .collect();
        assert_eq!(
            impls,
            vec![
                (None, Some("Foo"), false, false),
                (Some("Tr"), Some("Foo"), false, false),
                (Some("fmt::Display"), Some("&'a Bar"), false, false),
                (Some("Send"), Some("Raw"), true, false),
                (Some("Sync"), Some("Raw"), false, true),
            ]
        );
    }

    #[test]
    fn fields_variants_and_tuple_members_are_declared() {
        let nodes = parse("/// docs\nenum E { A, /// bee\n B(i32, String), C { x: i32 }, D = 4 }\nstruct Tup(pub i32, String);\nstruct Unit;\nstruct P<'a, T: Copy + Send = u8, const N: usize = 3> where T: Sized { pub(crate) y: &'a str }\n");
        let Some(AstNode::Enum(e)) = nodes.iter().find(|n| matches!(n, AstNode::Enum(_))) else { panic!() };
        assert_eq!(e.variants.iter().map(|v| v.name.as_str()).collect::<Vec<_>>(), vec!["A", "B", "C", "D"]);
        assert_eq!(e.variants[1].fields.iter().map(|f| f.type_annotation.as_deref().unwrap()).collect::<Vec<_>>(), vec!["i32", "String"]);
        assert_eq!(e.variants[1].doc_comment.as_deref(), Some("bee"));
        assert_eq!(e.variants[2].fields[0].name, "x");
        assert_eq!(e.variants[3].discriminant.as_deref(), Some("4"));
        let structs: Vec<&StructNode> = nodes.iter().filter_map(|n| if let AstNode::Struct(s) = n { Some(s) } else { None }).collect();
        assert_eq!((structs[0].is_tuple, structs[0].fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>()), (true, vec!["0", "1"]));
        assert_eq!(structs[0].fields[0].visibility, Visibility::Public);
        assert!(structs[1].is_unit);
        let g: Vec<(&str, bool, Vec<&str>, Option<&str>)> =
            structs[2].generics.iter().map(|g| (g.name.as_str(), matches!(g.kind, GenericKind::Type), g.bounds.iter().map(String::as_str).collect(), g.default.as_deref())).collect();
        assert_eq!(g, vec![("'a", false, vec![], None), ("T", true, vec!["Copy", "Send"], Some("u8")), ("N", false, vec![], Some("3"))]);
        assert_eq!(structs[2].fields[0].visibility, Visibility::Crate);
    }

    #[test]
    fn statics_aliases_macros_modules_and_modifiers() {
        let nodes = parse("static mut COUNTER: u32 = 0;\ntype Alias<T> = Vec<T>;\nconst _: () = ();\nmod m;\npub mod inline { pub fn f() {} }\nmacro_rules! mm { ($x:expr) => { fn gen() {} }; }\npub const fn cf() -> u8 { 1 }\npub unsafe extern \"C\" fn ext(a: i32) {}\nextern \"C\" { fn puts(s: *const u8) -> i32; static ERRNO: i32; }\n");
        let kinds: Vec<(&'static str, String)> = nodes.iter().map(|n| (n.kind(), n.name().to_string())).collect();
        assert_eq!(
            kinds,
            vec![
                ("static", "COUNTER".into()), ("type_alias", "Alias".into()), ("const", "_".into()), ("module", "m".into()), ("module", "inline".into()),
                ("function", "f".into()), ("macro", "mm".into()), ("function", "gen".into()), ("function", "cf".into()), ("function", "ext".into()),
                ("function", "puts".into()), ("static", "ERRNO".into()),
            ],
            "what a macro_rules template declares (`gen`) is declared"
        );
        let get = |name: &str| nodes.iter().find_map(|n| if let AstNode::Function(f) = n { (f.name == name).then(|| f.clone()) } else { None }).unwrap();
        assert!(get("cf").is_const && !get("cf").is_unsafe);
        let ext = get("ext");
        assert!((ext.is_unsafe, ext.is_extern, ext.abi.as_deref()) == (true, true, Some("C")));
        let puts = get("puts");
        assert!(puts.is_extern && puts.abi.as_deref() == Some("C"));
        let Some(AstNode::Static(s)) = nodes.iter().find(|n| matches!(n, AstNode::Static(_))) else { panic!() };
        assert!(s.is_mutable);
        let Some(AstNode::Module(m)) = nodes.iter().find(|n| matches!(n, AstNode::Module(_))) else { panic!() };
        assert!(!m.is_inline);
    }

    #[test]
    fn a_use_is_one_statement_however_many_lines_it_spans() {
        let nodes = parse("use std::{\n    fmt::{self, Display as D},\n    io,\n};\nuse crate::a::*;\npub(crate) use foo as bar;\nuse std::io::Write as _;\n");
        let uses: Vec<(&str, Option<&str>, bool)> = nodes
            .iter()
            .filter_map(|n| if let AstNode::Use(u) = n { Some((u.path.as_str(), u.alias.as_deref(), u.is_glob)) } else { None })
            .collect();
        assert_eq!(uses, vec![("std::{fmt::{self, Display as D}, io}", None, false), ("crate::a::*", None, true), ("foo", Some("bar"), false), ("std::io::Write", Some("_"), false)]);
        let Some(AstNode::Use(u)) = nodes.iter().find(|n| matches!(n, AstNode::Use(u) if u.alias.as_deref() == Some("bar"))) else { panic!() };
        assert_eq!(u.visibility, Visibility::Crate);
    }

    #[test]
    fn items_nested_in_functions_and_in_item_macros_are_declared() {
        let src = "fn outer() {\n    fn inner() {}\n    use std::io;\n    let f = |x| x;\n}\ncfg_net! {\n    pub fn spawn() {}\n    pub struct S;\n    cfg_rt! { pub fn deep() {} }\n}\nlazy_static! { static ref X: u8 = 1; }\nprintln!(\"fn not_a_fn() {}\");\n";
        let nodes = parse(src);
        let at: Vec<(String, usize)> = nodes.iter().map(|n| (n.name().to_string(), n.location().unwrap().start_line)).collect();
        assert_eq!(
            at,
            vec![("outer".into(), 1), ("inner".into(), 2), ("std::io".into(), 3), ("spawn".into(), 7), ("S".into(), 8), ("deep".into(), 9), ("X".into(), 11)],
            "lazy_static's `static ref` is a static; the string of `println!` is not read as items"
        );
    }

    #[test]
    fn an_item_macro_with_parentheses_and_a_semicolon_is_read_like_one_with_braces() {
        let nodes = parse("cfg_unix!(\n    impl Ready {\n        pub fn with_ready(&self) {}\n    }\n);\nimpl A {\n    cfg_x! { pub fn f() {} }\n}\nfn g() { println!(\"fn no() {}\"); }\n");
        let names: Vec<(String, usize)> = nodes.iter().map(|n| (n.name().to_string(), n.location().unwrap().start_line)).collect();
        assert_eq!(names, vec![("Ready".into(), 2), ("with_ready".into(), 3), ("A".into(), 6), ("f".into(), 7), ("g".into(), 9)]);
    }

    #[test]
    fn an_empty_generic_list_in_a_macro_body_does_not_hide_its_items() {
        let nodes = parse("generate! {\n    impl<> Waiter {\n        unsafe fn addr(self: NonNull<Self>) {}\n    }\n}\n");
        let at: Vec<(String, usize)> = nodes.iter().map(|n| (n.name().to_string(), n.location().unwrap().start_line)).collect();
        assert_eq!(at, vec![("Waiter".into(), 2), ("addr".into(), 3)]);
    }

    #[test]
    fn items_inside_the_closure_a_macro_call_is_given_are_declared() {
        let src = "rgtest!(first, |dir: Dir, mut cmd: TestCommand| {\n    const HAYSTACK: &str = \"x\";\n    fn helper() {}\n    dir.create(HAYSTACK);\n});\nfn real() {\n    assert_eq!(foo(), (1, 2));\n    let v = vec![(1, 2), (3, 4)];\n    tokio::select! { _ = a => { fn arm() {} } }\n}\n";
        let nodes = parse(src);
        let at: Vec<(String, usize)> = nodes.iter().map(|n| (n.name().to_string(), n.location().unwrap().start_line)).collect();
        assert_eq!(at, vec![("HAYSTACK".into(), 2), ("helper".into(), 3), ("real".into(), 6), ("arm".into(), 9)]);
    }

    #[test]
    fn what_a_macro_rules_template_declares_without_naming_it_by_a_fragment_is_declared() {
        let src = "macro_rules! rt_test {\n    ($($t:tt)*) => {\n        mod scheduler {\n            $($t)*\n\n            const NUM_WORKERS: usize = 1;\n\n            const _: fn() = || { let f = $($f $(::<$($g),*>)? )::+( $( x!($a) ),* ); };\n            fn rt() {}\n        }\n    };\n    ($name:ident) => {\n        fn $name() {}\n        fn fixed() {}\n    };\n}\n";
        let nodes = parse(src);
        let at: Vec<(String, usize)> = nodes.iter().map(|n| (n.name().to_string(), n.location().unwrap().start_line)).collect();
        assert_eq!(at, vec![("rt_test".into(), 1), ("scheduler".into(), 3), ("NUM_WORKERS".into(), 6), ("_".into(), 8), ("rt".into(), 9), ("fixed".into(), 14)], "`fn $name` names nothing");
    }

    #[test]
    fn docs_and_attributes_belong_to_the_item_they_precede() {
        let nodes = parse("//! the module\n\n/// one\n// plain\n/// two\n#[inline]\n#[must_use]\npub fn f() {}\n\nfn g() {}\n/** block doc */\nfn h() {}\n");
        let docs: Vec<(&str, Option<&str>, usize)> = nodes
            .iter()
            .filter_map(|n| if let AstNode::Function(f) = n { Some((f.name.as_str(), f.doc_comment.as_deref(), f.attributes.len())) } else { None })
            .collect();
        assert_eq!(docs, vec![("f", Some("one\ntwo"), 2), ("g", None, 0), ("h", Some("block doc"), 0)]);
    }

    #[test]
    fn a_file_with_a_syntax_error_still_gives_what_parses() {
        let nodes = parse("fn ok() {}\nfn broken( {\nstruct After;\n");
        assert!(nodes.iter().any(|n| n.name() == "ok"));
    }

    #[test]
    fn locations_use_the_file_path() {
        let nodes = RustParser::new().unwrap().parse_file(&PathBuf::from("a/b.rs"), "fn f() {}\n").unwrap();
        assert_eq!(nodes[0].location().unwrap().file, PathBuf::from("a/b.rs"));
    }

    #[test]
    fn the_snippets_a_scan_reads_are_where_the_parser_reads_its_items() {
        let src = "mod m {\n    impl Foo {\n        cfg_x! {\n            pub fn f(&self) {}\n        }\n    }\n}\nfn outer() {\n    rgtest!(name, |d| { fn h() {} });\n}\n";
        let snips = macro_snippets(src);
        let found: Vec<(usize, usize, Vec<ChainSeg>, String)> = snips.iter().map(|s| (s.row0, s.col0, s.chain.clone(), s.text.trim().to_string())).collect();
        let impl_byte = src.find("impl Foo").unwrap();
        assert_eq!(found[0].2, vec![ChainSeg::Mod("m".into()), ChainSeg::Impl(impl_byte)]);
        assert_eq!(found[0].3, "pub fn f(&self) {}");
        assert_eq!(&src[snips[0].byte0..snips[0].byte0 + snips[0].text.len()], snips[0].text, "the byte origin is the text's");
        assert_eq!(found[1].2, vec![ChainSeg::Fn("outer".into())]);
        // the parser declares the same items at the same lines
        let nodes = parse(src);
        let fns: Vec<(String, usize)> = nodes.iter().filter(|n| n.kind() == "function").map(|n| (n.name().to_string(), n.location().unwrap().start_line)).collect();
        assert_eq!(fns, vec![("f".into(), 4), ("outer".into(), 8), ("h".into(), 9)]);
    }

    #[test]
    fn a_macro_left_open_in_a_broken_file_does_not_stop_the_reading() {
        let nodes = parse("fn ok() {}\nfoo!( é\n");
        assert!(nodes.iter().any(|n| n.name() == "ok"));
        assert!(macro_snippets("bar!{ ü").is_empty());
    }

    #[test]
    fn a_struct_doc_reaches_the_struct() {
        let n = parse("/// A point.\npub struct P;\n");
        assert_eq!(doc_of(&n, "P").as_deref(), Some("A point."));
    }

    /// A visibility an extension macro allows on an impl (which the grammar
    /// reads as an error) does not part the impl from its doc.
    #[test]
    fn a_doc_reaches_an_impl_past_a_visibility_the_grammar_refuses() {
        let n = parse("/// The ext.\n#[easy_ext::ext(X)]\npub(super) impl<T: A + ?Sized> T {\n    fn f(&self) {}\n}\n");
        let doc = n.iter().find_map(|n| if let AstNode::Impl(i) = n { Some(i.doc_comment.clone()) } else { None });
        assert_eq!(doc, Some(Some("The ext.".to_string())));
    }

    /// Every item a doc comment can sit on keeps it: a use, a static, a tuple
    /// field (past its `pub` and a plain comment), an associated type in a
    /// trait and in an impl, and the impl itself.
    #[test]
    fn every_item_kind_takes_its_doc() {
        let n = parse(
            "/// The use.\nuse a::b;\n/// The static.\nstatic S: u8 = 1;\npub struct T(\n    /// Zero.\n    pub u8,\n    // plain\n    /// One.\n    u16,\n    u32,\n);\npub trait Tr {\n    /// Its type.\n    type A;\n    fn m(&self);\n}\n/// The impl.\nimpl Tr for T {\n    /// Its type here.\n    type A = u8;\n    fn m(&self) {}\n}\nfn f() {}\n",
        );
        let mut docs: Vec<(String, Option<String>)> = Vec::new();
        for node in &n {
            match node {
                AstNode::Use(u) => docs.push((u.path.clone(), u.doc_comment.clone())),
                AstNode::Static(s) => docs.push((s.name.clone(), s.doc_comment.clone())),
                AstNode::Struct(s) => docs.extend(s.fields.iter().map(|f| (format!("T.{}", f.name), f.doc_comment.clone()))),
                AstNode::Trait(t) => docs.extend(t.items.iter().filter_map(|i| match i {
                    TraitItem::Type(a) => Some((format!("Tr::{}", a.name), a.doc_comment.clone())),
                    _ => None,
                })),
                AstNode::Impl(i) => {
                    docs.push(("impl".into(), i.doc_comment.clone()));
                    // an impl's methods and consts are nodes of their own; its items are its types
                    docs.extend(i.items.iter().filter_map(|i| if let ImplItem::Type(a) = i { Some((format!("impl::{}", a.name), a.doc_comment.clone())) } else { None }));
                }
                _ => {}
            }
        }
        let doc = |s: &str| Some(s.to_string());
        assert_eq!(
            docs,
            vec![
                ("a::b".into(), doc("The use.")),
                ("S".into(), doc("The static.")),
                ("T.0".into(), doc("Zero.")),
                ("T.1".into(), doc("One.")),
                ("T.2".into(), None),
                ("Tr::A".into(), doc("Its type.")),
                ("impl".into(), doc("The impl.")),
                ("impl::A".into(), doc("Its type here.")),
            ]
        );
    }
}
