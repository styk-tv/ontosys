//! Documents: the built commit's text files, each cut into sections at its
//! headings. Which files are documents goes by their names alone, whatever
//! languages the build reads; a heading is found by a fixed rule for its
//! format, line by line over the blob's bytes, so a file that is not UTF-8
//! keeps its sections. The sections tile the blob: only a blank prefix
//! belongs to none.

use super::kinds::{kinds, Kind};
use super::link::numbered_key;
use super::mentions::Mention;
use super::people::{tokenize, Mailmap, Salt};
use crate::ontology::instance_iri;
use std::collections::{BTreeSet, HashMap};

/// How a document marks its headings.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Format {
    Markdown,
    Mdx,
    Rst,
    AsciiDoc,
    Plain,
}

/// The files without an extension that are documents, matched without case.
const NAMED: [&str; 11] = [
    "README",
    "LICENSE",
    "LICENCE",
    "COPYING",
    "NOTICE",
    "AUTHORS",
    "CONTRIBUTORS",
    "CHANGELOG",
    "CHANGES",
    "HISTORY",
    "CONTRIBUTING",
];

/// A document's format by its path, or None for a file that is no document.
pub(crate) fn format_of(path: &str) -> Option<Format> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return NAMED
            .iter()
            .any(|n| n.eq_ignore_ascii_case(name))
            .then_some(Format::Plain);
    };
    if stem.is_empty() {
        return None;
    }
    match ext.to_ascii_lowercase().as_str() {
        "md" | "markdown" => Some(Format::Markdown),
        "mdx" => Some(Format::Mdx),
        "rst" => Some(Format::Rst),
        "adoc" | "asciidoc" => Some(Format::AsciiDoc),
        "txt" if !name.eq_ignore_ascii_case("CMakeLists.txt") => Some(Format::Plain),
        _ => None,
    }
}

/// Where a section starts at a heading: its first line (1-based) and byte,
/// its level, and the heading's text without its markers, read lossily.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Heading {
    pub line: usize,
    pub byte: usize,
    pub level: u8,
    pub raw: String,
}

/// The headings of a document, in order.
pub(crate) fn headings(format: Format, blob: &[u8]) -> Vec<Heading> {
    let lines = lines(blob);
    match format {
        Format::Markdown => markdown(&lines, true),
        Format::Mdx => markdown(&lines, false),
        Format::Rst => rst(&lines),
        Format::AsciiDoc => asciidoc(&lines),
        Format::Plain => Vec::new(),
    }
}

/// A line of a blob: where it starts, and its bytes without the `\n`, a
/// `\r` before it, or, on the first line, a byte order mark.
struct Line<'a> {
    start: usize,
    bytes: &'a [u8],
}

fn lines(blob: &[u8]) -> Vec<Line<'_>> {
    let mut out = Vec::new();
    let mut start = 0;
    while start < blob.len() {
        let end = blob[start..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(blob.len(), |i| start + i);
        let mut bytes = &blob[start..end];
        if start == 0 {
            bytes = bytes.strip_prefix(BOM).unwrap_or(bytes);
        }
        out.push(Line {
            start,
            bytes: bytes.strip_suffix(b"\r").unwrap_or(bytes),
        });
        start = end + 1;
    }
    out
}

const BOM: &[u8] = b"\xEF\xBB\xBF";

fn indent(b: &[u8]) -> usize {
    b.iter().take_while(|&&c| c == b' ').count()
}

fn blank(b: &[u8]) -> bool {
    b.iter().all(u8::is_ascii_whitespace)
}

fn trim_end(b: &[u8]) -> &[u8] {
    let n = b
        .iter()
        .rev()
        .take_while(|c| c.is_ascii_whitespace())
        .count();
    &b[..b.len() - n]
}

/// A line's text, read lossily and trimmed.
fn text_of(b: &[u8]) -> String {
    String::from_utf8_lossy(b).trim().to_string()
}

