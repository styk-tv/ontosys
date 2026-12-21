//! The checks a document's sections pass before they are written, derived
//! again apart from the extractor. V1: the heading lines, found by this
//! module's own reading of each format's rule, are the sections' first
//! lines, with their levels and texts, both ways. V2: each section's text is
//! its span's bytes, people replaced; its lines agree with its bytes; and the
//! sections tile the blob, only a blank prefix left out. A section that fails
//! is removed, counted and listed.

use super::check::Tally;
use super::documents::{Format, Section};
use super::people::{tokenize, Mailmap, Salt};
use std::collections::{BTreeMap, BTreeSet};

/// The heading lines of a document: each section's first line (1-based),
/// level and heading text.
pub(crate) fn heading_lines(format: Format, blob: &[u8]) -> Vec<(usize, u8, String)> {
    let mut rows: Vec<String> = blob
        .split(|&b| b == b'\n')
        .map(|row| String::from_utf8_lossy(row.strip_suffix(b"\r").unwrap_or(row)).into_owned())
        .collect();
    if let Some(first) = rows.first_mut().filter(|r| r.starts_with('\u{FEFF}')) {
        first.remove(0);
    }
    match format {
        Format::Markdown => md(&rows, true),
        Format::Mdx => md(&rows, false),
        Format::Rst => rst(&rows),
        Format::AsciiDoc => adoc(&rows),
        Format::Plain => Vec::new(),
    }
}

fn ws(c: char) -> bool {
    c.is_ascii_whitespace()
}

fn is_blank(row: &str) -> bool {
    row.trim_matches(ws).is_empty()
}

fn md(rows: &[String], tags: bool) -> Vec<(usize, u8, String)> {
    let mut out = Vec::new();
    let mut from = 0;
    if rows
        .first()
        .is_some_and(|r| r.trim_end_matches(ws) == "---")
    {
        if let Some(k) =
            (1..rows.len()).find(|&k| matches!(rows[k].trim_end_matches(ws), "---" | "..."))
        {
            from = k + 1;
        }
    }
    let mut fence: Option<(char, usize)> = None;
    let mut inside: Option<&[&str]> = None;
    let mut para: Option<usize> = None;
    let ended = |row: &str, ends: &[&str]| {
        let low = row.to_ascii_lowercase();
        ends.iter().any(|e| low.contains(e))
    };
    for n in from..rows.len() {
        let row = rows[n].as_str();
        let body = row.trim_start_matches(' ');
        let lead = row.len() - body.len();
        let head = body.chars().next();
        let run = |c: char| body.chars().take_while(|&x| x == c).count();
        if let Some((c, len)) = fence {
            if lead <= 3 && head == Some(c) && run(c) >= len && is_blank(&body[run(c)..]) {
                fence = None;
            }
            continue;
        }
        if let Some(ends) = inside {
            if (ends.is_empty() && is_blank(row)) || ended(row, ends) {
                inside = None;
            }
            continue;
        }
        if let Some(c) = head.filter(|&c| lead <= 3 && (c == '`' || c == '~')) {
            let len = run(c);
            if len >= 3 && (c == '~' || !body[len..].contains('`')) {
                fence = Some((c, len));
                para = None;
                continue;
            }
        }
        if let Some(ends) = html_opens(lead, body, para.is_some()).filter(|_| tags) {
            inside = (ends.is_empty() || !ended(row, ends)).then_some(ends);
            para = None;
            continue;
        }
        let hashes = run('#');
        if lead <= 3
            && (1..=6).contains(&hashes)
            && body[hashes..]
                .chars()
                .next()
                .is_none_or(|c| c == ' ' || c == '\t')
        {
            let t = body[hashes..].trim();
            let closing = t.len() - t.trim_end_matches('#').len();
            let kept = &t[..t.len() - closing];
            let text = if closing > 0
                && (kept.is_empty() || kept.ends_with(' ') || kept.ends_with('\t'))
            {
                kept.trim_end()
            } else {
                t
            };
            out.push((n + 1, hashes as u8, text.to_string()));
            para = None;
            continue;
        }
        if let Some(p) = para {
            if let Some(c) = head.filter(|&c| lead <= 3 && (c == '=' || c == '-')) {
                if is_blank(&body[run(c)..]) {
                    let text: Vec<&str> = rows[p..n].iter().map(|r| r.trim()).collect();
                    out.push((p + 1, if c == '=' { 1 } else { 2 }, text.join(" ")));
                    para = None;
                    continue;
                }
            }
        }
        if is_blank(row) {
            para = None;
        } else if para.is_none() && !opens_block(lead, body, tags) {
            para = Some(n);
        }
    }
    out
}

