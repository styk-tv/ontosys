//! The checker's own count of a file's comments: a plain tree-sitter walk
//! that finds every comment token and docstring, groups them into runs and
//! places each run by the position rules. It is written apart from the
//! extractor; the two share tree-sitter, the node-kind tables and the names
//! of families and positions, nothing else.

use super::runs::{Family, Lang, Position};
use super::syntax::{syntax, Syntax};
use std::collections::BTreeSet;
use tree_sitter::{Node, Parser};

/// One run as the counter finds it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Counted {
    /// Bytes in the blob, the end exclusive; lines 1-based.
    pub start_byte: usize,
    pub end_byte: usize,
    pub start_line: usize,
    pub end_line: usize,
    /// Each token's bytes: a comment, or one literal of a docstring.
    pub tokens: Vec<(usize, usize)>,
    pub family: Family,
    pub position: Position,
    /// A token lies inside a parse error.
    pub in_error: bool,
    /// The run belongs to the file itself: a module docstring, or an inner
    /// doc outside every `mod`.
    pub at_top: bool,
    /// For a Go or C doc: the line of the declaration it sits above.
    pub doc_line: Option<usize>,
    /// For a C trailing comment right after a field or enum member on its
    /// line: that member's name (empty when it has none) and first line. For
    /// a Python attribute docstring: the class attribute's name and line.
    pub after_member: Option<(String, usize)>,
    /// For a docstring of a function or class: the line its `def` or
    /// `class` starts on.
    pub owner_line: Option<usize>,
    /// For a Go or C doc, or a C member's trailing comment, of a declaration
    /// that names what it declares (a Go group's members, a C field's or
    /// variable's declarators): each name, and the line the graph states it
    /// on. Empty for one whose start line is its whole name (a function).
    pub declares: Vec<(String, usize)>,
}

/// A file's runs, and the rows (0-based) its gap rules read.
pub(crate) struct Count {
    pub runs: Vec<Counted>,
    /// Rows an attribute or decorator covers.
    pub attribute_rows: BTreeSet<usize>,
    /// The rows of C's opening conditional lines (`#if`, `#ifdef`, `#ifndef`).
    pub conditional_rows: BTreeSet<usize>,
}

/// One comment token or docstring as the walk finds it.
struct Tok<'t> {
    node: Node<'t>,
    parts: Vec<(usize, usize)>,
    first_row: usize,
    last_row: usize,
    family: Family,
    block: bool,
    /// Nothing but whitespace before it on its line.
    alone: bool,
    in_error: bool,
    at_top: bool,
    /// For an attribute docstring: the class attribute's name and line.
    member: Option<(String, usize)>,
}

const COMMENT_KINDS: [&str; 3] = ["comment", "line_comment", "block_comment"];

/// The runs of a blob, parsed from `parsed` (the text the graph's parser
/// read, the same length as `raw`) and read from `raw`.
pub(crate) fn count(lang: Lang, parsed: &[u8], raw: &[u8]) -> Count {
    let raw = if raw.len() == parsed.len() { raw } else { parsed };
    let bom = if parsed.starts_with(b"\xEF\xBB\xBF") { 3 } else { 0 };
    let (src, text) = (&parsed[bom..], &raw[bom..]);
    let mut out = Count { runs: Vec::new(), attribute_rows: BTreeSet::new(), conditional_rows: BTreeSet::new() };
    let Some(tree) = parse(lang, src) else { return out };
    let syn = syntax(lang);
    let mut toks: Vec<Tok> = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        if COMMENT_KINDS.contains(&n.kind()) {
            toks.push(comment(lang, n, text));
            continue;
        }
        if matches!(n.kind(), "attribute_item" | "decorator") {
            out.attribute_rows.extend(n.start_position().row..=end_row(n));
        }
        // in a macro's body an outer attribute is tokens: `#` then `[...]`
        if let Some(hash) = (lang == Lang::Rust && n.kind() == "token_tree").then(|| n.prev_sibling()).flatten().filter(|p| p.kind() == "#") {
            if n.child(0).is_some_and(|b| b.kind() == "[") {
                out.attribute_rows.extend(hash.start_position().row..=end_row(n));
            }
        }
        if lang == Lang::C && matches!(n.kind(), "preproc_if" | "preproc_ifdef") {
            let head = n.child_by_field_name("condition").or_else(|| n.child_by_field_name("name"));
            out.conditional_rows.extend(n.start_position().row..=head.map_or(n.start_position().row, |h| h.end_position().row));
        }
        if lang == Lang::Python {
            toks.extend(docstring(n, text));
        }
        let mut c = n.walk();
        let kids: Vec<Node> = n.children(&mut c).collect();
        stack.extend(kids.into_iter().rev());
    }
    toks.sort_by_key(|t| t.parts[0].0);
    let file = File { lang, syn, src, text, rows: row_starts(text), root: tree.root_node() };
    let mut i = 0;
    while i < toks.len() {
        let mut j = i + 1;
        while j < toks.len() && joins(lang, &toks[j - 1], &toks[j]) {
            j += 1;
        }
        out.runs.push(file.place(&toks, i..j, bom));
        i = j;
    }
    out
}

fn parse(lang: Lang, src: &[u8]) -> Option<tree_sitter::Tree> {
    let mut p = Parser::new();
    p.set_language(&lang.language()?).ok()?;
    p.parse(src, None)
}

/// The last row a node's text is on (a node ending at column 0 ends on the
/// row before).
fn end_row(n: Node) -> usize {
    let end = n.end_position();
    if end.column == 0 && end.row > n.start_position().row { end.row - 1 } else { end.row }
}

fn in_error(n: Node) -> bool {
    let mut at = Some(n);
    while let Some(x) = at {
        if x.is_error() || x.is_missing() {
            return true;
        }
        at = x.parent();
    }
    false
}

/// Only whitespace between the start of `at`'s line and `at`.
fn alone(text: &[u8], at: usize) -> bool {
    let line = text[..at].iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1);
    text[line..at].iter().all(u8::is_ascii_whitespace)
}

