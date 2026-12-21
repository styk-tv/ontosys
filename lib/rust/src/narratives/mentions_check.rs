//! The checks a text's mentions pass before they are written, derived again
//! apart from the extractor. V1 `mentionSpans`: this module's own reading
//! of fences and backtick runs finds the same spans, both ways. V2
//! `mentionTexts`: each mention's text is its span's bytes. V3 `mentions`
//! and `unlinkedBecause`: a search of its own over the graph's entities
//! gives the same target, or the same reason and candidate count. A
//! mention that fails is removed, counted and listed.

use super::check::Tally;
use super::facts::{Entity, GraphFacts};
use super::link::Reason;
use super::mentions::{Mention, Scope};
use std::collections::{BTreeMap, BTreeSet};

/// The graph's entities by label, each entity's parameters by label, and
/// the Python modules by dotted path, gathered for the checker.
pub(crate) struct Lookup<'f> {
    entities: BTreeMap<&'f str, Vec<(&'f str, &'f Entity)>>,
    params: BTreeMap<(&'f str, &'f str), BTreeSet<&'f str>>,
    modules: BTreeMap<String, Vec<&'f str>>,
    files: &'f BTreeMap<String, String>,
}

/// The types no mention names.
const NOT_NAMED: &str = "Import Implementation Parameter TypeParameter LifetimeParameter ConstParameter Comment";

impl<'f> Lookup<'f> {
    pub(crate) fn new(facts: &'f GraphFacts, files: &'f BTreeMap<String, String>) -> Lookup<'f> {
        let mut entities: BTreeMap<&str, Vec<(&str, &Entity)>> = BTreeMap::new();
        let mut params: BTreeMap<(&str, &str), BTreeSet<&str>> = BTreeMap::new();
        for (path, f) in &facts.files {
            for e in &f.entities {
                e.params.iter().for_each(|(label, iri)| _ = params.entry((e.iri.as_str(), label.as_str())).or_default().insert(iri.as_str()));
            }
            for e in f.entities.iter().filter(|e| e.start.is_some() && !e.types.iter().any(|t| NOT_NAMED.split(' ').any(|n| n == t))) {
                if let Some(label) = e.label.as_deref() {
                    entities.entry(label).or_default().push((path, e));
                }
            }
        }
        let mut modules: BTreeMap<String, Vec<&str>> = BTreeMap::new();
        for path in files.keys() {
            let mut parts: Vec<&str> = path.split('/').collect();
            let Some(last) = parts.pop().and_then(|l| l.strip_suffix(".py")) else { continue };
            if last != "__init__" {
                parts.push(last);
            }
            if !parts.is_empty() {
                modules.entry(parts.join(".")).or_default().push(path);
            }
        }
        Lookup { entities, params, modules, files }
    }

    /// The files and IRIs of the entities named `label` in `path` (any
    /// file when None) whose owner is `owner`, or any owner when `owner` is
    /// None and `any_owner` holds.
    fn named(&self, label: &str, path: Option<&str>, owner: Option<&str>, any_owner: bool, out: &mut BTreeSet<(&'f str, &'f str)>) {
        for (p, e) in self.entities.get(label).map_or(&[][..], Vec::as_slice) {
            if path.is_none_or(|path| path == *p) && (any_owner || e.owner.as_deref() == owner) {
                out.insert((p, e.iri.as_str()));
            }
        }
    }

    /// What a name's segments resolve to in a scope: a target, or a reason
    /// and, when ambiguous, the count. One segment with no receiver before
    /// it names a parameter of the scope's code when there is one, and
    /// nothing else then.
    fn expect(&self, scope: &Scope, segs: &[&str], receiver: bool) -> (Option<String>, Option<Reason>, Option<usize>) {
        let mut out: BTreeSet<(&str, &str)> = BTreeSet::new();
        if let Scope::Touched(None) = scope {
            return (None, Some(Reason::NoScope), None);
        }
        if segs.len() == 1 {
            match scope {
                Scope::File(p, code) => {
                    for c in code.iter().filter(|_| !receiver) {
                        out.extend(self.params.get(&(*c, segs[0])).into_iter().flatten().map(|iri| (*p, *iri)));
                    }
                    if out.is_empty() {
                        self.named(segs[0], Some(p), None, true, &mut out);
                    }
                }
                Scope::Document(_) => return (None, Some(Reason::NoScope), None),
                Scope::Touched(_) => self.named(segs[0], None, None, true, &mut out),
            }
        }
        if segs.len() == 2 {
            self.named(segs[1], None, Some(segs[0]), false, &mut out);
        }
        for k in 1..=segs.len() {
            if segs.len() == 1 || segs.len() - k > 2 {
                continue;
            }
            for path in self.modules.get(&segs[..k].join(".")).map_or(&[][..], Vec::as_slice) {
                match segs[k..] {
                    [] => out.extend(self.files.get_key_value(*path).map(|(p, f)| (p.as_str(), f.as_str()))),
                    [name] => self.named(name, Some(path), None, false, &mut out),
                    [owner, member, ..] => self.named(member, Some(path), Some(owner), false, &mut out),
                }
            }
        }
        if let Scope::Touched(Some(t)) = scope {
            out.retain(|(p, _)| t.contains(*p));
        }
        let iris: BTreeSet<&str> = out.into_iter().map(|(_, iri)| iri).collect();
        match iris.len() {
            0 => (None, Some(Reason::NoMatch), None),
            1 => (iris.first().map(|s| s.to_string()), None, None),
            n => (None, Some(Reason::AmbiguousMention), Some(n)),
        }
    }
}

