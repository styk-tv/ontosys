//! The checks a file's narratives pass before they are written, each derived
//! again apart from the extractor. V1: the checker's own count finds the same
//! runs, token for token, in the same positions. V2: each text is the text
//! git holds at its span. V3: each link and reason follows from its rule over
//! the graph's stated facts and the blob's lines, and each `documents` link
//! agrees with the documentation the graph's parser attached, both ways. A
//! link or reason that fails is removed, counted and listed.

use super::count::{count, Counted};
use super::delimiter::{comment_text, docstring_text};
use super::facts::{Entity, FileFacts};
use super::link::{FileInput, LinkKind, Narrative, Reason};
use super::people::{tokenize, Mailmap, Salt};
use super::runs::{Family, Lang, Position};
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// What one file's checks found.
#[derive(Default, Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tally {
    /// Runs the count found and narratives kept, keyed `lang/Position`.
    pub found: BTreeMap<String, usize>,
    pub kept: BTreeMap<String, usize>,
    /// What re-derived and what did not, keyed by method: `documents`,
    /// `precedes`, `commentsInside`, `unlinkedBecause`, `reverse`, and V1's
    /// `runs` and `positions`.
    pub verified: BTreeMap<&'static str, usize>,
    pub failed: BTreeMap<&'static str, usize>,
    pub texts_checked: usize,
    pub texts_differing: usize,
    /// One line per failure: the check, the place, what it found.
    pub failures: Vec<String>,
}

impl Tally {
    fn fail(&mut self, method: &'static str, what: String) {
        *self.failed.entry(method).or_default() += 1;
        self.failures.push(format!("{method} {what}"));
    }

    fn pass(&mut self, method: &'static str) {
        *self.verified.entry(method).or_default() += 1;
    }
}

/// What checking one file reads.
pub(crate) struct Checked<'a> {
    pub file: &'a FileInput<'a>,
    /// The text the graph's parser read (C's prepass), the blob's length.
    pub parsed: &'a [u8],
    pub held: Option<&'a FileFacts>,
    pub salt: &'a Salt,
    pub mailmap: &'a Mailmap,
    /// The build redacts addresses in the graph's texts.
    pub redact: bool,
}

fn method(kind: LinkKind) -> &'static str {
    match kind {
        LinkKind::Documents => "documents",
        LinkKind::Precedes => "precedes",
        LinkKind::CommentsInside => "commentsInside",
    }
}

fn lang_name(lang: Lang) -> String {
    format!("{lang:?}").to_lowercase()
}

/// Checks one file's narratives, and removes every link and reason that does
/// not re-derive.
pub(crate) fn check_file(c: &Checked, narratives: &mut [Narrative]) -> Tally {
    let f = c.file;
    let key = |p: Position| format!("{}/{}", lang_name(f.lang), p.local());
    let counted = count(f.lang, c.parsed, f.blob);
    let mut t = Tally::default();
    for r in &counted.runs {
        *t.found.entry(key(r.position)).or_default() += 1;
    }
    for n in narratives.iter() {
        *t.kept.entry(key(n.run.position)).or_default() += 1;
    }
    // V1: every run the count finds is one narrative, token for token
    let by_start: HashMap<usize, &Counted> = counted.runs.iter().map(|r| (r.start_byte, r)).collect();
    let kept: BTreeSet<usize> = narratives.iter().map(|n| n.run.start_byte).collect();
    for r in counted.runs.iter().filter(|r| !kept.contains(&r.start_byte)) {
        t.fail("runs", format!("{}:{} a run that is no narrative", f.path, r.start_line));
    }
    let gaps = Gaps::new(f.blob, &counted.runs, &counted.attribute_rows);
    let doc_lines: BTreeSet<usize> = counted.runs.iter().filter(|r| r.position == Position::Doc).filter_map(|r| r.doc_line).collect();
    let mut raw_texts: Vec<Option<String>> = Vec::with_capacity(narratives.len());
    for n in narratives.iter_mut() {
        let place = format!("{}:{}", f.path, n.run.start_line);
        let Some(r) = by_start.get(&n.run.start_byte).copied().filter(|r| r.tokens == n.run.tokens && (r.start_line, r.end_line) == (n.run.start_line, n.run.end_line)) else {
            t.fail("runs", format!("{place} a narrative that is no run"));
            drop_all(&mut t, n, &place);
            raw_texts.push(None);
            continue;
        };
        if r.position == n.run.position {
            t.pass("positions");
        } else {
            t.fail("positions", format!("{place} stored {:?}, counted {:?}", n.run.position, r.position));
        }
        // V2: the text at the span, by the delimiter rule, people replaced
        let pieces: Vec<String> = r.tokens.iter().map(|&(s, e)| String::from_utf8_lossy(&f.blob[s..e]).into_owned()).collect();
        let raw = if r.family == Family::Docstring { pieces.iter().map(|p| docstring_text(p)).collect() } else { pieces.iter().map(|p| comment_text(p)).collect::<Vec<_>>().join("\n") };
        let (text, persons) = tokenize(&raw, c.salt, c.mailmap);
        let newlines = f.blob[r.start_byte..r.end_byte].iter().filter(|&&b| b == b'\n').count();
        t.texts_checked += 1;
        if text != n.text || persons != n.persons || newlines != r.end_line - r.start_line {
            t.texts_differing += 1;
            t.failures.push(format!("text {place} differs from its span"));
        }
        let normal = normalized(f.lang, &pieces, r.family, c.redact);
        links(c, &gaps, &doc_lines, r, n, &normal, &place, &mut t);
        raw_texts.push((!r.in_error).then_some(normal));
    }
    if let Some(held) = c.held.filter(|_| !f.changed) {
        reverse(held, narratives, &raw_texts, &counted.runs, f, c, &mut t);
    }
    t
}