/// Markdown's headings: ATX and setext, never in a fenced block, an HTML
/// block or the front matter; a line in a blockquote or a list item, or
/// indented code, starts no paragraph a setext line could underline. With
/// `tags` off (MDX, whose tags are JSX) no line opens an HTML block and a
/// line starting `<` opens no paragraph.
fn markdown(lines: &[Line], tags: bool) -> Vec<Heading> {
    let mut out = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut html: Option<&[&str]> = None;
    let mut para: Option<usize> = None;
    for (i, l) in lines.iter().enumerate().skip(front_matter(lines)) {
        let b = l.bytes;
        if let Some((c, n)) = fence {
            if fence_run(b).is_some_and(|(c2, n2, rest)| c2 == c && n2 >= n && blank(rest)) {
                fence = None;
            }
            continue;
        }
        if let Some(ends) = html {
            if ends.is_empty() && blank(b) || ends.iter().any(|m| holds(b, m)) {
                html = None;
            }
            continue;
        }
        if let Some((c, n, _)) =
            fence_run(b).filter(|&(c, _, rest)| c == b'~' || !rest.contains(&b'`'))
        {
            fence = Some((c, n));
            para = None;
            continue;
        }
        if let Some(ends) = tags.then(|| html_block(b, para.is_some())).flatten() {
            if ends.is_empty() || !ends.iter().any(|m| holds(b, m)) {
                html = Some(ends);
            }
            para = None;
            continue;
        }
        if let Some((level, raw)) = atx(b) {
            out.push(Heading {
                line: i + 1,
                byte: l.start,
                level,
                raw,
            });
            para = None;
            continue;
        }
        if let (Some(p), Some(level)) = (para, setext(b)) {
            let raw = lines[p..i]
                .iter()
                .map(|l| text_of(l.bytes))
                .collect::<Vec<_>>()
                .join(" ");
            out.push(Heading {
                line: p + 1,
                byte: lines[p].start,
                level,
                raw,
            });
            para = None;
            continue;
        }
        if blank(b) {
            para = None;
        } else if para.is_none() && !starts_block(b, tags) {
            para = Some(i);
        }
    }
    out
}

/// How many lines the front matter takes: a first line `---` to the next
/// `---` or `...`; none when it is not closed.
fn front_matter(lines: &[Line]) -> usize {
    if lines.first().is_some_and(|l| trim_end(l.bytes) == b"---") {
        if let Some(i) = lines
            .iter()
            .skip(1)
            .position(|l| matches!(trim_end(l.bytes), b"---" | b"..."))
        {
            return i + 2;
        }
    }
    0
}

/// A fence's run: up to three spaces, then three or more `` ` `` or `~`;
/// the character, the run's length and what follows it.
fn fence_run(b: &[u8]) -> Option<(u8, usize, &[u8])> {
    let i = indent(b);
    let c = *b.get(i)?;
    if i > 3 || (c != b'`' && c != b'~') {
        return None;
    }
    let n = b[i..].iter().take_while(|&&x| x == c).count();
    (n >= 3).then(|| (c, n, &b[i + n..]))
}

/// An ATX heading's level and text, without a closing run of `#` that
/// follows a space.
fn atx(b: &[u8]) -> Option<(u8, String)> {
    let i = indent(b);
    if i > 3 {
        return None;
    }
    let n = b[i..].iter().take_while(|&&c| c == b'#').count();
    let rest = &b[i + n..];
    if !(1..=6).contains(&n) || !matches!(rest.first(), None | Some(b' ' | b'\t')) {
        return None;
    }
    let content = String::from_utf8_lossy(rest);
    let content = content.trim();
    let open = content.trim_end_matches('#');
    let raw = if open.is_empty() || open.ends_with([' ', '\t']) {
        open.trim_end()
    } else {
        content
    };
    Some((n as u8, raw.to_string()))
}

/// A setext underline's level: `=` is 1, `-` is 2.
fn setext(b: &[u8]) -> Option<u8> {
    let i = indent(b);
    let c = *b.get(i)?;
    if i > 3 || (c != b'=' && c != b'-') {
        return None;
    }
    let n = b[i..].iter().take_while(|&&x| x == c).count();
    blank(&b[i + n..]).then_some(if c == b'=' { 1 } else { 2 })
}

/// The tags whose HTML block runs to a closing tag, blank lines included.
const RAW_TAGS: [&str; 4] = ["pre", "script", "style", "textarea"];

const RAW_ENDS: [&str; 4] = ["</pre>", "</script>", "</style>", "</textarea>"];