/// What checking one text's mentions found.
#[derive(Default)]
pub(crate) struct MentionTally {
    /// The spans the checker reads as names.
    pub found: usize,
    pub kept: usize,
    pub linked: usize,
    pub tally: Tally,
}

impl MentionTally {
    /// Adds another text's tally to this one.
    pub(crate) fn add(&mut self, other: MentionTally) {
        (self.found, self.kept, self.linked) = (self.found + other.found, self.kept + other.kept, self.linked + other.linked);
        let t = other.tally;
        for (into, from) in [(&mut self.tally.verified, t.verified), (&mut self.tally.failed, t.failed)] {
            from.into_iter().for_each(|(k, v)| *into.entry(k).or_default() += v);
        }
        self.tally.texts_checked += t.texts_checked;
        self.tally.texts_differing += t.texts_differing;
        self.tally.failures.extend(t.failures);
    }
}

/// Checks a text's mentions, removing those that fail.
pub(crate) fn check_mentions(text: &str, scope: &Scope, lookup: &Lookup, changed: bool, mentions: &mut Vec<Mention>) -> MentionTally {
    let mut t = MentionTally::default();
    let spans = spans(text);
    t.found = spans.len();
    let theirs: BTreeSet<(usize, usize)> = mentions.iter().map(|m| (m.start, m.end)).collect();
    for (span, ..) in spans.iter().filter(|(span, ..)| !theirs.contains(span)) {
        t.tally.fail("mentionSpans", format!("{}..{} a name no mention stands for", span.0, span.1));
    }
    mentions.retain(|m| {
        let Some((_, segs, receiver)) = spans.iter().find(|(span, ..)| *span == (m.start, m.end)) else {
            t.tally.fail("mentionSpans", format!("{} a mention the checker does not find", m.iri));
            return false;
        };
        t.tally.pass("mentionSpans");
        t.tally.texts_checked += 1;
        if text.get(m.start..m.end) != Some(m.text.as_str()) {
            t.tally.texts_differing += 1;
            t.tally.fail("mentionTexts", format!("{} its text is not its span's", m.iri));
            return false;
        }
        t.tally.pass("mentionTexts");
        let segs: Vec<&str> = segs.iter().map(String::as_str).collect();
        let want = if changed { (None, Some(Reason::FileChangedSinceCommit), None) } else { lookup.expect(scope, &segs, *receiver) };
        let method = if want.0.is_some() || m.target.is_some() { "mentions" } else { "unlinkedBecause" };
        if (m.target.clone(), m.unlinked, m.candidates) != want {
            t.tally.fail(method, format!("{} has {:?}, the checker {:?}", m.iri, (&m.target, m.unlinked, m.candidates), want));
            return false;
        }
        t.tally.pass(method);
        true
    });
    t.kept = mentions.len();
    t.linked = mentions.iter().filter(|m| m.target.is_some()).count();
    t
}

/// The comment markers and indent a fence may stand after.
const MARKS: &str = " \t/*#!;%->";