/// CommonMark's block tags, which open an HTML block even in a paragraph.
const BLOCK: &str = "address article aside base basefont blockquote body caption center col colgroup dd details dialog dir div dl dt fieldset figcaption figure footer form frame frameset h1 h2 h3 h4 h5 h6 head header hr html iframe legend li link main menu menuitem nav noframes ol optgroup option p param search section summary table tbody td tfoot th thead title tr track ul";

/// The HTML block a line opens, by its indent and the rest: what its last
/// line holds, in lower case, or nothing for one ended by a blank line.
fn html_opens(lead: usize, body: &str, in_para: bool) -> Option<&'static [&'static str]> {
    const MARKED: [(&str, &[&str]); 3] = [("<!--", &["-->"]), ("<?", &["?>"]), ("<![cdata[", &["]]>"])];
    if lead > 3 || !body.starts_with('<') {
        return None;
    }
    let low = body.trim_end_matches(ws).to_ascii_lowercase();
    let named = |prefix: &str, names: &[&str], tails: &[&str]| {
        names.iter().any(|name| {
            low.strip_prefix(prefix)
                .and_then(|r| r.strip_prefix(name))
                .is_some_and(|r| r.is_empty() || tails.iter().any(|t| r.starts_with(t)))
        })
    };
    if named("<", &["script", "pre", "style", "textarea"], &[" ", "\t", ">"]) {
        return Some(&["</script>", "</pre>", "</style>", "</textarea>"]);
    }
    if let Some((_, ends)) = MARKED.iter().find(|(open, _)| low.starts_with(open)) {
        return Some(ends);
    }
    if low.starts_with("<!") && low[2..].starts_with(|c: char| c.is_ascii_alphabetic()) {
        return Some(&[">"]);
    }
    let (block, tails): (Vec<&str>, _) = (BLOCK.split(' ').collect(), [" ", "\t", ">", "/>"]);
    if named("<", &block, &tails) || named("</", &block, &tails) {
        return Some(&[]);
    }
    (!in_para && lone_tag(&low)).then_some(&[])
}

/// Whether a line, in lower case, is a single open or closing tag.
fn lone_tag(low: &str) -> bool {
    let unquoted = |c: &char| *c > ' ' && !"\"'=<>`".contains(*c);
    let spaces = |cs: &mut std::iter::Peekable<std::str::Chars>| {
        let mut n = 0;
        while cs.next_if(|c| *c == ' ' || *c == '\t').is_some() {
            n += 1;
        }
        n
    };
    let mut cs = low.chars().peekable();
    cs.next();
    let close = cs.next_if_eq(&'/').is_some();
    if cs.next_if(char::is_ascii_alphabetic).is_none() {
        return false;
    }
    while cs.next_if(|c| c.is_ascii_alphanumeric() || *c == '-').is_some() {}
    if close {
        spaces(&mut cs);
        return cs.collect::<String>() == ">";
    }
    loop {
        let gap = spaces(&mut cs);
        match cs.peek() {
            Some('>') | Some('/') => return matches!(cs.collect::<String>().as_str(), ">" | "/>"),
            Some(&c) if gap > 0 && (c.is_ascii_alphabetic() || c == '_' || c == ':') => {
                while cs.next_if(|c| c.is_ascii_alphanumeric() || "_.:-".contains(*c)).is_some() {}
                let mut look = cs.clone();
                spaces(&mut look);
                if look.next_if_eq(&'=').is_none() {
                    continue;
                }
                spaces(&mut look);
                match look.next() {
                    Some(q @ ('"' | '\'')) => {
                        if !look.by_ref().any(|c| c == q) {
                            return false;
                        }
                    }
                    Some(c) if unquoted(&c) => while look.next_if(unquoted).is_some() {},
                    _ => return false,
                }
                cs = look;
            }
            _ => return false,
        }
    }
}

/// A line, by its indent and the rest, that opens a block other than a
/// paragraph; with `tags` off a line starting `<` is a tag, JSX's.
fn opens_block(lead: usize, body: &str, tags: bool) -> bool {
    let after = |r: &str| r.is_empty() || r.starts_with(' ') || r.starts_with('\t');
    let digits = body.chars().take_while(char::is_ascii_digit).count();
    let line = body.trim_end_matches(ws);
    lead >= 4
        || body.starts_with(['>', '|'])
        || (!tags && body.starts_with('<'))
        || (body.starts_with(['-', '*', '+']) && after(&body[1..]))
        || ((1..=9).contains(&digits)
            && body[digits..].starts_with(['.', ')'])
            && after(&body[digits + 1..]))
        || (line.len() >= 3
            && line.starts_with(['-', '*', '_'])
            && line.chars().all(|c| line.starts_with(c)))
}

