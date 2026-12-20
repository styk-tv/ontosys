//! Comment runs, read from one tree-sitter parse of a blob: each run's
//! family, its position, and the declaration its position points at.

use super::delimiter::{docstring_text, run_text};
use super::syntax::{syntax, Syntax};
use crate::commands::Language;
use tree_sitter::{Node, Parser};

/// A language narratives read: the grammar its files parse with.
pub(crate) use crate::complexity::Grammar as Lang;

/// The language of a path when the build reads that language, by the
/// extension the build selects files by.
pub(crate) fn lang_of(path: &str, selected: &[Language]) -> Option<Lang> {
    let ext = std::path::Path::new(path).extension()?.to_str()?;
    selected.contains(&Language::from_extension(ext)?).then(|| Lang::for_path(path)).flatten()
}

/// What a comment token is by its syntax.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Family {
    Plain,
    OuterDoc,
    InnerDoc,
    Docstring,
}

/// Where a run sits; the first that holds, in this order.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Position {
    Doc,
    Trailing,
    InsideBody,
    AboveDeclaration,
    FileHeader,
    Elsewhere,
}

impl Position {
    /// The term's local name in the narratives vocabulary (`code:<name>`).
    pub(crate) fn local(self) -> &'static str {
        match self {
            Position::Doc => "Doc",
            Position::Trailing => "Trailing",
            Position::InsideBody => "InsideBody",
            Position::AboveDeclaration => "AboveDeclaration",
            Position::FileHeader => "FileHeader",
            Position::Elsewhere => "Elsewhere",
        }
    }
}

/// The declaration a run's position points at: its start line as the graph
/// states it, and its name.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Target {
    pub line: usize,
    pub name: Option<String>,
}

/// One run of comment tokens (or one docstring).
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Run {
    pub family: Family,
    pub position: Position,
    /// Bytes in the blob, the end exclusive; lines 1-based.
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_line: usize,
    pub end_line: usize,
    /// Each token's bytes in the blob.
    pub tokens: Vec<(usize, usize)>,
    /// The text without comment syntax, identities not yet replaced.
    pub text: String,
    /// For `Doc`, `AboveDeclaration` and a C field's or member's trailing
    /// comment: the declaration the rule points at.
    pub target: Option<Target>,
    /// For a doc or a C member's trailing comment whose declaration declares
    /// several names: the names after the first, which it documents too.
    pub also: Vec<Target>,
    /// An inner doc inside a `mod` body (else it is the file's).
    pub inner_of_mod: bool,
    /// The run, or its target, lies inside a parse error.
    pub in_error: bool,
}

/// A blob's runs in byte order, and whether it was not UTF-8.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct FileRuns {
    pub runs: Vec<Run>,
    pub lossy: bool,
}

/// The runs of a blob, parsed as written.
#[cfg(test)]
pub(crate) fn runs(lang: Lang, blob: &[u8]) -> FileRuns {
    runs_parsed(lang, blob, blob)
}

/// The runs of a blob, read from `parsed`, the text the graph's parser read:
/// the same length as `raw`, every byte offset holding (C's prepass blanks
/// macros and, on a re-parse, conditional lines). Texts and line tests come
/// from `raw`, the blob as written.
pub(crate) fn runs_parsed(lang: Lang, parsed: &[u8], raw: &[u8]) -> FileRuns {
    let lossy = std::str::from_utf8(raw).is_err();
    let raw = if raw.len() == parsed.len() { raw } else { parsed };
    // A byte order mark is no text: the parse starts after it, and every
    // byte offset is the blob's again on the way out.
    let bom = if parsed.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
    let file = File { lang, syn: syntax(lang), src: &parsed[bom..], text: &raw[bom..], lines: line_starts(&raw[bom..]) };
    let Some(tree) = parse(lang, file.src) else { return FileRuns { runs: Vec::new(), lossy } };
    let root = tree.root_node();
    let tokens = file.tokens(root);
    let runs = group(lang, &tokens).into_iter().map(|r| file.run(&tokens[r], root, bom)).collect();
    FileRuns { runs, lossy }
}

const COMMENTS: &[&str] = &["comment", "line_comment", "block_comment"];

/// The named children of a node that are not comments.
fn code(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.named_children(&mut c).filter(|k| !is_comment(*k)).collect()
}

/// A statement that binds a class attribute, as the graph reads one: an
/// assignment to a name (`x = 1`, `x: int`, `x: int = 1`).
fn is_class_attribute(stmt: Node) -> bool {
    stmt.kind() == "expression_statement"
        && stmt.named_child(0).is_some_and(|a| a.kind() == "assignment" && a.child_by_field_name("left").is_some_and(|l| l.kind() == "identifier"))
}

fn is_comment(n: Node) -> bool {
    COMMENTS.contains(&n.kind())
}

fn parse(lang: Lang, src: &[u8]) -> Option<tree_sitter::Tree> {
    let mut p = Parser::new();
    p.set_language(&lang.language()?).ok()?;
    p.parse(src, None)
}

/// Where each line starts.
fn line_starts(text: &[u8]) -> Vec<usize> {
    std::iter::once(0).chain(text.iter().enumerate().filter(|(_, &b)| b == b'\n').map(|(i, _)| i + 1)).collect()
}

fn is_blank(line: &[u8]) -> bool {
    line.iter().all(|c| c.is_ascii_whitespace())
}

/// Whether a line is an `#if`, `#ifdef` or `#ifndef` line, any spacing
/// around the `#`.
fn opens_guard(line: &[u8]) -> bool {
    line.trim_ascii_start().strip_prefix(b"#").is_some_and(|d| d.trim_ascii_start().starts_with(b"if"))
}

/// What the walk knows of a node's ancestors.
#[derive(Clone, Copy)]
struct Ctx<'t> {
    parent: Option<Node<'t>>,
    in_error: bool,
    /// The earliest line a function-like ancestor starts on.
    fn_row: Option<usize>,
    /// The innermost `mod` around it.
    module: Option<Node<'t>>,
}

/// One comment, or one docstring (its string tokens).
struct Token<'t> {
    node: Node<'t>,
    ctx: Ctx<'t>,
    /// Bytes in the parsed text, each without a final line ending.
    parts: Vec<(usize, usize)>,
    start_row: usize,
    end_row: usize,
    family: Family,
    block: bool,
    own_line: bool,
    /// The function or class a docstring opens, or the class attribute it
    /// follows.
    doc_of: Option<Node<'t>>,
}

struct File<'a> {
    lang: Lang,
    syn: &'static Syntax,
    src: &'a [u8],
    text: &'a [u8],
    lines: Vec<usize>,
}