fn comment<'t>(lang: Lang, n: Node<'t>, text: &[u8]) -> Tok<'t> {
    let start = n.start_byte();
    let bytes = &text[start..n.end_byte().min(text.len())];
    let bytes = &bytes[..bytes.len() - bytes.iter().rev().take_while(|b| matches!(b, b'\n' | b'\r')).count()];
    let starts = |p: &[u8]| bytes.starts_with(p);
    let family = match lang {
        Lang::Rust if (starts(b"///") && !starts(b"////")) || (starts(b"/**") && !starts(b"/***") && bytes != b"/**/") => Family::OuterDoc,
        Lang::Rust if starts(b"//!") || starts(b"/*!") => Family::InnerDoc,
        Lang::JavaScript | Lang::TypeScript | Lang::Tsx if starts(b"/**") && bytes != b"/**/" => Family::OuterDoc,
        _ => Family::Plain,
    };
    let first_row = n.start_position().row;
    let mut module = n.parent();
    while let Some(m) = module.filter(|m| m.kind() != "mod_item") {
        module = m.parent();
    }
    Tok {
        node: n,
        parts: vec![(start, start + bytes.len())],
        first_row,
        last_row: first_row + bytes.iter().filter(|&&b| b == b'\n').count(),
        family,
        block: starts(b"/*"),
        alone: alone(text, start),
        in_error: in_error(n),
        at_top: module.is_none(),
        member: None,
    }
}

/// The row the function or class whose body a docstring opens starts on;
/// none for a module's.
fn owner_row(n: Node) -> Option<usize> {
    let mut up = n.parent();
    while let Some(a) = up {
        if matches!(a.kind(), "function_definition" | "class_definition") {
            return Some(a.start_position().row);
        }
        up = a.parent();
    }
    None
}

/// A Python docstring, by the language's rule: the first statement of a
/// module, or of a function's or class's body, comments aside, when that
/// statement is a str literal and nothing else (adjacent literals are one,
/// and parentheses around it change nothing), or such a statement right
/// after a class attribute. An f-string, a t-string, a bytes literal or a
/// tuple is not one.
fn docstring<'t>(stmt: Node<'t>, text: &[u8]) -> Option<Tok<'t>> {
    if stmt.kind() != "expression_statement" {
        return None;
    }
    let holder = stmt.parent()?;
    let body = holder.kind() == "module" || (holder.kind() == "block" && holder.parent().is_some_and(|p| matches!(p.kind(), "function_definition" | "class_definition")));
    let mut before = stmt.prev_named_sibling();
    while let Some(b) = before.filter(|b| COMMENT_KINDS.contains(&b.kind())) {
        before = b.prev_named_sibling();
    }
    // In a class body, the statement after an assignment to a name is that
    // class attribute's docstring.
    let in_class = holder.parent().is_some_and(|p| p.kind() == "class_definition");
    let member = before.filter(|_| in_class).and_then(|b| {
        let assign = b.named_child(0).filter(|a| b.kind() == "expression_statement" && a.kind() == "assignment")?;
        let name = assign.child_by_field_name("left").filter(|l| l.kind() == "identifier")?;
        Some((String::from_utf8_lossy(&text[name.byte_range()]).into_owned(), name.start_position().row + 1))
    });
    if !body || (before.is_some() && member.is_none()) {
        return None;
    }
    let code = |n: Node<'t>| {
        let mut c = n.walk();
        n.named_children(&mut c).filter(|k| !COMMENT_KINDS.contains(&k.kind())).collect::<Vec<_>>()
    };
    let mut c = stmt.walk();
    if stmt.children(&mut c).any(|k| k.kind() == ",") {
        return None;
    }
    let [mut value] = code(stmt)[..] else { return None };
    while value.kind() == "parenthesized_expression" {
        let [inner] = code(value)[..] else { return None };
        value = inner;
    }
    let literals = if value.kind() == "concatenated_string" { code(value) } else { vec![value] };
    let plain = |l: &Node| {
        let lead = &text[l.start_byte()..l.end_byte()];
        let prefix = &lead[..lead.iter().position(|b| matches!(b, b'"' | b'\'')).unwrap_or(lead.len())];
        l.kind() == "string" && !prefix.iter().any(|b| matches!(b.to_ascii_lowercase(), b'f' | b't' | b'b'))
    };
    if !literals.iter().all(plain) {
        return None;
    }
    let (first, last) = (literals[0], literals[literals.len() - 1]);
    Some(Tok {
        node: stmt,
        parts: literals.iter().map(|l| (l.start_byte(), l.end_byte())).collect(),
        first_row: first.start_position().row,
        last_row: last.end_position().row,
        family: Family::Docstring,
        block: false,
        alone: alone(text, first.start_byte()),
        in_error: in_error(stmt),
        at_top: holder.kind() == "module",
        member,
    })
}

/// Whether `next` continues the run `prev` ends: one family (never a
/// docstring), one parent, each alone on its line, `next` on the line after
/// `prev` ends; block comments join only in Go and C.
fn joins(lang: Lang, prev: &Tok, next: &Tok) -> bool {
    prev.family == next.family
        && next.family != Family::Docstring
        && prev.alone
        && next.alone
        && next.first_row == prev.last_row + 1
        && (matches!(lang, Lang::Go | Lang::C) || !(prev.block || next.block))
        && prev.node.parent() == next.node.parent()
}

/// What placing a run reads: the language, its tables, the parsed and the
/// written text, where each row starts, and the tree.
struct File<'f> {
    lang: Lang,
    syn: &'static Syntax,
    src: &'f [u8],
    text: &'f [u8],
    rows: Vec<usize>,
    root: Node<'f>,
}

