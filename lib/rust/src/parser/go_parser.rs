//! # Go Parser
//!
//! Tree-sitter parser for Go source files. Every declaration carries the real
//! span tree-sitter saw.
//!
//! How Go maps onto the shared AST (and so onto the graph):
//!
//! | Go                                   | AST                                              |
//! |--------------------------------------|--------------------------------------------------|
//! | `package p`                          | `Module` (one per file; the items stay top-level) |
//! | `import`                             | `Use` (`.` is a glob, `_` is the alias `_`)       |
//! | `func`                               | `Function`                                       |
//! | `func (r T) M()`                     | `Impl` for `T` (one per file and receiver type)   |
//! | `type T struct`                      | `Struct` (embedded fields marked)                |
//! | `type T interface`                   | `Trait` (embedded interfaces are supertraits)    |
//! | `type T U`, `type T = U`             | `TypeAlias`                                      |
//! | `const`, `var`                       | `Const` (`var` is a variable)                    |
//!
//! Exported means an upper-case first letter. Declarations nested in a body
//! are not declarations. A file with a syntax error still yields every
//! declaration tree-sitter recovered.

use super::ast_node::*;
use crate::pipeline::PipelineError;
use std::path::Path;
use tree_sitter::{Node, Parser};

/// Parser for Go source code
pub struct GoParser {
    _marker: (),
}

impl GoParser {
    pub fn new() -> Result<Self, PipelineError> {
        Ok(Self { _marker: () })
    }

    pub fn parse_file(&self, path: &Path, source: &str) -> Result<Vec<AstNode>, PipelineError> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_go::LANGUAGE.into())
            .map_err(|e| PipelineError::ParseError(format!("Go grammar: {e}")))?;
        let tree = parse_go_tree(&mut parser, source.as_bytes()).ok_or_else(|| {
            PipelineError::ParseError(format!("Go parse failed: {}", path.display()))
        })?;
        let mut file = GoFile {
            src: source.as_bytes(),
            path,
            out: Vec::new(),
            impls: Vec::new(),
        };
        let root = tree.root_node();
        let mut cursor = root.walk();
        for child in root.children(&mut cursor) {
            file.top_level(child);
        }
        Ok(file.finish())
    }
}

/// Parse Go source with `parser` (already set to the Go grammar).
///
/// Go 1.26 lets `new` take a value, which the grammar does not know: its error
/// recovery loses or cuts the function around such a call. When the first read
/// has errors, the same bytes are read with `new` renamed to a same-length
/// ordinary name, and that tree is kept when it has fewer errors. Offsets are
/// unchanged, so every text must be cut from `source`, never from the renamed
/// copy. The AST parser and the complexity scan both read Go through this.
pub fn parse_go_tree(parser: &mut Parser, source: &[u8]) -> Option<tree_sitter::Tree> {
    let mut tree = parser.parse(source, None)?;
    if tree.root_node().has_error() {
        if let Some(renamed) = rename_new_calls(source) {
            if let Some(retry) = parser.parse(&renamed, None) {
                if error_nodes(retry.root_node()) < error_nodes(tree.root_node()) {
                    tree = retry;
                }
            }
        }
    }
    Some(tree)
}

/// `src` with every `new(` call's name changed to `nez` (same length), or
/// `None` when it has none.
fn rename_new_calls(src: &[u8]) -> Option<Vec<u8>> {
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b >= 0x80;
    let mut out = src.to_vec();
    let mut changed = false;
    for i in 0..src.len().saturating_sub(2) {
        if &src[i..i + 3] != b"new"
            || (i > 0 && is_ident(src[i - 1]))
            || src.get(i + 3).is_some_and(|b| is_ident(*b))
        {
            continue;
        }
        let mut j = i + 3;
        while matches!(src.get(j), Some(b' ' | b'\t')) {
            j += 1;
        }
        if src.get(j) == Some(&b'(') {
            out[i + 2] = b'z';
            changed = true;
        }
    }
    changed.then_some(out)
}

/// How many error and missing nodes a tree holds.
fn error_nodes(n: Node) -> usize {
    if !n.has_error() {
        return 0;
    }
    let own = usize::from(n.is_error() || n.is_missing());
    let mut cursor = n.walk();
    own + n.children(&mut cursor).map(error_nodes).sum::<usize>()
}

/// One slot of the output: a finished node, or the place of an impl group.
enum Slot {
    Node(Box<AstNode>),
    Impl(usize),
}

struct GoFile<'a> {
    src: &'a [u8],
    path: &'a Path,
    out: Vec<Slot>,
    /// Methods grouped by receiver type, in order of first appearance.
    impls: Vec<ImplNode>,
}

fn exported(name: &str) -> Visibility {
    if name.chars().next().is_some_and(char::is_uppercase) {
        Visibility::Public
    } else {
        Visibility::Private
    }
}