impl<'a> File<'a> {
    /// Line `row` as written, without its line ending.
    fn line(&self, row: usize, of: &'a [u8]) -> &'a [u8] {
        let start = self.lines.get(row).copied().unwrap_or(of.len());
        let end = self.lines.get(row + 1).map_or(of.len(), |&n| n - 1);
        &of[start..end.max(start)]
    }

    fn own_line(&self, at: usize) -> bool {
        let start = self.text[..at].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
        is_blank(&self.text[start..at])
    }

    /// Every comment and docstring, in byte order.
    fn tokens<'t>(&self, root: Node<'t>) -> Vec<Token<'t>> {
        let mut out = Vec::new();
        let mut stack = vec![(root, Ctx { parent: None, in_error: false, fn_row: None, module: None })];
        while let Some((n, ctx)) = stack.pop() {
            if is_comment(n) {
                out.push(self.comment(n, ctx));
                continue;
            }
            if self.lang == Lang::Python {
                out.extend(self.docstrings(n, ctx));
            }
            let inner = Ctx {
                parent: Some(n),
                in_error: ctx.in_error || n.is_error() || n.is_missing(),
                fn_row: if self.syn.funcs.contains(&n.kind()) { Some(ctx.fn_row.map_or(n.start_position().row, |r| r.min(n.start_position().row))) } else { ctx.fn_row },
                module: if n.kind() == "mod_item" { Some(n) } else { ctx.module },
            };
            // a C function's type (a struct it defines) is no part of its body
            let ty = n.child_by_field_name("type").filter(|_| self.lang == Lang::C && self.syn.funcs.contains(&n.kind()));
            let mut c = n.walk();
            let kids: Vec<Node> = n.children(&mut c).collect();
            stack.extend(kids.into_iter().rev().map(|k| (k, if Some(k) == ty { Ctx { fn_row: ctx.fn_row, ..inner } } else { inner })));
        }
        out.sort_by_key(|t| t.parts[0].0);
        out
    }

    fn comment<'t>(&self, n: Node<'t>, ctx: Ctx<'t>) -> Token<'t> {
        let start = n.start_byte();
        let mut end = n.end_byte().min(self.text.len());
        while end > start && matches!(self.text[end - 1], b'\n' | b'\r') {
            end -= 1;
        }
        let bytes = &self.text[start..end];
        let start_row = n.start_position().row;
        Token {
            node: n,
            ctx,
            parts: vec![(start, end)],
            start_row,
            end_row: start_row + bytes.iter().filter(|&&b| b == b'\n').count(),
            family: family(self.lang, bytes),
            block: bytes.starts_with(b"/*"),
            own_line: self.own_line(start),
            doc_of: None,
        }
    }

    /// The docstrings of a module, class or function body, by Python's rule:
    /// its first statement, comments skipped, when that is a str literal
    /// alone, and in a class body each such statement right after a class
    /// attribute's assignment (an attribute docstring, as the graph reads
    /// it). Adjacent literals are one docstring and parentheses make no
    /// node; an f-string, a bytes literal or a tuple is none.
    fn docstrings<'t>(&self, holder: Node<'t>, ctx: Ctx<'t>) -> Vec<Token<'t>> {
        let doc_of = match holder.kind() {
            "module" => None,
            "block" => match holder.parent().filter(|p| matches!(p.kind(), "function_definition" | "class_definition")) {
                Some(p) => Some(p),
                None => return Vec::new(),
            },
            _ => return Vec::new(),
        };
        let stmts = code(holder);
        let mut out: Vec<Token<'t>> = stmts.first().and_then(|&s| self.docstring(s, holder, doc_of, ctx)).into_iter().collect();
        if doc_of.is_some_and(|p| p.kind() == "class_definition") {
            for pair in stmts.windows(2) {
                if is_class_attribute(pair[0]) {
                    out.extend(self.docstring(pair[1], holder, Some(pair[0]), ctx));
                }
            }
        }
        out
    }

    /// A statement as a docstring of `doc_of` (none for a module's), when it
    /// is a str literal alone.
    fn docstring<'t>(&self, first: Node<'t>, holder: Node<'t>, doc_of: Option<Node<'t>>, ctx: Ctx<'t>) -> Option<Token<'t>> {
        if first.kind() != "expression_statement" || first.children(&mut first.walk()).any(|k| k.kind() == ",") {
            return None;
        }
        let [mut value] = code(first)[..] else { return None };
        while value.kind() == "parenthesized_expression" {
            let [inner] = code(value)[..] else { return None };
            value = inner;
        }
        let parts = match value.kind() {
            "string" => vec![value],
            "concatenated_string" => code(value),
            _ => return None,
        };
        let is_str = |p: &Node| {
            let prefix = p.child(0).map_or(&b""[..], |s| &self.text[s.byte_range()]);
            p.kind() == "string" && !prefix.iter().any(|c| matches!(c.to_ascii_lowercase(), b'f' | b'b' | b't'))
        };
        if !parts.iter().all(is_str) {
            return None;
        }
        let (head, tail) = (parts[0], parts[parts.len() - 1]);
        Some(Token {
            node: first,
            ctx: Ctx { parent: Some(holder), ..ctx },
            parts: parts.iter().map(|p| (p.start_byte(), p.end_byte())).collect(),
            start_row: head.start_position().row,
            end_row: tail.end_position().row,
            family: Family::Docstring,
            block: false,
            own_line: self.own_line(head.start_byte()),
            doc_of,
        })
    }

    /// One run: its family, position, target and text.
    fn run(&self, toks: &[Token], root: Node, bom: usize) -> Run {
        let (first, last) = (&toks[0], &toks[toks.len() - 1]);
        let family = first.family;
        let inside_body = first.ctx.fn_row.is_some_and(|r| r < first.start_row);
        let mut inner_of_mod = false;
        let (position, target) = if family != Family::Docstring && !first.own_line && (self.code_before(first) || self.erased_before(first)) {
            (Position::Trailing, self.member_before(first))
        } else if family != Family::Plain {
            let target = match family {
                Family::Docstring => first.doc_of,
                Family::InnerDoc => {
                    inner_of_mod = first.ctx.module.is_some();
                    first.ctx.module
                }
                _ if self.lang == Lang::Rust => self.item_after(last),
                _ => self.decl_after(last, true),
            };
            (Position::Doc, target)
        } else if let Some(x) = (matches!(self.lang, Lang::Go | Lang::C) && !inside_body).then(|| self.go_c_doc(last)).flatten() {
            (Position::Doc, Some(x))
        } else if inside_body {
            (Position::InsideBody, None)
        } else if let Some(x) = self.decl_after(last, false) {
            (Position::AboveDeclaration, Some(x))
        } else if first.ctx.parent == Some(root) && root.named_child(0) == Some(first.node) {
            (Position::FileHeader, None)
        } else {
            (Position::Elsewhere, None)
        };
        let text_of = |&(s, e): &(usize, usize)| String::from_utf8_lossy(&self.text[s..e]).into_owned();
        let text = if family == Family::Docstring {
            first.parts.iter().map(|p| docstring_text(&text_of(p))).collect()
        } else {
            let parts: Vec<String> = toks.iter().map(|t| text_of(&t.parts[0])).collect();
            run_text(&parts.iter().map(String::as_str).collect::<Vec<_>>())
        };
        let tokens: Vec<(usize, usize)> = toks.iter().flat_map(|t| t.parts.iter().map(|&(s, e)| (s + bom, e + bom))).collect();
        let mut named = match (position, target) {
            (Position::Doc | Position::Trailing, Some(n)) => self.declared(n),
            (_, n) => n.map(|n| self.target(n)).into_iter().collect(),
        };
        let target = (!named.is_empty()).then(|| named.remove(0));
        Run {
            family,
            position,
            start_byte: tokens[0].0,
            end_byte: tokens[tokens.len() - 1].1,
            start_line: first.start_row + 1,
            end_line: last.end_row + 1,
            tokens,
            text,
            target,
            also: named,
            inner_of_mod,
            in_error: toks.iter().any(|t| t.ctx.in_error),
        }
    }

    /// Whether code ends on a comment's line before it (comments before it
    /// on the line do not count).
    fn code_before(&self, t: &Token) -> bool {
        let mut p = t.node.prev_sibling();
        while let Some(n) = p.filter(|n| is_comment(*n)) {
            p = n.prev_sibling();
        }
        p.is_some_and(|n| n.end_position().row == t.start_row)
    }

    /// Whether the parse did not see code before a comment on its line (a
    /// blanked directive or macro): the text before it differs as written.
    fn erased_before(&self, t: &Token) -> bool {
        let at = t.node.start_byte();
        let start = self.text[..at].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1);
        self.src[start..at] != self.text[start..at]
    }

    /// The C field, enum member or one-line file-scope variable a trailing
    /// comment follows on its line, as the graph reads them: the node right
    /// before the comment, past an enumerator's comma.
    fn member_before<'t>(&self, t: &Token<'t>) -> Option<Node<'t>> {
        let mut p = t.node.prev_sibling().filter(|_| self.lang == Lang::C)?;
        if p.kind() == "," {
            p = p.prev_sibling()?;
        }
        let member = matches!(p.kind(), "field_declaration" | "enumerator");
        let global = p.kind() == "declaration" && p.start_position().row == t.start_row && at_file_scope(p) && !declares_a_function(p);
        ((member || global) && p.end_position().row == t.start_row).then_some(p)
    }

    /// A Rust outer doc's item: the first node after it that is not a
    /// comment or an attribute (rustc's rule).
    fn item_after<'t>(&self, last: &Token<'t>) -> Option<Node<'t>> {
        // in a macro's body an outer attribute is tokens: `#` then `[...]`
        let token_attribute = |n: &Node| n.kind() == "token_tree" && n.prev_sibling().is_some_and(|h| h.kind() == "#") && n.child(0).is_some_and(|b| b.kind() == "[");
        let mut x = last.node.next_named_sibling();
        while let Some(n) = x.filter(|n| is_comment(*n) || self.syn.attrs.contains(&n.kind()) || token_attribute(n)) {
            x = n.next_named_sibling();
        }
        x
    }

    /// The declaration that starts on the line after a run, attribute or
    /// decorator lines between them allowed; `doc` takes the head's line
    /// alone (a JSDoc comment), else the declaration's start must follow
    /// the last attribute.
    fn decl_after<'t>(&self, last: &Token<'t>, doc: bool) -> Option<Node<'t>> {
        let mut x = last.node.next_named_sibling()?;
        if x.start_position().row != last.end_row + 1 {
            return None;
        }
        let mut row = None;
        while self.syn.attrs.contains(&x.kind()) {
            let below = x.end_position().row + 1;
            x = x.next_named_sibling()?;
            if x.start_position().row > below && !doc {
                return None;
            }
            row = Some(below);
        }
        if self.lang == Lang::Python && x.kind() == "block" {
            x = x.named_child(0)?;
        }
        let starts = doc || row.is_none_or(|r| x.start_position().row <= r);
        (self.syn.is_decl(x) && starts).then_some(x)
    }

    /// Go's and C's doc rule: the declaration right after the run (Go), or
    /// (C) after one blank line at most, through the opening lines of the
    /// guards the declaration opens, its head taking in the lines above it
    /// that the parse did not see and that are code as written.
    fn go_c_doc<'t>(&self, last: &Token<'t>) -> Option<Node<'t>> {
        let mut x = last.node.next_named_sibling()?;
        if self.lang == Lang::Go {
            return (self.syn.is_decl(x) && x.start_position().row == last.end_row + 1).then_some(x);
        }
        // A comment left on a line the re-parse blanked is no code.
        while is_comment(x) && self.blanked(x.start_position().row) {
            x = x.next_named_sibling()?;
        }
        // A run ending on the row its declaration starts on is that code's
        // trailing comment, never its doc, as the graph's C parser reads it.
        if x.start_position().row <= last.end_row {
            return None;
        }
        let mut guards = Vec::new();
        while matches!(x.kind(), "preproc_if" | "preproc_ifdef") {
            let cond = x.child_by_field_name(if x.kind() == "preproc_if" { "condition" } else { "name" })?;
            guards.push((x.start_position().row, cond.end_position().row));
            x = cond.next_named_sibling()?;
        }
        if !self.syn.is_decl(x) || self.include_guard(x) {
            return None;
        }
        let top = last.end_row + 1;
        let unseen = |row: usize| {
            let line = self.line(row, self.text);
            self.blanked(row) && !is_blank(line) && !line.trim_ascii_start().starts_with(b"#")
        };
        let mut row = x.start_position().row;
        while row > top && unseen(row - 1) {
            row -= 1;
        }
        let mut blank = false;
        while row > top {
            let above = row - 1;
            if let Some(&(open, _)) = guards.iter().find(|g| g.1 == above) {
                row = open;
            } else if self.blanked_guard(above) {
                row = above;
            } else if !blank && is_blank(self.line(above, self.text)) {
                (row, blank) = (above, true);
            } else {
                return None;
            }
        }
        Some(x)
    }

    /// Whether the graph's parse sees a row blank: blank as parsed, or, where
    /// a re-parse blanked a directive line or a line continuing one, nothing
    /// left of it but the comments it carried.
    fn blanked(&self, row: usize) -> bool {
        let (seen, line) = (self.line(row, self.src), self.line(row, self.text));
        let left = seen.trim_ascii_start();
        let directive = line.trim_ascii_start().starts_with(b"#") || row.checked_sub(1).is_some_and(|r| self.line(r, self.text).trim_ascii_end().ends_with(b"\\"));
        left.is_empty() || (seen != line && directive && (left.starts_with(b"//") || left.starts_with(b"/*")))
    }

    /// Whether a re-parse blanked an `#if` line.
    fn blanked_guard(&self, row: usize) -> bool {
        self.blanked(row) && opens_guard(self.line(row, self.text))
    }

    /// The names a documented declaration declares, each at the line the
    /// graph states it on: a Go group's members without a doc of their own,
    /// at their own lines; each name of a Go spec or field; each declarator
    /// of a C field, declaration or typedef, and the tagged type a C
    /// declaration defines. Any other declaration is itself.
    fn declared(&self, n: Node) -> Vec<Target> {
        let name = |m: Node, line_of: Node| Target { line: line_of.start_position().row + 1, name: Some(String::from_utf8_lossy(&self.text[m.byte_range()]).into_owned()) };
        let out: Vec<Target> = match (self.lang, n.kind()) {
            (Lang::Go, "const_declaration" | "var_declaration" | "type_declaration") => {
                let mut specs = kids(n);
                let list = specs.iter().find(|k| k.kind() == "var_spec_list").copied();
                let grouped = list.is_some() || specs.iter().any(|k| k.kind() == "(");
                if let Some(l) = list {
                    specs = kids(l);
                }
                specs.retain(|k| matches!(k.kind(), "const_spec" | "var_spec" | "type_spec" | "type_alias"));
                let own_doc = |s: &Node| s.prev_sibling().is_some_and(|c| is_comment(c) && c.end_position().row + 1 == s.start_position().row && self.own_line(c.start_byte()));
                specs.into_iter().filter(|s| !(grouped && own_doc(s))).flat_map(|s| go_names(s, self.text).into_iter().map(move |m| (m, if grouped { s } else { n }))).map(|(m, at)| name(m, at)).collect()
            }
            (Lang::Go, "const_spec" | "var_spec" | "type_spec" | "type_alias") => go_names(n, self.text).into_iter().map(|m| name(m, n)).collect(),
            (Lang::Go, "field_declaration") => go_names(n, self.text).into_iter().map(|m| name(m, m)).collect(),
            // one import per name the statement binds (a default, a namespace,
            // each specifier, a `require` clause), one for a bare import
            (Lang::JavaScript | Lang::TypeScript | Lang::Tsx, "import_statement") => {
                let bound = |k: Node| matches!(k.kind(), "identifier" | "namespace_import" | "import_specifier" | "import_require_clause");
                let clauses = kids(n).into_iter().filter(|k| matches!(k.kind(), "import_clause" | "import_require_clause"));
                let parts = clauses.flat_map(|k| if k.kind() == "import_clause" { kids(k).into_iter().flat_map(|p| if p.kind() == "named_imports" { kids(p) } else { vec![p] }).collect() } else { vec![k] });
                let count = parts.filter(|&p| bound(p)).count().max(1);
                vec![self.target(n); count]
            }
            // each name a `const`, `let` or `var` declares, exported or not, at
            // its own line; `{ a, b: c } = require("m")`, one import per name
            (Lang::JavaScript | Lang::TypeScript | Lang::Tsx, "lexical_declaration" | "variable_declaration" | "export_statement") => {
                let decl = if n.kind() == "export_statement" { n.child_by_field_name("declaration") } else { Some(n) };
                let decl = decl.filter(|d| matches!(d.kind(), "lexical_declaration" | "variable_declaration"));
                let required = |v: Node| v.kind() == "call_expression" && v.child_by_field_name("function").is_some_and(|f| &self.text[f.byte_range()] == b"require");
                let binds = |p: &Node| match p.kind() {
                    "shorthand_property_identifier_pattern" => true,
                    "pair_pattern" => p.child_by_field_name("key").is_some() && p.child_by_field_name("value").is_some_and(|v| v.kind() == "identifier"),
                    _ => false,
                };
                let mut out = Vec::new();
                let declarators: Vec<Node> = decl.into_iter().flat_map(kids).filter(|d| d.kind() == "variable_declarator").collect();
                let single = declarators.len() == 1;
                for d in declarators {
                    let (Some(m), value) = (d.child_by_field_name("name"), d.child_by_field_name("value")) else { continue };
                    match m.kind() {
                        "identifier" => out.push(name(m, m)),
                        // alone in its statement: beside another, its imports take no doc
                        "object_pattern" if single && value.is_some_and(required) => {
                            let line = d.parent().map_or(m, |l| l).start_position().row + 1;
                            out.extend(std::iter::repeat_n(Target { line, name: None }, kids(m).iter().filter(|k| binds(k)).count().max(1)));
                        }
                        _ => {}
                    }
                }
                out
            }
            (Lang::C, "field_declaration" | "declaration" | "type_definition") => {
                let ty = n.child_by_field_name("type");
                let body = ty.filter(|t| t.child_by_field_name("body").is_some());
                // a type defined in place is at its own line, a typedef's by its first name
                if let Some(t) = body.filter(|_| n.kind() == "type_definition") {
                    return vec![Target { line: t.start_position().row + 1, ..self.target(n) }];
                }
                let tagged = body.filter(|_| n.kind() == "declaration").and_then(|t| t.child_by_field_name("name").map(|m| name(m, t)));
                let mut c = n.walk();
                let names: Vec<Target> = tagged.into_iter().chain(n.children_by_field_name("declarator", &mut c).filter_map(|d| c_name(d)).map(|m| name(m, n))).collect();
                // a field that declares no name (a struct it defines in place) names nothing
                if n.kind() == "field_declaration" {
                    return names;
                }
                names
            }
            _ => Vec::new(),
        };
        if out.is_empty() { vec![self.target(n)] } else { out }
    }

    /// Whether `n` is an include guard's `#define NAME`: the line above it,
    /// as written, is `#ifndef NAME`. It is no declaration a comment documents.
    fn include_guard(&self, n: Node) -> bool {
        let define = matches!(n.kind(), "preproc_def" | "preproc_function_def");
        let (Some(name), Some(row)) = (n.child_by_field_name("name").filter(|_| define), n.start_position().row.checked_sub(1)) else { return false };
        let above = self.line(row, self.text).trim_ascii();
        let tested = above.strip_prefix(b"#").map(<[u8]>::trim_ascii_start).and_then(|d| d.strip_prefix(b"ifndef"));
        tested.is_some_and(|t| t.first().is_some_and(u8::is_ascii_whitespace) && t.trim_ascii() == &self.text[name.byte_range()])
    }

    /// A declaration's start line as the graph states it (the line of its
    /// name where the graph's parser starts there), and its name.
    fn target(&self, n: Node) -> Target {
        let decl = match n.kind() {
            "decorated_definition" => n.child_by_field_name("definition").unwrap_or(n),
            "export_statement" => n.child_by_field_name("declaration").unwrap_or(n),
            _ => n,
        };
        let name = name_of(decl);
        let at = match self.lang {
            Lang::Rust | Lang::JavaScript | Lang::TypeScript | Lang::Tsx => name.unwrap_or(decl),
            _ => decl,
        };
        Target { line: at.start_position().row + 1, name: name.map(|m| String::from_utf8_lossy(&self.text[m.byte_range()]).into_owned()) }
    }
}