/// A narrative V1 could not place: none of its links or its reason stands.
fn drop_all(t: &mut Tally, n: &mut Narrative, place: &str) {
    for (kind, iri) in std::mem::take(&mut n.links) {
        t.fail(method(kind), format!("{place} {iri}: its run was not found"));
    }
    if n.unlinked.take().is_some() {
        t.fail("unlinkedBecause", format!("{place}: its run was not found"));
    }
}

/// What the gap rules read of a file: its rows, the bytes comments cover,
/// and the rows attributes and decorators cover.
struct Gaps<'a> {
    text: &'a [u8],
    rows: Vec<usize>,
    covered: Vec<(usize, usize)>,
    attributes: &'a BTreeSet<usize>,
}

impl<'a> Gaps<'a> {
    fn new(text: &'a [u8], runs: &[Counted], attributes: &'a BTreeSet<usize>) -> Gaps<'a> {
        let rows = std::iter::once(0).chain(text.iter().enumerate().filter(|(_, &b)| b == b'\n').map(|(i, _)| i + 1)).collect();
        let mut covered: Vec<(usize, usize)> = runs.iter().filter(|r| r.family != Family::Docstring).flat_map(|r| r.tokens.iter().copied()).collect();
        covered.sort_unstable();
        Gaps { text, rows, covered, attributes }
    }

    /// A line's bytes, trimmed (1-based line).
    fn line(&self, line: usize) -> &[u8] {
        let start = self.rows.get(line - 1).copied().unwrap_or(self.text.len());
        let end = self.rows.get(line).copied().unwrap_or(self.text.len());
        self.text[start..end].trim_ascii()
    }

    fn blank(&self, line: usize) -> bool {
        self.line(line).is_empty()
    }

    /// A line whose text a comment covers from its first byte to its last.
    fn comment(&self, line: usize) -> bool {
        let text = self.line(line);
        let start = text.as_ptr() as usize - self.text.as_ptr() as usize;
        let inside = |at: usize| self.covered.partition_point(|&(s, _)| s <= at).checked_sub(1).is_some_and(|i| at < self.covered[i].1);
        !text.is_empty() && inside(start) && inside(start + text.len() - 1)
    }

    fn attribute(&self, line: usize) -> bool {
        self.attributes.contains(&(line - 1))
    }

    /// Whether the lines strictly between `after` and `before` are what a
    /// doc may reach across in `lang`: Rust blank lines, comments and
    /// attributes; JavaScript and TypeScript decorators.
    fn crossable(&self, lang: Lang, after: usize, before: usize) -> bool {
        (after + 1..before).all(|l| match lang {
            Lang::Rust => self.blank(l) || self.comment(l) || self.attribute(l),
            _ => self.attribute(l),
        })
    }
}

/// The entities of a file starting on `line`, Go `impl` holders aside.
fn starting(held: &FileFacts, line: usize) -> Vec<&Entity> {
    held.entities.iter().filter(|e| e.start == Some(line) && !e.go_impl).collect()
}