/// Source text with every run of whitespace made one space: a type written over
/// several lines is one annotation.
fn compact(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

impl<'a> GoFile<'a> {
    fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.src).unwrap_or("")
    }

    /// A type as Go writes it on one line, wherever it is written: an interface
    /// or struct type is its keyword, `{`, its members separated by `; `, and
    /// `}`; a parameter list is `(`, its declarations separated by `, `, and
    /// `)`. Comments are left out; every other run of whitespace is one space.
    fn type_text(&self, n: Node) -> String {
        let mut out = String::new();
        self.render(n, &mut out);
        compact(&out)
    }

    fn render(&self, n: Node, out: &mut String) {
        let items = |list: Option<Node>| -> Vec<String> {
            let Some(list) = list else { return Vec::new() };
            let mut c = list.walk();
            let kids: Vec<Node> = list
                .named_children(&mut c)
                .filter(|k| k.kind() != "comment")
                .collect();
            kids.into_iter().map(|k| self.type_text(k)).collect()
        };
        match n.kind() {
            "comment" => out.push(' '),
            "interface_type" => {
                out.push_str(&format!("interface{{{}}}", items(Some(n)).join("; ")));
            }
            "struct_type" => {
                let mut c = n.walk();
                let list = n
                    .children(&mut c)
                    .find(|k| k.kind() == "field_declaration_list");
                out.push_str(&format!("struct{{{}}}", items(list).join("; ")));
            }
            "parameter_list" => out.push_str(&format!("({})", items(Some(n)).join(", "))),
            _ if n.child_count() == 0 => out.push_str(self.text(n)),
            _ => {
                // The text between children is whitespace; keep it, so tokens
                // stay apart as written.
                let gap = |a: usize, b: usize| std::str::from_utf8(&self.src[a..b]).unwrap_or(" ");
                let mut pos = n.start_byte();
                let mut c = n.walk();
                for child in n.children(&mut c) {
                    out.push_str(gap(pos, child.start_byte()));
                    self.render(child, out);
                    pos = child.end_byte();
                }
                out.push_str(gap(pos, n.end_byte()));
            }
        }
    }

    fn loc(&self, n: Node) -> Option<SourceLocation> {
        let (s, e) = (n.start_position(), n.end_position());
        Some(SourceLocation::new(
            self.path,
            s.row + 1,
            s.column,
            e.row + 1,
            e.column,
        ))
    }

    /// From the start of `from` to the end of `to`.
    fn span(&self, from: Node, to: Node) -> Option<SourceLocation> {
        let (s, e) = (from.start_position(), to.end_position());
        Some(SourceLocation::new(self.path, s.row + 1, s.column, e.row + 1, e.column))
    }

    fn finish(self) -> Vec<AstNode> {
        let mut impls: Vec<Option<ImplNode>> = self.impls.into_iter().map(Some).collect();
        self.out
            .into_iter()
            .filter_map(|slot| match slot {
                Slot::Node(n) => Some(*n),
                Slot::Impl(i) => impls[i].take().map(AstNode::Impl),
            })
            .collect()
    }

    fn push(&mut self, node: AstNode) {
        self.out.push(Slot::Node(Box::new(node)));
    }

    fn top_level(&mut self, n: Node<'a>) {
        match n.kind() {
            "package_clause" => self.package(n),
            "import_declaration" => self.imports(n),
            "function_declaration" => {
                let f = self.function(n, false);
                self.push(AstNode::Function(f));
            }
            "method_declaration" => self.method(n),
            "type_declaration" => self.types(n),
            "const_declaration" => self.consts(n, false),
            "var_declaration" => self.consts(n, true),
            _ => {}
        }
    }

    // ---- comments ----------------------------------------------------------

    /// The comment block directly above `n` (no blank line between), as
    /// `(doc lines, directive lines)`. A comment that trails code on its own
    /// line belongs to that code, not to `n`.
    fn comment_block(&self, n: Node<'a>) -> (Vec<String>, Vec<String>) {
        let blocks = self.doc_nodes(n);
        let (mut doc, mut directives) = (Vec::new(), Vec::new());
        for c in blocks {
            self.comment_lines(c, &mut doc, &mut directives);
        }
        (doc, directives)
    }

    /// The comments directly above `n` (no blank line between), top first.
    fn doc_nodes(&self, n: Node<'a>) -> Vec<Node<'a>> {
        let mut blocks: Vec<Node> = Vec::new();
        let mut want_row = n.start_position().row;
        let mut prev = n.prev_sibling();
        while let Some(c) = prev {
            if c.kind() != "comment"
                || c.end_position().row + 1 != want_row
                || !self.starts_its_line(c)
            {
                break;
            }
            blocks.push(c);
            want_row = c.start_position().row;
            prev = c.prev_sibling();
        }
        blocks.reverse();
        blocks
    }

    /// The first and last line of `n`'s doc comment, when it has one.
    fn doc_span(&self, n: Node<'a>) -> Option<(usize, usize)> {
        self.doc(n)?;
        let b = self.doc_nodes(n);
        Some((b.first()?.start_position().row + 1, b.last()?.end_position().row + 1))
    }

    /// The lines of one comment without its markers: `//go:` and `//line`
    /// directives apart, the rest as doc lines.
    fn comment_lines(&self, c: Node<'a>, doc: &mut Vec<String>, directives: &mut Vec<String>) {
        let raw = self.text(c);
        if let Some(line) = raw.strip_prefix("//") {
            if line.starts_with("go:") || line.starts_with("line ") {
                directives.push(line.trim_end().to_string());
            } else {
                doc.push(line.strip_prefix(' ').unwrap_or(line).trim_end().to_string());
            }
        } else {
            let body = raw.trim_start_matches("/*").trim_end_matches("*/");
            for l in body.lines() {
                doc.push(l.trim().trim_start_matches('*').trim().to_string());
            }
        }
    }

    /// The comment groups above `n`'s doc comment (above `n` when it has
    /// none), back to the code before it, nearest first. A group is comment
    /// lines with no blank line between them; controller-gen reads markers
    /// from the one just above the doc.
    fn preceding_groups(&self, n: Node<'a>) -> Vec<CommentGroup> {
        let mut want_row = n.start_position().row;
        let mut prev = n.prev_sibling();
        // skip the doc comment itself
        while let Some(c) = prev {
            if c.kind() != "comment" || c.end_position().row + 1 != want_row || !self.starts_its_line(c) {
                break;
            }
            want_row = c.start_position().row;
            prev = c.prev_sibling();
        }
        let mut groups: Vec<Vec<Node>> = Vec::new();
        let mut cur: Vec<Node> = Vec::new();
        while let Some(c) = prev {
            if c.kind() != "comment" || !self.starts_its_line(c) {
                break;
            }
            if cur.last().is_some_and(|last| c.end_position().row + 1 != last.start_position().row) {
                groups.push(std::mem::take(&mut cur));
            }
            cur.push(c);
            prev = c.prev_sibling();
        }
        if !cur.is_empty() {
            groups.push(cur);
        }
        groups
            .into_iter()
            .map(|mut g| {
                g.reverse();
                let mut lines = Vec::new();
                for c in &g {
                    let mut directives = Vec::new();
                    self.comment_lines(*c, &mut lines, &mut directives);
                    lines.extend(directives);
                }
                CommentGroup {
                    text: lines.join("\n").trim().to_string(),
                    start_line: g[0].start_position().row + 1,
                    end_line: g[g.len() - 1].end_position().row + 1,
                }
            })
            .collect()
    }

    /// `loc` with the comment groups above `doc_node` and the lines of its doc
    /// comment attached (of `group`'s, when `doc_node` has none of its own).
    fn with_comments(&self, loc: Option<SourceLocation>, doc_node: Node<'a>, group: Option<Node<'a>>) -> Option<SourceLocation> {
        loc.map(|mut l| {
            l.preceding = self.preceding_groups(doc_node);
            l.doc_lines = self.doc_span(doc_node).or_else(|| group.and_then(|g| self.doc_span(g)));
            l
        })
    }

    fn doc(&self, n: Node<'a>) -> Option<String> {
        let (doc, _) = self.comment_block(n);
        let joined = doc.join("\n").trim().to_string();
        (!joined.is_empty()).then_some(joined)
    }

    /// Only whitespace precedes `c` on its line.
    fn starts_its_line(&self, c: Node) -> bool {
        let start = c.start_byte();
        let line_start = self.src[..start]
            .iter()
            .rposition(|b| *b == b'\n')
            .map_or(0, |i| i + 1);
        self.src[line_start..start]
            .iter()
            .all(|b| b.is_ascii_whitespace())
    }

    // ---- package and imports -------------------------------------------------

    fn package(&mut self, n: Node<'a>) {
        let mut cursor = n.walk();
        let name = n
            .children(&mut cursor)
            .find(|c| c.kind() == "package_identifier")
            .map(|c| self.text(c).to_string())
            .unwrap_or_default();
        // https://go.dev/s/generatedcode: a line `// Code generated … DO NOT
        // EDIT.` before the first non-comment text of the file.
        let mut is_generated = false;
        let mut prev = n.prev_sibling();
        while let Some(c) = prev {
            if c.kind() == "comment" {
                let t = self.text(c).trim_end();
                is_generated |= t.starts_with("// Code generated ") && t.ends_with(" DO NOT EDIT.");
            }
            prev = c.prev_sibling();
        }
        let node = ModuleNode {
            name,
            visibility: Visibility::Public,
            is_inline: false,
            items: Vec::new(),
            doc_comment: self.doc(n),
            // the groups above the clause: license headers, a `+groupName` block
            location: self.with_comments(self.loc(n), n, None),
            is_generated,
        };
        self.push(AstNode::Module(node));
    }

    fn imports(&mut self, n: Node<'a>) {
        let mut cursor = n.walk();
        for child in n.children(&mut cursor) {
            match child.kind() {
                "import_spec" => self.import_spec(child),
                "import_spec_list" => {
                    let mut c = child.walk();
                    for spec in child.children(&mut c).filter(|s| s.kind() == "import_spec") {
                        self.import_spec(spec);
                    }
                }
                _ => {}
            }
        }
    }

    fn import_spec(&mut self, spec: Node<'a>) {
        let Some(path) = spec.child_by_field_name("path") else {
            return;
        };
        let (mut alias, mut is_glob) = (None, false);
        if let Some(name) = spec.child_by_field_name("name") {
            match name.kind() {
                // the alias as written: a dot import puts the names in scope
                "dot" => {
                    is_glob = true;
                    alias = Some(".".to_string());
                }
                "blank_identifier" => alias = Some("_".to_string()),
                _ => alias = Some(self.text(name).to_string()),
            }
        }
        self.push(AstNode::Use(UseNode {
            path: unquote(self.text(path)).to_string(),
            alias,
            is_glob,
            visibility: Visibility::Private,
            location: self.loc(spec), imported_name: None, key: None, doc_comment: None }));
    }

    // ---- functions and methods -----------------------------------------------

    fn function(&self, n: Node<'a>, is_method: bool) -> FunctionNode {
        let name = n
            .child_by_field_name("name")
            .map(|x| self.text(x))
            .unwrap_or("")
            .to_string();
        let mut parameters = Vec::new();
        if is_method {
            if let Some(recv) = n.child_by_field_name("receiver") {
                parameters.extend(self.parameters(recv, true));
            }
        }
        if let Some(params) = n.child_by_field_name("parameters") {
            parameters.extend(self.parameters(params, false));
        }
        let (_, directives) = self.comment_block(n);
        FunctionNode {
            visibility: exported(&name),
            generics: n
                .child_by_field_name("type_parameters")
                .map(|t| self.type_parameters(t))
                .unwrap_or_default(),
            parameters,
            return_type: n
                .child_by_field_name("result")
                .map(|r| self.type_text(r)),
            is_async: false,
            is_const: false,
            is_unsafe: false,
            is_extern: false,
            abi: None,
            body_calls: Vec::new(),
            doc_comment: self.doc(n),
            attributes: directives,
            location: self.loc(n),
            name,
        }
    }

    fn parameters(&self, list: Node<'a>, is_receiver: bool) -> Vec<ParameterNode> {
        let mut out = Vec::new();
        let mut cursor = list.walk();
        for decl in list.named_children(&mut cursor) {
            let variadic = match decl.kind() {
                "parameter_declaration" => false,
                "variadic_parameter_declaration" => true,
                _ => continue,
            };
            let Some(ty) = decl.child_by_field_name("type") else {
                continue;
            };
            let type_text = if variadic {
                format!("...{}", self.type_text(ty))
            } else {
                self.type_text(ty)
            };
            let is_reference = !variadic && ty.kind() == "pointer_type";
            let mut c = decl.walk();
            let names: Vec<&str> = decl
                .children_by_field_name("name", &mut c)
                .map(|x| self.text(x))
                .collect();
            let names = if names.is_empty() { vec!["_"] } else { names };
            for name in names {
                out.push(ParameterNode {
                    name: name.to_string(),
                    type_annotation: Some(type_text.clone()),
                    is_self: is_receiver,
                    is_mutable: false,
                    is_reference,
                });
            }
        }
        out
    }

    fn type_parameters(&self, list: Node<'a>) -> Vec<GenericParam> {
        let mut out = Vec::new();
        let mut cursor = list.walk();
        for decl in list
            .named_children(&mut cursor)
            .filter(|d| d.kind() == "type_parameter_declaration")
        {
            let bound = decl
                .child_by_field_name("type")
                .map(|t| self.type_text(t));
            let mut c = decl.walk();
            for name in decl.children_by_field_name("name", &mut c) {
                out.push(GenericParam {
                    name: self.text(name).to_string(),
                    kind: GenericKind::Type,
                    bounds: bound.iter().cloned().collect(),
                    default: None,
                });
            }
        }
        out
    }

    fn method(&mut self, n: Node<'a>) {
        let (base, generics) = n
            .child_by_field_name("receiver")
            .map(|r| self.receiver_type(r))
            .unwrap_or_default();
        let f = self.function(n, true);
        let index = match self
            .impls
            .iter()
            .position(|i| i.self_type.as_deref() == Some(base.as_str()))
        {
            Some(i) => i,
            None => {
                self.impls.push(ImplNode {
                    self_type: Some(base),
                    trait_name: None,
                    generics,
                    items: Vec::new(),
                    is_unsafe: false,
                    is_negative: false,
                    doc_comment: None,
                    location: None,
                });
                self.out.push(Slot::Impl(self.impls.len() - 1));
                self.impls.len() - 1
            }
        };
        let group = &mut self.impls[index];
        // The group spans its first method to its last.
        group.location = match (group.location.take(), f.location.clone()) {
            (None, loc) => loc,
            (Some(first), Some(last)) => Some(SourceLocation {
                end_line: last.end_line,
                end_column: last.end_column,
                ..first
            }),
            (first, None) => first,
        };
        group.items.push(ImplItem::Method(f));
    }

    /// The receiver's base type name and its type parameters:
    /// `(s *Stack[T])` is `("Stack", [T])`.
    fn receiver_type(&self, recv: Node<'a>) -> (String, Vec<GenericParam>) {
        let mut cursor = recv.walk();
        let Some(decl) = recv
            .named_children(&mut cursor)
            .find(|d| d.kind() == "parameter_declaration")
        else {
            return (String::new(), Vec::new());
        };
        let Some(mut ty) = decl.child_by_field_name("type") else {
            return (String::new(), Vec::new());
        };
        if ty.kind() == "pointer_type" {
            if let Some(inner) = ty.named_child(0) {
                ty = inner;
            }
        }
        if ty.kind() == "generic_type" {
            let base = ty
                .child_by_field_name("type")
                .map(|t| self.text(t))
                .unwrap_or("")
                .to_string();
            let mut generics = Vec::new();
            if let Some(args) = ty.child_by_field_name("type_arguments") {
                let mut c = args.walk();
                for arg in args.named_children(&mut c) {
                    generics.push(GenericParam {
                        name: self.type_text(arg),
                        kind: GenericKind::Type,
                        bounds: Vec::new(),
                        default: None,
                    });
                }
            }
            return (base, generics);
        }
        (
            self.type_text(ty).trim_start_matches('*').to_string(),
            Vec::new(),
        )
    }

    // ---- types ---------------------------------------------------------------

    fn types(&mut self, decl: Node<'a>) {
        let mut cursor = decl.walk();
        let specs: Vec<Node> = decl
            .children(&mut cursor)
            .filter(|c| matches!(c.kind(), "type_spec" | "type_alias"))
            .collect();
        let grouped = specs.len() != 1 || decl.children(&mut decl.walk()).any(|c| c.kind() == "(");
        for spec in specs {
            let Some(name_node) = spec.child_by_field_name("name") else {
                continue;
            };
            let Some(ty) = spec.child_by_field_name("type") else {
                continue;
            };
            let name = self.text(name_node).to_string();
            let generics = spec
                .child_by_field_name("type_parameters")
                .map(|t| self.type_parameters(t))
                .unwrap_or_default();
            // A lone spec is documented above its `type` keyword and spans it;
            // a spec of a group without a doc of its own takes the group's.
            let (doc_node, span_node) = if grouped { (spec, spec) } else { (decl, decl) };
            let doc_comment = self.doc(doc_node).or_else(|| if grouped { self.doc(decl) } else { None });
            let location = self.with_comments(self.loc(span_node), doc_node, grouped.then_some(decl));
            let is_alias_form = spec.kind() == "type_alias";
            match ty.kind() {
                "struct_type" if !is_alias_form => {
                    let fields = self.fields(ty);
                    self.push(AstNode::Struct(StructNode {
                        visibility: exported(&name),
                        generics,
                        is_unit: fields.is_empty(),
                        fields,
                        is_tuple: false,
                        doc_comment,
                        attributes: Vec::new(),
                        location,
                        name,
                    }));
                }
                "interface_type" if !is_alias_form => {
                    let (supertraits, items) = self.interface(ty);
                    self.push(AstNode::Trait(TraitNode {
                        declared_type: Some(self.type_text(ty)),
                        visibility: exported(&name),
                        generics,
                        supertraits,
                        items,
                        is_unsafe: false,
                        is_auto: false,
                        doc_comment,
                        attributes: Vec::new(),
                        location,
                        name,
                    }));
                }
                _ => self.push(AstNode::TypeAlias(TypeAliasNode {
                    visibility: exported(&name),
                    generics,
                    aliased_type: self.type_text(ty),
                    doc_comment,
                    location,
                    name, fields: vec![] })),
            }
        }
    }

    fn fields(&self, struct_type: Node<'a>) -> Vec<FieldNode> {
        let mut out = Vec::new();
        let mut cursor = struct_type.walk();
        let Some(list) = struct_type
            .children(&mut cursor)
            .find(|c| c.kind() == "field_declaration_list")
        else {
            return out;
        };
        let mut c = list.walk();
        for decl in list
            .children(&mut c)
            .filter(|d| d.kind() == "field_declaration")
        {
            let Some(ty) = decl.child_by_field_name("type") else {
                continue;
            };
            let type_text = self.type_text(ty);
            let attributes: Vec<String> = decl
                .child_by_field_name("tag")
                .map(|t| unquote(self.text(t)).to_string())
                .into_iter()
                .collect();
            let doc_comment = self.doc(decl);
            let mut nc = decl.walk();
            let names: Vec<(&str, Node)> = decl
                .children_by_field_name("name", &mut nc)
                .map(|x| (self.text(x), x))
                .collect();
            if names.is_empty() {
                // An embedded field is named by its type. The grammar keeps the
                // `*` of an embedded pointer outside the type node.
                let type_text = if decl.children(&mut nc).any(|c| c.kind() == "*") {
                    format!("*{type_text}")
                } else {
                    type_text
                };
                let name = embedded_name(&type_text);
                out.push(FieldNode {
                    visibility: exported(&name),
                    name,
                    type_annotation: Some(type_text),
                    is_embedded: true,
                    doc_comment,
                    attributes,
                    location: self.with_comments(self.span(decl, decl), decl, None),
                    initializer: None,
                    is_optional: false,
                });
                continue;
            }
            for (name, at) in names.into_iter().filter(|(n, _)| *n != "_") {
                out.push(FieldNode {
                    visibility: exported(name),
                    name: name.to_string(),
                    type_annotation: Some(type_text.clone()),
                    is_embedded: false,
                    doc_comment: doc_comment.clone(),
                    attributes: attributes.clone(),
                    location: self.with_comments(self.span(at, decl), decl, None),
                    initializer: None,
                    is_optional: false,
                });
            }
        }
        out
    }

    fn interface(&self, interface_type: Node<'a>) -> (Vec<String>, Vec<TraitItem>) {
        let (mut supertraits, mut items) = (Vec::new(), Vec::new());
        let mut cursor = interface_type.walk();
        for elem in interface_type.named_children(&mut cursor) {
            match elem.kind() {
                "method_elem" => {
                    let name = elem
                        .child_by_field_name("name")
                        .map(|x| self.text(x))
                        .unwrap_or("")
                        .to_string();
                    items.push(TraitItem::Method(FunctionNode {
                        visibility: exported(&name),
                        generics: Vec::new(),
                        parameters: elem
                            .child_by_field_name("parameters")
                            .map(|p| self.parameters(p, false))
                            .unwrap_or_default(),
                        return_type: elem
                            .child_by_field_name("result")
                            .map(|r| self.type_text(r)),
                        is_async: false,
                        is_const: false,
                        is_unsafe: false,
                        is_extern: false,
                        abi: None,
                        body_calls: Vec::new(),
                        doc_comment: self.doc(elem),
                        attributes: Vec::new(),
                        location: self.loc(elem),
                        name,
                    }));
                }
                "type_elem" => {
                    // One named type is an embedded interface; a union or a `~T`
                    // is a constraint's type set.
                    let mut c = elem.walk();
                    let mut kids = elem.named_children(&mut c);
                    if let (Some(only), None) = (kids.next(), kids.next()) {
                        if matches!(
                            only.kind(),
                            "type_identifier" | "qualified_type" | "generic_type"
                        ) {
                            supertraits.push(compact(self.text(only)));
                        }
                    }
                }
                _ => {}
            }
        }
        (supertraits, items)
    }

    // ---- constants and variables -------------------------------------------------

    fn consts(&mut self, decl: Node<'a>, is_variable: bool) {
        let mut specs: Vec<Node> = Vec::new();
        let mut cursor = decl.walk();
        for c in decl.children(&mut cursor) {
            match c.kind() {
                "const_spec" | "var_spec" => specs.push(c),
                "var_spec_list" => {
                    let mut lc = c.walk();
                    specs.extend(c.children(&mut lc).filter(|s| s.kind() == "var_spec"));
                }
                _ => {}
            }
        }
        let grouped = specs.len() != 1
            || decl
                .children(&mut decl.walk())
                .any(|c| c.kind() == "(" || c.kind() == "var_spec_list");
        for spec in specs {
            let (doc_node, span_node) = if grouped { (spec, spec) } else { (decl, decl) };
            // a spec of a group without a doc of its own takes the group's
            let doc_comment = self.doc(doc_node).or_else(|| if grouped { self.doc(decl) } else { None });
            let location = self.with_comments(self.loc(span_node), doc_node, grouped.then_some(decl));
            let type_annotation = spec
                .child_by_field_name("type")
                .map(|t| self.type_text(t));
            let mut nc = spec.walk();
            let names: Vec<Node> = spec
                .children_by_field_name("name", &mut nc)
                .filter(|n| n.kind() == "identifier")
                .collect();
            let values: Vec<&str> = spec
                .child_by_field_name("value")
                .map(|v| {
                    let mut vc = v.walk();
                    v.named_children(&mut vc).map(|e| self.text(e)).collect()
                })
                .unwrap_or_default();
            for (i, name_node) in names.iter().enumerate() {
                let name = self.text(*name_node);
                if name == "_" {
                    continue;
                }
                self.push(AstNode::Const(ConstNode {
                    name: name.to_string(),
                    visibility: exported(name),
                    type_annotation: type_annotation.clone(),
                    value: values.get(i).map(|v| v.to_string()),
                    is_variable,
                    doc_comment: doc_comment.clone(),
                    location: location.clone(),
                }));
            }
        }
    }
}

