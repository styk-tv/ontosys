//! A narrative's text: its comment or docstring without the comment syntax.
//! Every word stays (`TODO`, `SAFETY:`, `Copyright` included); the exact
//! source bytes stay addressable by blob id and byte range.

/// The lines of `text`, a final `\r` on each taken as part of its line ending.
fn lines(text: &str) -> impl Iterator<Item = &str> {
    text.split('\n').map(|l| l.strip_suffix('\r').unwrap_or(l))
}

/// One comment token's text. A line comment loses the longest of `///`,
/// `//!`, `//` and `#`, then one space. A block comment loses its opener
/// (`/**`, `/*!`, `/*`) and `*/`; each later line whose trimmed start is `*`
/// loses its leading whitespace, that `*` and one space; the first line loses
/// one leading space; an empty first line and a blank last line are dropped.
pub(crate) fn comment_text(token: &str) -> String {
    if let Some(body) = token.strip_prefix("/*") {
        return block_text(body);
    }
    let token = token.strip_suffix('\r').unwrap_or(token);
    let rest = ["///", "//!", "//", "#"].iter().find_map(|p| token.strip_prefix(p)).unwrap_or(token);
    rest.strip_prefix(' ').unwrap_or(rest).to_string()
}

/// A block comment's text, its `/*` already gone.
fn block_text(body: &str) -> String {
    let body = body.strip_suffix("*/").unwrap_or(body);
    // `/**/` is empty: its star is the closer's, not a doc opener's
    let body = if body.is_empty() { body } else { body.strip_prefix(['*', '!']).unwrap_or(body) };
    let mut out: Vec<&str> = Vec::new();
    for (n, line) in lines(body).enumerate() {
        out.push(if n == 0 {
            line.strip_prefix(' ').unwrap_or(line)
        } else {
            match line.trim_start().strip_prefix('*') {
                Some(after) => after.strip_prefix(' ').unwrap_or(after),
                None => line,
            }
        });
    }
    if out.len() > 1 && out[0].is_empty() {
        out.remove(0);
    }
    if out.len() > 1 && out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    out.join("\n")
}

/// One docstring token's text: without its string prefix (`r`, `u`, `b`
/// and their mixes, any case) and its quotes, the content raw (no dedent).
pub(crate) fn docstring_text(token: &str) -> String {
    let body = token.trim_start_matches(['r', 'R', 'u', 'U', 'b', 'B']);
    let inner = ["\"\"\"", "'''", "\"", "'"]
        .iter()
        .find_map(|q| body.strip_prefix(q).and_then(|b| b.strip_suffix(q)))
        .unwrap_or(body);
    lines(inner).collect::<Vec<_>>().join("\n")
}

/// A run of comment tokens' text: each token's, joined with `\n`.
pub(crate) fn run_text(tokens: &[&str]) -> String {
    tokens.iter().map(|t| comment_text(t)).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_line_comment_loses_its_prefix_and_one_space() {
        assert_eq!(comment_text("/// a"), "a");
        assert_eq!(comment_text("//! a"), "a");
        assert_eq!(comment_text("//  two"), " two", "only one space goes");
        assert_eq!(comment_text("//no space"), "no space");
        assert_eq!(comment_text("#x"), "x");
        assert_eq!(comment_text("# x"), "x");
        assert_eq!(comment_text("#!/usr/bin/env python"), "!/usr/bin/env python", "a shebang keeps its words");
        assert_eq!(comment_text("//// four"), "/ four", "the longest prefix is ///");
    }

    #[test]
    fn a_block_comment_loses_its_opener_closer_and_stars() {
        assert_eq!(comment_text("/**\n * a\n *  b\n */"), "a\n b");
        assert_eq!(comment_text("/* a */"), "a ");
        assert_eq!(comment_text("/** a */"), "a ");
        assert_eq!(comment_text("/*! a */"), "a ");
        assert_eq!(comment_text("/**/"), "");
        assert_eq!(comment_text("/*\n   plain\n     indented\n*/"), "   plain\n     indented", "lines without a star keep their spaces");
        assert_eq!(comment_text("/* a\n *b */"), "a\nb ", "the space before */ stays, as in /* a */");
        assert_eq!(comment_text("/* open to the end\n * b"), "open to the end\nb", "an unterminated block keeps its lines");
    }

    #[test]
    fn a_docstring_loses_its_prefix_and_quotes_and_keeps_its_content_raw() {
        assert_eq!(docstring_text("r'''x\\n'''"), "x\\n");
        assert_eq!(docstring_text("\"\"\"Doc.\n\n    More.\n    \"\"\""), "Doc.\n\n    More.\n    ", "no dedent");
        assert_eq!(docstring_text("Rb'x'"), "x");
        assert_eq!(docstring_text("u\"y\""), "y");
        assert_eq!(docstring_text("'''a\r\nb'''"), "a\nb");
    }

    #[test]
    fn crlf_is_a_line_ending() {
        assert_eq!(run_text(&["// a\r", "// b\r"]), "a\nb");
        assert_eq!(comment_text("/* a\r\n * b\r\n */"), "a\nb");
    }
}