/// The tags that open an HTML block wherever they start a line, even in a
/// paragraph (CommonMark's sixth kind).
const BLOCK_TAGS: [&str; 62] = [
    "address", "article", "aside", "base", "basefont", "blockquote", "body", "caption", "center", "col", "colgroup", "dd", "details", "dialog", "dir", "div", "dl", "dt", "fieldset", "figcaption", "figure", "footer", "form", "frame", "frameset", "h1", "h2", "h3", "h4", "h5", "h6", "head", "header", "hr", "html", "iframe", "legend", "li", "link", "main", "menu", "menuitem", "nav", "noframes", "ol", "optgroup", "option", "p", "param", "search", "section", "summary", "table", "tbody", "td", "tfoot", "th", "thead", "title", "tr", "track", "ul",
];

/// The HTML block a line opens, by CommonMark's seven kinds: the strings
/// one of which its last line holds (matched without case), or none for a
/// block that runs to a blank line. A line that is a whole tag alone opens
/// one only outside a paragraph.
fn html_block(b: &[u8], para: bool) -> Option<&'static [&'static str]> {
    let i = indent(b);
    let r = trim_end(&b[i..]);
    if i > 3 || r.first() != Some(&b'<') {
        return None;
    }
    if r.starts_with(b"<!--") {
        return Some(&["-->"]);
    }
    if r.starts_with(b"<?") {
        return Some(&["?>"]);
    }
    if r.starts_with(b"<![CDATA[") {
        return Some(&["]]>"]);
    }
    if r.starts_with(b"<!") && r.get(2).is_some_and(u8::is_ascii_alphabetic) {
        return Some(&[">"]);
    }
    let from = if r.get(1) == Some(&b'/') { 2 } else { 1 };
    let n = r[from..].iter().take_while(|c| c.is_ascii_alphanumeric()).count();
    let name = String::from_utf8_lossy(&r[from..from + n]).to_ascii_lowercase();
    let next = &r[from + n..];
    let ends = matches!(next.first(), None | Some(b' ' | b'\t' | b'>'));
    if from == 1 && ends && RAW_TAGS.contains(&name.as_str()) {
        return Some(&RAW_ENDS);
    }
    if (ends || next.starts_with(b"/>")) && BLOCK_TAGS.contains(&name.as_str()) {
        return Some(&[]);
    }
    (!para && whole_tag(r)).then_some(&[])
}

/// Whether a line is one complete open or closing tag, attributes and all.
fn whole_tag(r: &[u8]) -> bool {
    let space = |c: &u8| matches!(c, b' ' | b'\t');
    let close = r.get(1) == Some(&b'/');
    let mut k = 1 + close as usize;
    if !r.get(k).is_some_and(u8::is_ascii_alphabetic) {
        return false;
    }
    k += r[k..].iter().take_while(|c| c.is_ascii_alphanumeric() || **c == b'-').count();
    if close {
        return r[k..].iter().skip_while(|c| space(c)).eq(b">");
    }
    loop {
        let s = k;
        k += r[k..].iter().take_while(|c| space(c)).count();
        if matches!(&r[k..], b">" | b"/>") {
            return true;
        }
        if k == s || !r.get(k).is_some_and(|&c| c.is_ascii_alphabetic() || c == b'_' || c == b':') {
            return false;
        }
        k += r[k..].iter().take_while(|&&c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b':' | b'-')).count();
        let mut v = k + r[k..].iter().take_while(|c| space(c)).count();
        if r.get(v) != Some(&b'=') {
            continue;
        }
        v += 1;
        v += r[v..].iter().take_while(|c| space(c)).count();
        k = match r.get(v) {
            Some(&q @ (b'"' | b'\'')) => match r[v + 1..].iter().position(|&c| c == q) {
                Some(e) => v + e + 2,
                None => return false,
            },
            _ => {
                let n = r[v..].iter().take_while(|&&c| c > b' ' && !b"\"'=<>`".contains(&c)).count();
                if n == 0 {
                    return false;
                }
                v + n
            }
        };
    }
}

/// Whether a line holds a string, matched without case.
fn holds(b: &[u8], m: &str) -> bool {
    b.windows(m.len()).any(|w| w.eq_ignore_ascii_case(m.as_bytes()))
}