/// The spans of a text that hold a name, with the name's segments and
/// whether a receiver was dropped: code spans on one line, outside fences,
/// read by splitting each line at its backtick runs.
fn spans(text: &str) -> Vec<((usize, usize), Vec<String>, bool)> {
    let mut out = Vec::new();
    let mut open: Option<(char, usize)> = None;
    let mut offset = 0;
    for row in text.split('\n') {
        let at = offset;
        offset += row.len() + 1;
        let body = row.trim_start_matches(|c| MARKS.contains(c));
        let lead = body.chars().next().filter(|c| *c == '`' || *c == '~');
        let len = lead.map_or(0, |c| body.chars().take_while(|x| *x == c).count());
        let after = &body[len..];
        match (open, lead) {
            (Some((c, n)), Some(l)) if l == c && len >= n && after.trim_matches(|c| MARKS.contains(c)).is_empty() => open = None,
            (Some(_), _) => {}
            (None, Some(l)) if len >= 3 && (l == '~' || !after.contains('`')) => open = Some((l, len)),
            (None, _) => {
                for (s, e) in pairs(row) {
                    let inner = &row[s..e];
                    let name = inner.trim();
                    let start = at + s + inner.find(name).unwrap_or(0);
                    if let Some((segs, receiver)) = segments(name) {
                        out.push(((start, start + name.len()), segs, receiver));
                    }
                }
            }
        }
    }
    out
}

/// A row's code spans as byte ranges of their contents: its backtick runs,
/// each one or two long paired with the next run of its length.
fn pairs(row: &str) -> Vec<(usize, usize)> {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    for (i, c) in row.char_indices() {
        match runs.last_mut() {
            Some((s, n)) if c == '`' && *s + *n == i => *n += 1,
            _ if c == '`' => runs.push((i, 1)),
            _ => {}
        }
    }
    let mut out = Vec::new();
    let mut k = 0;
    while k < runs.len() {
        let (s, n) = runs[k];
        match runs[k + 1..].iter().position(|r| r.1 == n).filter(|_| n <= 2) {
            Some(j) => {
                out.push((s + n, runs[k + 1 + j].0));
                k += j + 2;
            }
            None => k += 1,
        }
    }
    out
}