fn rst(rows: &[String]) -> Vec<(usize, u8, String)> {
    let adorn = |r: &str| -> Option<(char, usize)> {
        let r = r.trim_end_matches(ws);
        let c = r.chars().next()?;
        (c.is_ascii_punctuation() && r.chars().all(|x| x == c)).then_some((c, r.len()))
    };
    let mut out = Vec::new();
    let mut styles: Vec<(char, bool)> = Vec::new();
    let mut last_under: Option<usize> = None;
    for k in 1..rows.len() {
        let Some(under) = adorn(&rows[k]) else {
            continue;
        };
        let t = k - 1;
        let title = rows[t].as_str();
        let text = title.trim();
        if adorn(title).is_some() || text.is_empty() || under.1 < text.chars().count() {
            continue;
        }
        let over = t >= 1 && last_under != Some(t - 1) && adorn(&rows[t - 1]) == Some(under);
        let opens = t == 0 || over || is_blank(&rows[t - 1]);
        let inset = title.starts_with(ws);
        if !opens || (inset && !over) {
            continue;
        }
        let style = (under.0, over);
        if !styles.contains(&style) {
            styles.push(style);
        }
        let level = styles.iter().position(|s| *s == style).map_or(0, |p| p + 1);
        out.push((t + 1 - usize::from(over), level as u8, text.to_string()));
        last_under = Some(k);
    }
    out
}

fn adoc(rows: &[String]) -> Vec<(usize, u8, String)> {
    let mut out = Vec::new();
    let mut delimiter: Option<&str> = None;
    for (n, row) in rows.iter().enumerate() {
        let r = row.trim_end_matches(ws);
        if let Some(d) = delimiter {
            if r == d {
                delimiter = None;
            }
            continue;
        }
        let c = r.chars().next();
        if r.len() >= 4
            && matches!(c, Some('-' | '.' | '=' | '*' | '+' | '_' | '/'))
            && r.chars().all(|x| Some(x) == c)
        {
            delimiter = Some(r);
            continue;
        }
        let eq = r.chars().take_while(|&x| x == '=').count();
        if (1..=6).contains(&eq) && r[eq..].starts_with(' ') && !is_blank(&r[eq..]) {
            out.push((n + 1, eq as u8, r[eq..].trim().to_string()));
        }
    }
    out
}