/// The text of a Go string literal without its quotes (the escapes of an
/// interpreted literal are left as written).
fn unquote(literal: &str) -> &str {
    let t = literal.trim();
    if t.len() >= 2 && (t.starts_with('"') || t.starts_with('`')) {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

/// The field name of an embedded type: `*http.Client` is `Client`,
/// `Base[T]` is `Base`.
fn embedded_name(type_text: &str) -> String {
    let t = type_text.trim_start_matches('*');
    let t = t.split('[').next().unwrap_or(t);
    t.rsplit('.').next().unwrap_or(t).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &str) -> Vec<AstNode> {
        GoParser::new()
            .unwrap()
            .parse_file(Path::new("pkg/a.go"), src)
            .unwrap()
    }

    fn function<'a>(nodes: &'a [AstNode], name: &str) -> &'a FunctionNode {
        nodes
            .iter()
            .find_map(|n| match n {
                AstNode::Function(f) if f.name == name => Some(f),
                _ => None,
            })
            .unwrap_or_else(|| {
                panic!(
                    "no function {name} in {:?}",
                    nodes
                        .iter()
                        .map(|n| (n.kind(), n.name()))
                        .collect::<Vec<_>>()
                )
            })
    }

    fn strukt<'a>(nodes: &'a [AstNode], name: &str) -> &'a StructNode {
        nodes
            .iter()
            .find_map(|n| match n {
                AstNode::Struct(s) if s.name == name => Some(s),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no struct {name}"))
    }

    fn interface<'a>(nodes: &'a [AstNode], name: &str) -> &'a TraitNode {
        nodes
            .iter()
            .find_map(|n| match n {
                AstNode::Trait(t) if t.name == name => Some(t),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no interface {name}"))
    }

    fn alias<'a>(nodes: &'a [AstNode], name: &str) -> &'a TypeAliasNode {
        nodes
            .iter()
            .find_map(|n| match n {
                AstNode::TypeAlias(t) if t.name == name => Some(t),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no type {name}"))
    }

    fn constant<'a>(nodes: &'a [AstNode], name: &str) -> &'a ConstNode {
        nodes
            .iter()
            .find_map(|n| match n {
                AstNode::Const(c) if c.name == name => Some(c),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no const/var {name}"))
    }

    fn impl_for<'a>(nodes: &'a [AstNode], ty: &str) -> &'a ImplNode {
        nodes
            .iter()
            .find_map(|n| match n {
                AstNode::Impl(i) if i.self_type.as_deref() == Some(ty) => Some(i),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no impl for {ty}"))
    }

    fn method<'a>(i: &'a ImplNode, name: &str) -> &'a FunctionNode {
        i.items
            .iter()
            .find_map(|it| match it {
                ImplItem::Method(f) if f.name == name => Some(f),
                _ => None,
            })
            .unwrap_or_else(|| panic!("no method {name}"))
    }

    fn lines(loc: &Option<SourceLocation>) -> (usize, Option<usize>) {
        let l = loc.as_ref().expect("a location");
        (l.start_line, l.end_line)
    }

    #[test]
    fn the_package_clause_is_a_module_with_its_doc() {
        let nodes = parse("// Package demo does things.\npackage demo\n");
        let AstNode::Module(m) = &nodes[0] else {
            panic!("{:?}", nodes)
        };
        assert_eq!(m.name, "demo");
        assert_eq!(m.doc_comment.as_deref(), Some("Package demo does things."));
        assert_eq!(lines(&m.location), (2, Some(2)));
        assert_eq!(m.location.as_ref().unwrap().file, Path::new("pkg/a.go"));
    }

    #[test]
    fn imports_carry_path_alias_and_the_dot_and_blank_forms() {
        let nodes = parse(
            "package demo\n\nimport \"fmt\"\nimport (\n\t\"net/http\"\n\tstr \"strings\"\n\t. \"math\"\n\t_ \"embed\"\n\traw `os`\n)\n",
        );
        let uses: Vec<&UseNode> = nodes
            .iter()
            .filter_map(|n| {
                if let AstNode::Use(u) = n {
                    Some(u)
                } else {
                    None
                }
            })
            .collect();
        let got: Vec<(&str, Option<&str>, bool)> = uses
            .iter()
            .map(|u| (u.path.as_str(), u.alias.as_deref(), u.is_glob))
            .collect();
        assert_eq!(
            got,
            vec![
                ("fmt", None, false),
                ("net/http", None, false),
                ("strings", Some("str"), false),
                ("math", Some("."), true),
                ("embed", Some("_"), false),
                ("os", Some("raw"), false),
            ]
        );
        assert_eq!(lines(&uses[0].location), (3, Some(3)));
        assert_eq!(lines(&uses[2].location), (6, Some(6)));
    }

    #[test]
    fn a_function_has_its_parameters_result_doc_visibility_and_real_span() {
        let nodes = parse(
            "package demo\n\n// Add returns the sum.\nfunc Add(a, b int) int {\n\treturn a + b\n}\n\nfunc helper() {}\n",
        );
        let add = function(&nodes, "Add");
        assert_eq!(add.visibility, Visibility::Public);
        assert_eq!(add.doc_comment.as_deref(), Some("Add returns the sum."));
        assert_eq!(add.return_type.as_deref(), Some("int"));
        let params: Vec<(&str, Option<&str>)> = add
            .parameters
            .iter()
            .map(|p| (p.name.as_str(), p.type_annotation.as_deref()))
            .collect();
        assert_eq!(params, vec![("a", Some("int")), ("b", Some("int"))]);
        assert_eq!(lines(&add.location), (4, Some(6)));
        assert_eq!(function(&nodes, "helper").visibility, Visibility::Private);
        assert_eq!(lines(&function(&nodes, "helper").location), (8, Some(8)));
    }

    #[test]
    fn results_unnamed_and_variadic_parameters_keep_their_source_text() {
        let nodes = parse(
            "package demo\n\nfunc Split(s string) (head, tail string, err error) { return }\nfunc Printf(format string, args ...any) {}\nfunc Raw(int, []byte) {}\nfunc NoBody(x int) int\n",
        );
        assert_eq!(
            function(&nodes, "Split").return_type.as_deref(),
            Some("(head, tail string, err error)")
        );
        let printf = function(&nodes, "Printf");
        assert_eq!(printf.return_type, None);
        assert_eq!(printf.parameters[1].name, "args");
        assert_eq!(
            printf.parameters[1].type_annotation.as_deref(),
            Some("...any")
        );
        let raw = function(&nodes, "Raw");
        let got: Vec<(&str, Option<&str>)> = raw
            .parameters
            .iter()
            .map(|p| (p.name.as_str(), p.type_annotation.as_deref()))
            .collect();
        assert_eq!(got, vec![("_", Some("int")), ("_", Some("[]byte"))]);
        // A declaration with no body (implemented elsewhere) is still a function.
        assert_eq!(
            function(&nodes, "NoBody").return_type.as_deref(),
            Some("int")
        );
    }

    #[test]
    fn methods_are_grouped_by_receiver_type_with_the_receiver_as_the_first_parameter() {
        let nodes = parse(
            "package demo\n\ntype Server struct{}\n\nfunc (s *Server) Start() error { return nil }\nfunc (s Server) Name() string { return \"\" }\nfunc (*Server) Anon() {}\nfunc (c *Client) Do() {\n}\n",
        );
        let server = impl_for(&nodes, "Server");
        assert_eq!(server.trait_name, None);
        assert_eq!(server.items.len(), 3);
        // The group spans its first method to its last.
        assert_eq!(lines(&server.location), (5, Some(7)));

        let start = method(server, "Start");
        assert_eq!(start.visibility, Visibility::Public);
        assert_eq!(start.parameters[0].name, "s");
        assert_eq!(
            start.parameters[0].type_annotation.as_deref(),
            Some("*Server")
        );
        assert!(start.parameters[0].is_self && start.parameters[0].is_reference);
        assert_eq!(lines(&start.location), (5, Some(5)));

        let name = method(server, "Name");
        assert_eq!(
            name.parameters[0].type_annotation.as_deref(),
            Some("Server")
        );
        assert!(name.parameters[0].is_self && !name.parameters[0].is_reference);

        let anon = method(server, "Anon");
        assert_eq!(anon.parameters[0].name, "_");
        assert!(anon.parameters[0].is_self);

        // Another receiver type is its own group.
        let client = impl_for(&nodes, "Client");
        assert_eq!(lines(&client.location), (8, Some(9)));
        // A method is not also a top-level function.
        assert!(!nodes
            .iter()
            .any(|n| matches!(n, AstNode::Function(f) if f.name == "Start")));
    }

    #[test]
    fn generic_functions_and_generic_receivers_carry_their_type_parameters() {
        let nodes = parse(
            "package demo\n\nfunc Map[T, U any](xs []T, f func(T) U) []U { return nil }\nfunc Keys[K comparable, V int | string](m map[K]V) []K { return nil }\nfunc (s *Stack[T]) Push(x T) {}\n",
        );
        let map = function(&nodes, "Map");
        let got: Vec<(&str, Vec<&str>)> = map
            .generics
            .iter()
            .map(|g| {
                (
                    g.name.as_str(),
                    g.bounds.iter().map(String::as_str).collect(),
                )
            })
            .collect();
        assert_eq!(got, vec![("T", vec!["any"]), ("U", vec!["any"])]);
        assert_eq!(
            map.parameters[1].type_annotation.as_deref(),
            Some("func(T) U")
        );
        let keys = function(&nodes, "Keys");
        assert_eq!(keys.generics[0].bounds, vec!["comparable"]);
        assert_eq!(keys.generics[1].bounds, vec!["int | string"]);

        let stack = impl_for(&nodes, "Stack");
        assert_eq!(
            stack
                .generics
                .iter()
                .map(|g| g.name.as_str())
                .collect::<Vec<_>>(),
            vec!["T"]
        );
        let push = method(stack, "Push");
        assert_eq!(
            push.parameters[0].type_annotation.as_deref(),
            Some("*Stack[T]")
        );
    }

    #[test]
    fn a_struct_has_fields_tags_and_embedded_types() {
        let nodes = parse(
            "package demo\n\n// Server serves.\ntype Server struct {\n\tName string `json:\"name\"`\n\tport, retries int\n\t*http.Client\n\tsync.Mutex\n\tlogger\n}\n\ntype Empty struct{}\n",
        );
        let s = strukt(&nodes, "Server");
        assert_eq!(s.visibility, Visibility::Public);
        assert_eq!(s.doc_comment.as_deref(), Some("Server serves."));
        assert_eq!(lines(&s.location), (4, Some(10)));
        assert!(!s.is_unit && !s.is_tuple);
        let got: Vec<(&str, Option<&str>, bool, Visibility)> = s
            .fields
            .iter()
            .map(|f| {
                (
                    f.name.as_str(),
                    f.type_annotation.as_deref(),
                    f.is_embedded,
                    f.visibility.clone(),
                )
            })
            .collect();
        assert_eq!(
            got,
            vec![
                ("Name", Some("string"), false, Visibility::Public),
                ("port", Some("int"), false, Visibility::Private),
                ("retries", Some("int"), false, Visibility::Private),
                ("Client", Some("*http.Client"), true, Visibility::Public),
                ("Mutex", Some("sync.Mutex"), true, Visibility::Public),
                ("logger", Some("logger"), true, Visibility::Private),
            ]
        );
        assert_eq!(s.fields[0].attributes, vec!["json:\"name\""]);
        assert!(strukt(&nodes, "Empty").is_unit);
    }

    #[test]
    fn an_interface_has_methods_and_embedded_interfaces() {
        let nodes = parse(
            "package demo\n\n// Reader reads.\ntype Reader interface {\n\tio.Closer\n\tRead(p []byte) (n int, err error)\n\tfmt.Stringer\n\tclose()\n}\n\ntype Number interface {\n\t~int | ~float64\n}\n",
        );
        let r = interface(&nodes, "Reader");
        assert_eq!(r.doc_comment.as_deref(), Some("Reader reads."));
        assert_eq!(r.supertraits, vec!["io.Closer", "fmt.Stringer"]);
        assert_eq!(lines(&r.location), (4, Some(9)));
        let methods: Vec<(&str, Visibility)> = r
            .items
            .iter()
            .filter_map(|i| {
                if let TraitItem::Method(f) = i {
                    Some((f.name.as_str(), f.visibility.clone()))
                } else {
                    None
                }
            })
            .collect();
        assert_eq!(
            methods,
            vec![("Read", Visibility::Public), ("close", Visibility::Private)]
        );
        let TraitItem::Method(read) = &r.items[0] else {
            panic!()
        };
        assert_eq!(read.return_type.as_deref(), Some("(n int, err error)"));
        assert_eq!(
            read.parameters[0].type_annotation.as_deref(),
            Some("[]byte")
        );
        // A type set is a constraint, not an embedded interface.
        assert!(interface(&nodes, "Number").supertraits.is_empty());
    }

    #[test]
    fn defined_types_and_aliases_keep_their_underlying_type_text() {
        let nodes = parse(
            "package demo\n\ntype ID int\ntype Alias = string\ntype Handler func(w http.ResponseWriter, r *http.Request)\ntype (\n\tA int\n\tB = map[string]int\n)\ntype Set[T comparable] map[T]struct{}\n",
        );
        assert_eq!(alias(&nodes, "ID").aliased_type, "int");
        assert_eq!(alias(&nodes, "Alias").aliased_type, "string");
        assert_eq!(
            alias(&nodes, "Handler").aliased_type,
            "func(w http.ResponseWriter, r *http.Request)"
        );
        assert_eq!(alias(&nodes, "A").aliased_type, "int");
        assert_eq!(lines(&alias(&nodes, "A").location), (7, Some(7)));
        assert_eq!(alias(&nodes, "B").aliased_type, "map[string]int");
        let set = alias(&nodes, "Set");
        assert_eq!(set.aliased_type, "map[T]struct{}");
        assert_eq!(set.generics[0].name, "T");
        assert_eq!(set.generics[0].bounds, vec!["comparable"]);
        assert_eq!(alias(&nodes, "ID").visibility, Visibility::Public);
    }

    #[test]
    fn a_grouped_type_declaration_yields_a_struct_and_an_interface_each_with_its_own_span() {
        let nodes = parse("package demo\n\ntype (\n\t// S is a struct.\n\tS struct {\n\t\tx int\n\t}\n\tI interface{ M() }\n)\n");
        let s = strukt(&nodes, "S");
        assert_eq!(s.doc_comment.as_deref(), Some("S is a struct."));
        assert_eq!(lines(&s.location), (5, Some(7)));
        assert_eq!(lines(&interface(&nodes, "I").location), (8, Some(8)));
    }

    #[test]
    fn constants_and_variables_are_told_apart_and_blank_names_are_dropped() {
        let nodes = parse(
            "package demo\n\nconst Pi = 3.14\nconst Timeout time.Duration = 5\nconst (\n\tA = iota\n\tB\n\t_\n\tC\n)\nvar ErrNotFound = errors.New(\"not found\")\nvar (\n\tx, y int\n\tz    = 1\n)\n",
        );
        let pi = constant(&nodes, "Pi");
        assert!(!pi.is_variable);
        assert_eq!(pi.value.as_deref(), Some("3.14"));
        assert_eq!(pi.visibility, Visibility::Public);
        assert_eq!(
            constant(&nodes, "Timeout").type_annotation.as_deref(),
            Some("time.Duration")
        );
        assert_eq!(constant(&nodes, "A").value.as_deref(), Some("iota"));
        // An implicit repetition states no value of its own.
        assert_eq!(constant(&nodes, "B").value, None);
        assert_eq!(lines(&constant(&nodes, "C").location), (9, Some(9)));
        assert!(!nodes.iter().any(|n| n.name() == "_"));

        let err = constant(&nodes, "ErrNotFound");
        assert!(err.is_variable);
        assert_eq!(err.value.as_deref(), Some("errors.New(\"not found\")"));
        let (x, y, z) = (
            constant(&nodes, "x"),
            constant(&nodes, "y"),
            constant(&nodes, "z"),
        );
        assert!(x.is_variable && y.is_variable && z.is_variable);
        assert_eq!(x.visibility, Visibility::Private);
        assert_eq!(
            (x.type_annotation.as_deref(), y.type_annotation.as_deref()),
            (Some("int"), Some("int"))
        );
        assert_eq!(z.value.as_deref(), Some("1"));
    }

    #[test]
    fn a_comment_separated_by_a_blank_line_is_not_a_doc() {
        let nodes = parse("package demo\n\n// stray\n\nfunc F() {}\n\n// Doc line one.\n// Doc line two.\nfunc G() {}\n");
        assert_eq!(function(&nodes, "F").doc_comment, None);
        assert_eq!(
            function(&nodes, "G").doc_comment.as_deref(),
            Some("Doc line one.\nDoc line two.")
        );
    }

    #[test]
    fn compiler_directives_above_a_function_are_attributes_not_doc() {
        let nodes = parse("package demo\n\n// Hot is hot.\n//go:noinline\nfunc Hot() {}\n");
        let hot = function(&nodes, "Hot");
        assert_eq!(hot.doc_comment.as_deref(), Some("Hot is hot."));
        assert_eq!(hot.attributes, vec!["go:noinline"]);
    }

    #[test]
    fn a_trailing_comment_on_the_line_above_is_not_a_doc() {
        let nodes = parse("package demo\n\nvar a = 1 // about a\nfunc F() {}\n");
        assert_eq!(function(&nodes, "F").doc_comment, None);
    }

    /// Go 1.26 lets `new` take a value. The grammar only knows `new(Type)`; with
    /// several such calls in one table its error recovery ran the function on
    /// and swallowed the declarations after it (measured on real repositories:
    /// three test functions became one).
    #[test]
    fn new_with_a_value_does_not_swallow_the_declarations_after_it() {
        let src = "package demo\n\nfunc TestA(t *testing.T) {\n\ttests := []struct {\n\t\tname string\n\t\tfind F\n\t}{\n\t\t{\n\t\t\tname: \"one\",\n\t\t\tfind: F{Path: new(\"/app\")},\n\t\t},\n\t\t{\n\t\t\tname: \"two\",\n\t\t\tfind: F{Path: new(\"/\")},\n\t\t},\n\t\t{\n\t\t\tname: \"three\",\n\t\t\tfind: F{Path: new(int32(7))},\n\t\t},\n\t}\n\n\tfor _, tt := range tests {\n\t\tt.Run(tt.name, func(t *testing.T) {\n\t\t\t_ = tt\n\t\t})\n\t}\n}\n\nfunc TestB(t *testing.T) {\n}\n\nfunc TestC(t *testing.T) {\n}\n\nvar old = new(int)\n";
        let nodes = parse(src);
        assert_eq!(lines(&function(&nodes, "TestA").location), (3, Some(27)));
        assert_eq!(lines(&function(&nodes, "TestB").location), (29, Some(30)));
        assert_eq!(lines(&function(&nodes, "TestC").location), (32, Some(33)));
        // The text that is kept is the source's, not the text the grammar was given.
        assert_eq!(constant(&nodes, "old").value.as_deref(), Some("new(int)"));
    }

    #[test]
    fn a_syntax_error_costs_only_the_broken_declaration() {
        let nodes =
            parse("package demo\n\nfunc good() {}\n\nfunc broken( {\n\nfunc alsoGood() {}\n");
        assert_eq!(function(&nodes, "good").name, "good");
        assert!(
            nodes.iter().any(|n| n.name() == "demo"),
            "the package clause survives"
        );
    }

    #[test]
    fn nothing_nested_in_a_body_is_a_declaration() {
        let nodes = parse(
            "package demo\n\nfunc F() {\n\tg := func() {}\n\ttype local struct{}\n\tconst c = 1\n\tvar v int\n\t_, _, _ = g, c, v\n}\n",
        );
        let names: Vec<(&str, &str)> = nodes.iter().map(|n| (n.kind(), n.name())).collect();
        assert_eq!(names, vec![("module", "demo"), ("function", "F")]);
    }
}