/// A name's segments: `@` before and `()` after taken off, `::` read as
/// `.`; each part an identifier; a receiver first dropped, and said; None
/// for a literal alone.
fn segments(name: &str) -> Option<(Vec<String>, bool)> {
    let core = name.strip_prefix('@').unwrap_or(name);
    let core = core.strip_suffix("()").unwrap_or(core);
    let ident = |p: &str| p.chars().next().is_some_and(|c| c == '_' || c.is_ascii_alphabetic()) && p.chars().all(|c| c == '_' || c.is_ascii_alphanumeric());
    let dotted = core.replace("::", ".");
    if !dotted.split('.').all(ident) {
        return None;
    }
    let receiver = ["self.", "this.", "cls.", "Self::"].iter().find(|r| core.starts_with(*r)).map(|r| r.trim_end_matches([':', '.']));
    let mut parts: Vec<&str> = dotted.split('.').collect();
    let dropped = receiver.is_some_and(|r| parts.len() > 1 && parts[0] == r);
    if dropped {
        parts.remove(0);
    }
    if parts.len() == 1 && super::mentions::LITERALS.contains(&parts[0]) {
        return None;
    }
    Some((parts.into_iter().map(String::from).collect(), dropped))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::narratives::mentions::tests::graph;
    use crate::narratives::mentions::{mentions, Index};

    const TEXT: &str = "`load` `save` `C.load` `S::m` `new` `pkg.mod` `pkg.mod.K.run` `@pkg.x` `self.load()` `self.save`\n```\n`load`\n```\n`gone` ``x.y`` `pkg` `None` `a + b` ```f```";

    /// a.py's `load`, whose parameters are `save` and `new`.
    const LOAD: &str = "f:a.py/Function/load~3";

    fn facts() -> (GraphFacts, BTreeMap<String, String>) {
        let (mut g, files) = graph(&[
            ("a.py", &[("load", 3, "Function", None), ("new", 4, "Function", Some("A")), ("new", 5, "Function", Some("B"))]),
            ("b.py", &[("C", 1, "Struct", None), ("load", 2, "Function", Some("C")), ("save", 4, "Function", None)]),
            ("c.rs", &[("S", 1, "Struct", None), ("m", 2, "Function", Some("S")), ("arg", 3, "Parameter", None)]),
            ("pkg/__init__.py", &[("x", 1, "Constant", None)]),
            ("pkg/mod.py", &[("K", 1, "Struct", None), ("run", 2, "Function", Some("K"))]),
        ]);
        g.files.get_mut("a.py").unwrap().entities[0].params = vec![("new".into(), format!("{LOAD}/param/2")), ("save".into(), format!("{LOAD}/param/1"))];
        (g, files)
    }

    fn run(scope: &Scope, changed: bool, edit: impl Fn(&mut Vec<Mention>)) -> (MentionTally, Vec<Mention>) {
        let (g, files) = facts();
        let index = Index::new(&g, &files);
        let mut m = mentions("n:1", TEXT, scope, &index, changed);
        edit(&mut m);
        let lookup = Lookup::new(&g, &files);
        let t = check_mentions(TEXT, scope, &lookup, changed, &mut m);
        (t, m)
    }

    #[test]
    fn the_checker_agrees_with_every_scope() {
        let touched: BTreeSet<String> = ["b.py".to_string(), "pkg/mod.py".to_string()].into();
        for (scope, changed) in [(Scope::File("a.py", &[]), false), (Scope::File("a.py", &[]), true), (Scope::File("a.py", &[LOAD]), false), (Scope::Document("d.md"), false), (Scope::Touched(None), false), (Scope::Touched(Some(&touched)), false)] {
            let (t, m) = run(&scope, changed, |_| {});
            assert_eq!(t.tally.failures, Vec::<String>::new(), "{scope:?} {changed}");
            assert_eq!((t.found, t.kept, m.len()), (13, 13, 13), "{scope:?}");
            assert_eq!(t.linked, m.iter().filter(|m| m.target.is_some()).count());
        }
        let (t, m) = run(&Scope::File("a.py", &[]), false, |_| {});
        let got: Vec<(&str, Option<&str>, Option<Reason>, Option<usize>)> = m.iter().map(|m| (m.text.as_str(), m.target.as_deref(), m.unlinked, m.candidates)).collect();
        assert_eq!(got, [
            ("load", Some("f:a.py/Function/load~3"), None, None),
            ("save", None, Some(Reason::NoMatch), None),
            ("C.load", Some("f:b.py/Function/load~2"), None, None),
            ("S::m", Some("f:c.rs/Function/m~2"), None, None),
            ("new", None, Some(Reason::AmbiguousMention), Some(2)),
            ("pkg.mod", Some("f:pkg/mod.py"), None, None),
            ("pkg.mod.K.run", Some("f:pkg/mod.py/Function/run~2"), None, None),
            ("@pkg.x", Some("f:pkg/__init__.py/Constant/x~1"), None, None),
            ("self.load()", Some("f:a.py/Function/load~3"), None, None),
            ("self.save", None, Some(Reason::NoMatch), None),
            ("gone", None, Some(Reason::NoMatch), None),
            ("x.y", None, Some(Reason::NoMatch), None),
            ("pkg", None, Some(Reason::NoMatch), None),
        ]);
        assert_eq!(t.linked, 7);
        let (t, m) = run(&Scope::File("a.py", &[LOAD]), false, |_| {});
        let params: Vec<(&str, Option<&str>)> = m.iter().filter(|m| ["save", "self.save", "new"].contains(&m.text.as_str())).map(|m| (m.text.as_str(), m.target.as_deref())).collect();
        let (save, new) = (format!("{LOAD}/param/1"), format!("{LOAD}/param/2"));
        assert_eq!(params, [("save", Some(save.as_str())), ("new", Some(new.as_str())), ("self.save", None)], "its function's parameters, the file's two `new` set aside; a receiver names none");
        assert_eq!(t.linked, 9);
    }

    #[test]
    fn the_checker_drops_a_tampered_mention() {
        let (t, m) = run(&Scope::File("a.py", &[]), false, |m| m[0].target = Some("f:b.py/Function/save~4".into()));
        assert_eq!((t.tally.failed["mentions"], t.kept, m.len(), m[0].text.as_str()), (1, 12, 12, "save"));
        let (t, _) = run(&Scope::File("a.py", &[]), false, |m| (m[4].unlinked, m[4].candidates) = (Some(Reason::NoMatch), None));
        assert_eq!(t.tally.failed["unlinkedBecause"], 1);
    }

    #[test]
    fn the_checker_drops_a_span_it_does_not_find() {
        let (t, m) = run(&Scope::File("a.py", &[]), false, |m| m[1].start += 1);
        assert_eq!(t.tally.failed["mentionSpans"], 2, "the span moved, and the span no mention stands for: {:?}", t.tally.failures);
        assert_eq!((t.kept, m.len()), (12, 12));
    }

    #[test]
    fn the_checker_drops_a_mention_whose_text_differs() {
        let (t, m) = run(&Scope::File("a.py", &[]), false, |m| m[1].text = "sav".into());
        assert_eq!((t.tally.failed["mentionTexts"], t.tally.texts_differing, t.kept, m.len()), (1, 1, 12, 12));
    }
}
