//! # Strict N-Triples check
//!
//! A graph file is only usable by a strict loader if every line is valid
//! N-Triples. `violations` finds the lines that are not, so the build can
//! refuse to write them. It refuses what oxigraph's checked parser refuses,
//! so a file that passed it can be read back unchecked.

use oxigraph::io::{RdfFormat, RdfParser, TextPosition};
use rayon::prelude::*;
use std::collections::BTreeMap;
use std::ops::Range;

/// One refused line: its 1-based number and why.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    pub line: usize,
    pub reason: String,
}

/// About how many bytes each parallel piece of the text holds.
const PIECE: usize = 1 << 22;

/// Lines of `nt` that a strict N-Triples loader would refuse: those the
/// hand check below names (with its reason), and those oxigraph's checked
/// parser refuses. The text is checked in pieces, in parallel.
pub fn violations(nt: &str) -> Vec<Violation> {
    let found: Vec<(usize, BTreeMap<usize, String>)> = pieces(nt, PIECE).into_par_iter().map(piece_violations).collect();
    let mut out = Vec::new();
    let mut before = 0;
    for (lines, refused) in found {
        out.extend(refused.into_iter().map(|(i, reason)| Violation { line: before + i + 1, reason }));
        before += lines;
    }
    out
}

/// `nt` cut just after a line end every `size` bytes or so.
fn pieces(nt: &str, size: usize) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = nt;
    while rest.len() > size {
        let Some(i) = rest.as_bytes()[size..].iter().position(|&b| b == b'\n') else { break };
        let (piece, tail) = rest.split_at(size + i + 1);
        out.push(piece);
        rest = tail;
    }
    if !rest.is_empty() {
        out.push(rest);
    }
    out
}

/// One piece: how many lines it ends, and its refused lines (0-based within it).
fn piece_violations(text: &str) -> (usize, BTreeMap<usize, String>) {
    let mut refused: BTreeMap<usize, String> = text
        .lines()
        .enumerate()
        .filter(|(_, l)| !l.trim().is_empty() && !l.trim_start().starts_with('#'))
        .filter_map(|(i, l)| line_problem(l).map(|reason| (i, reason)))
        .collect();
    // Every error refuses the text; where it lands only names the line.
    let mut lines = ErrorLines::default();
    for e in RdfParser::from_format(RdfFormat::NTriples).for_slice(text.as_bytes()).filter_map(Result::err) {
        let line = match e.location() {
            Some(at) => match lines.line(&at) {
                Some(line) => line,
                None => continue,
            },
            None => 0,
        };
        refused.entry(line as usize).or_insert_with(|| e.to_string());
    }
    (text.bytes().filter(|&b| b == b'\n').count(), refused)
}

/// Names the line each parse error of one text is about, taken in the order
/// the parser reports them. An error inside an earlier one's span is that
/// error going on (an open literal runs to the end of the text). An empty one
/// at the start of a line is about the line that just ended (a missing object
/// or dot).
#[derive(Default)]
pub(crate) struct ErrorLines {
    seen_to: Option<u64>,
}

impl ErrorLines {
    /// The 0-based line the error at `at` is about; `None` when it goes on
    /// from the one before.
    pub(crate) fn line(&mut self, at: &Range<TextPosition>) -> Option<u64> {
        if self.seen_to.is_some_and(|end| at.start.offset <= end) {
            return None;
        }
        self.seen_to = Some(at.end.offset);
        let at_line_end = at.start.column == 0 && at.start == at.end && at.start.line > 0;
        Some(at.start.line - u64::from(at_line_end))
    }
}

/// Characters an N-Triples IRIREF may not contain.
fn forbidden_in_iri(c: char) -> bool {
    c <= ' ' || matches!(c, '<' | '>' | '"' | '{' | '}' | '|' | '^' | '`' | '\\')
}

/// Read `<...>` at the start of `s`; the rest of `s` follows the closing `>`.
fn iri_ref(s: &str) -> Result<&str, String> {
    let body = s.strip_prefix('<').ok_or("expected <IRI>")?;
    let end = body.find('>').ok_or("unterminated IRI")?;
    if let Some(c) = body[..end].chars().find(|&c| forbidden_in_iri(c)) {
        return Err(format!("character {:?} is not allowed in an IRI: <{}>", c, &body[..end]));
    }
    Ok(&body[end + 1..])
}