/// A declaration's name node: its `name`; a declaration list's first
/// declarator's; an assignment's target; or the innermost C declarator.
fn name_of(n: Node) -> Option<Node> {
    if let Some(name) = n.child_by_field_name("name") {
        return Some(name);
    }
    match n.kind() {
        "lexical_declaration" | "variable_declaration" | "type_declaration" | "const_declaration" | "var_declaration" => n.named_child(0).and_then(name_of),
        "package_clause" => n.named_child(0),
        "expression_statement" => n.named_child(0)?.child_by_field_name("left").filter(|l| l.kind() == "identifier"),
        _ => c_name(n).filter(|d| *d != n),
    }
}

/// A node's children, named or not.
fn kids(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.children(&mut c).collect()
}

/// The names a Go spec or field declares, `_` aside (a spec's `name` field
/// holds its commas too).
fn go_names<'t>(n: Node<'t>, text: &[u8]) -> Vec<Node<'t>> {
    let mut c = n.walk();
    let names: Vec<Node<'t>> = n.children_by_field_name("name", &mut c).collect();
    names.into_iter().filter(|m| m.is_named() && &text[m.byte_range()] != b"_").collect()
}

/// Whether a C declaration is at file scope as the graph walks it: in the
/// translation unit, through conditionals, `extern "C"` and errors.
fn at_file_scope(n: Node) -> bool {
    let mut up = n.parent();
    while let Some(a) = up.filter(|a| matches!(a.kind(), "preproc_ifdef" | "preproc_if" | "preproc_else" | "preproc_elif" | "preproc_elifdef" | "linkage_specification" | "declaration_list" | "ERROR")) {
        up = a.parent();
    }
    up.is_some_and(|a| a.kind() == "translation_unit")
}

