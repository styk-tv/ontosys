//! # C extraction (tree-sitter)
//!
//! Parses C translation units with tree-sitter-c and extracts a language-level
//! model: functions (signature, header comment, calls, identifiers referenced,
//! a token-level body hash), header prototypes, structs and their fields,
//! enums, typedefs, macros, globals, and includes.
//!
//! The extractor knows nothing about any particular project. What it needs to
//! know about a project's macros is derived from the scanned files themselves
//! (`prepass`).
//!
//! Everything is deterministic: collections are ordered sets, and the body hash
//! is FNV-1a over the non-comment leaf tokens, so it ignores whitespace, comments
//! and line moves but changes with any token of real code.

pub mod headers;
pub mod prepass;
pub mod rdf;

use std::collections::BTreeSet;
use tree_sitter::{Node, Parser, Tree};


#[derive(Debug, Clone, Default)]
pub struct CFile {
    /// Repository-relative path with `/` separators
    pub path: String,
    pub is_header: bool,
    /// The text parsed is not the file's exact bytes (the file is not valid
    /// UTF-8), so its functions carry no definition hash.
    pub hash_skipped: bool,
    /// Raw text of the comment that opens the file, if any
    pub header_comment: Option<String>,
    pub includes: BTreeSet<String>,
    pub functions: Vec<CFunction>,
    pub prototypes: Vec<CPrototype>,
    pub structs: Vec<CStruct>,
    pub enums: Vec<CEnum>,
    pub typedefs: Vec<CTypedef>,
    pub macros: Vec<CMacro>,
    pub globals: Vec<CGlobal>,
    /// Top-level `NAME(arg);` macro invocations, e.g. `REGISTER_HANDLER(foo)`
    pub top_level_calls: BTreeSet<(String, String)>,
    /// tree-sitter ERROR / MISSING nodes left after the prepass
    pub parse_errors: usize,
}

#[derive(Debug, Clone, Default)]
pub struct CParam {
    pub name: String,
    pub type_text: String,
}

#[derive(Debug, Clone, Default)]
pub struct CFunction {
    pub name: String,
    pub is_static: bool,
    /// Defined under `#if`/`#ifdef` (not an include guard): one of the build's choices.
    pub conditional: bool,
    pub is_inline: bool,
    pub return_type: String,
    pub params: Vec<CParam>,
    pub signature: String,
    pub start_line: usize,
    pub end_line: usize,
    /// Cleaned text of the comment block directly above the definition
    pub comment: Option<String>,
    pub body_hash: String,
    pub statements: usize,
    /// 1 + branch points (if/loops/case/?:/&&/||)
    pub complexity: usize,
    /// Names of directly called functions / function-like macros
    pub calls: BTreeSet<String>,
    /// Every identifier referenced in the body (variables, constants, macros)
    pub identifiers: BTreeSet<String>,
    /// Type names used in the body (declarations, casts, sizeof)
    pub type_refs: BTreeSet<String>,
    /// (callee, argument index, identifier) for arguments that are bare identifiers
    pub call_args: BTreeSet<(String, usize, String)>,
    /// Structure, call sites and loop sites from the complexity engine.
    pub tier_a: crate::complexity::engine::TierA,
    /// sha256 of the definition's bytes as they are in the file; None when
    /// the parsed text is not the file's exact bytes.
    pub definition_sha256: Option<String>,
    /// Bound class of every loop in `tier_a.loops`, same order.
    pub loops: Vec<crate::complexity::loops::LoopFact>,
    /// Syntax the findings need.
    pub evidence: crate::complexity::findings::Evidence,
}

#[derive(Debug, Clone, Default)]
pub struct CPrototype {
    pub name: String,
    pub signature: String,
    /// Cleaned text of the comment block directly above the declaration
    pub comment: Option<String>,
    pub line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, Default)]
pub struct CField {
    pub name: String,
    pub type_text: String,
    pub comment: Option<String>,
    /// The lines of its declaration (`int a, b;` gives both fields the same)
    pub line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, Default)]
pub struct CStruct {
    pub name: String,
    pub is_union: bool,
    pub fields: Vec<CField>,
    pub comment: Option<String>,
    pub line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, Default)]
pub struct CEnumMember {
    pub name: String,
    /// The value's text, empty when none is written
    pub value: String,
    pub comment: Option<String>,
    pub line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, Default)]
pub struct CEnum {
    pub name: String,
    pub members: Vec<CEnumMember>,
    pub comment: Option<String>,
    pub line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, Default)]
pub struct CTypedef {
    pub name: String,
    pub text: String,
    /// Cleaned text of the comment block directly above the typedef
    pub comment: Option<String>,
    pub line: usize,
    pub end_line: usize,
}

#[derive(Debug, Clone, Default)]
pub struct CMacro {
    pub name: String,
    pub params: Option<String>,
    pub value: String,
    /// Cleaned text of the comment block directly above the `#define`; none
    /// for an include guard's
    pub comment: Option<String>,
    pub line: usize,
    /// Its last line, continuation lines included
    pub end_line: usize,
}

#[derive(Debug, Clone, Default)]
pub struct CGlobal {
    pub name: String,
    pub type_text: String,
    pub is_static: bool,
    /// Cleaned text of the comment block directly above the declaration
    pub comment: Option<String>,
    pub line: usize,
    pub end_line: usize,
}


pub fn new_parser() -> Parser {
    let mut p = Parser::new();
    p.set_language(&tree_sitter_c::LANGUAGE.into())
        .expect("tree-sitter-c grammar is ABI-compatible with the linked tree-sitter");
    p
}

/// Parse one C file into the language-level model. `raw` must be the file's
/// exact bytes; see [`extract_with`] for text decoded lossily.
pub fn extract(parser: &mut Parser, rel_path: &str, raw: &str, macros: Option<&prepass::MacroLists>) -> CFile {
    extract_with(parser, rel_path, raw, macros, true)
}

/// As [`extract`]; `exact` says whether `raw` is the file's bytes unchanged
/// (false after a lossy UTF-8 decode, and then no definition is hashed).
pub fn extract_with(parser: &mut Parser, rel_path: &str, raw: &str, macros: Option<&prepass::MacroLists>, exact: bool) -> CFile {
    let original: Option<&[u8]> = exact.then_some(raw.as_bytes());
    let src_owned;
    let src: &str = match macros {
        Some(lists) => {
            src_owned = prepass::prepass(raw, lists);
            debug_assert_eq!(src_owned.len(), raw.len(), "prepass must preserve length");
            &src_owned
        }
        None => raw,
    };
    let mut file = CFile {
        path: rel_path.to_string(),
        is_header: rel_path.ends_with(".h"),
        hash_skipped: !exact,
        ..Default::default()
    };
    let Some((tree, errors, flattened)) = parse_flattening(parser, src) else {
        file.parse_errors = 1;
        return file;
    };
    file.parse_errors = errors;
    let src: &str = flattened.as_deref().unwrap_or(src);
    // Hashes are cut from the original bytes at the parse's offsets: only
    // sound while the parsed text keeps every offset.
    let original = original.filter(|o| o.len() == src.len());
    if original.is_none() {
        file.hash_skipped = true;
    }
    let root = tree.root_node();
    let b = src.as_bytes();
    {
        let mut c = root.walk();
        let first = root.named_children(&mut c).next();
        if let Some(first) = first {
            if first.kind() == "comment" {
                file.header_comment = Some(text(first, b).to_string());
            }
        }
    }

    walk_top(root, b, raw.as_bytes(), original, &mut file);
    let regions = conditional_regions(raw);
    for f in &mut file.functions {
        f.conditional = regions.iter().any(|(a, z)| *a <= f.start_line && f.start_line <= *z);
    }
    collect_types(root, b, raw.as_bytes(), &mut file);
    if let Some(lists) = macros {
        reclassify_macro_loops(&mut file, raw.as_bytes(), b, lists);
    }

    file.functions.sort_by(|a, b| a.name.cmp(&b.name).then(a.start_line.cmp(&b.start_line)));
    file.prototypes.sort_by(|a, b| a.name.cmp(&b.name));
    file.structs.sort_by(|a, b| a.name.cmp(&b.name));
    file.enums.sort_by(|a, b| a.name.cmp(&b.name));
    file.typedefs.sort_by(|a, b| a.name.cmp(&b.name));
    file.macros.sort_by(|a, b| a.name.cmp(&b.name));
    file.globals.sort_by(|a, b| a.name.cmp(&b.name));
    file
}

// ----------------------------------------------------------------------------
// Top level
// ----------------------------------------------------------------------------

fn walk_top(node: Node, b: &[u8], raw: &[u8], original: Option<&[u8]>, file: &mut CFile) {
    let mut c = node.walk();
    let children: Vec<Node> = node.named_children(&mut c).collect();
    for ch in children {
        match ch.kind() {
            "function_definition" => {
                if let Some(f) = function(ch, b, raw, original) {
                    file.functions.push(f);
                }
            }
            "declaration" => declaration(ch, b, raw, file),
            "preproc_include" => {
                if let Some(p) = ch.child_by_field_name("path") {
                    let t = text(p, b).trim_matches(|c| c == '"' || c == '<' || c == '>');
                    file.includes.insert(t.to_string());
                }
            }
            "preproc_def" | "preproc_function_def" => {
                if let Some(n) = ch.child_by_field_name("name") {
                    file.macros.push(define(ch, n, b, raw));
                }
            }
            "expression_statement" => top_level_call(ch, b, file),
            "preproc_ifdef" | "preproc_if" | "preproc_else" | "preproc_elif" | "preproc_elifdef"
            | "linkage_specification" | "declaration_list" | "ERROR" => walk_top(ch, b, raw, original, file),
            _ => {}
        }
    }
}

/// A `#define`, read to its last line as the C preprocessor reads it.
/// tree-sitter-c ends one at a block comment that more of the definition
/// follows (a backslash continuation, or code on the same line); the end is
/// then the preprocessor's, and the value runs on to it, the comment kept.
/// A define the parse already ends right keeps its value as parsed.
fn define(ch: Node, name: Node, b: &[u8], raw: &[u8]) -> CMacro {
    let params = ch.child_by_field_name("parameters");
    let value = ch.child_by_field_name("value");
    let mut text_value = value.map(|v| norm_ws(text(v, b))).unwrap_or_default();
    let first = ch.start_byte();
    let end = directive_end(raw, first);
    let line = ch.start_position().row + 1;
    let end_line = last_line(ch).max(line + raw[first..end].iter().filter(|&&c| c == b'\n').count());
    let tail = value.or(params).unwrap_or(name).end_byte();
    if b.get(tail..end).is_some_and(|rest| !only_comments_and_space(rest)) {
        let from = value.map_or(tail, |v| v.start_byte());
        text_value = norm_ws(&String::from_utf8_lossy(&b[from..end]));
    }
    let comment = leading_comment(ch, b, raw).filter(|_| !is_include_guard(ch, name, b, raw));
    CMacro { name: text(name, b).to_string(), params: params.map(|p| norm_ws(text(p, b))), value: text_value, comment, line, end_line }
}