/// The innermost entity that encloses lines `first..=last`, by the rule:
/// it starts on or before the first and ends on or after the last; not
/// `except`, not one without an end, not a Go `impl` holder; ties go to the
/// later start, then the lowest IRI.
fn innermost<'h>(held: &'h FileFacts, first: usize, last: usize, except: Option<&str>, only: impl Fn(&Entity) -> bool) -> Option<&'h Entity> {
    let mut best: Option<&Entity> = None;
    for e in &held.entities {
        let (Some(start), Some(end)) = (e.start, e.end) else { continue };
        if start > first || end < last || e.go_impl || Some(e.iri.as_str()) == except || !only(e) {
            continue;
        }
        if best.is_none_or(|b| (start, std::cmp::Reverse(&e.iri)) > (b.start.unwrap_or(0), std::cmp::Reverse(&b.iri))) {
            best = Some(e);
        }
    }
    best
}

/// The IRIs a run's primary link may name by its rule, with each one's doc.
fn candidates<'h>(c: &Checked, gaps: &Gaps, doc_lines: &BTreeSet<usize>, held: &'h FileFacts, r: &Counted) -> Option<(LinkKind, Vec<(&'h str, Option<&'h str>)>)> {
    let lang = c.file.lang;
    let of = |es: Vec<&'h Entity>| es.into_iter().map(|e| (e.iri.as_str(), e.doc.as_deref())).collect::<Vec<_>>();
    let file = || vec![(held.iri.as_str(), held.doc.as_deref())];
    Some(match r.position {
        Position::Doc => (
            LinkKind::Documents,
            match r.family {
                Family::Docstring | Family::InnerDoc if r.at_top => file(),
                Family::Docstring => of(innermost(held, r.owner_line.unwrap_or(r.start_line), r.end_line, None, |_| true).into_iter().collect()),
                Family::InnerDoc => of(innermost(held, r.start_line, r.end_line, None, |e| e.is_mod).into_iter().collect()),
                _ if matches!(lang, Lang::Go | Lang::C) => of(r.doc_line.map(|l| starting(held, l)).unwrap_or_default()),
                _ => {
                    let next = held.entities.iter().filter(|e| !e.go_impl).filter_map(|e| e.start).filter(|&s| s > r.end_line).min();
                    of(next.filter(|&s| gaps.crossable(lang, r.end_line, s)).map(|s| starting(held, s)).unwrap_or_default())
                }
            },
        ),
        Position::AboveDeclaration => {
            // A Python decorator stack is one definition: past its first
            // decorator, its comments and blank lines are part of it too.
            let mut line = r.end_line + 1;
            let mut decorated = false;
            while line <= gaps.rows.len() && (gaps.attribute(line) || (decorated && lang == Lang::Python && (gaps.blank(line) || gaps.comment(line)))) {
                decorated |= gaps.attribute(line);
                line += 1;
            }
            (LinkKind::Precedes, of(starting(held, line)))
        }
        Position::Trailing => {
            let (name, line) = r.after_member.as_ref().filter(|m| !doc_lines.contains(&m.1))?;
            let named: Vec<&Entity> = starting(held, *line).into_iter().filter(|e| name.is_empty() || e.label.as_deref() == Some(name.as_str())).collect();
            (LinkKind::Documents, of(named))
        }
        Position::InsideBody => (LinkKind::CommentsInside, Vec::new()),
        Position::FileHeader | Position::Elsewhere => return None,
    })
}