impl File<'_> {
    /// A row's bytes in `t`, its newline included.
    fn row<'t>(&self, r: usize, t: &'t [u8]) -> &'t [u8] {
        let start = self.rows.get(r).copied().unwrap_or(t.len());
        &t[start..self.rows.get(r + 1).copied().unwrap_or(t.len())]
    }

    /// A run and where it sits, the first position that holds.
    fn place(&self, toks: &[Tok], run: std::ops::Range<usize>, bom: usize) -> Counted {
        let (first, last) = (&toks[run.start], &toks[run.end - 1]);
        let at = first.parts[0].0;
        let line_start = self.rows[first.first_row];
        // the comments before the run on its line (a docstring is code)
        let mut on_line: Vec<(usize, usize)> = Vec::new();
        for t in toks[..run.start].iter().rev() {
            if t.parts[t.parts.len() - 1].1 <= line_start {
                break;
            }
            if t.family != Family::Docstring {
                on_line.extend(t.parts.iter().copied());
            }
        }
        let code_before = (line_start..at).any(|i| !self.text[i].is_ascii_whitespace() && !on_line.iter().any(|&(s, e)| s <= i && i < e));
        let mut up = first.node.parent();
        let mut in_body = false;
        while let Some(a) = up {
            // in a C function's type (a struct it defines) is not in its body
            let in_type = a.child_by_field_name("type").is_some_and(|t| self.lang == Lang::C && t.start_byte() <= at && at < t.end_byte());
            in_body |= self.syn.funcs.contains(&a.kind()) && a.start_position().row < first.first_row && !in_type;
            up = a.parent();
        }
        let doc_decl = if matches!(self.lang, Lang::Go | Lang::C) && !in_body { self.go_c_doc(last) } else { None };
        let doc_row = doc_decl.map(|d| d.start_position().row);
        let position = if first.family != Family::Docstring && code_before {
            Position::Trailing
        } else if first.family != Family::Plain || doc_row.is_some() {
            Position::Doc
        } else if in_body {
            Position::InsideBody
        } else if self.above_declaration(last) {
            Position::AboveDeclaration
        } else if first.node.parent() == Some(self.root) && self.root.named_child(0) == Some(first.node) {
            Position::FileHeader
        } else {
            Position::Elsewhere
        };
        let member = (self.lang == Lang::C && position == Position::Trailing).then(|| self.trailed(first.node, first.first_row)).flatten();
        let after_member = member.map(|m| (member_name(m, self.text), m.start_position().row + 1)).or_else(|| first.member.clone());
        let documented = if position == Position::Doc { doc_decl.or_else(|| self.js_declaration(last)) } else { member };
        let declares = documented.map(|d| self.declares(d)).unwrap_or_default();
        // a C field that declares no name (a struct it defines in place) names nothing
        let names_nothing = self.lang == Lang::C && position == Position::Doc && declares.is_empty() && doc_decl.is_some_and(|d| d.kind() == "field_declaration");
        let tokens: Vec<(usize, usize)> = toks[run.clone()].iter().flat_map(|t| t.parts.iter().map(|&(s, e)| (s + bom, e + bom))).collect();
        Counted {
            start_byte: tokens[0].0,
            end_byte: tokens[tokens.len() - 1].1,
            start_line: first.first_row + 1,
            end_line: last.last_row + 1,
            tokens,
            family: first.family,
            position,
            in_error: toks[run].iter().any(|t| t.in_error),
            at_top: first.at_top,
            doc_line: doc_row.map(|row| row + 1).filter(|_| !names_nothing),
            after_member,
            owner_line: (first.family == Family::Docstring && first.member.is_none()).then(|| owner_row(first.node)).flatten().map(|row| row + 1),
            declares,
        }
    }

    /// A JavaScript or TypeScript `const`, `let` or `var` declaration, or
    /// one exported, starting on the line after `last`.
    fn js_declaration<'t>(&self, last: &Tok<'t>) -> Option<Node<'t>> {
        if !matches!(self.lang, Lang::JavaScript | Lang::TypeScript | Lang::Tsx) {
            return None;
        }
        let next = last.node.next_named_sibling().filter(|n| n.start_position().row == last.last_row + 1)?;
        let decl = if next.kind() == "export_statement" { next.child_by_field_name("declaration")? } else { next };
        matches!(decl.kind(), "lexical_declaration" | "variable_declaration").then_some(decl)
    }

    /// Whether the node after `last` (attributes and decorators passed, each
    /// on the line after the one before) is a declaration starting on the
    /// next line. In Python a comment above a class's first statement sits
    /// before the class's block, so the block's first statement is read.
    fn above_declaration(&self, last: &Tok) -> bool {
        let mut row = last.last_row;
        let Some(mut next) = last.node.next_named_sibling() else { return false };
        while self.syn.attrs.contains(&next.kind()) && next.start_position().row == row + 1 {
            row = end_row(next);
            let Some(n) = next.next_named_sibling() else { return false };
            next = n;
        }
        if self.lang == Lang::Python && next.kind() == "block" {
            let Some(n) = next.named_child(0) else { return false };
            next = n;
        }
        self.syn.is_decl(next) && next.start_position().row == row + 1
    }

    /// The row of the declaration a Go or C run documents, by the
    /// language's rule. Go: it starts on the line after the run. C: its head
    /// (with the lines directly above it that the graph's parser did not
    /// see, macros it erased) starts on the line after the run, or after one
    /// blank line, and opening conditional lines between are looked through.
    fn go_c_doc<'t>(&self, last: &Tok<'t>) -> Option<Node<'t>> {
        let mut next = last.node.next_named_sibling()?;
        if self.lang == Lang::Go {
            return (self.syn.is_decl(next) && next.start_position().row == last.last_row + 1).then_some(next);
        }
        // a comment left on a line the re-parse blanked is no code
        while next.kind() == "comment" && self.unparsed(next.start_position().row) {
            next = next.next_named_sibling()?;
        }
        let mut through: Vec<usize> = Vec::new();
        while matches!(next.kind(), "preproc_if" | "preproc_ifdef") {
            let head = next.child_by_field_name("condition").or_else(|| next.child_by_field_name("name"))?;
            through.extend(next.start_position().row..=head.end_position().row);
            next = head.next_named_sibling()?;
        }
        if !self.syn.is_decl(next) || next.start_position().row <= last.last_row || self.guard_define(next) {
            return None;
        }
        let blank = |b: &[u8]| b.iter().all(u8::is_ascii_whitespace);
        let unseen = |r: usize| self.unparsed(r) && !blank(self.row(r, self.text)) && !self.row(r, self.text).trim_ascii_start().starts_with(b"#");
        let mut head = next.start_position().row;
        while head > last.last_row + 1 && unseen(head - 1) {
            head -= 1;
        }
        let between: Vec<usize> = (last.last_row + 1..head).filter(|&r| !through.contains(&r) && !self.blanked_guard(r)).collect();
        (between.len() <= 1 && between.iter().all(|&r| blank(self.row(r, self.text)))).then_some(next)
    }

    /// The names a declaration declares, each with the line the graph states
    /// it on. Go: a group's specs that have no comment right above them (the
    /// others have their own doc), each spec's names at its line (a lone
    /// spec's at the declaration's); a field's names at theirs. C: a field's,
    /// a declaration's or a bodiless typedef's declarators, and the tagged
    /// type a declaration defines, at the declaration's line.
    fn declares<'t>(&self, d: Node<'t>) -> Vec<(String, usize)> {
        let word = |n: Node| String::from_utf8_lossy(&self.text[n.byte_range()]).into_owned();
        let names = |n: Node<'t>| -> Vec<Node<'t>> {
            let mut c = n.walk();
            let all: Vec<Node<'t>> = n.children_by_field_name("name", &mut c).collect();
            all.into_iter().filter(|m| m.is_named() && &self.text[m.byte_range()] != b"_").collect()
        };
        let mut out = Vec::new();
        match (self.lang, d.kind()) {
            (Lang::Go, "const_declaration" | "var_declaration" | "type_declaration") => {
                let mut c = d.walk();
                let children: Vec<Node> = d.children(&mut c).collect();
                let list = children.iter().find(|k| k.kind() == "var_spec_list");
                let group = list.is_some() || children.iter().any(|k| k.kind() == "(");
                let specs: Vec<Node> = match list {
                    Some(l) => {
                        let mut lc = l.walk();
                        l.children(&mut lc).collect()
                    }
                    None => children.clone(),
                };
                for spec in specs.into_iter().filter(|k| matches!(k.kind(), "const_spec" | "var_spec" | "type_spec" | "type_alias")) {
                    let commented = spec.prev_sibling().is_some_and(|p| COMMENT_KINDS.contains(&p.kind()) && end_row(p) + 1 == spec.start_position().row && alone(self.text, p.start_byte()));
                    if group && commented {
                        continue;
                    }
                    let row = if group { spec.start_position().row } else { d.start_position().row };
                    out.extend(names(spec).into_iter().map(|m| (word(m), row + 1)));
                }
            }
            (Lang::Go, "const_spec" | "var_spec" | "type_spec" | "type_alias") => out.extend(names(d).into_iter().map(|m| (word(m), d.start_position().row + 1))),
            (Lang::Go, "field_declaration") => out.extend(names(d).into_iter().map(|m| (word(m), m.start_position().row + 1))),
            // each name at its line; a destructured `require` alone in its statement, one import
            // per name, at the statement's
            (Lang::JavaScript | Lang::TypeScript | Lang::Tsx, _) => {
                let mut c = d.walk();
                let declarators: Vec<Node> = d.named_children(&mut c).filter(|v| v.kind() == "variable_declarator").collect();
                let alone = declarators.len() == 1;
                for v in declarators {
                    let Some(m) = v.child_by_field_name("name") else { continue };
                    let required = v.child_by_field_name("value").is_some_and(|x| x.kind() == "call_expression" && x.child_by_field_name("function").is_some_and(|f| &self.text[f.byte_range()] == b"require"));
                    if m.kind() == "identifier" {
                        out.push((word(m), m.start_position().row + 1));
                    } else if m.kind() == "object_pattern" && required && alone {
                        let mut pc = m.walk();
                        let bound = m.named_children(&mut pc).filter(|p| match p.kind() {
                            "shorthand_property_identifier_pattern" => true,
                            "pair_pattern" => p.child_by_field_name("key").is_some() && p.child_by_field_name("value").is_some_and(|x| x.kind() == "identifier"),
                            _ => false,
                        });
                        out.extend(std::iter::repeat_n((String::new(), d.start_position().row + 1), bound.count().max(1)));
                    }
                }
            }
            (Lang::C, "field_declaration" | "declaration" | "type_definition" | "function_definition") => {
                let body = d.child_by_field_name("type").filter(|t| t.child_by_field_name("body").is_some());
                let row = d.start_position().row + 1;
                // a type defined in place is stated at its own line
                let type_row = body.map(|t| t.start_position().row + 1);
                if d.kind() == "declaration" {
                    out.extend(body.and_then(|t| t.child_by_field_name("name")).map(|m| (word(m), type_row.unwrap_or(row))));
                }
                let mut c = d.walk();
                for decl in d.children_by_field_name("declarator", &mut c) {
                    let mut at = decl;
                    loop {
                        // a function's declarator right inside another's is an unknown
                        // macro's misreading of `MACRO T (name) (…)`: the name is the
                        // inner one's lone parameter, a bare type
                        if let Some(named) = self.misread(at) {
                            at = named;
                            break;
                        }
                        // `(*name)`: a function pointer's parentheses name no field
                        let inner = if at.kind() == "parenthesized_declarator" { at.named_child(0) } else { at.child_by_field_name("declarator") };
                        let Some(inner) = inner else { break };
                        at = inner;
                    }
                    if matches!(at.kind(), "identifier" | "field_identifier" | "type_identifier") {
                        out.push((word(at), row));
                    }
                }
                // a typedef that defines its type in place states that type, by its first name
                if let Some(t) = type_row.filter(|_| d.kind() == "type_definition") {
                    out.truncate(1);
                    out.iter_mut().for_each(|n| n.1 = t);
                }
            }
            _ => {}
        }
        out
    }

    /// What a C comment trailing code on `row` documents: the field or enum
    /// member just before it (past an enumerator's comma), or a variable
    /// declared on that one line at file scope; one that names nothing (an
    /// anonymous struct, a name an erased macro blanked) is none.
    fn trailed<'t>(&self, comment: Node<'t>, row: usize) -> Option<Node<'t>> {
        let before = comment.prev_sibling()?;
        let p = if before.kind() == "," { before.prev_sibling()? } else { before };
        let member = matches!(p.kind(), "field_declaration" | "enumerator");
        // the graph reads globals in the translation unit, through conditionals,
        // `extern "C"` and errors; a declarator that is a function's makes a prototype
        let mut up = p.parent();
        while let Some(a) = up.filter(|a| matches!(a.kind(), "preproc_ifdef" | "preproc_if" | "preproc_else" | "preproc_elif" | "preproc_elifdef" | "linkage_specification" | "declaration_list" | "ERROR")) {
            up = a.parent();
        }
        let top = up.is_some_and(|a| a.kind() == "translation_unit");
        let mut c = p.walk();
        let function = p.children_by_field_name("declarator", &mut c).any(|d| {
            let mut at = Some(d);
            while let Some(x) = at.filter(|x| x.kind() != "function_declarator") {
                at = x.child_by_field_name("declarator");
            }
            at.is_some()
        });
        let variable = p.kind() == "declaration" && p.start_position().row == row && top && !function;
        ((member || variable) && end_row(p) == row && !member_name(p, self.text).is_empty()).then_some(p)
    }

    /// The name in `MACRO T (name) (…)` that the parse misread as a function
    /// returning a function: `d` holds a function declarator directly, and
    /// that one's only parameter is a type with no declarator.
    fn misread<'t>(&self, d: Node<'t>) -> Option<Node<'t>> {
        let inner = d.child_by_field_name("declarator").filter(|i| d.kind() == "function_declarator" && i.kind() == "function_declarator")?;
        let mut c = inner.child_by_field_name("parameters")?.walk();
        let params: Vec<Node<'t>> = inner.child_by_field_name("parameters")?.named_children(&mut c).filter(|p| !COMMENT_KINDS.contains(&p.kind())).collect();
        let [only] = params[..] else { return None };
        let bare = only.kind() == "parameter_declaration" && only.child_by_field_name("declarator").is_none();
        only.child_by_field_name("type").filter(|t| bare && t.kind() == "type_identifier")
    }

    /// A row the graph's parse reads as blank: blank in the parsed text, or a
    /// directive line (or one a backslash continues) a re-parse blanked, of
    /// which the parsed text keeps only comments.
    fn unparsed(&self, r: usize) -> bool {
        let (parsed, written) = (self.row(r, self.src), self.row(r, self.text));
        let rest = parsed.trim_ascii_start();
        if rest.is_empty() {
            return true;
        }
        let continued = r > 0 && self.row(r - 1, self.text).trim_ascii_end().last() == Some(&b'\\');
        let in_directive = written.trim_ascii_start().first() == Some(&b'#') || continued;
        parsed != written && in_directive && (rest.starts_with(b"/*") || rest.starts_with(b"//"))
    }

    /// A conditional line a re-parse blanked: `#if…` as written.
    fn blanked_guard(&self, r: usize) -> bool {
        let line = self.row(r, self.text).trim_ascii_start();
        self.unparsed(r) && line.first() == Some(&b'#') && line[1..].trim_ascii_start().starts_with(b"if")
    }

    /// An include guard's define: `#define NAME` (or `NAME(…)`) right below
    /// `#ifndef NAME`.
    fn guard_define(&self, n: Node) -> bool {
        let row = n.start_position().row;
        if !matches!(n.kind(), "preproc_def" | "preproc_function_def") || row == 0 {
            return false;
        }
        let words: Vec<&[u8]> = self.row(row - 1, self.text).split(|b| b.is_ascii_whitespace() || *b == b'#').filter(|w| !w.is_empty()).collect();
        let starts_hash = self.row(row - 1, self.text).trim_ascii_start().first() == Some(&b'#');
        starts_hash && n.child_by_field_name("name").is_some_and(|name| words[..] == [&b"ifndef"[..], &self.text[name.byte_range()]])
    }
}