fn line_problem(line: &str) -> Option<String> {
    let rest = match iri_ref(line.trim_end()) {
        Ok(r) => r.trim_start(),
        Err(e) => return Some(format!("subject: {}", e)),
    };
    let rest = match iri_ref(rest) {
        Ok(r) => r.trim_start(),
        Err(e) => return Some(format!("predicate: {}", e)),
    };
    let rest = if rest.starts_with('<') {
        match iri_ref(rest) {
            Ok(r) => r,
            Err(e) => return Some(format!("object: {}", e)),
        }
    } else if let Some(body) = rest.strip_prefix('"') {
        let mut escaped = false;
        let mut close = None;
        for (i, c) in body.char_indices() {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                close = Some(i);
                break;
            }
        }
        let Some(close) = close else { return Some("object: unterminated literal".into()) };
        let tail = &body[close + 1..];
        if let Some(dt) = tail.strip_prefix("^^") {
            match iri_ref(dt) {
                Ok(r) => r,
                Err(e) => return Some(format!("datatype: {}", e)),
            }
        } else if let Some(lang) = tail.strip_prefix('@') {
            let end = lang.find(|c: char| !(c.is_ascii_alphanumeric() || c == '-')).unwrap_or(lang.len());
            &lang[end..]
        } else {
            tail
        }
    } else {
        return Some("object: expected <IRI> or a literal".into());
    };
    if rest.trim() == "." { None } else { Some("expected a single '.' after the object".into()) }
}

#[cfg(test)]
mod tests {
    use super::*;

    const OK: &str = "<http://e/s> <http://e/p> \"a literal with <angle> {braces} and a space\" .\n\
<http://e/s> <http://e/p> <http://e/o> .\n\
<http://e/s> <http://e/p> \"7\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n";

    #[test]
    fn accepts_valid_lines_including_awkward_literals() {
        assert_eq!(violations(OK), vec![]);
    }

    #[test]
    fn refuses_a_space_in_a_subject_iri() {
        let nt = "<http://e/fn/a b> <http://e/p> <http://e/o> .\n";
        let v = violations(nt);
        assert_eq!(v.len(), 1, "{:?}", v);
        assert_eq!(v[0].line, 1);
    }

    #[test]
    fn refuses_braces_in_an_object_iri_and_reports_the_line_number() {
        let nt = format!("{}<http://e/s> <http://e/p> <http://e/import/std_{{A, B}}> .\n", OK);
        let v = violations(&nt);
        assert_eq!(v.iter().map(|x| x.line).collect::<Vec<_>>(), vec![4]);
    }

    #[test]
    fn refuses_a_line_that_is_not_three_terms_and_a_dot() {
        assert_eq!(violations("<http://e/s> <http://e/p>\n").len(), 1);
    }

    /// A broken line does not take the good line after it down with it.
    #[test]
    fn names_only_the_broken_line_when_a_good_one_follows() {
        for broken in ["<http://e/s> <http://e/p>", "<http://e/s> <http://e/p> \"open", "<s> <http://e/p> <http://e/o> ."] {
            let nt = format!("{broken}\n<http://e/s> <http://e/p> <http://e/o> .\n");
            let v = violations(&nt);
            assert_eq!(v.iter().map(|x| x.line).collect::<Vec<_>>(), vec![1], "{broken}: {v:?}");
        }
    }

    /// What a checked loader refuses, the gate refuses, so a file that passed
    /// it can be read back unchecked.
    #[test]
    fn refuses_what_a_checked_parser_refuses() {
        for (nt, what) in [
            ("<s> <http://e/p> <http://e/o> .\n", "an IRI without a scheme"),
            ("<http://e/s> <http://e/p> <http://e/100%zz> .\n", "a broken percent escape"),
            ("<http://e/s> <http://e/p> \"x\"@abcdefghijk .\n", "a language tag no language has"),
        ] {
            let v = violations(nt);
            assert_eq!(v.iter().map(|x| x.line).collect::<Vec<_>>(), vec![1], "{what}: {v:?}");
        }
    }

    /// The checked parse reads a large text in pieces: a refused line far in
    /// is named by its own number, and once when both checks refuse it.
    #[test]
    fn names_a_deep_line_once_when_the_text_is_read_in_pieces() {
        let mut nt = String::new();
        let mut lines = 0;
        let mut fill = |nt: &mut String, until: usize| {
            while nt.len() < until {
                nt.push_str(&format!("<http://e/s{lines}> <http://e/p> \"{lines}\" .\n"));
                lines += 1;
            }
            lines
        };
        let first = fill(&mut nt, PIECE + PIECE / 2) + 1;
        nt.push_str("<rel> <http://e/p> <http://e/o> .\n");
        let second = fill(&mut nt, 3 * PIECE + PIECE / 2) + 2;
        nt.push_str("<http://e/fn/a b> <http://e/p> <http://e/o> .\n");
        assert!(pieces(&nt, PIECE).len() >= 4, "the text spans several pieces");
        let v = violations(&nt);
        assert_eq!(v.iter().map(|x| x.line).collect::<Vec<_>>(), vec![first, second], "{v:?}");
        assert!(v[1].reason.contains("not allowed in an IRI"), "the hand check's reason is kept: {v:?}");
    }
}