/// V3 for one narrative: its links and its reason, against what its rule
/// gives; a `documents` link also against the doc the graph attached.
#[allow(clippy::too_many_arguments)]
fn links(c: &Checked, gaps: &Gaps, doc_lines: &BTreeSet<usize>, r: &Counted, n: &mut Narrative, normal: &str, place: &str, t: &mut Tally) {
    let refusal = if r.in_error {
        Some(Reason::InSyntaxError)
    } else if c.file.changed {
        Some(Reason::FileChangedSinceCommit)
    } else if c.held.is_none() {
        Some(Reason::NotInGraph)
    } else {
        None
    };
    let mut want: Vec<(LinkKind, Vec<&str>)> = Vec::new();
    let mut reason = None;
    let mut unheld = None;
    match (refusal, c.held) {
        (None, Some(held)) => {
            let primary = candidates(c, gaps, doc_lines, held, r);
            let stored = |k: LinkKind| n.links.iter().find(|l| l.0 == k).map(|l| l.1.as_str());
            let mut documented = None;
            if let Some((LinkKind::Documents, cands)) = &primary {
                let agree = |iri: &str| cands.iter().any(|&(i, doc)| i == iri && holds(doc, normal));
                documented = stored(LinkKind::Documents).filter(|i| agree(i)).or(cands.first().map(|x| x.0));
            }
            let enclosing = innermost(held, r.start_line, r.end_line, documented, |_| true).map(|e| e.iri.as_str());
            match primary {
                Some((LinkKind::CommentsInside, _)) => {
                    reason = enclosing.is_none().then_some(Reason::NotInGraph);
                    want.push((LinkKind::CommentsInside, enclosing.into_iter().collect()));
                }
                Some((kind, cands)) => {
                    reason = cands.is_empty().then_some(Reason::NotInGraph);
                    let docs_hold = |iri: &str| kind != LinkKind::Documents || cands.iter().any(|&(i, doc)| i == iri && holds(doc, normal));
                    let ok: Vec<&str> = cands.iter().map(|x| x.0).filter(|i| docs_hold(i)).collect();
                    // the rule names an entity, but no doc the graph holds for it has the text
                    unheld = ok.is_empty().then(|| cands.first().map(|x| x.0)).flatten();
                    want.push((kind, ok));
                    want.push((LinkKind::CommentsInside, enclosing.into_iter().collect()));
                }
                None => want.push((LinkKind::CommentsInside, enclosing.into_iter().collect())),
            }
        }
        (why, _) => reason = candidates_due(r, doc_lines).then_some(why).flatten(),
    }
    let mut keep: Vec<(LinkKind, String)> = Vec::new();
    let mut failed_documents = false;
    for (kind, iri) in std::mem::take(&mut n.links) {
        match want.iter().find(|w| w.0 == kind) {
            Some((_, ok)) if ok.contains(&iri.as_str()) => {
                t.pass(method(kind));
                keep.push((kind, iri));
            }
            _ => {
                failed_documents |= kind == LinkKind::Documents;
                t.fail(method(kind), format!("{place} {iri} does not follow from its rule"));
            }
        }
    }
    for (kind, ok) in &want {
        if !ok.is_empty() && !keep.iter().any(|l| l.0 == *kind) {
            t.fail(method(*kind), format!("{place} misses {}", ok[0]));
        }
    }
    if let Some(iri) = unheld.filter(|_| !failed_documents) {
        t.fail("documents", format!("{place} {iri}: the graph holds no doc with its text"));
    }
    n.links = keep;
    if n.unlinked == reason {
        if reason.is_some() {
            t.pass("unlinkedBecause");
        }
    } else {
        t.fail("unlinkedBecause", format!("{place} stated {:?}, derived {:?}", n.unlinked, reason));
        n.unlinked = None;
    }
}

/// Whether a run's position names a primary link (for a refused file, where
/// no entity is looked up): a doc, a comment above a declaration or in a
/// body, and a C member's trailing comment no doc above it takes.
fn candidates_due(r: &Counted, doc_lines: &BTreeSet<usize>) -> bool {
    match r.position {
        Position::Doc | Position::AboveDeclaration | Position::InsideBody => true,
        Position::Trailing => r.after_member.as_ref().is_some_and(|m| !doc_lines.contains(&m.1)),
        Position::FileHeader | Position::Elsewhere => false,
    }
}