/// Checks a document's sections, and removes those that fail.
pub(crate) fn check_sections(
    path: &str,
    format: Format,
    blob: &[u8],
    sections: &mut Vec<Section>,
    salt: &Salt,
    mailmap: &Mailmap,
    decorators: &BTreeSet<String>,
) -> Tally {
    let mut t = Tally::default();
    let key = format!("Document/{format:?}");
    let heads = heading_lines(format, blob);
    let starts: Vec<usize> = std::iter::once(0)
        .chain(
            blob.iter()
                .enumerate()
                .filter(|&(_, &b)| b == b'\n')
                .map(|(i, _)| i + 1),
        )
        .collect();
    let blank_before = |end: usize| {
        let prefix = &blob[..end];
        prefix
            .strip_prefix(b"\xEF\xBB\xBF")
            .unwrap_or(prefix)
            .iter()
            .all(u8::is_ascii_whitespace)
    };
    let mut want: BTreeMap<usize, Option<(u8, String)>> = heads
        .into_iter()
        .map(|(line, level, text)| {
            (
                line,
                Some((level, tokenize(&text, salt, mailmap, decorators).0)),
            )
        })
        .collect();
    let first = want
        .keys()
        .next()
        .map_or(blob.len(), |&line| starts[line - 1]);
    if !blank_before(first) {
        want.insert(1, None);
    }
    t.found.insert(key.clone(), want.len());
    let mut keep = vec![true; sections.len()];
    let mut matched = BTreeSet::new();
    for (k, s) in sections.iter().enumerate() {
        let place = format!("{path}:{}", s.start_line);
        if want.get(&s.start_line) == Some(&s.level.zip(s.heading.clone())) {
            t.pass("sections");
            matched.insert(s.start_line);
        } else {
            t.fail(
                "sections",
                format!("{place} a section the checker does not find"),
            );
            keep[k] = false;
        }
        let spans = s.start_byte <= s.end_byte && s.end_byte <= blob.len();
        let at = if k == 0 {
            spans && blank_before(s.start_byte)
        } else {
            s.start_byte == sections[k - 1].end_byte
        };
        let ends = k + 1 < sections.len() || s.end_byte == blob.len();
        let lines = spans && {
            let bytes = &blob[s.start_byte..s.end_byte];
            let newlines = bytes.iter().filter(|&&b| b == b'\n').count();
            starts.get(s.start_line.wrapping_sub(1)) == Some(&s.start_byte)
                && s.end_line + usize::from(bytes.ends_with(b"\n")) == s.start_line + newlines
        };
        if at && ends && lines {
            t.pass("tiling");
        } else {
            t.fail(
                "tiling",
                format!(
                    "{place} bytes {}..{} lines {}-{} do not tile the blob",
                    s.start_byte, s.end_byte, s.start_line, s.end_line
                ),
            );
            keep[k] = false;
        }
        if spans {
            t.texts_checked += 1;
            let (text, persons) = tokenize(
                &String::from_utf8_lossy(&blob[s.start_byte..s.end_byte]),
                salt,
                mailmap,
                decorators,
            );
            if text != s.text || persons != s.persons {
                t.texts_differing += 1;
                t.failures
                    .push(format!("text {place} differs from its span"));
                keep[k] = false;
            }
        }
    }
    for line in want.keys().filter(|line| !matched.contains(*line)) {
        t.fail(
            "sections",
            format!("{path}:{line} a heading no section stands for"),
        );
    }
    let mut kept = keep.into_iter();
    sections.retain(|_| kept.next().unwrap_or(false));
    t.kept.insert(key, sections.len());
    t
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::narratives::documents::tests::{cut, joined, HTML, HTML_STARTS, JSX};
    use crate::narratives::people::salt;

    fn check(format: Format, blob: &[u8], s: &mut Vec<Section>) -> Tally {
        check_sections(
            "docs/a.md",
            format,
            blob,
            s,
            &salt(&["r".into()]).unwrap(),
            &Mailmap::parse(""),
            &BTreeSet::new(),
        )
    }

    const SAMPLES: [(Format, &str); 9] = [
        (Format::Markdown, "Intro.\n\n# One\nbody\n\nTwo\n===\n\n## Three ##\nx\n\nLine one\nline two\n---\n***\n===\n"),
        (Format::Markdown, "---\ntitle: x\n---\n# Real\n```\n# not\n```\n~~~~\n# no\n~~~\n# nor\n~~~~\n> # quoted\n    # code\n- item\n---\n1. one\n# C#\n#no\nText\n- item\n`x` here\n"),
        (Format::Markdown, "---\n# A\ntext\n"),
        (Format::Markdown, "\u{FEFF}# T\r\nx\r\n## U\r\nBy Ann Example <ann@example.org>.\n"),
        (Format::Rst, "=====\nTitle\n=====\n\nSub\n---\n\nOther\n=====\n\nShort title\n--\n\n=======\n  Inset\n=======\nText\n\n  Lone\n----\n"),
        (Format::AsciiDoc, "= Doc\n\n== A\n----\n== not\n----\n=== B\n====\n== in example\n====\n======= seven\n"),
        (Format::Plain, "# not a heading\nrequests>=2\n"),
        (Format::Markdown, HTML),
        (Format::Mdx, JSX),
    ];

    #[test]
    fn the_checker_agrees_on_every_format() {
        for (format, text) in SAMPLES {
            let (mut s, _) = cut(format, text.as_bytes());
            let n = s.len();
            let t = check(format, text.as_bytes(), &mut s);
            assert!(
                t.failed.is_empty() && t.texts_differing == 0,
                "{format:?}: {:?}",
                t.failures
            );
            assert_eq!(s.len(), n, "{format:?}: every section is kept");
            let key = format!("Document/{format:?}");
            assert_eq!(
                (t.found[&key], t.kept[&key], t.texts_checked),
                (n, n, n),
                "{format:?}"
            );
            assert!(
                t.verified["sections"] >= n.saturating_sub(1) && t.verified["tiling"] == n,
                "{format:?} {:?}",
                t.verified
            );
        }
    }

    #[test]
    fn a_section_past_the_blob_fails_tiling() {
        let blob = b"# A\nx\n";
        let (mut s, _) = cut(Format::Markdown, blob);
        s[0].end_byte = 99;
        let t = check(Format::Markdown, blob, &mut s);
        assert_eq!((t.failed["tiling"], t.texts_checked, s.len()), (1, 0, 0), "{:?}", t.failures);
    }

    #[test]
    fn heading_lines_name_levels_and_texts() {
        assert_eq!(
            heading_lines(Format::Markdown, SAMPLES[0].1.as_bytes()),
            [
                (3, 1, "One".to_string()),
                (6, 1, "Two".to_string()),
                (9, 2, "Three".to_string()),
                (12, 2, "Line one line two".to_string())
            ],
            "a thematic break `***` opens no paragraph, so `===` under it is text"
        );
        let rst: Vec<(usize, u8)> = heading_lines(Format::Rst, SAMPLES[4].1.as_bytes())
            .into_iter()
            .map(|h| (h.0, h.1))
            .collect();
        assert_eq!(
            rst,
            [(1, 1), (5, 2), (8, 3), (14, 1)],
            "an inset title needs its overline: `  Inset` has one, `  Lone` has none"
        );
        assert!(heading_lines(Format::Plain, b"# x\n").is_empty());
    }

    #[test]
    fn html_opens_agrees_on_every_start() {
        for (line, para, want) in HTML_STARTS {
            let body = line.trim_start_matches(' ');
            assert_eq!(joined(html_opens(line.len() - body.len(), body, para)).as_deref(), want, "{line:?} with a paragraph open: {para}");
        }
    }

    #[test]
    fn heading_lines_skip_html_blocks_but_not_jsx() {
        let lines = |n: usize| -> Vec<usize> { heading_lines(SAMPLES[n].0, SAMPLES[n].1.as_bytes()).into_iter().map(|h| h.0).collect() };
        assert_eq!(lines(7), [1, 5, 9, 18, 20, 23, 24]);
        assert_eq!(lines(8), [7]);
        assert!(heading_lines(Format::Markdown, SAMPLES[8].1.as_bytes()).is_empty());
    }

    #[test]
    fn the_checker_drops_a_section_whose_heading_it_does_not_find() {
        let blob = b"# A\nx\n# B\ny\n";
        let (mut s, _) = cut(Format::Markdown, blob);
        s[1].start_line = 4;
        let t = check(Format::Markdown, blob, &mut s);
        assert_eq!(
            t.failed["sections"], 2,
            "the section the checker does not find, and the heading no section stands for: {:?}",
            t.failures
        );
        assert_eq!(
            s.iter().map(|s| s.heading.as_deref()).collect::<Vec<_>>(),
            [Some("A")]
        );
        assert_eq!(t.kept["Document/Markdown"], 1);
    }

    #[test]
    fn the_checker_drops_a_tampered_section_text() {
        let blob = b"# A\nx\n# B\ny\n";
        let (mut s, _) = cut(Format::Markdown, blob);
        s[0].text.push('!');
        let t = check(Format::Markdown, blob, &mut s);
        assert_eq!(t.texts_differing, 1);
        assert_eq!(
            s.iter().map(|s| s.heading.as_deref()).collect::<Vec<_>>(),
            [Some("B")]
        );
    }

    #[test]
    fn the_checker_drops_a_section_that_does_not_tile() {
        let blob = b"# A\nx\n# B\ny\n";
        let (mut s, _) = cut(Format::Markdown, blob);
        s[1].end_byte -= 1;
        s[1].text.pop();
        s[1].end_line = 4;
        let t = check(Format::Markdown, blob, &mut s);
        assert_eq!(t.failed["tiling"], 1, "{:?}", t.failures);
        assert_eq!(s.len(), 1);
    }

    #[test]
    fn the_checker_drops_a_section_whose_lines_disagree_with_its_bytes() {
        let blob = b"Intro.\n# A\nx\n";
        let (mut s, _) = cut(Format::Markdown, blob);
        s[0].end_line = 5;
        let t = check(Format::Markdown, blob, &mut s);
        assert_eq!(t.failed["tiling"], 1, "{:?}", t.failures);
        assert_eq!(
            s.iter().map(|s| s.heading.as_deref()).collect::<Vec<_>>(),
            [Some("A")]
        );
    }

    #[test]
    fn a_missing_preamble_is_found() {
        let blob = b"Intro.\n# A\n";
        let (mut s, _) = cut(Format::Markdown, blob);
        s.remove(0);
        let t = check(Format::Markdown, blob, &mut s);
        assert_eq!(
            t.failed["sections"], 1,
            "the text before the first heading is no section: {:?}",
            t.failures
        );
        assert_eq!(t.found["Document/Markdown"], 2);
    }
}