/// A line that opens a block other than a paragraph, when none is open: a
/// list item, a blockquote, a table row, indented code, a thematic break
/// (three or more `-`, `*` or `_`), or, with `tags` off, a tag.
fn starts_block(b: &[u8], tags: bool) -> bool {
    let i = indent(b);
    if i >= 4 {
        return true;
    }
    let rest = &b[i..];
    let line = trim_end(rest);
    if line.len() >= 3
        && matches!(line[0], b'-' | b'*' | b'_')
        && line.iter().all(|&c| c == line[0])
    {
        return true;
    }
    let spaced = |r: &[u8]| matches!(r.first(), None | Some(b' ' | b'\t'));
    match rest.first() {
        Some(b'-' | b'*' | b'+') => spaced(&rest[1..]),
        Some(b'>' | b'|') => true,
        Some(b'<') => !tags,
        Some(c) if c.is_ascii_digit() => {
            let d = rest.iter().take_while(|c| c.is_ascii_digit()).count();
            d <= 9 && matches!(rest.get(d), Some(b'.' | b')')) && spaced(&rest[d + 1..])
        }
        _ => false,
    }
}

/// The characters an rst adornment line repeats.
const ADORNMENTS: &[u8] = b"!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~";

/// An adornment line's character and length.
fn adornment(b: &[u8]) -> Option<(u8, usize)> {
    let b = trim_end(b);
    let c = *b.first()?;
    (ADORNMENTS.contains(&c) && b.iter().all(|&x| x == c)).then_some((c, b.len()))
}

/// rst's section titles: a title line, then an adornment at least as long,
/// with the same adornment above it or a blank line (or the start) before
/// it. Each style, a character with or without an overline, is a level, in
/// the order the styles first appear.
fn rst(lines: &[Line]) -> Vec<Heading> {
    let mut out = Vec::new();
    let mut styles: Vec<(u8, bool)> = Vec::new();
    let mut used: Option<usize> = None;
    let mut i = 0;
    while i + 1 < lines.len() {
        let title = lines[i].bytes;
        let under = adornment(lines[i + 1].bytes);
        let over = i
            .checked_sub(1)
            .filter(|&j| Some(j) != used)
            .and_then(|j| adornment(lines[j].bytes))
            .filter(|o| Some(*o) == under);
        let raw = text_of(title);
        let opens = i == 0 || over.is_some() || blank(lines[i - 1].bytes);
        let inset = title.first().is_some_and(u8::is_ascii_whitespace);
        match under {
            Some((c, n))
                if opens
                    && !raw.is_empty()
                    && adornment(title).is_none()
                    && (!inset || over.is_some())
                    && n >= raw.chars().count() =>
            {
                let style = (c, over.is_some());
                let level = styles.iter().position(|s| *s == style).unwrap_or_else(|| {
                    styles.push(style);
                    styles.len() - 1
                });
                let first = if over.is_some() { i - 1 } else { i };
                out.push(Heading {
                    line: first + 1,
                    byte: lines[first].start,
                    level: level as u8 + 1,
                    raw,
                });
                used = Some(i + 1);
                i += 2;
            }
            _ => i += 1,
        }
    }
    out
}

/// AsciiDoc's section titles: one to six `=` and a space, outside delimited
/// blocks.
fn asciidoc(lines: &[Line]) -> Vec<Heading> {
    let mut out = Vec::new();
    let mut block: Option<&[u8]> = None;
    for (i, l) in lines.iter().enumerate() {
        let b = trim_end(l.bytes);
        if let Some(d) = block {
            if b == d {
                block = None;
            }
            continue;
        }
        if b.len() >= 4 && b"-.=*+_/".contains(&b[0]) && b.iter().all(|&c| c == b[0]) {
            block = Some(b);
            continue;
        }
        let n = b.iter().take_while(|&&c| c == b'=').count();
        if (1..=6).contains(&n) && b.get(n) == Some(&b' ') && !blank(&b[n..]) {
            out.push(Heading {
                line: i + 1,
                byte: l.start,
                level: n as u8,
                raw: text_of(&b[n..]),
            });
        }
    }
    out
}

/// One section of a document.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Section {
    pub iri: String,
    pub path: String,
    pub blob: String,
    /// The heading's text, people replaced; None for text before the first
    /// heading, or a document with none.
    pub heading: Option<String>,
    pub level: Option<u8>,
    /// The section's bytes as text, people replaced.
    pub text: String,
    pub persons: BTreeSet<String>,
    pub kinds: Vec<Kind>,
    pub start_line: usize,
    pub end_line: usize,
    pub start_byte: usize,
    pub end_byte: usize,
    /// The graph's File node, or the document's TextFile.
    pub in_file: String,
    /// The working file is there and its bytes differ from the blob.
    pub changed: bool,
    /// The code and files its text names, in text order.
    pub mentions: Vec<Mention>,
}