/// A text as the cross-check compares it: Go directive lines (`//go:`,
/// `//line `) left out, as Go's doc reader does; C comments as the C reader
/// cleans them (line decorations and rule lines left out); addresses
/// redacted when the build redacts them; every run of whitespace one space,
/// the ends trimmed. The stored text is not changed.
fn normalized(lang: Lang, pieces: &[String], family: Family, redact: bool) -> String {
    let directive = |p: &&String| lang == Lang::Go && (p.starts_with("//go:") || p.starts_with("//line "));
    let text = if family == Family::Docstring {
        pieces.iter().map(|p| docstring_text(p)).collect::<String>()
    } else if lang == Lang::C {
        pieces.iter().filter_map(|p| crate::lang_c::clean_comment(p)).collect::<Vec<_>>().join(" ")
    } else {
        pieces.iter().filter(|p| !directive(p)).map(|p| comment_text(p)).collect::<Vec<_>>().join("\n")
    };
    let text = if redact { crate::ontology::redact::emails(&text) } else { text };
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Whether a graph doc holds a normalised text. An empty text is held by
/// any doc, and by none: an empty docstring or a bare `///` adds nothing a
/// doc could show.
fn holds(doc: Option<&str>, normal: &str) -> bool {
    normal.is_empty() || doc.is_some_and(|d| d.split_whitespace().collect::<Vec<_>>().join(" ").contains(normal))
}

/// The reverse cross-check: each doc the graph holds in a file narratives
/// read is exactly the narratives that document it, joined in byte order. A
/// doc a run in a syntax error holds is left out: that run links nothing.
fn reverse(held: &FileFacts, narratives: &[Narrative], texts: &[Option<String>], runs: &[Counted], f: &FileInput, c: &Checked, t: &mut Tally) {
    let mut by: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (n, text) in narratives.iter().zip(texts) {
        if let (Some(iri), Some(text)) = (n.links.iter().find(|l| l.0 == LinkKind::Documents).map(|l| l.1.as_str()), text) {
            by.entry(iri).or_default().push(text);
        }
    }
    let in_error: Vec<String> = runs.iter().filter(|r| r.in_error).map(|r| normalized(f.lang, &r.tokens.iter().map(|&(s, e)| String::from_utf8_lossy(&f.blob[s..e]).into_owned()).collect::<Vec<_>>(), r.family, c.redact)).collect();
    let docs = std::iter::once((held.iri.as_str(), held.doc.as_deref())).chain(held.entities.iter().map(|e| (e.iri.as_str(), e.doc.as_deref())));
    for (iri, doc) in docs {
        let Some(doc) = doc else { continue };
        let want = doc.split_whitespace().collect::<Vec<_>>().join(" ");
        let got = by.get(iri).map(|ts| ts.iter().filter(|t| !t.is_empty()).copied().collect::<Vec<_>>().join(" ")).unwrap_or_default();
        if got == want {
            t.pass("reverse");
        } else if got.is_empty() && in_error.iter().any(|e| !e.is_empty() && holds(Some(doc), e)) {
            continue;
        } else {
            t.fail("reverse", format!("{} {iri}: the graph's doc is not the narratives that document it", f.path));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::facts::GraphFacts;
    use super::super::link::narratives;
    use super::super::people::salt;
    use super::super::runs::runs;
    use super::*;

    const RUST: &str = "/// A point.\n/// On a plane.\npub struct Point {\n    /// Across.\n    pub x: i32,\n}\n\n// Above f.\n#[inline]\npub fn f() {\n    // inside\n}\n";

    fn entity(iri: &str, label: &str, lines: (usize, usize), doc: Option<&str>) -> Entity {
        Entity { iri: iri.to_string(), label: Some(label.to_string()), start: Some(lines.0), end: Some(lines.1), doc: doc.map(String::from), go_impl: false, is_mod: false }
    }

    fn graph(path: &str, doc: Option<&str>, entities: Vec<Entity>) -> GraphFacts {
        let file = FileFacts { iri: format!("g:{path}"), doc: doc.map(String::from), entities, go_groups: Vec::new() };
        GraphFacts { project_iri: "http://example.org/data/project/p".to_string(), files: [(path.to_string(), file)].into() }
    }

    fn rust_graph() -> GraphFacts {
        graph("a.rs", None, vec![entity("g:Point", "Point", (3, 6), Some("A point.\nOn a plane.")), entity("g:x", "x", (5, 5), Some("Across.")), entity("g:f", "f", (10, 12), None)])
    }

    /// The narratives of `src`, changed by `mutate`, then checked.
    fn checked(path: &str, lang: Lang, src: &str, facts: &GraphFacts, changed: bool, mutate: impl FnOnce(&mut Vec<Narrative>)) -> (Tally, Vec<Narrative>) {
        let file = FileInput { path, lang, blob_oid: "b", blob: src.as_bytes(), changed };
        let (salt, mailmap) = (salt(&["0".repeat(40)]).unwrap(), Mailmap::parse(""));
        let mut ns = narratives("p", &file, runs(lang, file.blob).runs, facts, &salt, &mailmap);
        mutate(&mut ns);
        let c = Checked { file: &file, parsed: file.blob, held: facts.files.get(path), salt: &salt, mailmap: &mailmap, redact: true };
        (check_file(&c, &mut ns), ns)
    }

    fn failed(t: &Tally) -> Vec<(&'static str, usize)> {
        t.failed.iter().map(|(k, v)| (*k, *v)).collect()
    }

    #[test]
    fn a_file_whose_narratives_hold_passes_every_check() {
        let (t, ns) = checked("a.rs", Lang::Rust, RUST, &rust_graph(), false, |_| {});
        assert!(t.failed.is_empty(), "{:?}", t.failures);
        assert_eq!(t.verified, [("commentsInside", 2), ("documents", 2), ("positions", 4), ("precedes", 1), ("reverse", 2)].into());
        assert_eq!((t.texts_checked, t.texts_differing), (4, 0));
        assert_eq!(t.found, t.kept);
        assert_eq!(ns[2].links, [(LinkKind::Precedes, "g:f".to_string())], "across the attribute");
    }

    #[test]
    fn a_dropped_token_fails_v1() {
        let (t, ns) = checked("a.rs", Lang::Rust, RUST, &rust_graph(), false, |ns| {
            ns[0].run.tokens.pop();
        });
        assert_eq!(failed(&t), [("documents", 1), ("reverse", 1), ("runs", 1)], "{:?}", t.failures);
        assert!(ns[0].links.is_empty());
        let (t, _) = checked("a.rs", Lang::Rust, RUST, &rust_graph(), false, |ns| {
            ns.remove(2);
        });
        assert_eq!(failed(&t), [("runs", 1)], "a run no narrative holds: {:?}", t.failures);
    }

    #[test]
    fn a_shifted_span_fails_v1_and_a_wrong_text_fails_v2() {
        let (t, ns) = checked("b.rs", Lang::Rust, RUST, &rust_graph(), false, |ns| {
            ns[0].run.start_byte += 1;
        });
        assert_eq!(failed(&t), [("runs", 2), ("unlinkedBecause", 1)], "a narrative that is no run, and the run it misses: {:?}", t.failures);
        assert_eq!(ns[0].unlinked, None, "a reason that cannot be checked is not written");
        let (t, _) = checked("a.rs", Lang::Rust, RUST, &rust_graph(), false, |ns| ns[1].text.push('!'));
        assert_eq!((t.texts_differing, t.failures.len()), (1, 1), "{:?}", t.failures);
        let (t, _) = checked("a.rs", Lang::Rust, RUST, &rust_graph(), false, |ns| {
            ns[1].persons.insert("0".repeat(16));
        });
        assert_eq!(t.texts_differing, 1, "people are part of the text");
    }

    #[test]
    fn a_position_the_count_does_not_give_fails_v1() {
        let (t, _) = checked("a.rs", Lang::Rust, RUST, &rust_graph(), false, |ns| ns[0].run.position = Position::Elsewhere);
        assert_eq!(failed(&t), [("positions", 1)], "{:?}", t.failures);
        assert_eq!(t.kept["rust/Elsewhere"], 1, "kept counts what was stored");
    }

    #[test]
    fn a_link_to_the_struct_instead_of_the_field_fails_v3() {
        let (t, ns) = checked("a.rs", Lang::Rust, RUST, &rust_graph(), false, |ns| ns[1].links[0].1 = "g:Point".to_string());
        assert_eq!(failed(&t), [("documents", 2), ("reverse", 1)], "the wrong link, the one it misses, and the field's doc: {:?}", t.failures);
        assert_eq!(ns[1].links, [(LinkKind::CommentsInside, "g:Point".to_string())], "the link that holds stays");
    }

    #[test]
    fn a_graph_doc_on_the_wrong_entity_fails_the_reverse_check() {
        let moved = graph("a.rs", None, vec![entity("g:Point", "Point", (3, 6), Some("A point.\nOn a plane.")), entity("g:x", "x", (5, 5), None), entity("g:f", "f", (10, 12), Some("Across."))]);
        let (t, ns) = checked("a.rs", Lang::Rust, RUST, &moved, false, |_| {});
        assert_eq!(failed(&t), [("documents", 1), ("reverse", 1)], "{:?}", t.failures);
        assert_eq!(ns[1].links, [(LinkKind::CommentsInside, "g:Point".to_string())], "the link the doc does not hold is gone");
    }

    #[test]
    fn a_reason_that_does_not_hold_fails_v3() {
        let (t, ns) = checked("a.rs", Lang::Rust, RUST, &rust_graph(), false, |ns| {
            ns[2].links.clear();
            ns[2].unlinked = Some(Reason::NotInGraph);
        });
        assert_eq!(failed(&t), [("precedes", 1), ("unlinkedBecause", 1)], "{:?}", t.failures);
        assert_eq!(ns[2].unlinked, None);
        let (t, _) = checked("a.rs", Lang::Rust, RUST, &rust_graph(), false, |ns| ns[3].links.push((LinkKind::Precedes, "g:f".to_string())));
        assert_eq!(failed(&t), [("precedes", 1)], "a link of a kind the position does not name: {:?}", t.failures);
    }

    #[test]
    fn refused_files_state_why_and_link_nothing() {
        let (t, ns) = checked("a.rs", Lang::Rust, RUST, &rust_graph(), true, |_| {});
        assert!(t.failed.is_empty(), "{:?}", t.failures);
        assert_eq!(ns.iter().map(|n| n.unlinked).collect::<Vec<_>>(), [Some(Reason::FileChangedSinceCommit); 4]);
        let c = "struct s {\n  int a; /* A. */\n};\n";
        let (t, ns) = checked("a.c", Lang::C, c, &graph("a.c", None, Vec::new()), true, |_| {});
        assert_eq!((t.failed.len(), ns[0].unlinked), (0, Some(Reason::FileChangedSinceCommit)), "a field's trailing doc states why too: {:?}", t.failures);
        let (t, _) = checked("z.rs", Lang::Rust, RUST, &rust_graph(), false, |_| {});
        assert_eq!((t.failed.len(), t.verified.get("unlinkedBecause")), (0, Some(&4)), "a file the graph does not hold");
        let broken = "package p\n\nfunc f() {\n\tx := )\n\t// in error\n\t)\n}\n";
        let (t, ns) = checked("a.go", Lang::Go, broken, &graph("a.go", None, vec![entity("g:f", "f", (3, 7), None)]), false, |_| {});
        assert_eq!((t.failed.len(), ns[0].links.len(), ns[0].unlinked), (0, 0, Some(Reason::InSyntaxError)), "{:?}", t.failures);
        let (t, _) = checked("a.go", Lang::Go, broken, &graph("a.go", None, vec![entity("g:f", "f", (3, 7), None)]), false, |ns| ns[0].links.push((LinkKind::CommentsInside, "g:f".to_string())));
        assert_eq!(failed(&t), [("commentsInside", 1)], "no link out of a syntax error: {:?}", t.failures);
    }

    #[test]
    fn each_language_derives_its_doc_rule() {
        let py = "\"\"\"Mod.\"\"\"\n\n\n@d\ndef f():\n    \"\"\"F.\"\"\"\n    # in f\n";
        let g = graph("m.py", Some("Mod."), vec![entity("g:f", "f", (5, 7), Some("F."))]);
        let (t, ns) = checked("m.py", Lang::Python, py, &g, false, |_| {});
        assert!(t.failed.is_empty(), "{:?}", t.failures);
        assert_eq!(ns.iter().map(|n| n.links.clone()).collect::<Vec<_>>()[..2], [vec![(LinkKind::Documents, "g:m.py".to_string())], vec![(LinkKind::Documents, "g:f".to_string())]]);
        let rs = "//! Top.\nmod m {\n    //! Inner.\n}\n";
        let mut m = entity("g:m", "m", (2, 4), Some("Inner."));
        m.is_mod = true;
        let (t, _) = checked("a.rs", Lang::Rust, rs, &graph("a.rs", Some("Top."), vec![m]), false, |_| {});
        assert!(t.failed.is_empty() && t.verified["reverse"] == 2, "{:?}", t.failures);
        let go = "package p\n\n// T is.\n//go:generate x\ntype T int\n";
        let (t, _) = checked("a.go", Lang::Go, go, &graph("a.go", None, vec![entity("g:T", "T", (5, 5), Some("T is."))]), false, |_| {});
        assert!(t.failed.is_empty() && t.verified["reverse"] == 1, "a directive is no doc text: {:?}", t.failures);
        let c = "struct s {\n  /* A. */\n  int a;\n  int b; /* B. */\n  int c; /* not a doc */\n};\n";
        let fields = vec![entity("g:s", "s", (1, 6), None), entity("g:a", "a", (3, 3), Some("A.")), entity("g:b", "b", (4, 4), Some("B.")), entity("g:c", "c", (5, 5), None)];
        let (t, ns) = checked("a.c", Lang::C, c, &graph("a.c", None, fields), false, |_| {});
        assert_eq!(failed(&t), [("documents", 1)], "{:?}", t.failures);
        assert_eq!(ns[2].links, [(LinkKind::CommentsInside, "g:s".to_string())], "a trailing text the field's doc does not hold");
        let js = "/** F. */\n@x\nexport function f() {}\n/** Far. */\n\nfunction g() {}\n";
        let (t, ns) = checked("a.ts", Lang::TypeScript, js, &graph("a.ts", None, vec![entity("g:f", "f", (3, 3), Some("F.")), entity("g:g", "g", (6, 6), None)]), false, |_| {});
        assert!(t.failed.is_empty(), "{:?}", t.failures);
        assert_eq!((ns[0].links.len(), ns[1].unlinked), (1, Some(Reason::NotInGraph)), "a blank line parts a JS doc from its declaration");
    }

    #[test]
    fn an_empty_text_is_held_by_any_doc_or_none() {
        let py = "def f():\n    \"\"\"\n    \"\"\"\n";
        let (t, ns) = checked("m.py", Lang::Python, py, &graph("m.py", None, vec![entity("g:f", "f", (1, 3), None)]), false, |_| {});
        assert!(t.failed.is_empty(), "{:?}", t.failures);
        assert_eq!(ns[0].links, [(LinkKind::Documents, "g:f".to_string())], "an empty docstring is still f's");
        let rs = "/// A.\n#[doc = \"x\"]\n///\nfn f() {}\n";
        let (t, _) = checked("a.rs", Lang::Rust, rs, &graph("a.rs", None, vec![entity("g:f", "f", (4, 4), Some("A."))]), false, |_| {});
        assert!(t.failed.is_empty() && t.verified["reverse"] == 1, "an empty text joins nothing: {:?}", t.failures);
    }

    #[test]
    fn a_python_decorator_stack_holds_its_comments_and_blank_lines() {
        let py = "# above\n@d\n# between\n@d\n\ndef f():\n    pass\n";
        let (t, ns) = checked("m.py", Lang::Python, py, &graph("m.py", None, vec![entity("g:f", "f", (6, 7), None)]), false, |_| {});
        assert!(t.failed.is_empty(), "{:?}", t.failures);
        assert_eq!(ns[0].links, [(LinkKind::Precedes, "g:f".to_string())]);
    }

    #[test]
    fn a_docstring_documents_the_body_it_opens_not_a_field_on_its_line() {
        let py = "class C:\n    \"Doc.\"; x = 1\n";
        let g = graph("m.py", None, vec![entity("g:C", "C", (1, 2), Some("Doc.")), entity("g:C/field/x", "x", (2, 2), None)]);
        let (t, ns) = checked("m.py", Lang::Python, py, &g, false, |_| {});
        assert!(t.failed.is_empty(), "{:?}", t.failures);
        assert_eq!(ns[0].links, [(LinkKind::Documents, "g:C".to_string()), (LinkKind::CommentsInside, "g:C/field/x".to_string())], "graph spans are lines: the field's holds the docstring's");
    }

    #[test]
    fn c_texts_compare_without_their_line_decorations() {
        let c = "/*\n** Convert an index.\n** ---\n** Or not.\n*/\nint f(void) { return 0; }\n";
        let (t, ns) = checked("a.c", Lang::C, c, &graph("a.c", None, vec![entity("g:f", "f", (6, 6), Some("Convert an index. Or not."))]), false, |_| {});
        assert!(t.failed.is_empty() && t.verified["reverse"] == 1, "{:?}", t.failures);
        assert!(ns[0].text.contains("* Convert an index.\n* ---\n"), "the stored text keeps the decorations the delimiter rule leaves: {:?}", ns[0].text);
    }

    #[test]
    fn a_doc_the_graph_does_not_hold_fails() {
        let rs = "/// On the impl.\nimpl T {}\n";
        let g = graph("a.rs", None, vec![entity("g:impl", "T", (2, 2), None)]);
        let (t, ns) = checked("a.rs", Lang::Rust, rs, &g, false, |ns| ns[0].links.clear());
        assert_eq!(failed(&t), [("documents", 1)], "{:?}", t.failures);
        assert!(t.failures[0].contains("holds no doc"), "{:?}", t.failures);
        assert_eq!((ns[0].links.len(), ns[0].unlinked), (0, None));
    }

    #[test]
    fn a_doc_a_broken_run_holds_is_not_asked_of_it() {
        let broken = "impl {\n    // in error\n    fn\n}\n";
        let g = graph("a.rs", None, vec![entity("g:i", "i", (1, 4), Some("in error"))]);
        let (t, _) = checked("a.rs", Lang::Rust, broken, &g, false, |_| {});
        assert!(!t.failed.contains_key("reverse"), "{:?}", t.failures);
    }
}