/// Where each row of `text` starts.
fn row_starts(text: &[u8]) -> Vec<usize> {
    std::iter::once(0).chain(text.iter().enumerate().filter(|(_, &b)| b == b'\n').map(|(i, _)| i + 1)).collect()
}

/// A C field's or enum member's name: the enumerator's name, or the field's
/// innermost declarator identifier.
fn member_name(m: Node, text: &[u8]) -> String {
    let mut at = m.child_by_field_name("name").or_else(|| m.child_by_field_name("declarator"));
    while let Some(n) = at {
        if matches!(n.kind(), "identifier" | "field_identifier") {
            return String::from_utf8_lossy(&text[n.byte_range()]).into_owned();
        }
        at = n.child_by_field_name("declarator").or_else(|| n.named_child(0));
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use Family::*;
    use Position::*;

    /// Each run as (position, family, first line, last line).
    fn runs(lang: Lang, src: &str) -> Vec<(Position, Family, usize, usize)> {
        count(lang, src.as_bytes(), src.as_bytes()).runs.iter().map(|r| (r.position, r.family, r.start_line, r.end_line)).collect()
    }

    #[test]
    fn families_follow_the_comment_syntax() {
        let rust = runs(Lang::Rust, "/// a\nfn a() {}\n//// b\nfn b() {}\n//! c\n/** d */\nfn d() {}\n/*** e */\nfn e() {}\n/**/\nfn f() {}\n/*! g */\n");
        let families: Vec<Family> = rust.iter().map(|r| r.1).collect();
        assert_eq!(families, [OuterDoc, Plain, InnerDoc, OuterDoc, Plain, Plain, InnerDoc]);
        for lang in [Lang::JavaScript, Lang::TypeScript, Lang::Tsx] {
            assert_eq!(runs(lang, "/** a */\nfunction a() {}\n/**/\nfunction b() {}\n// c\n").iter().map(|r| r.1).collect::<Vec<_>>(), [OuterDoc, Plain, Plain]);
        }
        assert_eq!(runs(Lang::Go, "package p\n/** a */\nfunc A() {}\n")[0].1, Plain);
    }

    #[test]
    fn runs_join_lines_of_one_family_and_parent() {
        assert_eq!(runs(Lang::Rust, "// a\n// b\n/// c\n/// d\nfn f() {}\n"), [(FileHeader, Plain, 1, 2), (Doc, OuterDoc, 3, 4)]);
        assert_eq!(runs(Lang::Rust, "/* a */\n/* b */\nfn f() {}\n"), [(FileHeader, Plain, 1, 1), (AboveDeclaration, Plain, 2, 2)], "blocks stand alone in Rust");
        assert_eq!(runs(Lang::C, "/* a */\n/* b */\nint f(void);\n"), [(Doc, Plain, 1, 2)], "and join in C");
        assert_eq!(runs(Lang::Rust, "fn f() {\n    let x = 1; // a\n    // b\n}\n"), [(Trailing, Plain, 2, 2), (InsideBody, Plain, 3, 3)]);
        assert_eq!(runs(Lang::Rust, "fn f() {\n    // a\n}\n// b\n"), [(InsideBody, Plain, 2, 2), (Elsewhere, Plain, 4, 4)], "one parent");
        assert_eq!(runs(Lang::Rust, "// a\n\n// b\n"), [(FileHeader, Plain, 1, 1), (Elsewhere, Plain, 3, 3)], "the next line");
    }

    #[test]
    fn positions_take_the_first_that_holds() {
        let src = "fn f() {\n    let x = 1; /* a */ // b\n}\n/* c */ /* d */\nfn g() {}\n";
        assert_eq!(runs(Lang::Rust, src), [(Trailing, Plain, 2, 2), (Trailing, Plain, 2, 2), (Elsewhere, Plain, 4, 4), (AboveDeclaration, Plain, 4, 4)]);
        let attrs = "fn a() {}\n// c\n#[x]\n#[y]\nfn f() {}\n// d\n#[x]\n\nfn g() {}\nfn h() { /// e\n}\n";
        assert_eq!(runs(Lang::Rust, attrs), [(AboveDeclaration, Plain, 2, 2), (Elsewhere, Plain, 6, 6), (Trailing, OuterDoc, 10, 10)]);
        assert_eq!(runs(Lang::Rust, "fn f() {\n    /// d\n    let x = 1;\n}\n// e\n"), [(Doc, OuterDoc, 2, 2), (Elsewhere, Plain, 5, 5)], "a doc in a body is a doc");
        assert_eq!(runs(Lang::Rust, "fn f() {}\n// e"), [(Elsewhere, Plain, 2, 2)], "nothing after it");
        let ts = "@Component({})\n// a\n@Input()\nexport class A {}\n";
        assert_eq!(runs(Lang::TypeScript, ts), [(AboveDeclaration, Plain, 2, 2)]);
        assert_eq!(runs(Lang::TypeScript, "let a = 1;\n// b\n@Input()\n"), [(Elsewhere, Plain, 2, 2)], "no declaration after the decorator");
    }

    #[test]
    fn python_docstrings_follow_pythons_rule() {
        let src = "\"\"\"mod\"\"\"  # t\n\ndef f():\n    # c\n    \"a\" \"b\"\n\nclass C:\n    (\"\"\"c\"\"\")\n    # above\n    def m(self):\n        x = 1\n        \"not\"\n";
        let all = runs(Lang::Python, src);
        assert_eq!(all, [(Doc, Docstring, 1, 1), (Trailing, Plain, 1, 1), (InsideBody, Plain, 4, 4), (Doc, Docstring, 5, 5), (Doc, Docstring, 8, 8), (AboveDeclaration, Plain, 9, 9)]);
        let c = count(Lang::Python, src.as_bytes(), src.as_bytes());
        assert_eq!(c.runs.iter().map(|r| r.at_top).collect::<Vec<_>>(), [true, true, true, false, false, true]);
        assert_eq!(c.runs[3].tokens.len(), 2, "adjacent literals are one docstring");
        for none in ["f\"x\"\n", "b\"x\"\n", "t\"x\"\n", "\"a\", \"b\"\n", "(\"a\", \"b\")\n", "\"a\" f\"b\"\n", "x = 1\n\"late\"\n"] {
            assert!(runs(Lang::Python, none).is_empty(), "{none:?}");
        }
        let after_comment = "# c\n\"\"\"Mod.\"\"\"\n";
        assert!(runs(Lang::Python, after_comment).contains(&(Doc, Docstring, 2, 2)), "comments before a module's first statement are passed over");
        let decorated = "@d\n# c\n@e\ndef f(): pass\n";
        let c = count(Lang::Python, decorated.as_bytes(), decorated.as_bytes());
        assert_eq!(c.attribute_rows, [0, 2].into(), "a decorator's row, not the one its newline ends on");
        assert_eq!(runs(Lang::Python, "class C:\n    # a\n    x = 1\n    # b\n"), [(AboveDeclaration, Plain, 2, 2), (Elsewhere, Plain, 4, 4)]);
    }

    #[test]
    fn a_class_attributes_docstring_names_the_attribute() {
        let src = "class C:\n    x: int = 1\n    \"\"\"X.\"\"\"\n    y = 2\n    # c\n    \"Y.\"\n    a.b = 3\n    \"no\"\n    z = 4\n    b\"no\"\ndef f():\n    w = 5\n    \"no\"\n";
        let c = count(Lang::Python, src.as_bytes(), src.as_bytes());
        let got: Vec<_> = c.runs.iter().map(|r| (r.position, r.family, r.start_line, r.after_member.clone(), r.owner_line)).collect();
        let named = |n: &str, l| Some((n.to_string(), l));
        assert_eq!(got, [(Doc, Docstring, 3, named("x", 2), None), (Elsewhere, Plain, 5, None, None), (Doc, Docstring, 6, named("y", 4), None)]);
    }

    #[test]
    fn go_docs_touch_their_declaration() {
        let src = "// p\npackage p\n\n// A\nfunc A() {\n\t// in\n}\n// gap\n\nfunc B() {}\n";
        assert_eq!(runs(Lang::Go, src), [(Doc, Plain, 1, 1), (Doc, Plain, 4, 4), (InsideBody, Plain, 6, 6), (Elsewhere, Plain, 8, 8)]);
        let c = count(Lang::Go, src.as_bytes(), src.as_bytes());
        assert_eq!(c.runs.iter().map(|r| r.doc_line).collect::<Vec<_>>(), [Some(2), Some(5), None, None]);
    }

    #[test]
    fn c_docs_allow_one_blank_line_and_look_through_guards() {
        let src = "int a;\n/* one */\n\nint b;\n/* two */\n\n\nint c;\n/* g */\n#ifdef X\n#if A && \\\n    B\nint d;\n#endif\n#endif\n/* same */ int e;\nint y;\n/* inc */\n#include \"y.h\"\nint f;\n";
        let c = count(Lang::C, src.as_bytes(), src.as_bytes());
        let got: Vec<(Position, usize, Option<usize>)> = c.runs.iter().map(|r| (r.position, r.start_line, r.doc_line)).collect();
        assert_eq!(got, [(Doc, 2, Some(4)), (Elsewhere, 5, None), (Doc, 9, Some(13)), (Elsewhere, 16, None), (Elsewhere, 18, None)], "a run ending on its declaration's line documents nothing");
        assert_eq!(c.conditional_rows, [9, 10, 11].into());
        let raw = b"/* doc */\nNOINLINE\nstatic int f(void) { return 0; }\n/* g */\n#if A\nint k;\n#endif\n";
        let parsed = b"/* doc */\n        \nstatic int f(void) { return 0; }\n/* g */\n     \nint k;\n      \n";
        let c = count(Lang::C, parsed, raw);
        assert_eq!(c.runs.iter().map(|r| (r.position, r.doc_line)).collect::<Vec<_>>(), [(Doc, Some(3)), (Doc, Some(6))], "an erased macro is the head; a blanked guard is walked");
        let raw = b"int a;\n#ifdef X /* x */\n#endif /* y */\nint k;\n";
        let parsed = b"int a;\n         /* x */\n       /* y */\nint k;\n";
        let c = count(Lang::C, parsed, raw);
        assert_eq!(c.runs.iter().map(|r| (r.position, r.start_line)).collect::<Vec<_>>(), [(Trailing, 2), (Trailing, 3)], "a comment after a blanked directive trails it");
        let raw = b"int a;\n// D\n#ifdef W // [\n#  define X 1\n#endif // ]\n";
        let parsed = b"int a;\n// D\n         // [\n#  define X 1\n       // ]\n";
        let c = count(Lang::C, parsed, raw);
        assert_eq!(c.runs.iter().map(|r| (r.position, r.start_line)).collect::<Vec<_>>(), [(Doc, 2), (Trailing, 3), (Trailing, 5)]);
        assert_eq!(c.runs[0].doc_line, Some(4), "and the doc walk passes it, as it passes the blanked guard");
        let raw = b"int a;\n// D\n#if A /* a */ \\\n  && B /* b */\nint k;\n#endif\n";
        let parsed = b"int a;\n// D\n      /* a */  \n       /* b */\nint k;\n      \n";
        let c = count(Lang::C, parsed, raw);
        assert_eq!(c.runs.iter().map(|r| (r.position, r.start_line)).collect::<Vec<_>>(), [(Doc, 2), (Trailing, 3), (Trailing, 4)]);
        assert_eq!(c.runs[0].doc_line, Some(5), "so does a line continuing it");
        let raw = "int a;\n// D\n#ifndef W\n#  if !defined(M)\n#     define W w\n#  endif\n#endif\n";
        let parsed = crate::lang_c::flatten_for_reparse(raw);
        assert_eq!(count(Lang::C, parsed.as_bytes(), raw.as_bytes()).runs[0].doc_line, Some(5), "a blanked guard is walked, any spacing after its #");
        assert_eq!(runs(Lang::C, "void f(void) {\n  /* in */\n  int x;\n}\n"), [(InsideBody, Plain, 2, 2)]);
        assert_eq!(runs(Lang::C, "int a;\n/* g */\n#ifdef X\n/* c */\nint d;\n#endif\n")[0], (Elsewhere, Plain, 2, 2), "a comment after the guard line is no declaration");
        let guard = "/* hdr */\n# ifndef T_H\n#  define T_H\n/* m */\n#define M 1\n#endif\n";
        assert_eq!(runs(Lang::C, guard), [(FileHeader, Plain, 1, 1), (Doc, Plain, 4, 4)], "an include guard's define documents nothing");
        assert_eq!(runs(Lang::C, "int a;\n/* s */\n#ifndef S\n#define S(x) #x\n#endif\n"), [(Elsewhere, Plain, 2, 2)], "nor does a function-like one");
    }

    /// A struct a function's type defines is no part of its body.
    #[test]
    fn a_struct_in_a_function_type_is_outside_its_body() {
        assert_eq!(runs(Lang::C, "struct p {\n  /* across */\n  int x;\n} make(void) {\n  /* inside */\n  return (struct p){0};\n}\n"), [(Doc, Plain, 2, 2), (InsideBody, Plain, 5, 5)]);
        let c = count(Lang::C, b"/* F. */\nstruct S { int a; } f(void) { return (struct S){0}; }\n", b"/* F. */\nstruct S { int a; } f(void) { return (struct S){0}; }\n");
        assert_eq!(c.runs[0].declares, [("f".to_string(), 2)], "and a doc above it names the function");
    }

    /// A doc of a field that declares no name (a struct it defines in place)
    /// names nothing: the graph gives the doc to nothing.
    #[test]
    fn a_doc_of_a_field_naming_nothing_names_nothing() {
        let c = count(Lang::C, b"struct o {\n  /* N. */\n  struct n { int a; };\n  int b;\n};\n", b"struct o {\n  /* N. */\n  struct n { int a; };\n  int b;\n};\n");
        assert_eq!((c.runs[0].position, c.runs[0].doc_line), (Doc, None));
    }

    #[test]
    fn c_trailing_comments_name_the_member_before_them() {
        let src = "struct s {\n  int a; /* a */\n  char *p[2]; // p\n  struct { int x; }; /* anon */\n};\nenum e { A, /* A */\n  B /* b */\n};\nint g; /* g */\n";
        let c = count(Lang::C, src.as_bytes(), src.as_bytes());
        let got: Vec<(Position, Option<(String, usize)>)> = c.runs.iter().map(|r| (r.position, r.after_member.clone())).collect();
        let want = [(Trailing, Some(("a", 2))), (Trailing, Some(("p", 3))), (Trailing, None), (Trailing, Some(("A", 6))), (Trailing, Some(("B", 7))), (Trailing, Some(("g", 9)))];
        assert_eq!(got, want.map(|(p, n)| (p, n.map(|(n, l)| (n.to_string(), l)))));
        let long = "struct s {\n  int\n    a; /* a */\n};\n";
        assert_eq!(count(Lang::C, long.as_bytes(), long.as_bytes()).runs[0].after_member, Some(("a".to_string(), 2)), "a member's first line");
    }

    #[test]
    fn a_doc_of_a_declaration_of_several_names_names_each() {
        let go = "package p\n\n// Limits.\nconst (\n\tA = 1\n\t// B doc\n\tB = 2\n\tC, D = 3, 4\n)\n\n// E and F.\nvar E, F int\n\n// G.\nvar G int\n\n// Vars.\nvar (\n\tV = 1\n\t// W doc\n\tW = 2\n)\n";
        let c = count(Lang::Go, go.as_bytes(), go.as_bytes());
        let named = |n: &[(&str, usize)]| n.iter().map(|&(s, l)| (s.to_string(), l)).collect::<Vec<_>>();
        let got: Vec<_> = c.runs.iter().map(|r| (r.start_line, r.doc_line, r.declares.clone())).collect();
        assert_eq!(got, [(3, Some(4), named(&[("A", 5), ("C", 8), ("D", 8)])), (6, Some(7), named(&[("B", 7)])), (11, Some(12), named(&[("E", 12), ("F", 12)])), (14, Some(15), named(&[("G", 15)])), (17, Some(18), named(&[("V", 19)])), (20, Some(21), named(&[("W", 21)]))], "one name is named too, and a grouped var as a grouped const");
        let src = "struct s {\n  int a, b; /* a and b */\n  /* c and d */\n  char *c, d[2];\n};\n/* g and h */\nint g, h = 1;\n/* T and U */\ntypedef int T, *U;\n";
        let c = count(Lang::C, src.as_bytes(), src.as_bytes());
        let got: Vec<Vec<(String, usize)>> = c.runs.iter().map(|r| r.declares.clone()).collect();
        assert_eq!(got, [named(&[("a", 2), ("b", 2)]), named(&[("c", 4), ("d", 4)]), named(&[("g", 7), ("h", 7)]), named(&[("T", 9), ("U", 9)])]);
        let c = count(Lang::C, b"/* E. */\ntypedef /* x */\n  enum E { A } E_t;\n/* S. */\nstatic\nstruct S { int a; } s;\n", b"/* E. */\ntypedef /* x */\n  enum E { A } E_t;\n/* S. */\nstatic\nstruct S { int a; } s;\n");
        let got: Vec<_> = c.runs.iter().map(|r| (r.position, r.declares.clone())).collect();
        assert_eq!(got, [(Doc, named(&[("E_t", 3)])), (Trailing, vec![]), (Doc, named(&[("S", 6), ("s", 5)]))], "a type defined in place, at its own line");
        let src = b"struct f {\n  /* R. */\n  long (*read)(void);\n};\n";
        assert_eq!(count(Lang::C, src, src).runs[0].declares, named(&[("read", 3)]), "a function pointer's name, through its parentheses");
        let src = b"enum op {\n  OP_MOVE,/*\tA B\t*/\n  OP_LOADI, /* A sBx */\n  OP_LAST /* last */\n};\nstatic int pipe_fds[2];   /* Pipe used to wake */\nstatic int a = 1, b; /* a and b */\nstatic const char *names[] = {\n  \"x\"\n}; /* names */\nint f(void); /* not a variable */\nvoid g(void) {\n  int x; /* local */\n}\n#ifdef X\nstatic int y; /* y */\n#endif\n";
        let got: Vec<_> = count(Lang::C, src, src).runs.iter().map(|r| (r.position, r.start_line, r.after_member.clone(), r.declares.clone())).collect();
        let member = |n: &str, l: usize| Some((n.to_string(), l));
        assert_eq!(
            got,
            [
                (Trailing, 2, member("OP_MOVE", 2), vec![]),
                (Trailing, 3, member("OP_LOADI", 3), vec![]),
                (Trailing, 4, member("OP_LAST", 4), vec![]),
                (Trailing, 6, member("pipe_fds", 6), named(&[("pipe_fds", 6)])),
                (Trailing, 7, member("a", 7), named(&[("a", 7), ("b", 7)])),
                (Trailing, 10, None, vec![]),
                (Trailing, 11, None, vec![]),
                (Trailing, 13, None, vec![]),
                (Trailing, 16, member("y", 16), named(&[("y", 16)])),
            ],
            "an enumerator past its comma, a variable on one line at file scope"
        );
        let src = b"/* Top. */\nLUA_API int (lua_gettop) (lua_State *L);\n/* Set. */\nLUA_API void (lua_settop) (lua_State *L, int idx);\n";
        let got: Vec<Vec<(String, usize)>> = count(Lang::C, src, src).runs.iter().map(|r| r.declares.clone()).collect();
        assert_eq!(got, [named(&[("lua_gettop", 2)]), named(&[("lua_settop", 4)])], "a prototype's name in parentheses after an unknown macro");
    }

    #[test]
    fn errors_boms_and_texts_of_another_length() {
        let broken = b"impl {\n    // in error\n    fn\n}\n";
        assert!(count(Lang::Rust, broken, broken).runs[0].in_error);
        assert!(!count(Lang::Rust, b"// fine\n", b"// fine\n").runs[0].in_error);
        let bom = b"\xEF\xBB\xBF// a\nfn f() {}\n";
        let c = count(Lang::Rust, bom, bom);
        assert_eq!((c.runs[0].start_byte, c.runs[0].end_byte, c.runs[0].start_line), (3, 7, 1), "offsets are the blob's");
        let short = count(Lang::Rust, b"// a\n", b"// ab\n");
        assert_eq!(short.runs[0].end_byte, 4, "a text of another length is not read");
    }
}