/// Whether a `#define NAME` is an include guard's: the line right above it,
/// as written, is `#ifndef NAME`. Such a define is no declaration a comment
/// documents; the comment above the guard is the file's.
fn is_include_guard(def: Node, name: Node, b: &[u8], raw: &[u8]) -> bool {
    let raw = if raw.len() == b.len() { raw } else { b };
    let Some((s, e)) = line_above(b, line_start(b, def.start_byte())) else { return false };
    let directive = raw[s..e].trim_ascii().strip_prefix(b"#").map(<[u8]>::trim_ascii_start);
    let tested = directive.and_then(|d| d.strip_prefix(b"ifndef")).filter(|t| t.first().is_some_and(u8::is_ascii_whitespace));
    tested.is_some_and(|t| t.trim_ascii() == text(name, b).as_bytes())
}

/// The end (the byte before its last newline) of the directive whose line
/// starts at `start`, as the C preprocessor reads it: a backslash-newline
/// continues it, and so does a block comment still open at a line's end.
/// Quotes are skipped, so a `/*` inside a string opens nothing.
fn directive_end(raw: &[u8], start: usize) -> usize {
    let mut at = start;
    let mut in_block = false;
    loop {
        let line_end = raw[at..].iter().position(|&c| c == b'\n').map_or(raw.len(), |p| at + p);
        let line = &raw[at..line_end];
        let mut j = 0;
        while j < line.len() {
            if in_block {
                match line[j..].windows(2).position(|w| w == b"*/") {
                    Some(k) => (in_block, j) = (false, j + k + 2),
                    None => j = line.len(),
                }
            } else if line[j..].starts_with(b"//") {
                break;
            } else if line[j..].starts_with(b"/*") {
                (in_block, j) = (true, j + 2);
            } else if matches!(line[j], b'"' | b'\'') {
                let quote = line[j];
                j += 1;
                while j < line.len() && line[j] != quote {
                    j += if line[j] == b'\\' { 2 } else { 1 };
                }
                j += 1;
            } else {
                j += 1;
            }
        }
        if line_end == raw.len() || !(in_block || line.trim_ascii_end().ends_with(b"\\")) {
            return line_end;
        }
        at = line_end + 1;
    }
}

/// Whether these bytes hold nothing but whitespace, backslashes and comments.
fn only_comments_and_space(s: &[u8]) -> bool {
    let mut j = 0;
    while j < s.len() {
        if s[j].is_ascii_whitespace() || s[j] == b'\\' {
            j += 1;
        } else if s[j..].starts_with(b"/*") {
            j = s[j + 2..].windows(2).position(|w| w == b"*/").map_or(s.len(), |k| j + 2 + k + 2);
        } else if s[j..].starts_with(b"//") {
            j = s[j..].iter().position(|&c| c == b'\n').map_or(s.len(), |k| j + k);
        } else {
            return false;
        }
    }
    true
}

fn top_level_call(node: Node, b: &[u8], file: &mut CFile) {
    // `REGISTER_HANDLER(foo);` parses either as a call statement or as a
    // declaration with a parenthesized declarator; both reach here as text.
    let t = norm_ws(text(node, b));
    let t = t.trim_end_matches(';').trim();
    if let Some(open) = t.find('(') {
        let name = t[..open].trim();
        let arg = t[open + 1..].trim_end_matches(')').trim();
        let is_macro = !name.is_empty()
            && name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
        let arg_ok = arg.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if is_macro && arg_ok && t.ends_with(')') {
            file.top_level_calls.insert((name.to_string(), arg.to_string()));
        }
    }
}

fn declaration(node: Node, b: &[u8], raw: &[u8], file: &mut CFile) {
    let storage = storage_classes(node, b);
    let is_static = storage.contains("static");
    let mut c = node.walk();
    let decls: Vec<Node> = node.children_by_field_name("declarator", &mut c).collect();
    if decls.is_empty() {
        // `NAME(arg);` with an implicit type: macro invocation at file scope
        top_level_call(node, b, file);
        return;
    }
    let type_node = node.child_by_field_name("type");
    for d in decls {
        let inner = if d.kind() == "init_declarator" {
            d.child_by_field_name("declarator").unwrap_or(d)
        } else {
            d
        };
        if contains_kind(inner, "function_declarator") {
            if file.is_header {
                if let Some(name) = innermost_name(inner, b) {
                    file.prototypes.push(CPrototype {
                        name,
                        signature: norm_ws(text(node, b).trim_end_matches(';')),
                        comment: leading_comment(node, b, raw),
                        line: node.start_position().row + 1,
                        end_line: last_line(node),
                    });
                }
            }
        } else if !file.is_header && !storage.contains("extern") {
            if let (Some(name), Some(t)) = (innermost_name(inner, b), type_node) {
                // A type-less `FOO(bar);` is a macro call, not a variable.
                if t.kind() == "type_identifier" && is_upper_macro(text(t, b)) && inner.kind() == "parenthesized_declarator" {
                    file.top_level_calls.insert((text(t, b).to_string(), name));
                    continue;
                }
                let decl_text = strip_span(text(inner, b), inner, &name_node(inner).unwrap_or(inner), b);
                // a comment after a declaration on one line is its doc when none is above it
                let one_line = node.start_position().row == node.end_position().row;
                file.globals.push(CGlobal {
                    name,
                    type_text: norm_ws(&format!("{} {}", text(t, b), decl_text)),
                    is_static,
                    comment: leading_comment(node, b, raw).or_else(|| one_line.then(|| trailing_comment(node, b)).flatten()),
                    line: node.start_position().row + 1,
                    end_line: last_line(node),
                });
            }
        }
    }
}

// ----------------------------------------------------------------------------
// Functions
// ----------------------------------------------------------------------------

fn function(node: Node, b: &[u8], raw: &[u8], original: Option<&[u8]>) -> Option<CFunction> {
    let mut d = node.child_by_field_name("declarator")?;
    while d.kind() != "function_declarator" {
        d = d.child_by_field_name("declarator")?;
    }
    let name_n = d.child_by_field_name("declarator")?;
    if name_n.kind() != "identifier" {
        return None;
    }
    let name = text(name_n, b).to_string();
    let storage = storage_classes(node, b);

    let ret_start = node.child_by_field_name("type").map(|t| t.start_byte()).unwrap_or(node.start_byte());
    let return_type = norm_ws(std::str::from_utf8(&b[ret_start..name_n.start_byte()]).unwrap_or(""));

    let mut params = Vec::new();
    if let Some(pl) = d.child_by_field_name("parameters") {
        let mut c = pl.walk();
        for p in pl.named_children(&mut c) {
            match p.kind() {
                "parameter_declaration" => {
                    let (pname, ptype) = match p.child_by_field_name("declarator") {
                        Some(pd) => match name_node(pd) {
                            Some(nn) => (text(nn, b).to_string(), norm_ws(&strip_span(text(p, b), p, &nn, b))),
                            None => (String::new(), norm_ws(text(p, b))),
                        },
                        None => (String::new(), norm_ws(text(p, b))),
                    };
                    if pname.is_empty() && ptype == "void" {
                        continue;
                    }
                    params.push(CParam { name: pname, type_text: ptype });
                }
                "variadic_parameter" => params.push(CParam { name: String::new(), type_text: "...".into() }),
                _ => {}
            }
        }
    }
    let signature = format!(
        "{}{}({})",
        if return_type.ends_with('*') { return_type.clone() } else { format!("{} ", return_type) },
        name,
        params.iter().map(|p| p.type_text.clone()).collect::<Vec<_>>().join(", ")
    );

    let mut f = CFunction {
        name,
        is_static: storage.contains("static"),
        is_inline: storage.contains("inline"),
        return_type,
        params,
        signature,
        start_line: node.start_position().row + 1,
        end_line: node.end_position().row + 1,
        comment: leading_comment(node, b, raw),
        complexity: 1,
        ..Default::default()
    };
    if let Some(body) = node.child_by_field_name("body") {
        analyze_body(body, b, &mut f);
    }
    // The prepass keeps every byte offset, so the span is cut from the file.
    f.definition_sha256 = original.map(|o| crate::complexity::engine::definition_sha256(node, o, &crate::complexity::profiles::c::C));
    Some(f)
}

fn analyze_body(body: Node, b: &[u8], f: &mut CFunction) {
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        let kind = n.kind();
        if kind == "comment" {
            continue;
        }
        if n.child_count() == 0 {
            for byte in text(n, b).bytes().chain(std::iter::once(0x1f)) {
                hash ^= byte as u64;
                hash = hash.wrapping_mul(0x100000001b3);
            }
        }
        match kind {
            "identifier" => {
                f.identifiers.insert(text(n, b).to_string());
            }
            "type_identifier" => {
                f.type_refs.insert(text(n, b).to_string());
            }
            "call_expression" => call(n, b, f),
            _ => {}
        }
        let mut c = n.walk();
        let kids: Vec<Node> = n.children(&mut c).collect();
        stack.extend(kids.into_iter().rev());
    }
    f.body_hash = format!("{:016x}", hash);
    // Structure comes from the complexity engine; its C profile counts the
    // same decision points and statements this layer always has.
    f.tier_a = crate::complexity::engine::analyze(body, b, &f.name, &crate::complexity::profiles::c::C);
    if let Some(def) = body.parent() {
        f.tier_a.memoized = crate::complexity::engine::detect_memo(def, body, b, &f.name, &f.tier_a, &crate::complexity::profiles::c::C);
    }
    f.complexity = f.tier_a.cyclomatic;
    f.statements = f.tier_a.statements;
    f.loops = crate::complexity::loops::classify_all(body, b, crate::complexity::Grammar::C, &f.tier_a.loops);
    f.evidence = crate::complexity::findings::evidence(body, b, crate::complexity::Grammar::C, &f.tier_a.loops);
}