/// What a document is read with.
pub(crate) struct DocInput<'a> {
    pub project_id: &'a str,
    pub path: &'a str,
    pub blob_oid: &'a str,
    pub blob: &'a [u8],
    pub changed: bool,
    pub in_file: &'a str,
}

/// The sections of a document, and whether it was read lossily.
pub(crate) fn sections(
    d: &DocInput,
    format: Format,
    salt: &Salt,
    mailmap: &Mailmap,
    decorators: &BTreeSet<String>,
) -> (Vec<Section>, bool) {
    let lossy = std::str::from_utf8(d.blob).is_err();
    let found = headings(format, d.blob);
    let first = found.first().map_or(d.blob.len(), |h| h.byte);
    let prefix = &d.blob[..first];
    let mut cuts: Vec<(usize, usize, Option<&Heading>)> = Vec::new();
    if !blank(prefix.strip_prefix(BOM).unwrap_or(prefix)) {
        cuts.push((0, 1, None));
    }
    cuts.extend(found.iter().map(|h| (h.byte, h.line, Some(h))));
    let mut seen = HashMap::new();
    let mut out = Vec::with_capacity(cuts.len());
    for (k, &(start, line, heading)) in cuts.iter().enumerate() {
        let end = cuts.get(k + 1).map_or(d.blob.len(), |c| c.0);
        let bytes = &d.blob[start..end];
        let (text, persons) = tokenize(&String::from_utf8_lossy(bytes), salt, mailmap, decorators);
        let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
        out.push(Section {
            iri: instance_iri(
                d.project_id,
                "narrative",
                &numbered_key(d.path, &text, &mut seen),
            )
            .as_str()
            .to_string(),
            path: d.path.to_string(),
            blob: d.blob_oid.to_string(),
            heading: heading.map(|h| tokenize(&h.raw, salt, mailmap, decorators).0),
            level: heading.map(|h| h.level),
            kinds: kinds(&text),
            text,
            persons,
            start_line: line,
            end_line: line + newlines - usize::from(bytes.ends_with(b"\n")),
            start_byte: start,
            end_byte: end,
            in_file: d.in_file.to_string(),
            changed: d.changed,
            mentions: Vec::new(),
        });
    }
    (out, lossy)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::narratives::people::salt;

    /// The sections of a markdown text, as (heading, level, lines).
    pub(crate) fn cut(format: Format, text: &[u8]) -> (Vec<Section>, bool) {
        let d = DocInput {
            project_id: "p",
            path: "docs/a.md",
            blob_oid: "b",
            blob: text,
            changed: false,
            in_file: "f",
        };
        sections(
            &d,
            format,
            &salt(&["r".into()]).unwrap(),
            &Mailmap::parse(""),
            &BTreeSet::new(),
        )
    }

    fn outline(s: &[Section]) -> Vec<(Option<&str>, Option<u8>, usize, usize)> {
        s.iter()
            .map(|s| (s.heading.as_deref(), s.level, s.start_line, s.end_line))
            .collect()
    }

    fn tiles(s: &[Section], blob: &[u8]) {
        let first = s.first().map_or(blob.len(), |s| s.start_byte);
        assert!(
            blob[..first].iter().all(u8::is_ascii_whitespace),
            "only a blank prefix is left out"
        );
        for pair in s.windows(2) {
            assert_eq!(
                pair[0].end_byte, pair[1].start_byte,
                "each section starts where the last ended"
            );
        }
        assert_eq!(s.last().map_or(blob.len(), |s| s.end_byte), blob.len());
    }

    #[test]
    fn atx_and_setext_headings_start_sections() {
        let text = "Intro.\n\n# One\nbody\n\nTwo\n===\n\n## Three ##\nx\n";
        let (s, lossy) = cut(Format::Markdown, text.as_bytes());
        assert_eq!(
            outline(&s),
            [
                (None, None, 1, 2),
                (Some("One"), Some(1), 3, 5),
                (Some("Two"), Some(1), 6, 8),
                (Some("Three"), Some(2), 9, 10)
            ]
        );
        assert_eq!(s.iter().map(|s| s.text.as_str()).collect::<String>(), text);
        assert!(!lossy);
        tiles(&s, text.as_bytes());
    }

    #[test]
    fn a_setext_heading_starts_at_its_paragraph() {
        let (s, _) = cut(Format::Markdown, b"Line one\nline two\n---\n");
        assert_eq!(outline(&s), [(Some("Line one line two"), Some(2), 1, 3)]);
    }

    #[test]
    fn heading_lines_in_fences_front_matter_and_quotes_are_text() {
        let text = "---\ntitle: x\n---\n# Real\n```\n# not\n```\n~~~~\n# no\n~~~\n# nor\n~~~~\n> # quoted\n    # code\n";
        let (s, _) = cut(Format::Markdown, text.as_bytes());
        assert_eq!(
            outline(&s),
            [(None, None, 1, 3), (Some("Real"), Some(1), 4, 14)]
        );
        assert_eq!(
            s[0].text, "---\ntitle: x\n---\n",
            "front matter is the first section's text"
        );
        tiles(&s, text.as_bytes());
    }

    #[test]
    fn a_crlf_document_with_a_bom_keeps_its_headings() {
        let blob = b"\xEF\xBB\xBF# T\r\nx\r\n## U\r\n";
        let (s, lossy) = cut(Format::Markdown, blob);
        assert_eq!(
            outline(&s),
            [(Some("T"), Some(1), 1, 2), (Some("U"), Some(2), 3, 3)]
        );
        assert!(!lossy);
        tiles(&s, blob);
    }

    #[test]
    fn a_latin1_document_is_read_lossily_and_counted() {
        let (s, lossy) = cut(Format::Markdown, b"# Caf\xe9\n");
        assert_eq!(s.len(), 1);
        assert_eq!(s[0].text, "# Caf\u{FFFD}\n");
        assert_eq!(s[0].heading.as_deref(), Some("Caf\u{FFFD}"));
        assert!(lossy);
    }

    #[test]
    fn rst_levels_follow_first_appearance() {
        let text = "=====\nTitle\n=====\n\nSub\n---\n\nOther\n=====\n\nShort title\n--\n";
        let (s, _) = cut(Format::Rst, text.as_bytes());
        assert_eq!(
            outline(&s),
            [
                (Some("Title"), Some(1), 1, 4),
                (Some("Sub"), Some(2), 5, 7),
                (Some("Other"), Some(3), 8, 12)
            ]
        );
        tiles(&s, text.as_bytes());
    }

    #[test]
    fn asciidoc_headings_skip_delimited_blocks() {
        let text = "= Doc\n\n== A\n----\n== not\n----\n=== B\n";
        let (s, _) = cut(Format::AsciiDoc, text.as_bytes());
        assert_eq!(
            outline(&s),
            [
                (Some("Doc"), Some(1), 1, 2),
                (Some("A"), Some(2), 3, 6),
                (Some("B"), Some(3), 7, 7)
            ]
        );
    }

    fn found(format: Format, text: &str) -> Vec<(usize, u8, String)> {
        headings(format, text.as_bytes()).into_iter().map(|h| (h.line, h.level, h.raw)).collect()
    }

    pub(crate) const HTML: &str = "# A\n<!--\n## Hidden\n-->\n## B\n<div>\n# Div\n\n# C\n<img src=\"x.png\" alt='x' />\n# Img\n\n<pre>\n# Pre\n\n# Pre\n</PRE>\n# D\n<!-- one line -->\n# E\nPara\n<img src=x>\n# F\n<span>x</span> y\n---\n";

    pub(crate) const JSX: &str = "<Tabs>\n```py\n# code\n```\n</Tabs>\n<!--\n# Shown\n-->\n";

    #[test]
    fn html_blocks_hide_their_heading_lines() {
        let want = [(1, 1, "A"), (5, 2, "B"), (9, 1, "C"), (18, 1, "D"), (20, 1, "E"), (23, 1, "F"), (24, 2, "<span>x</span> y")];
        assert_eq!(found(Format::Markdown, HTML), want.map(|(l, n, t)| (l, n, t.to_string())));
        assert_eq!(found(Format::Markdown, JSX), [], "a lone tag opens an HTML block that runs to a blank line");
    }

    /// Lines that may open an HTML block: the line, whether a paragraph is
    /// open, and the strings that end the block, sorted and joined ("" for
    /// a blank line), or None for no block.
    pub(crate) const HTML_STARTS: [(&str, bool, Option<&str>); 26] = [
        ("<!-- x", false, Some("-->")),
        ("<?php", true, Some("?>")),
        ("<![CDATA[", false, Some("]]>")),
        ("<!DOCTYPE html>", false, Some(">")),
        ("<!-x", false, None),
        ("<PRE class=x>", true, Some("</pre> </script> </style> </textarea>")),
        ("<script", false, Some("</pre> </script> </style> </textarea>")),
        ("</pre>", false, Some("")),
        ("<pre-x>", false, Some("")),
        ("<div class=\"a\">", true, Some("")),
        ("</DIV>", true, Some("")),
        ("<hr/>", true, Some("")),
        ("<span>", true, None),
        ("<span>", false, Some("")),
        ("</span >", false, Some("")),
        ("</span x>", false, None),
        ("<input disabled>", false, Some("")),
        ("<a href = xy >", false, Some("")),
        ("<a href=\"x>", false, None),
        ("<a href=>", false, None),
        ("<a href='x'title=y>", false, None),
        ("<a 1x>", false, None),
        ("<a b='c' / >", false, None),
        ("<1>", false, None),
        ("    <div>", false, None),
        ("<span>x</span> y", false, None),
    ];

    pub(crate) fn joined(ends: Option<&[&str]>) -> Option<String> {
        ends.map(|e| {
            let mut e = e.to_vec();
            e.sort();
            e.join(" ")
        })
    }

    #[test]
    fn html_block_starts_follow_commonmark() {
        for (line, para, want) in HTML_STARTS {
            assert_eq!(joined(html_block(line.as_bytes(), para)).as_deref(), want, "{line:?} with a paragraph open: {para}");
        }
    }

    #[test]
    fn mdx_reads_tags_as_jsx() {
        assert_eq!(found(Format::Mdx, JSX), [(7, 1, "Shown".to_string())], "JSX keeps its fences; MDX has no HTML comments");
    }

    #[test]
    fn plain_text_is_one_section() {
        let (s, _) = cut(Format::Plain, b"# not a heading\nrequests>=2\n");
        assert_eq!(outline(&s), [(None, None, 1, 2)]);
    }

    #[test]
    fn which_files_are_documents() {
        for (path, format) in [
            ("README", Some(Format::Plain)),
            ("sub/Readme", Some(Format::Plain)),
            ("LICENSE.txt", Some(Format::Plain)),
            ("requirements-dev.txt", Some(Format::Plain)),
            ("docs/x.MD", Some(Format::Markdown)),
            ("a.markdown", Some(Format::Markdown)),
            ("a.mdx", Some(Format::Mdx)),
            ("docs/a.rst", Some(Format::Rst)),
            ("a.adoc", Some(Format::AsciiDoc)),
            ("a.asciidoc", Some(Format::AsciiDoc)),
            ("CMakeLists.txt", None),
            ("sub/cmakelists.TXT", None),
            ("notes.yaml", None),
            ("README.rs", None),
            ("Makefile", None),
            (".md", None),
        ] {
            assert_eq!(format_of(path), format, "{path}");
        }
    }

    #[test]
    fn an_unclosed_front_matter_is_text() {
        let (s, _) = cut(Format::Markdown, b"---\n# A\n");
        assert_eq!(outline(&s), [(None, None, 1, 1), (Some("A"), Some(1), 2, 2)]);
    }

    #[test]
    fn a_blank_preamble_is_no_section() {
        let (s, _) = cut(Format::Markdown, b"\n\n# A\n");
        assert_eq!(outline(&s), [(Some("A"), Some(1), 3, 3)]);
        assert_eq!(s[0].start_byte, 2);
        let (none, _) = cut(Format::Plain, b" \n\t\n");
        assert!(none.is_empty(), "a blank file has no section");
    }

    #[test]
    fn sections_hash_people_and_number_repeats() {
        let (s, _) = cut(
            Format::Markdown,
            b"# A\nBy Ann Example <ann@example.org>.\n# A\n# A\n",
        );
        assert!(!s[0].text.contains("ann@") && s[0].persons.len() == 1, "{}", s[0].text);
        let keys: Vec<&str> = s
            .iter()
            .map(|s| s.iri.rsplit('/').next().unwrap())
            .collect();
        assert_eq!(keys[1].len(), 12);
        assert_eq!(
            keys[2],
            format!("{}-2", keys[1]),
            "a repeated text is numbered"
        );
        assert!(s[0].iri.starts_with("https://ontosys.io/id/p/narrative/docs/a.md/"), "{}", s[0].iri);
        assert_eq!(s[0].kinds, kinds(&s[0].text));
    }
}