/// Whether a C declaration declares a function (a prototype, the graph's
/// `contains_kind` on each declarator), which no trailing comment documents.
fn declares_a_function(n: Node) -> bool {
    let mut c = n.walk();
    let any = n.children_by_field_name("declarator", &mut c).any(|d| {
        let inner = if d.kind() == "init_declarator" { d.child_by_field_name("declarator").unwrap_or(d) } else { d };
        crate::lang_c::contains_kind(inner, "function_declarator")
    });
    any
}

/// A C declarator's name: its innermost identifier, or the name an unknown
/// macro before the type left in parentheses (the graph's `misread_name`).
fn c_name(d: Node) -> Option<Node> {
    let mut d = d;
    // `(*name)` in a function pointer's declarator has no field name
    while let Some(inner) = d.child_by_field_name("declarator").or_else(|| d.named_child(0).filter(|_| d.kind() == "parenthesized_declarator")) {
        if let Some(name) = (d.kind() == "function_declarator").then(|| crate::lang_c::misread_name(d)).flatten() {
            return Some(name);
        }
        d = inner;
    }
    matches!(d.kind(), "identifier" | "field_identifier" | "type_identifier").then_some(d)
}

/// A comment's family by its syntax.
fn family(lang: Lang, t: &[u8]) -> Family {
    let doc_block = t.starts_with(b"/**") && t != b"/**/";
    match lang {
        Lang::Rust if (t.starts_with(b"///") && !t.starts_with(b"////")) || (doc_block && !t.starts_with(b"/***")) => Family::OuterDoc,
        Lang::Rust if t.starts_with(b"//!") || t.starts_with(b"/*!") => Family::InnerDoc,
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx if doc_block => Family::OuterDoc,
        _ => Family::Plain,
    }
}