fn call(n: Node, b: &[u8], f: &mut CFunction) {
    let Some(func) = n.child_by_field_name("function") else { return };
    if func.kind() != "identifier" {
        return;
    }
    let callee = text(func, b).to_string();
    let Some(args) = n.child_by_field_name("arguments") else {
        f.calls.insert(callee);
        return;
    };
    let mut c = args.walk();
    let args: Vec<Node> = args.named_children(&mut c).filter(|a| a.kind() != "comment").collect();
    for (i, a) in args.iter().enumerate() {
        if matches!(a.kind(), "identifier" | "type_identifier") {
            f.call_args.insert((callee.clone(), i, text(*a, b).to_string()));
        } else if a.kind() == "type_descriptor" {
            // a macro taking a type name may parse its argument as a type descriptor
            f.call_args.insert((callee.clone(), i, norm_ws(text(*a, b))));
        }
    }
    f.calls.insert(callee);
}


// ----------------------------------------------------------------------------
// Types (structs, unions, enums, typedefs) — anywhere outside function bodies
// ----------------------------------------------------------------------------

fn collect_types(root: Node, b: &[u8], raw: &[u8], file: &mut CFile) {
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        match n.kind() {
            "compound_statement" => continue,
            "struct_specifier" | "union_specifier" => {
                if let Some(body) = n.child_by_field_name("body") {
                    if let Some(name) = type_name(n, b) {
                        let mut fields = Vec::new();
                        collect_fields(body, b, raw, &mut fields);
                        file.structs.push(CStruct {
                            name,
                            is_union: n.kind() == "union_specifier",
                            fields,
                            comment: leading_comment(decl_owner(n), b, raw),
                            line: n.start_position().row + 1,
                            end_line: last_line(n),
                        });
                    }
                }
            }
            "enum_specifier" => {
                if let Some(body) = n.child_by_field_name("body") {
                    if let Some(name) = type_name(n, b) {
                        let mut members = Vec::new();
                        let mut c = body.walk();
                        for e in body.named_children(&mut c) {
                            if e.kind() == "enumerator" {
                                if let Some(nn) = e.child_by_field_name("name") {
                                    members.push(CEnumMember {
                                        name: text(nn, b).to_string(),
                                        value: e.child_by_field_name("value").map(|v| norm_ws(text(v, b))).unwrap_or_default(),
                                        comment: leading_comment(e, b, raw).or_else(|| trailing_comment(e, b)),
                                        line: e.start_position().row + 1,
                                        end_line: last_line(e),
                                    });
                                }
                            }
                        }
                        file.enums.push(CEnum {
                            name,
                            members,
                            comment: leading_comment(decl_owner(n), b, raw),
                            line: n.start_position().row + 1,
                            end_line: last_line(n),
                        });
                    }
                }
            }
            "type_definition" => {
                let ty = n.child_by_field_name("type");
                let has_body = ty.map_or(false, |t| t.child_by_field_name("body").is_some());
                if !has_body {
                    let mut c = n.walk();
                    for d in n.children_by_field_name("declarator", &mut c) {
                        if let Some(name) = innermost_name(d, b) {
                            file.typedefs.push(CTypedef {
                                name,
                                text: norm_ws(text(n, b).trim_end_matches(';')),
                                comment: leading_comment(n, b, raw),
                                line: n.start_position().row + 1,
                                end_line: last_line(n),
                            });
                        }
                    }
                }
            }
            _ => {}
        }
        let mut c = n.walk();
        let kids: Vec<Node> = n.named_children(&mut c).collect();
        stack.extend(kids.into_iter().rev());
    }
}

fn collect_fields(list: Node, b: &[u8], raw: &[u8], out: &mut Vec<CField>) {
    let mut c = list.walk();
    let kids: Vec<Node> = list.named_children(&mut c).collect();
    for fd in kids {
        match fd.kind() {
            "field_declaration" => {
                let ty = fd.child_by_field_name("type").map(|t| text(t, b)).unwrap_or("");
                let comment = leading_comment(fd, b, raw).or_else(|| trailing_comment(fd, b));
                let mut c2 = fd.walk();
                let decls: Vec<Node> = fd.children_by_field_name("declarator", &mut c2).collect();
                for d in decls {
                    if let Some(nn) = name_node(d) {
                        let rest = strip_span(text(d, b), d, &nn, b);
                        out.push(CField {
                            name: text(nn, b).to_string(),
                            type_text: norm_ws(&format!("{} {}", ty, rest)),
                            comment: comment.clone(),
                            line: fd.start_position().row + 1,
                            end_line: last_line(fd),
                        });
                    }
                }
            }
            "preproc_ifdef" | "preproc_if" | "preproc_else" | "preproc_elif" | "preproc_elifdef" => {
                collect_fields(fd, b, raw, out)
            }
            _ => {}
        }
    }
}

/// Name of a struct/union/enum: the typedef name when it is the type of a
/// `typedef`, else its tag. Anonymous inner types return None.
fn type_name(n: Node, b: &[u8]) -> Option<String> {
    if let Some(p) = n.parent() {
        if p.kind() == "type_definition" {
            let mut c = p.walk();
            let d = p.children_by_field_name("declarator", &mut c).next();
            if let Some(d) = d {
                if let Some(name) = innermost_name(d, b) {
                    return Some(name);
                }
            }
        }
    }
    n.child_by_field_name("name").map(|nn| text(nn, b).to_string())
}

fn decl_owner(n: Node) -> Node {
    match n.parent() {
        Some(p) if matches!(p.kind(), "type_definition" | "declaration") => p,
        _ => n,
    }
}

// ----------------------------------------------------------------------------
// Helpers
// ----------------------------------------------------------------------------

/// The 1-based line `n` ends on. A node that takes in its line's newline
/// (a `#define`) ends on the line before the one its end points to.
fn last_line(n: Node) -> usize {
    let e = n.end_position();
    if e.column == 0 && e.row > n.start_position().row {
        e.row
    } else {
        e.row + 1
    }
}

fn text<'a>(n: Node, b: &'a [u8]) -> &'a str {
    n.utf8_text(b).unwrap_or("")
}

pub fn norm_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_upper_macro(s: &str) -> bool {
    !s.is_empty() && s.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

/// A C parse as the graph keeps it: of `src`, or of `src` flattened (with
/// the text) when that parses with fewer errors. tree-sitter cannot represent
/// preprocessor conditionals that interleave with statements (an `#ifdef`
/// inside an else-if chain), and its recovery can then swallow the rest of
/// the file. Deterministic: same input, same pick.
fn parse_flattening(parser: &mut Parser, src: &str) -> Option<(Tree, usize, Option<String>)> {
    let tree = parser.parse(src, None)?;
    let errors = count_errors(tree.root_node());
    if errors > 0 {
        let flattened = flatten_for_reparse(src);
        let reparse = parser.parse(&flattened, None).map(|t| {
            let e = count_errors(t.root_node());
            (t, e)
        });
        if let Some((t2, e2)) = reparse.filter(|&(_, e2)| e2 < errors) {
            return Some((t2, e2, Some(flattened)));
        }
    }
    Some((tree, errors, None))
}

/// The text the graph's parse of a C file reads, as narratives read it: the
/// prepass's rewrite or its flattened re-parse, whichever the graph keeps,
/// with every comment's bytes as written (one on a blanked line, or in an
/// erased macro's arguments, is still there to read).
pub fn narrative_text(parser: &mut Parser, raw: &str, lists: &prepass::MacroLists) -> Vec<u8> {
    let pre = prepass::prepass(raw, lists);
    let mut out = match parse_flattening(parser, &pre) {
        Some((_, _, Some(flat))) => flat,
        _ => pre,
    }
    .into_bytes();
    for (start, end) in comment_spans(raw.as_bytes()) {
        out[start..end].copy_from_slice(&raw.as_bytes()[start..end]);
    }
    out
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

fn storage_classes(n: Node, b: &[u8]) -> BTreeSet<String> {
    let mut c = n.walk();
    n.children(&mut c)
        .filter(|ch| ch.kind() == "storage_class_specifier")
        .map(|ch| text(ch, b).to_string())
        .collect()
}

pub(crate) fn contains_kind(n: Node, kind: &str) -> bool {
    let mut cur = Some(n);
    while let Some(x) = cur {
        if x.kind() == kind {
            return true;
        }
        cur = x.child_by_field_name("declarator");
    }
    false
}

/// Follow the `declarator` field chain down to the declared name node.
fn name_node(n: Node) -> Option<Node> {
    let mut cur = n;
    loop {
        match cur.kind() {
            "identifier" | "field_identifier" | "type_identifier" => return Some(cur),
            // `(*name)` in a function-pointer declarator has no field name
            "parenthesized_declarator" => cur = cur.named_child(0)?,
            "function_declarator" => match misread_name(cur) {
                Some(name) => return Some(name),
                None => cur = cur.child_by_field_name("declarator")?,
            },
            _ => cur = cur.child_by_field_name("declarator")?,
        }
    }
}

/// `MACRO T (name) (…)` with MACRO unknown (lua's `LUA_API int (lua_gettop)
/// (lua_State *L)`) parses as a function declarator that holds another, a
/// function returning a function, which C has not: T read as a name and
/// `(name)` as a lone parameter's type. The name is that type identifier.
pub(crate) fn misread_name(fd: Node) -> Option<Node> {
    let inner = fd.child_by_field_name("declarator").filter(|d| d.kind() == "function_declarator")?;
    let params = inner.child_by_field_name("parameters")?;
    let mut c = params.walk();
    let params: Vec<Node> = params.named_children(&mut c).filter(|p| p.kind() != "comment").collect();
    match params[..] {
        [p] if p.kind() == "parameter_declaration" && p.child_by_field_name("declarator").is_none() => p.child_by_field_name("type").filter(|t| t.kind() == "type_identifier"),
        _ => None,
    }
}

fn innermost_name(n: Node, b: &[u8]) -> Option<String> {
    name_node(n).map(|nn| text(nn, b).to_string())
}

/// Text of `outer` with the span of `inner` removed (type text without the name).
fn strip_span(outer_text: &str, outer: Node, inner: &Node, _b: &[u8]) -> String {
    let s = inner.start_byte().saturating_sub(outer.start_byte());
    let e = inner.end_byte().saturating_sub(outer.start_byte());
    if e <= outer_text.len() && s <= e {
        format!("{}{}", &outer_text[..s], &outer_text[e..])
    } else {
        outer_text.to_string()
    }
}

/// The doc of declaration `n`: the whole run of comments that ends on the
/// line directly above its head, or with at most one blank line and the
/// opening lines of the guards `n` opens between them. The head is `n` with
/// the lines above it that the parse did not see and that are code as
/// written: an attribute macro the prepass erased (`NOINLINE` where
/// `#define NOINLINE __attribute__((noinline))`), or a column-0 macro line the
/// re-parse blanked (`JEMALLOC_FORMAT_PRINTF(2, 3)`). `n` opens a guard (an
/// `#if`, `#ifdef` or `#ifndef`) when it is the guard's first child after
/// its condition; nested guards are walked the same way. Any other
/// preprocessor line between the run and the head ends it.
///
/// In a run each comment starts its own line and starts on the line after the
/// one before it ends. A comment with code before it on its line is that
/// code's trailing comment and never joins. The cleaned texts are joined with
/// one space, top first. `raw` is the text as written, `b` the text parsed;
/// they have the same length.
fn leading_comment(n: Node, b: &[u8], raw: &[u8]) -> Option<String> {
    let raw = if raw.len() == b.len() { raw } else { b };
    // The guards `n` opens, innermost first: the first row of each and the
    // byte its line starts at, and the last row of its condition.
    let mut guards = Vec::new();
    let mut top = n;
    // Nothing to read unless a comment comes right before it (or before the
    // guards it opens); the line scans below cost a long line's length each.
    let nearest = loop {
        let prev = top.prev_named_sibling()?;
        if prev.kind() == "comment" {
            break prev;
        }
        if !on_opening_guard_line(prev, raw) {
            return None;
        }
        #[cfg(test)]
        tests::GUARD_LOOKUPS.with(|n| n.set(n.get() + 1));
        let guard = top.parent().filter(|p| guard_condition(*p) == Some(prev))?;
        let p = guard.start_position();
        guards.push((p.row, guard.start_byte() - p.column, prev.end_position().row));
        top = guard;
    };
    // A comment that ends on the row the declaration (or its outermost
    // guard) starts on is code's trailing comment, never the run's.
    if nearest.end_position().row >= top.start_position().row {
        return None;
    }
    let mut head = line_start(b, n.start_byte());
    let mut head_row = n.start_position().row;
    while let Some((s, e)) = line_above(b, head) {
        let unseen = is_blank(&b[s..e]) && !is_blank(&raw[s..e]) && !raw[s..e].trim_ascii_start().starts_with(b"#");
        if !unseen {
            break;
        }
        head = s;
        head_row -= 1;
    }
    // Between the run and the head: the guards' lines and one blank line.
    // A re-parse blanks every conditional line, so there the guard lines are
    // the opening ones the text shows.
    let (mut below, mut at, mut blank) = (head_row, head, false);
    loop {
        if let Some(&(row, start, _)) = guards.iter().find(|g| g.2 + 1 == below) {
            (below, at) = (row, start);
            continue;
        }
        let Some((s, e)) = line_above(b, at) else { break };
        if is_blank(&b[s..e]) && opens_guard(&raw[s..e]) {
            (below, at) = (below - 1, s);
        } else if !blank && is_blank(&raw[s..e]) {
            (below, at, blank) = (below - 1, s, true);
        } else {
            break;
        }
    }
    let mut run = Vec::new();
    let mut cur = Some(nearest);
    while let Some(c) = cur {
        if c.kind() != "comment" || c.end_position().row + 1 != below || !starts_own_line(c, raw) {
            break;
        }
        run.push(c);
        below = c.start_position().row;
        cur = c.prev_named_sibling();
    }
    let texts: Vec<String> = run.iter().rev().filter_map(|c| clean_comment(text(*c, b))).collect();
    (!texts.is_empty()).then(|| texts.join(" "))
}

/// Whether `n` starts on an `#if`, `#ifdef` or `#ifndef` line (any spacing
/// after the `#`). Its line start comes from its column, so no line is
/// scanned.
fn on_opening_guard_line(n: Node, raw: &[u8]) -> bool {
    opens_guard(&raw[n.start_byte() - n.start_position().column..])
}

/// Whether a line is an `#if`, `#ifdef` or `#ifndef` line, any spacing
/// around the `#`.
fn opens_guard(line: &[u8]) -> bool {
    line.trim_ascii_start().strip_prefix(b"#").is_some_and(|d| d.trim_ascii_start().starts_with(b"if"))
}

/// The node an `#if` or `#ifdef`/`#ifndef` guard's opening line ends with:
/// its condition, or the name it tests.
fn guard_condition(n: Node) -> Option<Node> {
    match n.kind() {
        "preproc_if" => n.child_by_field_name("condition"),
        "preproc_ifdef" => n.child_by_field_name("name"),
        _ => None,
    }
}

/// Where the line holding byte `at` starts.
fn line_start(b: &[u8], at: usize) -> usize {
    #[cfg(test)]
    tests::LINE_SCANS.with(|n| n.set(n.get() + 1));
    b[..at.min(b.len())].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1)
}

/// The bytes of the line above the one that starts at `start`, without its
/// newline.
fn line_above(b: &[u8], start: usize) -> Option<(usize, usize)> {
    let end = start.checked_sub(1)?;
    Some((line_start(b, end), end))
}

fn is_blank(line: &[u8]) -> bool {
    line.iter().all(|c| c.is_ascii_whitespace())
}

/// Only whitespace precedes `n` on its line.
fn starts_own_line(n: Node, b: &[u8]) -> bool {
    let start = n.start_byte().min(b.len());
    is_blank(&b[line_start(b, start)..start])
}

/// The comment after `n` on the line `n` ends on (past an enumerator's
/// comma: `A, /* doc */`).
fn trailing_comment(n: Node, b: &[u8]) -> Option<String> {
    let mut next = n.next_sibling()?;
    if next.kind() == "," {
        next = next.next_sibling()?;
    }
    if next.kind() == "comment" && next.start_position().row == n.end_position().row {
        return clean_comment(text(next, b));
    }
    None
}

/// Strip comment syntax and decoration, collapse whitespace. The text is kept
/// whole, however long.
pub fn clean_comment(raw: &str) -> Option<String> {
    let body = raw
        .trim()
        .trim_start_matches("/*")
        .trim_end_matches("*/")
        .trim_start_matches("//");
    let mut words = Vec::new();
    for line in body.lines() {
        let l = line.trim().trim_start_matches('*').trim();
        if l.chars().all(|c| c == '-' || c == '=' || c == '*') {
            continue;
        }
        words.push(l);
    }
    let s = norm_ws(&words.join(" "));
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

// ----------------------------------------------------------------------------
// Macro erasure
// ----------------------------------------------------------------------------

/// The line ranges (1-based, inclusive) of `#if`/`#ifdef`/`#ifndef` blocks that
/// are a build's choice: not an include guard (`#ifndef X` then `#define X`),
/// not `#ifdef __cplusplus`.
pub fn conditional_regions(src: &str) -> Vec<(usize, usize)> {
    let lines: Vec<&str> = src.lines().collect();
    let directive = |l: &str| -> Option<(String, String)> {
        let t = l.trim_start().strip_prefix('#')?.trim_start();
        let word: String = t.chars().take_while(|c| c.is_alphanumeric() || *c == '_').collect();
        let rest = t[word.len()..].trim().to_string();
        Some((word, rest))
    };
    let mut stack: Vec<(usize, bool)> = Vec::new(); // (start line, a choice)
    let mut out = Vec::new();
    for (i, l) in lines.iter().enumerate() {
        let Some((word, rest)) = directive(l) else { continue };
        match word.as_str() {
            "if" | "ifdef" | "ifndef" => {
                let name = rest.split_whitespace().next().unwrap_or("").to_string();
                let guard = word == "ifndef"
                    && lines[i + 1..].iter().find_map(|n| directive(n)).is_some_and(|(w, r)| w == "define" && r.split_whitespace().next() == Some(name.as_str()));
                let neutral = guard || name == "__cplusplus" || rest.contains("defined(__cplusplus)");
                stack.push((i + 1, !neutral));
            }
            "endif" => {
                if let Some((start, choice)) = stack.pop() {
                    if choice {
                        out.push((start, i + 1));
                    }
                }
            }
            _ => {}
        }
    }
    out
}

/// Blank conditional-compilation lines and bare column-0 `MACRO(args)` lines.
///
/// Conditional directives are removed so both branches are visible as one
/// stream of code; a macro invocation used as a statement with no `;` (e.g. a
/// function-generating macro) is removed so it does not glue onto the next
/// definition. `#define`/`#include` are kept. Length and newlines are preserved.
pub fn flatten_for_reparse(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    let mut continuing = false;
    for line in src.split_inclusive('\n') {
        let body = line.trim_end_matches(['\n', '\r']);
        let t = body.trim_start();
        let directive = t
            .strip_prefix('#')
            .map(|d| d.trim_start())
            .map(|d| {
                ["ifdef", "ifndef", "if", "elifdef", "elifndef", "elif", "else", "endif"]
                    .iter()
                    .any(|k| d.starts_with(k) && !d[k.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_'))
            })
            .unwrap_or(false);
        let bare_macro = !continuing && is_bare_macro_line(body);
        if directive || continuing || bare_macro {
            // Per byte, not per character: a multibyte character becomes as
            // many blanks as it had bytes, so every byte offset holds.
            let blanked: String = line.bytes().map(|b| if b == b'\n' || b == b'\r' { b as char } else { ' ' }).collect();
            out.push_str(&blanked);
            continuing = (directive || continuing) && body.ends_with('\\');
        } else {
            out.push_str(line);
        }
    }
    out
}

/// A loop macro rewritten to `while (args)` is classified by its own
/// definition: its header expanded with the arguments at the use, over the
/// body at the use. Without a single definition that expands, it is
/// `Unknown`.
fn reclassify_macro_loops(file: &mut CFile, raw: &[u8], src: &[u8], lists: &prepass::MacroLists) {
    use crate::complexity::loops::{classify_first_c_loop, BoundClass, MinTrips};
    for f in &mut file.functions {
        for l in &mut f.loops {
            let s = l.site.start_byte;
            if s >= raw.len() || l.site.end_byte > src.len() {
                continue;
            }
            let name_len = raw[s..].iter().take_while(|b| b.is_ascii_alphanumeric() || **b == b'_').count();
            let name = std::str::from_utf8(&raw[s..s + name_len]).unwrap_or("");
            if !lists.loop_macros.contains(name) {
                continue;
            }
            let text = std::str::from_utf8(&src[s..l.site.end_byte]).unwrap_or("");
            let class = paren_group_end(text.as_bytes(), "while".len()).and_then(|close| {
                let open = text.find('(')?;
                let args = prepass::split_args(&text[open + 1..close - 1]);
                let header = lists.expand_loop_header(name, &args)?;
                classify_first_c_loop(&format!("void __m(void) {{ {header} {} }}", &text[close..]))
            });
            match class {
                Some((class, bound, controls, assumptions, min)) => {
                    l.class = class;
                    l.bound_expression = bound;
                    l.controls = controls;
                    l.assumptions = assumptions;
                    l.min_trips = min;
                }
                None => {
                    l.class = BoundClass::Unknown;
                    l.bound_expression = format!("loop macro {name}");
                    l.controls.clear();
                    l.assumptions.clear();
                    l.min_trips = MinTrips::Zero;
                }
            }
        }
    }
}

/// `NAME(args)` alone on a line at column 0, NAME all caps, no trailing `;`.
fn is_bare_macro_line(line: &str) -> bool {
    let Some(open) = line.find('(') else { return false };
    let name = &line[..open];
    if name.is_empty() || !name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_') {
        return false;
    }
    let rest = line.trim_end();
    rest.ends_with(')') && paren_group_end(rest.as_bytes(), open) == Some(rest.len())
}

/// Byte spans of identifiers in code (outside comments and string/char literals).
fn code_identifiers(s: &[u8]) -> Vec<(usize, usize)> {
    lex(s).0
}

/// Byte spans of comments (outside string/char literals).
fn comment_spans(s: &[u8]) -> Vec<(usize, usize)> {
    lex(s).1
}

/// Byte spans, each a start and an end.
type Spans = Vec<(usize, usize)>;

/// Byte spans of identifiers in code, and of comments.
fn lex(s: &[u8]) -> (Spans, Spans) {
    let n = s.len();
    let (mut out, mut comments) = (Vec::new(), Vec::new());
    let mut i = 0;
    while i < n {
        let c = s[i];
        if c == b'/' && i + 1 < n && s[i + 1] == b'*' {
            let start = i;
            i += 2;
            while i + 1 < n && !(s[i] == b'*' && s[i + 1] == b'/') {
                i += 1;
            }
            i += 2;
            comments.push((start, i.min(n)));
        } else if c == b'/' && i + 1 < n && s[i + 1] == b'/' {
            let start = i;
            while i < n && s[i] != b'\n' {
                i += 1;
            }
            comments.push((start, i));
        } else if c == b'"' || c == b'\'' {
            i += 1;
            while i < n && s[i] != c && s[i] != b'\n' {
                if s[i] == b'\\' {
                    i += 1;
                }
                i += 1;
            }
            i += 1;
        } else if c.is_ascii_alphabetic() || c == b'_' {
            let start = i;
            while i < n && (s[i].is_ascii_alphanumeric() || s[i] == b'_') {
                i += 1;
            }
            out.push((start, i));
        } else if c.is_ascii_digit() {
            while i < n && (s[i].is_ascii_alphanumeric() || s[i] == b'_' || s[i] == b'.') {
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    (out, comments)
}

/// Index just past the `(...)` group starting at the first non-blank after `from`.
fn paren_group_end(s: &[u8], from: usize) -> Option<usize> {
    let mut j = from;
    while j < s.len() && (s[j] == b' ' || s[j] == b'\t') {
        j += 1;
    }
    if j >= s.len() || s[j] != b'(' {
        return None;
    }
    let mut depth = 0usize;
    while j < s.len() {
        match s[j] {
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(j + 1);
                }
            }
            _ => {}
        }
        j += 1;
    }
    None
}

/// Blank out annotation macros that tree-sitter cannot parse, preserving length
/// and newlines so every byte offset and line number stays valid.
///
/// An identifier is erased when it is in `words` or starts with one of
/// `prefixes`; a directly following balanced `( ... )` is erased with it.
/// String/char literals and comments are skipped.
pub fn erase_macros(src: &str, words: &[&str], prefixes: &[&str]) -> String {
    let s = src.as_bytes();
    let mut out = s.to_vec();
    let mut erased_to = 0;
    for (start, end) in code_identifiers(s) {
        if start < erased_to {
            continue;
        }
        let word = &src[start..end];
        if words.contains(&word) || prefixes.iter().any(|p| word.starts_with(p)) {
            let stop = paren_group_end(s, end).unwrap_or(end);
            for b in &mut out[start..stop] {
                if *b != b'\n' {
                    *b = b' ';
                }
            }
            erased_to = stop;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}

/// Rewrite loop macros `NAME(args) body` to `while (args) body`.
///
/// `while (a, b, c)` is a valid C comma expression, so iteration macros such
/// as `foreach(lc, list)` parse as real loops and keep their identifiers.
/// Only names of at least five characters can be rewritten in place.
pub fn loop_macros_as_while(src: &str, names: &[&str]) -> String {
    let s = src.as_bytes();
    let mut out = s.to_vec();
    for (start, end) in code_identifiers(s) {
        let word = &src[start..end];
        if word.len() >= 5 && names.contains(&word) && paren_group_end(s, end).is_some() {
            out[start..start + 5].copy_from_slice(b"while");
            for b in &mut out[start + 5..end] {
                *b = b' ';
            }
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| src.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// How many times this thread scanned back to a line's start.
        pub(super) static LINE_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
        /// How many times this thread looked up a node's parent to see whether
        /// the node opens a guard.
        pub(super) static GUARD_LOOKUPS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }
    /// Narratives read the text the graph parsed, every comment as written:
    /// the flattened re-parse when the graph keeps it, and a comment on a
    /// blanked line or in an erased macro's arguments still there to read.
    #[test]
    fn narratives_read_the_text_the_graph_parsed_with_every_comment() {
        let lists = prepass::derive_macros(&[("a.h".into(), "#define ALIGNED(n) __attribute__((aligned(n)))\n".into())]);
        let src = "ALIGNED(/* x */ 8) int k; // k\n";
        assert_eq!(narrative_text(&mut new_parser(), src, &lists), b"        /* x */    int k; // k\n");
        let src = "/* doc */\nFMT(3, 4)\nvoid\nf(int a) {\n}\n#ifdef X /* x */\nint a;\n#endif\n";
        assert_eq!(narrative_text(&mut new_parser(), src, &lists), b"/* doc */\n         \nvoid\nf(int a) {\n}\n         /* x */\nint a;\n      \n");
        let clean = "#ifdef X /* x */\nint a;\n#endif\n";
        assert_eq!(narrative_text(&mut new_parser(), clean, &lists), clean.as_bytes(), "a parse with no error is kept");
    }

    /// A prototype whose name is in parentheses (`int (f) (void);`, which
    /// keeps a function-like macro of that name from expanding) is named by
    /// its name, never by its return type.
    #[test]
    fn a_parenthesized_prototype_is_named_by_its_name() {
        let src = "LUA_API int (lua_gettop) (lua_State *L);\nLUA_API void (lua_settop) (lua_State *L, int idx);\nint (plain) (void);\n";
        let lists = prepass::derive_macros(&[("luaconf.h".into(), "#define LUA_API extern\n".into())]);
        for macros in [None, Some(&lists)] {
            let f = extract(&mut new_parser(), "lua.h", src, macros);
            let names: Vec<(&str, usize)> = f.prototypes.iter().map(|p| (p.name.as_str(), p.line)).collect();
            assert_eq!(names, [("lua_gettop", 1), ("lua_settop", 2), ("plain", 3)], "macro lists: {}", macros.is_some());
        }
        let f = extract(&mut new_parser(), "m.h", "M T (a, b) (void);\n", None);
        assert_eq!(f.prototypes.iter().map(|p| p.name.as_str()).collect::<Vec<_>>(), ["T"], "two parameters are no name in parentheses");
    }

    /// A comment after an enumerator's comma is its doc (lua's opcodes), and
    /// so is one after a variable declared on one line at file scope; a
    /// declaration over several lines or a prototype takes none.
    #[test]
    fn trailing_docs_of_enumerators_past_their_comma_and_of_one_line_globals() {
        let src = "enum op {\n  OP_MOVE,/*\tA B\t*/\n  OP_LOADI, /* A sBx */\n  OP_LAST /* last */\n};\nstatic int pipe_fds[2];   /* Pipe used to wake */\nstatic int a = 1, b; /* a and b */\nstatic const char *names[] = {\n  \"x\"\n}; /* names */\nint f(void); /* not a variable */\n";
        let f = extract(&mut new_parser(), "x.c", src, None);
        let members: Vec<(&str, Option<&str>)> = f.enums[0].members.iter().map(|m| (m.name.as_str(), m.comment.as_deref())).collect();
        assert_eq!(members, [("OP_MOVE", Some("A B")), ("OP_LOADI", Some("A sBx")), ("OP_LAST", Some("last"))]);
        let mut globals: Vec<(&str, Option<&str>)> = f.globals.iter().map(|g| (g.name.as_str(), g.comment.as_deref())).collect();
        globals.sort();
        assert_eq!(globals, [("a", Some("a and b")), ("b", Some("a and b")), ("names", None), ("pipe_fds", Some("Pipe used to wake"))]);
    }

    pub(crate) const CHARACTERIZATION: &str = r#"
int sum_of_primes(int max) { int total = 0; for (int i = 1; i <= max; ++i) { for (int j = 2; j < i; ++j) { if (i % j == 0) { goto next; } } total += i; next:; } return total; }
const char *get_words(int n) { switch (n) { case 1: return "one"; case 2: return "two"; default: return "lots"; } }
int logic(int a, int b, int c, int d) { if (a && b && c || d) return 1; return a ? b : (c ? d : 0); }
int sign(int x) { if (x > 0) return 1; else if (x < 0) return -1; else return 0; }
void loops(int n) { int i = 0; do { i++; } while (i < n); while (n--) { if (n == 3) break; else continue; } for (;;) { if (i) return; } }
int fact(int n) { return n <= 1 ? 1 : n * fact(n - 1); }
void empty(void) { }
void labels(int x) { again: x++; if (x < 3) goto again; { int y = x; (void) y; } }
"#;
    /// Values taken from the C layer before it used the complexity engine:
    /// `cx:complexity` and `cx:statementCount` must not move.
    #[test]
    fn cyclomatic_and_statement_counts_are_unchanged() {
        let f = extract(&mut new_parser(), "x.c", CHARACTERIZATION, None);
        let got: Vec<(&str, usize, usize)> = f.functions.iter().map(|x| (x.name.as_str(), x.complexity, x.statements)).collect();
        assert_eq!(
            got,
            vec![
                ("empty", 1, 0),
                ("fact", 2, 1),
                ("get_words", 3, 7),
                ("labels", 2, 5),
                ("logic", 7, 3),
                ("loops", 6, 9),
                ("sign", 3, 5),
                ("sum_of_primes", 4, 8),
            ]
        );
    }

    #[test]
    fn function_pointer_parameters_keep_their_names() {
        let f = extract(&mut new_parser(), "x.c", "int apply(int (*cmp)(int), int x) { return cmp(x); }\n", None);
        let names: Vec<&str> = f.functions[0].params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, vec!["cmp", "x"]);
    }

    #[test]
    fn macros_defined_in_c_files_are_extracted() {
        let f = extract(&mut new_parser(), "x.c", "#define LOCAL(x) ((x) * 2)\n#define LIMIT 10\nint f(int a) { return LOCAL(a); }\n", None);
        let names: Vec<&str> = f.macros.iter().map(|m| m.name.as_str()).collect();
        assert_eq!(names, vec!["LIMIT", "LOCAL"]);
    }

    #[test]
    fn c_functions_carry_tier_a_facts() {
        let f = extract(&mut new_parser(), "x.c", CHARACTERIZATION, None);
        let sop = f.functions.iter().find(|x| x.name == "sum_of_primes").unwrap();
        assert_eq!((sop.tier_a.cognitive, sop.tier_a.max_nesting, sop.tier_a.loop_count), (7, 3, 2));
        assert_eq!(sop.tier_a.cyclomatic, sop.complexity);
        assert_eq!(sop.definition_sha256.as_deref().map(str::len), Some(64));
        let fact = f.functions.iter().find(|x| x.name == "fact").unwrap();
        assert_eq!(fact.tier_a.self_calls, 1);
    }

    #[test]
    fn definition_sha256_skips_invalid_utf8_files_and_keeps_crlf() {
        use sha2::{Digest, Sha256};
        let crlf = "/* c */\r\nint f(void)\r\n{\r\n\treturn 1;\r\n}\r\n";
        let f = extract_with(&mut new_parser(), "x.c", crlf, None, true);
        let start = crlf.find("int").unwrap();
        let end = crlf.rfind('}').unwrap() + 1;
        let expected: String = Sha256::digest(&crlf.as_bytes()[start..end]).iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(f.functions[0].definition_sha256.as_deref(), Some(expected.as_str()));
        let lossy = extract_with(&mut new_parser(), "x.c", "int f(void) { return '\u{fffd}'; }", None, false);
        assert_eq!(lossy.functions[0].definition_sha256, None, "lossy text is not the file's bytes");
        assert!(lossy.hash_skipped);
    }

    #[test]
    fn definition_sha256_survives_a_reparse_after_multibyte_text() {
        use sha2::{Digest, Sha256};
        let src = "int g(int x) {\n    if (x == 1)\n        return 1;\n#ifdef FOO /* café – note */\n    else if (x == 2)\n        return 2;\n#endif\n    else\n        return 0;\n}\n\nint h(int y)\n{\n    return y;\n}\n";
        assert_eq!(flatten_for_reparse(src).len(), src.len(), "blanking keeps every byte offset");
        let f = extract(&mut new_parser(), "x.c", src, None);
        for (name, start, end) in [("g", src.find("int g").unwrap(), src.find("}\n\nint h").unwrap() + 1), ("h", src.find("int h").unwrap(), src.rfind('}').unwrap() + 1)] {
            let func = f.functions.iter().find(|x| x.name == name).unwrap();
            let expected: String = Sha256::digest(&src.as_bytes()[start..end]).iter().map(|b| format!("{b:02x}")).collect();
            assert_eq!(func.definition_sha256.as_deref(), Some(expected.as_str()), "{name}");
        }
    }

    #[test]
    fn a_loop_macro_is_classified_by_its_own_header() {
        use crate::complexity::loops::BoundClass;
        let src = "#define RETRY(n) for (;;)\n#define REPEAT(i, n) for (int i = 0; i < (n); i++)\nvoid f(int x, int n) { RETRY(3) { if (x) break; } REPEAT(i, n) { x++; } REPEAT(i, n) { n++; } }\n";
        let lists = prepass::derive_macros(&[("x.c".to_string(), src.to_string())]);
        let f = extract(&mut new_parser(), "x.c", src, Some(&lists));
        let classes: Vec<BoundClass> = f.functions[0].loops.iter().map(|l| l.class).collect();
        assert_eq!(classes, vec![BoundClass::Unbounded, BoundClass::Size, BoundClass::Unknown]);
        assert_eq!(f.functions[0].loops[1].bound_expression, "n");
        // A header the parser cannot read in full (a type as a macro argument)
        // still classifies when its condition and update are clean.
        let src = "#define DFOREACH(it, h) for (CHECK_TYPE(h, head *), (it).cur = (h)->next; (it).cur != (h); (it).cur = (it).cur->next)\nvoid g(struct head *h) { struct iter it; DFOREACH(it, h) { use(it.cur); } }\n";
        let lists = prepass::derive_macros(&[("x.c".to_string(), src.to_string())]);
        let f = extract(&mut new_parser(), "x.c", src, Some(&lists));
        assert_eq!(f.functions[0].loops[0].class, BoundClass::Sentinel, "{:?}", f.functions[0].loops[0]);
    }

    #[test]
    fn erase_preserves_length_and_lines() {
        let src = "int x node_attr(a, b(c));\n/* DLLIMPORT */ extern DLLIMPORT int y;\n";
        let out = erase_macros(src, &["node_attr", "DLLIMPORT"], &[]);
        assert_eq!(out.len(), src.len());
        assert_eq!(out.lines().count(), src.lines().count());
        assert!(!out.contains("node_attr"));
        assert!(out.contains("/* DLLIMPORT */"), "comments are left alone");
        assert!(!out.contains("extern DLLIMPORT"));
    }

    #[test]
    fn reparse_recovers_from_conditionals_in_statements() {
        let src = "int a(int t)\n{\n\tif (t == 1)\n\t\treturn 1;\n#ifdef X\n\telse if (t == 2)\n\t\treturn 2;\n#endif\n\telse\n\t{\n\t\treturn 0;\n\t}\n}\n\nGEN_FUNCS(foo)\nint b(void)\n{\n\treturn 3;\n}\n";
        let f = extract(&mut new_parser(), "x.c", src, None);
        let names: Vec<&str> = f.functions.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["a", "b"]);
        assert_eq!(f.functions[1].start_line, 16, "line numbers survive the re-parse");
    }

    #[test]
    fn loop_macros_become_loops() {
        let src = "void f(List *l) { ListCell *lc; /* foreach(x) */ foreach(lc, l) { g(lc); } }";
        let out = loop_macros_as_while(src, &["foreach"]);
        assert_eq!(out.len(), src.len());
        assert!(out.contains("while  (lc, l)"));
        assert!(out.contains("/* foreach(x) */"), "comments are left alone");
        let f = extract(&mut new_parser(), "x.c", &out, None);
        assert_eq!(f.parse_errors, 0);
        assert!(f.functions[0].calls.contains("g"));
        assert_eq!(f.functions[0].complexity, 2);
    }

    #[test]
    fn extracts_function_profile() {
        let src = r#"
/*
 * add_checked - add two ints, failing on overflow
 */
static int
add_checked(int a, int b)
{
    int r;
    if (add_overflows(a, b, &r))
        report(ERROR_LEVEL,
               (code(ERRCODE_OUT_OF_RANGE),
                message("integer out of range")));
    return r;
}
"#;
        let mut p = new_parser();
        let f = extract(&mut p, "x.c", src, None);
        assert_eq!(f.functions.len(), 1);
        let fun = &f.functions[0];
        assert_eq!(fun.name, "add_checked");
        assert!(fun.is_static);
        assert_eq!(fun.signature, "int add_checked(int, int)");
        assert_eq!(fun.params[1].name, "b");
        assert!(fun.identifiers.contains("ERRCODE_OUT_OF_RANGE"));
        assert!(fun.calls.contains("report") && fun.calls.contains("message"));
        assert_eq!(fun.comment.as_deref(), Some("add_checked - add two ints, failing on overflow"));
        assert_eq!(fun.complexity, 2);
    }

    fn parse(src: &str) -> CFile {
        extract(&mut new_parser(), "t.c", src, None)
    }

    #[test]
    fn a_comment_run_is_taken_whole() {
        let f = parse("// one\n// two\n/* three */\nint f(void) { return 0; }\n");
        assert_eq!(f.functions[0].comment.as_deref(), Some("one two three"));
    }

    /// In C one blank line may stand between a comment run and the
    /// declaration it documents.
    #[test]
    fn one_blank_line_is_allowed_in_c() {
        let f = parse("/* far */\n\nint f(void) { return 0; }\n");
        assert_eq!(f.functions[0].comment.as_deref(), Some("far"));
    }

    /// A declaration with no comment right before it costs no line scan:
    /// thousands of fields on one generated line stay linear.
    #[test]
    fn no_line_is_scanned_when_nothing_above_is_a_comment() {
        let fields: String = (0..3000).map(|i| format!("int f{i}; ")).collect();
        let src = format!("struct s {{ {fields}}};\nenum e {{ {} }};\nint g(void) {{ return 0; }}\n", (0..3000).map(|i| format!("M{i},")).collect::<String>());
        LINE_SCANS.with(|n| n.set(0));
        let f = parse(&src);
        assert_eq!((f.structs[0].fields.len(), f.enums[0].members.len()), (3000, 3000));
        assert_eq!(LINE_SCANS.with(|n| n.get()), 0);
    }

    /// A comment that ends on the row its declaration starts on can never be
    /// in the declaration's run, so finding that costs no line scan: 3,000
    /// fields, each with a trailing comment, on one line.
    #[test]
    fn a_trailing_comment_on_the_declarations_row_costs_no_scan() {
        let fields: String = (0..3000).map(|i| format!("int f{i}; /* c{i} */ ")).collect();
        let src = format!("struct s {{ {fields}}};\n");
        LINE_SCANS.with(|n| n.set(0));
        let f = parse(&src);
        assert_eq!(f.structs[0].fields.len(), 3000);
        assert_eq!(f.structs[0].fields[2999].comment.as_deref(), Some("c2999"));
        assert_eq!(LINE_SCANS.with(|n| n.get()), 0);
    }

    /// An enum member's leading comment wins over its trailing one. A's
    /// trailing comment comes after its comma, so it never counts (see the
    /// next test); B is the last member and C's comment comes before its
    /// comma, so both of them have a trailing comment that would win if it
    /// were tried first.
    #[test]
    fn an_enum_members_leading_comment_wins_over_its_trailing_one() {
        let f = parse(
            "enum e {\n  /* lead A */\n  A, /* tail A */\n  /* lead C */\n  C /* tail C */,\n  /* lead B */\n  B /* tail B */\n};\n",
        );
        let m = &f.enums[0].members;
        assert_eq!(m[0].comment.as_deref(), Some("lead A"));
        assert_eq!(m[1].comment.as_deref(), Some("lead C"));
        assert_eq!(m[2].comment.as_deref(), Some("lead B"));
    }

    /// The same member with no leading comment: its trailing comment, before
    /// the comma, is its doc. So C above is a member whose order is tested.
    #[test]
    fn a_trailing_comment_before_the_comma_is_a_members_doc() {
        let f = parse("enum e {\n  C /* tail C */,\n  B\n};\n");
        assert_eq!(f.enums[0].members[0].comment.as_deref(), Some("tail C"));
    }

    /// A member's trailing comment is its doc past the comma tree-sitter-c
    /// puts right after the member: `A, /* about A */` as `B /* about B */`.
    #[test]
    fn an_enum_members_trailing_comment_counts_past_its_comma() {
        let f = parse("enum e {\n  A, /* about A */\n  B /* about B */\n};\n");
        let m = &f.enums[0].members;
        assert_eq!(m[0].comment.as_deref(), Some("about A"));
        assert_eq!(m[1].comment.as_deref(), Some("about B"));
    }

    /// A column-0 `NAME(args)` line the re-parse blanks (here the file
    /// re-parses for its broken else-if chain) is part of the head.
    #[test]
    fn a_column_0_macro_line_the_reparse_blanks_is_part_of_the_head() {
        let src = "int a(int t)\n{\n\tif (t == 1)\n\t\treturn 1;\n#ifdef A\n\telse if (t == 2)\n\t\treturn 2;\n#endif\n\telse\n\t\treturn 0;\n}\n/* doc */\nJEMALLOC_FORMAT_PRINTF(2, 3)\nstatic void f(const char *fmt, ...) { }\n";
        assert!(flatten_for_reparse(src).contains("\n                            \nstatic void f"), "the re-parse blanks the line");
        let f = parse(src);
        assert_eq!(f.parse_errors, 0, "the re-parse is the parse kept");
        let fun = f.functions.iter().find(|x| x.name == "f").unwrap();
        assert_eq!((fun.start_line, fun.comment.as_deref()), (14, Some("doc")));
    }

    #[test]
    fn two_blank_lines_end_the_run() {
        let f = parse("/* far */\n\n\nint f(void) { return 0; }\n");
        assert_eq!(f.functions[0].comment, None);
    }

    /// A line the parse does not see (an attribute macro the prepass erases)
    /// is part of the declaration's head: the comment above it is the doc,
    /// with one blank line allowed above the head as anywhere.
    #[test]
    fn an_attribute_line_is_part_of_the_head() {
        for src in [
            "#define NOINLINE __attribute__((noinline))\n/* doc */\nNOINLINE\nint f(void) { return 0; }\n",
            "#define NOINLINE __attribute__((noinline))\n/* doc */\n\nNOINLINE\nint f(void) { return 0; }\n",
        ] {
            let lists = prepass::derive_macros(&[("t.c".to_string(), src.to_string())]);
            let f = extract(&mut new_parser(), "t.c", src, Some(&lists));
            assert_eq!(f.functions[0].comment.as_deref(), Some("doc"), "{src:?}");
        }
    }

    /// When a re-parse blanks every conditional line, an opening guard line
    /// is still looked through and any other conditional line still ends the
    /// run.
    #[test]
    fn a_guard_line_a_reparse_blanks_is_still_a_guard_line() {
        // The else-if chain broken by `#ifdef A` makes the file re-parse with
        // every conditional line blanked.
        let broken = "int a(int t)\n{\n\tif (t == 1)\n\t\treturn 1;\n#ifdef A\n\telse if (t == 2)\n\t\treturn 2;\n#endif\n\telse\n\t\treturn 0;\n}\n";
        let doc = |tail: &str| {
            let f = parse(&format!("{broken}{tail}"));
            f.functions.iter().find(|x| x.name == "f").unwrap().comment.clone()
        };
        assert_eq!(doc("/* doc */\n#ifdef X\n\n#  if Y\nint f(void) { return 0; }\n#endif\n#endif\n").as_deref(), Some("doc"));
        assert_eq!(doc("#ifdef X\n/* doc */\n#else\nint f(void) { return 0; }\n#endif\n"), None);
        assert_eq!(doc("#ifdef X\n/* doc */\n#endif\nint f(void) { return 0; }\n"), None);
    }

    #[test]
    fn a_long_comment_is_not_cut() {
        let body = "x".repeat(5000);
        let f = parse(&format!("/* {body} */\nint f(void) {{ return 0; }}\n"));
        assert_eq!(f.functions[0].comment.as_ref().map(|c| c.len()), Some(5000));
    }

    #[test]
    fn a_field_keeps_its_same_line_comment_when_it_has_no_leading_one() {
        let f = parse("struct s {\n  int a; /* the a */\n  /* lead */\n  int b; /* tail */\n};\n");
        let fields = &f.structs[0].fields;
        assert_eq!(fields[0].comment.as_deref(), Some("the a"));
        assert_eq!(fields[1].comment.as_deref(), Some("lead"));
    }

    #[test]
    fn body_hash_ignores_comments_and_whitespace() {
        let a = "int f(void) { return 1; }";
        let b = "int f(void)\n{\n    /* one */\n    return   1;\n}\n";
        let c = "int f(void) { return 2; }";
        let h = |s| extract(&mut new_parser(), "x.c", s, None).functions[0].body_hash.clone();
        assert_eq!(h(a), h(b));
        assert_ne!(h(a), h(c));
    }

    #[test]
    fn a_parser_that_cannot_parse_gives_one_error_and_nothing_else() {
        let f = extract_with(&mut Parser::new(), "t.c", "int f(void) { return 0; }\n", None, true);
        assert_eq!((f.parse_errors, f.functions.len()), (1, 0));
    }

    /// Flattening blanks the column-0 `BAR(int a)` line, the function's own
    /// name: that re-parse has more errors, so the first parse is kept.
    #[test]
    fn a_reparse_no_cleaner_than_the_first_is_not_taken() {
        let src = "static int\nBAR(int a)\n{ return a; }\nint g( {\n";
        let f = parse(src);
        assert_eq!(f.parse_errors, 1);
        assert_eq!(f.functions.iter().map(|x| x.name.as_str()).collect::<Vec<_>>(), ["BAR"]);
    }

    #[test]
    fn an_empty_file_has_no_header_comment() {
        let f = parse("");
        assert_eq!((f.header_comment.as_deref(), f.parse_errors), (None, 0));
    }

    #[test]
    fn a_parenthesized_function_name_is_not_taken() {
        assert!(parse("int (f)(void) { return 0; }\n").functions.is_empty());
    }

    #[test]
    fn fields_inside_conditionals_are_collected() {
        let f = parse("struct S {\n  int a;\n#ifdef X\n  int b;\n#endif\n};\n");
        let fields: Vec<(&str, usize)> = f.structs[0].fields.iter().map(|x| (x.name.as_str(), x.line)).collect();
        assert_eq!(fields, [("a", 2), ("b", 4)]);
    }

    #[test]
    fn a_declaration_with_no_declarator_names_nothing() {
        let f = parse("struct S;\n");
        assert!(f.globals.is_empty() && f.top_level_calls.is_empty() && f.structs.is_empty());
    }

    /// `FOO(bar);` parses as a call; with a storage class it parses as a
    /// declaration of `bar` with type `FOO`. Both are macro calls.
    #[test]
    fn a_macro_call_at_file_scope_is_a_call_not_a_variable() {
        let f = parse("FOO(bar);\nstatic DEFINE_MUTEX(lock);\n");
        assert!(f.globals.is_empty());
        let calls: Vec<(String, String)> = f.top_level_calls.into_iter().collect();
        assert_eq!(calls, [("DEFINE_MUTEX".to_string(), "lock".to_string()), ("FOO".to_string(), "bar".to_string())]);
    }

    #[test]
    fn extern_and_header_variables_are_not_globals() {
        let globals = |path: &str, src: &str| extract(&mut new_parser(), path, src, None).globals.len();
        assert_eq!(globals("t.c", "int x;\n"), 1);
        assert_eq!(globals("t.c", "extern int x;\n"), 0);
        assert_eq!(globals("t.h", "int x;\n"), 0);
    }

    #[test]
    fn an_unnamed_parameter_keeps_its_type_and_a_comment_is_no_parameter() {
        let f = parse("void f(int *, int a /* the a */) {}\n");
        let params: Vec<(&str, &str)> = f.functions[0].params.iter().map(|p| (p.name.as_str(), p.type_text.as_str())).collect();
        assert_eq!(params, [("", "int *"), ("a", "int")]);
    }

    #[test]
    fn anonymous_enums_and_enum_references_are_no_enums() {
        let f = parse("enum { A, B };\nenum E e;\n");
        assert!(f.enums.is_empty());
        assert_eq!(f.globals.iter().map(|g| g.name.as_str()).collect::<Vec<_>>(), ["e"]);
    }

    #[test]
    fn a_typedef_with_a_body_is_its_type_not_a_typedef() {
        let f = parse("typedef struct { int a; } T;\n");
        assert_eq!(f.structs.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(), ["T"]);
        assert!(f.typedefs.is_empty());
    }

    #[test]
    fn a_comment_of_rules_only_is_no_comment() {
        assert_eq!(clean_comment("/* ======== */"), None);
        assert_eq!(parse("int x;\n/* ---- */\nint f(void) { return 0; }\n").functions[0].comment, None);
    }

    /// tree-sitter-c ends a `#define` at a block comment that more of the
    /// definition follows; the preprocessor reads on to the last continuation
    /// line, and so does the macro's end and its value.
    #[test]
    fn a_macro_ends_at_its_last_continuation_line_past_a_comment() {
        let f = parse("#define set(ci,st)  \\\n  check(((st) & 7) == (st),   /* must fit */  \\\n            ((ci)->s = (st)))\n\nint after;\n");
        let m = f.macros.iter().find(|m| m.name == "set").unwrap();
        assert_eq!((m.line, m.end_line), (1, 3));
        assert_eq!(m.value, "check(((st) & 7) == (st), /* must fit */ \\ ((ci)->s = (st)))");
        let f = parse("#define X 1 /* c */ \\\n  + 2\nint y;\n");
        assert_eq!((f.macros[0].end_line, f.macros[0].value.as_str()), (2, "1 /* c */ \\ + 2"));
    }

    /// Code after a comment on a define's last line is part of the value
    /// even when the line count was right.
    #[test]
    fn a_macro_value_goes_on_past_a_comment_on_its_line() {
        let f = parse("#define X 1 /* c */ + 2\n#define Y 1 /* multi\n line */ + 2\nint y;\n");
        let got: Vec<(&str, usize, &str)> = f.macros.iter().map(|m| (m.name.as_str(), m.end_line, m.value.as_str())).collect();
        assert_eq!(got, [("X", 1, "1 /* c */ + 2"), ("Y", 3, "1 /* multi line */ + 2")]);
    }

    /// A comment that ends the line, a plain continuation and a `//` comment
    /// continued by a backslash were already read to the right end.
    #[test]
    fn macros_the_parse_ends_right_are_as_they_were() {
        let f = parse("#define X 1 /* c */\n#define M(a) \\\n  (a)\n#define Y\n#define Z 1 // c \\\n 2\nint y;\n");
        let got: Vec<(&str, usize, usize, &str)> = f.macros.iter().map(|m| (m.name.as_str(), m.line, m.end_line, m.value.as_str())).collect();
        assert_eq!(got, [("M", 2, 3, "(a)"), ("X", 1, 1, "1"), ("Y", 4, 4, ""), ("Z", 5, 6, "1 // c \\ 2")]);
    }

    /// Quotes are skipped, escapes in them included, so a `/*` or `//` in a
    /// string opens nothing; a `/*` inside a `//` comment opens nothing
    /// either. A file can end inside a directive.
    #[test]
    fn a_directive_ends_where_the_preprocessor_ends_it() {
        let end_line = |src: &str| src[..directive_end(src.as_bytes(), 0)].matches('\n').count() + 1;
        assert_eq!(end_line("#define S \"a /* b\" 1\nint y;\n"), 1);
        assert_eq!(end_line("#define Q \"\\\" /*\" 2\nint y;\n"), 1);
        assert_eq!(end_line("#define C '\\'' /* c */ \\\n  + 3\nint y;\n"), 2);
        assert_eq!(end_line("#define W 1 // a /* b\nint y;\n"), 1);
        assert_eq!(end_line("#define B 1 /* a\n b */ + 2\nint y;\n"), 2);
        assert_eq!(end_line("#define E 1 \\\n  + 2 \\"), 2);
        assert_eq!(end_line("#define O 1 /* open\n"), 2);
    }

    /// A file that ends inside a define's continuation, with no newline.
    #[test]
    fn a_define_at_the_end_of_the_file_ends_there() {
        let f = parse("int y;\n#define E 1 /* c */ \\\n  + 2 \\");
        assert_eq!((f.macros[0].line, f.macros[0].end_line, f.macros[0].value.as_str()), (2, 3, "1 /* c */ \\ + 2 \\"));
    }

    #[test]
    fn only_comments_and_space_are_nothing_more() {
        assert!(only_comments_and_space(b" /* c */ // d\n  \\ /* open"));
        assert!(!only_comments_and_space(b" /* c */ + 2"));
        assert!(!only_comments_and_space(b" // d\n x"));
    }

    /// Only comments after the parsed value leave it as it is, a `//` one
    /// included.
    #[test]
    fn comments_after_a_value_leave_it_as_parsed() {
        let f = parse("#define V 1 /* c */ // d\nint y;\n");
        assert_eq!((f.macros[0].end_line, f.macros[0].value.as_str()), (1, "1"));
    }

    /// A comment documents the declaration that opens the `#if`,
    /// `#ifdef` or `#ifndef` lines below it, any spacing after the `#`.
    #[test]
    fn a_comment_documents_through_an_opening_guard() {
        let f = parse("// bpo-42262 added Py_NewRef()\n#if PY_VERSION_HEX < 0x030A00A3 && !defined(Py_NewRef)\nstatic inline int _Py_NewRef(int o) { return o; }\n#endif\n");
        assert_eq!(f.functions[0].comment.as_deref(), Some("bpo-42262 added Py_NewRef()"));
        let f = parse("/* the point */\n#  ifndef POINT\nstruct point { int x; };\n#  endif\n");
        assert_eq!(f.structs[0].comment.as_deref(), Some("the point"));
        let f = parse("struct s {\n  /* the size */\n#ifdef SIZED\n  int n;\n#endif\n};\n");
        assert_eq!(f.structs[0].fields[0].comment.as_deref(), Some("the size"));
    }

    /// Nested guards are walked the same way, and a condition continued on a
    /// second line is still the guard's line.
    #[test]
    fn nested_guards_are_walked_the_same_way() {
        let f = parse("/* doc */\n#ifdef A\n#  ifndef B\n#if defined(C) && \\\n    defined(D)\nint f(void) { return 0; }\nint g(void) { return 1; }\n#endif\n#endif\n#endif\n");
        assert_eq!(comments(&f), [("f", Some("doc")), ("g", None)]);
    }

    /// At most one blank line in all, above or below a guard line.
    #[test]
    fn one_blank_line_and_a_guard() {
        for (src, want) in [
            ("// doc\n\n#if A\nint f(void) { return 0; }\n#endif\n", Some("doc")),
            ("// doc\n#if A\n\nint f(void) { return 0; }\n#endif\n", Some("doc")),
            ("// doc\n#if A\n\n#ifdef B\nint f(void) { return 0; }\n#endif\n#endif\n", Some("doc")),
            ("// doc\n\n#if A\n\nint f(void) { return 0; }\n#endif\n", None),
            ("// doc\n\n\n#if A\nint f(void) { return 0; }\n#endif\n", None),
        ] {
            assert_eq!(parse(src).functions[0].comment.as_deref(), want, "{src}");
        }
    }

    /// Any directive other than an opening guard ends the run: a `#define`
    /// or an `#include` before the declaration, inside the guard or above it.
    #[test]
    fn a_define_between_ends_the_run() {
        for src in [
            "// doc\n#if A\n#define X 1\nint f(void) { return 0; }\n#endif\n",
            "// doc\n#define X 1\n#if A\nint f(void) { return 0; }\n#endif\n",
            "// doc\n#ifdef A\n#include <x.h>\nint f(void) { return 0; }\n#endif\n",
        ] {
            assert_eq!(parse(src).functions[0].comment, None, "{src}");
        }
    }

    /// `#else`, `#elif` and `#endif` end the run: only the first branch's
    /// first declaration opens the guard.
    #[test]
    fn an_else_or_endif_between_ends_the_run() {
        let f = parse("// doc\n#if A\nint g(void) { return 1; }\n#else\nint f(void) { return 0; }\n#endif\n");
        assert_eq!(comments(&f), [("f", None), ("g", Some("doc"))]);
        let f = parse("// doc\n#if A\nint g(void) { return 1; }\n#elif B\nint f(void) { return 0; }\n#endif\n");
        assert_eq!(comments(&f), [("f", None), ("g", Some("doc"))]);
        for src in [
            "// doc\n#if A\n#endif\nint f(void) { return 0; }\n",
            "#if A\n// doc\n#endif\nint f(void) { return 0; }\n",
            "// doc\n#if A\n#ifdef B\n#endif\nint f(void) { return 0; }\n#endif\n",
        ] {
            assert_eq!(parse(src).functions[0].comment, None, "{src}");
        }
    }

    /// A guard whose first child is not a declaration documents nothing
    /// through it, and the declaration after that child is not its first.
    #[test]
    fn a_guard_whose_first_child_is_not_a_declaration() {
        let f = parse("// doc\n#if A\nREGISTER(x);\nint f(void) { return 0; }\n#endif\n");
        assert_eq!(f.functions[0].comment, None);
        let f = parse("// doc\n#if A\n// inner\nint f(void) { return 0; }\n#endif\n");
        assert_eq!(f.functions[0].comment.as_deref(), Some("inner"));
    }

    /// A parent is looked up only when the node before the declaration
    /// starts on an `#if`, `#ifdef` or `#ifndef` line: a tree-sitter parent
    /// lookup walks down from the root, so one per declaration would cost a
    /// long file dearly.
    #[test]
    fn a_parent_is_looked_up_only_after_an_opening_guard_line() {
        let decls: String = (0..300).map(|i| format!("int g{i};\n")).collect();
        let src = format!("typedef int if_t;\nstruct s {{\n  if_t a;\n  int b;\n}};\n{decls}#if A\n#endif\nint f(void) {{ return 0; }}\n");
        GUARD_LOOKUPS.with(|n| n.set(0));
        let f = parse(&src);
        assert_eq!(f.structs[0].fields.len(), 2);
        assert_eq!(GUARD_LOOKUPS.with(|n| n.get()), 1, "only for f, after the #if block");
    }

    fn comments(f: &CFile) -> Vec<(&str, Option<&str>)> {
        let mut v: Vec<(&str, Option<&str>)> = f.functions.iter().map(|g| (g.name.as_str(), g.comment.as_deref())).collect();
        v.sort();
        v
    }

    /// A node the parse runs past the define's own end (here it mis-reads the
    /// define above a declaration) keeps the parse's end: the preprocessor's
    /// end only ever moves an end later.
    #[test]
    fn a_macro_the_parse_runs_long_keeps_the_parse_end() {
        let src = "#define pushvfstring(L, argp, fmt, msg)\t\\\n  { va_start(argp, fmt); \\\n  msg = luaO_pushvfstring(L, fmt, argp); \\\n  va_end(argp); \\\n  if (msg == NULL) luaD_throw(L, LUA_ERRMEM);  /* only after 'va_end' */ }\n\n\nLUAI_FUNC int luaO_utf8esc (char *buff, l_uint32 x);\n";
        let f = parse(src);
        let got: Vec<(&str, usize, usize)> = f.macros.iter().map(|m| (m.name.as_str(), m.line, m.end_line)).collect();
        assert_eq!(got, [("LUAI_FUNC", 1, 8)]);
    }
}