/// Tokens into runs: each token on its own line, on the line after the one
/// before, of one family and one parent node. A trailing comment and a
/// docstring are runs of one, and so is a block comment except in Go and C.
fn group(lang: Lang, toks: &[Token]) -> Vec<std::ops::Range<usize>> {
    let blocks_join = matches!(lang, Lang::Go | Lang::C);
    let mut out: Vec<std::ops::Range<usize>> = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        let joins = i > 0 && {
            let p = &toks[i - 1];
            t.own_line
                && p.own_line
                && t.family == p.family
                && t.family != Family::Docstring
                && t.start_row == p.end_row + 1
                && (blocks_join || !(t.block || p.block))
                && t.ctx.parent == p.ctx.parent
        };
        match out.last_mut() {
            Some(run) if joins => run.end = i + 1,
            _ => out.push(i..i + 1),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use Family::*;
    use Position::*;

    /// Each run as (position, family, first line, last line, target line).
    fn summary(f: &FileRuns) -> Vec<(Position, Family, usize, usize, Option<usize>)> {
        f.runs.iter().map(|r| (r.position, r.family, r.start_line, r.end_line, r.target.as_ref().map(|t| t.line))).collect()
    }

    fn texts(f: &FileRuns) -> Vec<&str> {
        f.runs.iter().map(|r| r.text.as_str()).collect()
    }

    fn errors(f: &FileRuns) -> Vec<usize> {
        f.runs.iter().filter(|r| r.in_error).map(|r| r.start_line).collect()
    }

    const RUST: &str = "\
// header
//! file doc

/// a
// plain
#[x]
/// b
struct S {
    /// field
    f: u8, // trailing
}

// one

// two
// two, second line
#[derive(Debug)]
mod m {
    //! mod doc
    fn h() {
        // inside
        let c = || {
            // nested
        };
    }
}
";

    #[test]
    fn rust_runs_their_positions_and_targets() {
        let f = runs(Lang::Rust, RUST.as_bytes());
        assert_eq!(
            summary(&f),
            [
                (FileHeader, Plain, 1, 1, None),
                (Doc, InnerDoc, 2, 2, None),
                (Doc, OuterDoc, 4, 4, Some(8)),
                (Elsewhere, Plain, 5, 5, None),
                (Doc, OuterDoc, 7, 7, Some(8)),
                (Doc, OuterDoc, 9, 9, Some(10)),
                (Trailing, Plain, 10, 10, None),
                (Elsewhere, Plain, 13, 13, None),
                (AboveDeclaration, Plain, 15, 16, Some(18)),
                (Doc, InnerDoc, 19, 19, Some(18)),
                (InsideBody, Plain, 21, 21, None),
                (InsideBody, Plain, 23, 23, None),
            ]
        );
        assert_eq!(texts(&f)[8], "two\ntwo, second line");
        let two = &f.runs[8];
        assert_eq!(two.tokens.iter().map(|&(s, e)| &RUST[s..e]).collect::<Vec<_>>(), ["// two", "// two, second line"]);
        assert_eq!((&RUST[two.start_byte..two.end_byte]), "// two\n// two, second line");
        assert_eq!(f.runs.iter().map(|r| r.inner_of_mod).collect::<Vec<_>>(), [false, false, false, false, false, false, false, false, false, true, false, false]);
        assert_eq!(f.runs[2].target, Some(Target { line: 8, name: Some("S".into()) }));
        assert_eq!(f.runs[9].target.as_ref().unwrap().name.as_deref(), Some("m"));
        assert!(errors(&f).is_empty());
        assert!(!f.lossy);
    }

    #[test]
    fn rust_docs_reach_their_item_across_plain_comments_and_attributes() {
        let f = runs(Lang::Rust, b"/// a\n// plain\n#[x]\n/// b\nstruct S;\n");
        let docs: Vec<_> = f.runs.iter().filter(|r| r.family == Family::OuterDoc).map(|r| (r.start_line, r.target.as_ref().map(|t| t.line))).collect();
        assert_eq!(docs, [(1, Some(5)), (4, Some(5))]);
        assert_eq!(f.runs.iter().find(|r| r.family == Family::Plain).unwrap().position, Position::Elsewhere);
    }

    #[test]
    fn rust_block_comments_are_runs_of_one_and_families_never_join() {
        let f = runs(Lang::Rust, b"/** a */\n/// b\n// c\n/* d */\n/**/\n/*** e */\n//// f\nfn g() {}\n");
        assert_eq!(
            summary(&f),
            [
                (Doc, OuterDoc, 1, 1, Some(8)),
                (Doc, OuterDoc, 2, 2, Some(8)),
                (Elsewhere, Plain, 3, 3, None),
                (Elsewhere, Plain, 4, 4, None),
                (Elsewhere, Plain, 5, 5, None),
                (Elsewhere, Plain, 6, 6, None),
                (AboveDeclaration, Plain, 7, 7, Some(8)),
            ]
        );
        assert_eq!(texts(&f), ["a ", "b", "c", "d ", "", "* e ", "/ f"]);
    }

    const PYTHON: &str = "\
#!/usr/bin/env python
# header
\"\"\"Module doc.\"\"\"
import os

# above f
@deco
def f():
    \"\"\"F doc.\"\"\"
    x = 1  # trailing
    # inside
    def g():
        # nested
        return 2
    return x

# one

# two
class C:
    # above m
    def m(self):
        pass
";

    #[test]
    fn python_runs_their_positions_and_targets() {
        let f = runs(Lang::Python, PYTHON.as_bytes());
        assert_eq!(
            summary(&f),
            [
                (FileHeader, Plain, 1, 2, None),
                (Doc, Docstring, 3, 3, None),
                (AboveDeclaration, Plain, 6, 6, Some(8)),
                (Doc, Docstring, 9, 9, Some(8)),
                (Trailing, Plain, 10, 10, None),
                (InsideBody, Plain, 11, 11, None),
                (InsideBody, Plain, 13, 13, None),
                (Elsewhere, Plain, 17, 17, None),
                (AboveDeclaration, Plain, 19, 19, Some(20)),
                (AboveDeclaration, Plain, 21, 21, Some(22)),
            ]
        );
        assert_eq!(texts(&f)[..4], ["!/usr/bin/env python\nheader", "Module doc.", "above f", "F doc."]);
        assert_eq!(f.runs[3].target.as_ref().unwrap().name.as_deref(), Some("f"));
        assert!(errors(&f).is_empty());
    }

    #[test]
    fn python_docstrings_follow_pythons_rule() {
        let src = "def a():\n    \"x\" \"y\"\ndef b():\n    (\"\"\"p\"\"\")\ndef c():\n    f\"no\"\ndef d():\n    b\"no\"\ndef e():\n    \"no\",\ndef g():\n    x = 1\n    \"no\"\n";
        let f = runs(Lang::Python, src.as_bytes());
        assert_eq!(summary(&f), [(Doc, Docstring, 2, 2, Some(1)), (Doc, Docstring, 4, 4, Some(3))]);
        assert_eq!(texts(&f), ["xy", "p"]);
        assert_eq!(f.runs[0].tokens.len(), 2, "adjacent literals are one docstring of two tokens");
    }

    /// Each name a run's rule points at, with the line the graph states it on.
    fn named(r: &Run) -> Vec<(usize, &str)> {
        r.target.iter().chain(&r.also).map(|t| (t.line, t.name.as_deref().unwrap_or("-"))).collect()
    }

    /// A doc of a declaration of several names documents each of them, as
    /// the graph gives each the doc: a Go group's members without a doc of
    /// their own, at their own lines; `var E, F`; `x, y int`; C's `int a, b`.
    #[test]
    fn a_doc_of_a_declaration_of_several_names_names_each() {
        let go = "package p\n\n// Limits.\nconst (\n\tA = 1\n\t// B doc\n\tB = 2\n\tC, D = 3, 4\n)\n\n// E and F.\nvar E, F int\n\ntype S struct {\n\t// x and y\n\tx, y int\n}\n\n// Vars.\nvar (\n\tV = 1\n\t// W doc\n\tW = 2\n)\n";
        let f = runs(Lang::Go, go.as_bytes());
        let got: Vec<(usize, Vec<(usize, &str)>)> = f.runs.iter().map(|r| (r.start_line, named(r))).collect();
        assert_eq!(got, [(3, vec![(5, "A"), (8, "C"), (8, "D")]), (6, vec![(7, "B")]), (11, vec![(12, "E"), (12, "F")]), (15, vec![(16, "x"), (16, "y")]), (19, vec![(21, "V")]), (22, vec![(23, "W")])], "a grouped var, as a grouped const");
        let c = "struct s {\n  int a, b; /* a and b */\n  /* c and d */\n  char *c, d[2];\n};\n/* g and h */\nint g, h = 1;\n/* T and U */\ntypedef int T, *U;\n";
        let f = runs(Lang::C, c.as_bytes());
        let got: Vec<(Position, Vec<(usize, &str)>)> = f.runs.iter().map(|r| (r.position, named(r))).collect();
        assert_eq!(got, [(Trailing, vec![(2, "a"), (2, "b")]), (Doc, vec![(4, "c"), (4, "d")]), (Doc, vec![(7, "g"), (7, "h")]), (Doc, vec![(9, "T"), (9, "U")])]);
        let f = runs(Lang::C, b"/* E. */\ntypedef /* x */\n  enum E { A } E_t;\n/* S. */\nstatic\nstruct S { int a; } s;\n");
        let got: Vec<(Position, Vec<(usize, &str)>)> = f.runs.iter().map(|r| (r.position, named(r))).collect();
        assert_eq!(got, [(Doc, vec![(3, "E_t")]), (Trailing, vec![]), (Doc, vec![(6, "S"), (5, "s")])], "a type defined in place, at its own line");
        let f = runs(Lang::C, b"struct f {\n  /* R. */\n  long (*read)(void);\n};\n");
        assert_eq!(named(&f.runs[0]), [(3, "read")], "a function pointer's name, through its parentheses");
        let f = runs(Lang::C, b"/* Top. */\nLUA_API int (lua_gettop) (lua_State *L);\n");
        assert_eq!(named(&f.runs[0]), [(2, "lua_gettop")], "a prototype's name in parentheses after an unknown macro");
    }

    /// A comment trailing an enumerator past its comma documents it, and so
    /// does one trailing a variable declared on one line at file scope; a
    /// declaration over several lines, a prototype or a local takes none.
    #[test]
    fn a_trailing_comment_names_an_enumerator_past_its_comma_and_a_one_line_global() {
        let src = "enum op {\n  OP_MOVE,/*\tA B\t*/\n  OP_LOADI, /* A sBx */\n  OP_LAST /* last */\n};\nstatic int pipe_fds[2];   /* Pipe used to wake */\nstatic int a = 1, b; /* a and b */\nstatic const char *names[] = {\n  \"x\"\n}; /* names */\nint f(void); /* not a variable */\nvoid g(void) {\n  int x; /* local */\n}\n#ifdef X\nstatic int y; /* y */\n#endif\n";
        let f = runs(Lang::C, src.as_bytes());
        let got: Vec<_> = f.runs.iter().map(|r| (r.position, r.start_line, named(r))).collect();
        assert_eq!(
            got,
            [
                (Trailing, 2, vec![(2, "OP_MOVE")]),
                (Trailing, 3, vec![(3, "OP_LOADI")]),
                (Trailing, 4, vec![(4, "OP_LAST")]),
                (Trailing, 6, vec![(6, "pipe_fds")]),
                (Trailing, 7, vec![(7, "a"), (7, "b")]),
                (Trailing, 10, vec![]),
                (Trailing, 11, vec![]),
                (Trailing, 13, vec![]),
                (Trailing, 16, vec![(16, "y")]),
            ]
        );
    }

    #[test]
    fn a_class_attributes_docstring_documents_the_attribute() {
        let src = "class C:\n    \"\"\"C doc.\"\"\"\n    x: int = 1\n    \"\"\"X doc.\"\"\"\n    y = 2\n    # between\n    (\"Y\" \" doc.\")\n    z = 3\n    f\"no\"\n    a.b = 4\n    \"no\"\n    \"no\"\nv = 5\n\"no\"\n";
        let f = runs(Lang::Python, src.as_bytes());
        assert_eq!(summary(&f), [(Doc, Docstring, 2, 2, Some(1)), (Doc, Docstring, 4, 4, Some(3)), (Elsewhere, Plain, 6, 6, None), (Doc, Docstring, 7, 7, Some(5))]);
        assert_eq!(texts(&f), ["C doc.", "X doc.", "between", "Y doc."]);
        let names: Vec<Option<&str>> = f.runs.iter().map(|r| r.target.as_ref().and_then(|t| t.name.as_deref())).collect();
        assert_eq!(names, [Some("C"), Some("x"), None, Some("y")]);
    }

    const GO: &str = "\
//go:build linux

// Package p is doc.
package p

// A is one.
// Still A.

// B starts here.
type B struct {
\t// F doc
\tF int // trailing
}

const (
\t// X doc
\tX = 1
)

func f() {
\t// inside
\tg := func() {
\t\t// nested
\t}
\t_ = g
}
/* block */
// line
var V = 1
";

    #[test]
    fn go_runs_their_positions_and_targets() {
        let f = runs(Lang::Go, GO.as_bytes());
        assert_eq!(
            summary(&f),
            [
                (FileHeader, Plain, 1, 1, None),
                (Doc, Plain, 3, 3, Some(4)),
                (Elsewhere, Plain, 6, 7, None),
                (Doc, Plain, 9, 9, Some(10)),
                (Doc, Plain, 11, 11, Some(12)),
                (Trailing, Plain, 12, 12, None),
                (Doc, Plain, 16, 16, Some(17)),
                (InsideBody, Plain, 21, 21, None),
                (InsideBody, Plain, 23, 23, None),
                (Doc, Plain, 27, 28, Some(29)),
            ]
        );
        assert_eq!(texts(&f)[0], "go:build linux");
        assert_eq!(texts(&f)[9], "block \nline", "a block and a line comment join, as Go groups them");
        assert_eq!(f.runs[3].target.as_ref().unwrap().name.as_deref(), Some("B"));
        assert!(errors(&f).is_empty());
    }

    const C: &str = "\
/* header */

#include <x.h>

/* proto doc */
int f(int);

/* def doc */

int f(int a) {
  /* inside */
  return a;
}

// guarded
#ifdef X
static int g;
#endif

struct S {
  int a; /* a trailing */
  /* b doc */
  int b;
};
enum E { A, /* A trailing */ B /* B trailing */ };
// one
// two


int z;
";

    #[test]
    fn c_runs_their_positions_and_targets() {
        let f = runs(Lang::C, C.as_bytes());
        assert_eq!(
            summary(&f),
            [
                (FileHeader, Plain, 1, 1, None),
                (Doc, Plain, 5, 5, Some(6)),
                (Doc, Plain, 8, 8, Some(10)),
                (InsideBody, Plain, 11, 11, None),
                (Doc, Plain, 15, 15, Some(17)),
                (Trailing, Plain, 21, 21, Some(21)),
                (Doc, Plain, 22, 22, Some(23)),
                (Trailing, Plain, 25, 25, Some(25)),
                (Trailing, Plain, 25, 25, Some(25)),
                (Elsewhere, Plain, 26, 27, None),
            ]
        );
        let names: Vec<_> = f.runs.iter().map(|r| r.target.as_ref().and_then(|t| t.name.as_deref())).collect();
        assert_eq!(names, [None, Some("f"), Some("f"), None, Some("g"), Some("a"), Some("b"), Some("A"), Some("B"), None]);
        assert!(errors(&f).is_empty());
    }

    /// A struct a function's type defines is no part of its body.
    #[test]
    fn a_struct_in_a_function_type_is_outside_its_body() {
        let f = runs(Lang::C, b"struct p {\n  /* across */\n  int x;\n} make(void) {\n  /* inside */\n  return (struct p){0};\n}\n");
        assert_eq!(summary(&f), [(Doc, Plain, 2, 2, Some(3)), (InsideBody, Plain, 5, 5, None)]);
    }

    /// A doc of a field that declares no name (a struct it defines in place)
    /// names nothing: the graph gives the doc to nothing.
    #[test]
    fn a_doc_of_a_field_naming_nothing_names_nothing() {
        assert_eq!(summary(&runs(Lang::C, b"struct o {\n  /* N. */\n  struct n { int a; };\n  int b;\n};\n")), [(Doc, Plain, 2, 2, None)]);
    }

    #[test]
    fn c_docs_reach_through_guards_and_the_head_the_parse_did_not_see() {
        let nested = runs(Lang::C, b"/* d */\n#if A && \\\n    B\n#ifdef C\nint k;\n#endif\n#endif\n");
        assert_eq!(summary(&nested), [(Doc, Plain, 1, 1, Some(5))]);
        let raw = b"/* doc */\nNOINLINE\nstatic int f(void) { return 0; }\n";
        let parsed = b"/* doc */\n        \nstatic int f(void) { return 0; }\n";
        assert_eq!(summary(&runs_parsed(Lang::C, parsed, raw)), [(Doc, Plain, 1, 1, Some(3))], "an erased attribute macro is the head");
        let raw = b"/* doc */\n#if A\nint k;\n#endif\n";
        let parsed = b"/* doc */\n     \nint k;\n      \n";
        assert_eq!(summary(&runs_parsed(Lang::C, parsed, raw)), [(Doc, Plain, 1, 1, Some(3))], "a blanked guard line is walked");
        let raw = b"int a;\n#ifdef X /* x */\n#endif /* y */\nint k;\n";
        let parsed = b"int a;\n         /* x */\n       /* y */\nint k;\n";
        assert_eq!(summary(&runs_parsed(Lang::C, parsed, raw)), [(Trailing, Plain, 2, 2, None), (Trailing, Plain, 3, 3, None)], "a comment after a blanked directive trails it");
        let raw = b"int a;\n// D\n#ifdef W // [\n#  define X 1\n#endif // ]\n";
        let parsed = b"int a;\n// D\n         // [\n#  define X 1\n       // ]\n";
        assert_eq!(summary(&runs_parsed(Lang::C, parsed, raw)), [(Doc, Plain, 2, 2, Some(4)), (Trailing, Plain, 3, 3, None), (Trailing, Plain, 5, 5, None)], "and the doc walk passes it, as it passes the blanked guard");
        let raw = b"int a;\n// D\n#if A /* a */ \\\n  && B /* b */\nint k;\n#endif\n";
        let parsed = b"int a;\n// D\n      /* a */  \n       /* b */\nint k;\n      \n";
        assert_eq!(summary(&runs_parsed(Lang::C, parsed, raw)), [(Doc, Plain, 2, 2, Some(5)), (Trailing, Plain, 3, 3, None), (Trailing, Plain, 4, 4, None)], "so does a line continuing it");
        let two_blank = runs(Lang::C, b"int a;\n/* doc */\n\n\nint k;\n");
        assert_eq!(summary(&two_blank), [(Elsewhere, Plain, 2, 2, None)]);
        let directive = runs(Lang::C, b"int a;\n/* doc */\n#include \"y.h\"\nint k;\n");
        assert_eq!(summary(&directive), [(Elsewhere, Plain, 2, 2, None)], "any other directive ends the run");
        let define = runs(Lang::C, b"int a;\n/* doc */\n#define X 1\n");
        assert_eq!(summary(&define), [(Doc, Plain, 2, 2, Some(3))], "a macro is a declaration");
        let first_inside = runs(Lang::C, b"int a;\n/* outer */\n#ifdef X\n/* inner */\nint k;\n#endif\n");
        assert_eq!(summary(&first_inside), [(Elsewhere, Plain, 2, 2, None), (Doc, Plain, 4, 4, Some(5))]);
        let same_line = runs(Lang::C, b"int a;\n/* doc */\n/* implicit */ int k;\n");
        assert_eq!(summary(&same_line), [(Elsewhere, Plain, 2, 3, None)], "a run that ends on its declaration's line documents nothing, as the graph reads it");
        let guard = runs(Lang::C, b"/* hdr */\n#ifndef T_H\n#define T_H\n/* m */\n#define M 1\n#endif\n");
        assert_eq!(summary(&guard), [(FileHeader, Plain, 1, 1, None), (Doc, Plain, 4, 4, Some(5))], "an include guard's define documents nothing");
        let guard = runs(Lang::C, b"int a;\n/* s */\n#ifndef S\n#define S(x) #x\n#endif\n");
        assert_eq!(summary(&guard), [(Elsewhere, Plain, 2, 2, None)], "nor does a function-like one");
    }

    const TS: &str = "\
// header

/** Doc. */
@Component({})
export class A {
  // above m
  @Input() m(): void {
    // inside
    const f = () => {
      // nested
    };
  }
  x = 1; // trailing
}
/** fn doc */
export function g() {}
// one

// two
function h() {}
";

    fn ts_summary() -> Vec<(Position, Family, usize, usize, Option<usize>)> {
        vec![
            (FileHeader, Plain, 1, 1, None),
            (Doc, OuterDoc, 3, 3, Some(5)),
            (AboveDeclaration, Plain, 6, 6, Some(7)),
            (InsideBody, Plain, 8, 8, None),
            (InsideBody, Plain, 10, 10, None),
            (Trailing, Plain, 13, 13, None),
            (Doc, OuterDoc, 15, 15, Some(16)),
            (Elsewhere, Plain, 17, 17, None),
            (AboveDeclaration, Plain, 19, 19, Some(20)),
        ]
    }

    #[test]
    fn typescript_runs_their_positions_and_targets() {
        let f = runs(Lang::TypeScript, TS.as_bytes());
        assert_eq!(summary(&f), ts_summary());
        let names: Vec<_> = f.runs.iter().filter_map(|r| r.target.as_ref().and_then(|t| t.name.as_deref())).collect();
        assert_eq!(names, ["A", "m", "g", "h"]);
        assert!(errors(&f).is_empty());
        assert_eq!(summary(&runs(Lang::Tsx, TS.as_bytes())), ts_summary(), "TSX reads the same");
    }

    #[test]
    fn javascript_runs_their_positions_and_targets() {
        let js = TS.replace("(): void", "()");
        let f = runs(Lang::JavaScript, js.as_bytes());
        assert_eq!(summary(&f), ts_summary());
        assert!(errors(&f).is_empty());
    }

    #[test]
    fn only_code_before_a_comment_on_its_line_makes_it_trailing() {
        let f = runs(Lang::Rust, b"fn f() {\n    let x = 1; /* a */ // b\n}\n/* c */ /* d */\nfn g() {}\n");
        assert_eq!(
            summary(&f),
            [(Trailing, Plain, 2, 2, None), (Trailing, Plain, 2, 2, None), (Elsewhere, Plain, 4, 4, None), (AboveDeclaration, Plain, 4, 4, Some(5))],
            "a comment after a comment that starts its line is not trailing"
        );
    }

    #[test]
    fn a_blank_line_after_an_attribute_parts_a_comment_from_its_declaration() {
        let f = runs(Lang::Rust, b"fn a() {}\n// c\n#[x]\n\nfn f() {}\n// d\n#[x]\nfn g() {}\n// e\n#[x]\n\n#[y]\nfn h() {}\n");
        assert_eq!(summary(&f), [(Elsewhere, Plain, 2, 2, None), (AboveDeclaration, Plain, 6, 6, Some(8)), (Elsewhere, Plain, 9, 9, None)]);
    }

    #[test]
    fn a_doc_comment_away_from_its_declaration_has_no_target() {
        let f = runs(Lang::TypeScript, b"let a = 1;\n/** far */\n\nfunction h() {}\n");
        assert_eq!(summary(&f), [(Doc, OuterDoc, 2, 2, None)]);
        let f = runs(Lang::Rust, b"struct S {\n    a: u8,\n    /// last\n}\n");
        assert_eq!(summary(&f), [(Doc, OuterDoc, 3, 3, None)]);
    }

    #[test]
    fn a_comment_inside_a_syntax_error_says_so() {
        for (lang, src, line) in [
            (Lang::Rust, "impl {\n    // in error\n    fn\n}\n", 2),
            (Lang::Python, "class C(:\n    # in error\n    )\n", 2),
            (Lang::Go, "package p\n\nfunc f() {\n\tx := )\n\t// in error\n\t)\n}\n", 5),
            (Lang::C, "int broken( {\n  /* in error */\n}\n", 2),
            (Lang::JavaScript, "function broken( {\n  // in error\n}\n", 2),
            (Lang::TypeScript, "class X {\n  m(: void {\n    // in error\n  }\n}\n", 3),
        ] {
            let f = runs(lang, src.as_bytes());
            assert_eq!(errors(&f), [line], "{lang:?}");
        }
    }

    #[test]
    fn lossy_and_bom_blobs() {
        let plain = b"/// a\nstruct S;\n".to_vec();
        let with_bom = [b"\xEF\xBB\xBF".as_slice(), &plain].concat();
        let (a, b) = (runs(Lang::Rust, &plain), runs(Lang::Rust, &with_bom));
        assert_eq!(summary(&b), summary(&a), "lines shift by none");
        assert_eq!(texts(&b), texts(&a));
        assert_eq!((b.runs[0].start_byte, b.runs[0].tokens[0].0), (a.runs[0].start_byte + 3, a.runs[0].tokens[0].0 + 3), "bytes are the blob's");
        assert!(!b.lossy);
        let latin = runs(Lang::Rust, b"// caf\xE9\nfn f() {}\n");
        assert!(latin.lossy);
        assert_eq!(summary(&latin), [(AboveDeclaration, Plain, 1, 1, Some(2))]);
        assert_eq!(texts(&latin), ["caf\u{FFFD}"]);
    }

    #[test]
    fn a_crlf_blob_keeps_its_lines() {
        let f = runs(Lang::Rust, b"/// a\r\n/// b\r\nstruct S;\r\n");
        assert_eq!(summary(&f), [(Doc, OuterDoc, 1, 2, Some(3))]);
        assert_eq!(texts(&f), ["a\nb"]);
    }

    #[test]
    fn a_language_is_read_when_the_build_reads_it() {
        let all = [Language::Rust, Language::Python, Language::TypeScript, Language::JavaScript, Language::C, Language::Go];
        assert_eq!(lang_of("web/a.tsx", &all), Some(Lang::Tsx));
        assert_eq!(lang_of("web/a.ts", &all), Some(Lang::TypeScript));
        assert_eq!(lang_of("src/x.H", &all), Some(Lang::C));
        assert_eq!(lang_of("x.rs", &[Language::Python]), None);
        assert_eq!(lang_of(".rs", &all), None, "a dot file has no extension");
        assert_eq!(lang_of("README.md", &all), None);
    }
}
