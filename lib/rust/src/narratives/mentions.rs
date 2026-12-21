//! Mentions: the code names a text writes in code spans, resolved against
//! the graph by scope. A bare name resolves only in its text's own scope; a
//! qualified one anywhere, as `Owner.member` or, written with dots alone, as a
//! Python module path from the repository root. Exactly one candidate links;
//! more is ambiguous; none is no match. Nothing is guessed: never the first
//! of several, never a wider scope.

use super::facts::GraphFacts;
use super::link::Reason;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Language literals and receivers, which name nothing alone.
pub(crate) const LITERALS: [&str; 14] = ["None", "True", "False", "null", "nil", "true", "false", "undefined", "NaN", "self", "Self", "cls", "this", "super"];

/// How a mention is written.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Written {
    /// A name's segments, whether a receiver before them was dropped, and
    /// whether the segments are joined by `.` alone, as a Python module
    /// path is.
    Name { segs: Vec<String>, receiver: bool, dotted: bool },
    /// A file's path, and the lines a `path:line` names.
    Path { path: String, lines: Option<(usize, usize)> },
}

/// A mention found in a text: its bytes, `@` and `()` included, backticks
/// and the spaces inside them not.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Found {
    pub start: usize,
    pub end: usize,
    pub written: Written,
}

/// The names and paths a text writes, in text order: a code span (one or
/// two backticks, closed on the same line by as many; a run of three or
/// more opens nothing) that holds a name or is wholly a path, and a path in
/// plain text. Lines in a fenced block hold none.
pub(crate) fn scan(text: &str) -> Vec<Found> {
    let mut out = Vec::new();
    let mut fence: Option<(u8, usize)> = None;
    let mut base = 0;
    for line in text.split_inclusive('\n') {
        let at = base;
        base += line.len();
        let line = line.strip_suffix('\n').unwrap_or(line);
        let mark = fence_mark(line.as_bytes());
        if let Some((c, n)) = fence {
            if mark.is_some_and(|(c2, n2, rest)| c2 == c && n2 >= n && rest.iter().all(|b| MARKERS.contains(b))) {
                fence = None;
            }
            continue;
        }
        if let Some((c, n, rest)) = mark.filter(|&(c, _, rest)| c == b'~' || !rest.contains(&b'`')) {
            _ = rest;
            fence = Some((c, n));
            continue;
        }
        let spans = code_spans(line.as_bytes());
        let mut found = Vec::new();
        for &(s, e) in &spans {
            let raw = &line[s..e];
            let content = raw.trim();
            let start = at + s + (raw.len() - raw.trim_start().len());
            let path = path_at(content.as_bytes(), 0).filter(|&(end, _)| end == content.len()).map(|(_, w)| w);
            if let Some(written) = path.or_else(|| name_of(content)) {
                found.push(Found { start, end: start + content.len(), written });
            }
        }
        let b = line.as_bytes();
        for i in 0..b.len() {
            let opens = path_byte(b[i]) && (i == 0 || !path_byte(b[i - 1]) && !matches!(b[i - 1], b':' | b'@'));
            if !opens || spans.iter().any(|&(s, e)| (s..e).contains(&i)) {
                continue;
            }
            if let Some((end, written)) = path_at(b, i) {
                found.push(Found { start: at + i, end: at + end, written });
            }
        }
        found.sort_by_key(|f| f.start);
        out.extend(found);
    }
    out
}

/// The bytes a path is made of.
fn path_byte(c: u8) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, b'_' | b'.' | b'/' | b'+' | b'-')
}

/// The path whose run starts at `i`, and where it ends: the run of path
/// bytes, trailing `.` dropped, with a `/`, not starting `//`, and a final
/// `.` extension of letters and digits; then `:<n>` or `:<n>-<m>` (n at least
/// 1, m at least n) for its lines.
fn path_at(b: &[u8], i: usize) -> Option<(usize, Written)> {
    let run = b[i..].iter().take_while(|&&c| path_byte(c)).count();
    let path = std::str::from_utf8(&b[i..i + run]).ok()?.trim_end_matches('.');
    let last = &path[path.rfind('/')? + 1..];
    let ext = &last[last.rfind('.')? + 1..];
    if path.starts_with("//") || ext.is_empty() || !ext.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return None;
    }
    let mut end = i + path.len();
    let number = |from: usize| -> Option<(usize, usize)> {
        let n = b.get(from..)?.iter().take_while(|c| c.is_ascii_digit()).count();
        Some((std::str::from_utf8(&b[from..from + n]).ok()?.parse().ok()?, from + n))
    };
    let mut lines = None;
    if b.get(end) == Some(&b':') {
        if let Some((first, after)) = number(end + 1).filter(|&(n, _)| n >= 1) {
            let range = (b.get(after) == Some(&b'-')).then(|| number(after + 1)).flatten();
            match range {
                Some((last, to)) if last >= first => (lines, end) = (Some((first, last)), to),
                Some(_) => {}
                None => (lines, end) = (Some((first, first)), after),
            }
        }
    }
    Some((end, Written::Path { path: path.to_string(), lines }))
}

/// The bytes a comment's markers and indent are made of, before a fence.
const MARKERS: &[u8] = b" \t/*#!;%->";

/// A fence's run on a line, after its markers: the character, the run's
/// length and what follows it.
fn fence_mark(b: &[u8]) -> Option<(u8, usize, &[u8])> {
    let i = b.iter().take_while(|c| MARKERS.contains(c)).count();
    let c = *b.get(i)?;
    let n = b[i..].iter().take_while(|&&x| x == c).count();
    (matches!(c, b'`' | b'~') && n >= 3).then(|| (c, n, &b[i + n..]))
}

/// The contents of a line's code spans, as byte ranges: an opening run of
/// one or two backticks, to the next run as long.
fn code_spans(b: &[u8]) -> Vec<(usize, usize)> {
    let run = |i: usize| b[i..].iter().take_while(|&&c| c == b'`').count();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'`' {
            i += 1;
            continue;
        }
        let n = run(i);
        let mut j = i + n;
        let mut close = None;
        while n <= 2 && j < b.len() {
            if b[j] != b'`' {
                j += 1;
                continue;
            }
            if run(j) == n {
                close = Some(j);
                break;
            }
            j += run(j);
        }
        match close {
            Some(j) => {
                out.push((i + n, j));
                i = j + n;
            }
            None => i += n,
        }
    }
    out
}

/// A span's name: identifiers joined by `.` or `::`, with an optional `@`
/// before and `()` after; its segments, a receiver (`self.`, `this.`,
/// `cls.`, `Self::`) dropped; None for anything else, or a literal alone.
fn name_of(content: &str) -> Option<Written> {
    let body = content.strip_prefix('@').unwrap_or(content);
    let body = body.strip_suffix("()").unwrap_or(body);
    let mut segs: Vec<&str> = Vec::new();
    let mut seps: Vec<&str> = Vec::new();
    let mut rest = body;
    loop {
        let n = rest.bytes().enumerate().take_while(|&(i, c)| c == b'_' || c.is_ascii_alphabetic() || (i > 0 && c.is_ascii_digit())).count();
        if n == 0 {
            return None;
        }
        segs.push(&rest[..n]);
        rest = &rest[n..];
        if rest.is_empty() {
            break;
        }
        let sep = if rest.starts_with("::") { "::" } else if rest.starts_with('.') { "." } else { return None };
        seps.push(sep);
        rest = &rest[sep.len()..];
    }
    let receiver = segs.len() > 1 && matches!((segs[0], seps[0]), ("self" | "this" | "cls", ".") | ("Self", "::"));
    if receiver {
        segs.remove(0);
        seps.remove(0);
    }
    let dotted = seps.iter().all(|s| *s == ".");
    if let [one] = segs[..] {
        if LITERALS.contains(&one) {
            return None;
        }
    }
    Some(Written::Name { segs: segs.into_iter().map(String::from).collect(), receiver, dotted })
}

/// Where a text's bare names resolve.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Scope<'a> {
    /// A comment's file, and the code it documents or sits inside, whose
    /// parameters its bare names name first.
    File(&'a str, &'a [&'a str]),
    /// A section's document: bare names have no scope there.
    Document(&'a str),
    /// A commit's touched files, as read (only those the built commit holds
    /// can resolve); None when they were not read.
    Touched(Option<&'a BTreeSet<String>>),
}

/// What a written mention resolves to.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Resolved {
    One(String),
    Many(usize),
    NoMatch,
    NoScope,
}

/// The types that are no candidate.
const NO_CANDIDATE: [&str; 7] = ["Import", "Implementation", "Parameter", "TypeParameter", "LifetimeParameter", "ConstParameter", "Comment"];

/// A candidate: its file, IRI and owner.
struct Candidate<'f> {
    path: &'f str,
    iri: &'f str,
    owner: Option<&'f str>,
}

/// The candidates by name, each function's parameters, and the Python
/// modules by dotted path.
pub(crate) struct Index<'f> {
    files: &'f BTreeMap<String, String>,
    names: HashMap<&'f str, Vec<Candidate<'f>>>,
    params: HashMap<&'f str, &'f [(String, String)]>,
    modules: HashMap<String, Vec<&'f str>>,
}

impl<'f> Index<'f> {
    /// The index of a graph's entities and the built commit's files (each
    /// path with its node: the graph's File or a TextFile).
    pub(crate) fn new(facts: &'f GraphFacts, files: &'f BTreeMap<String, String>) -> Index<'f> {
        let mut names: HashMap<&str, Vec<Candidate>> = HashMap::new();
        let mut params: HashMap<&str, &[(String, String)]> = HashMap::new();
        for (path, f) in &facts.files {
            let mut seen = BTreeSet::new();
            for e in &f.entities {
                if !e.params.is_empty() {
                    params.insert(&e.iri, &e.params);
                }
                let Some(label) = e.label.as_deref().filter(|_| e.start.is_some()) else { continue };
                if e.types.iter().any(|t| NO_CANDIDATE.contains(&t.as_str())) || !seen.insert(e.iri.as_str()) {
                    continue;
                }
                names.entry(label).or_default().push(Candidate { path, iri: &e.iri, owner: e.owner.as_deref() });
            }
        }
        let mut modules: HashMap<String, Vec<&str>> = HashMap::new();
        for path in files.keys() {
            if let Some(m) = module_of(path) {
                modules.entry(m).or_default().push(path);
            }
        }
        Index { files, names, params, modules }
    }

    /// By §37.18 5 and 9: one segment in the scope's own files, unless it
    /// is written with no receiver and names a parameter of the code a
    /// comment documents or sits inside, which it then names alone; two as
    /// `Owner.member` anywhere and, written with dots, as a module path; more
    /// as a module path only. A commit's candidates are kept to its touched files.
    pub(crate) fn resolve(&self, scope: &Scope, w: &Written) -> Resolved {
        let touched = match scope {
            Scope::Touched(None) => return Resolved::NoScope,
            Scope::Touched(Some(t)) => Some(*t),
            _ => None,
        };
        let keep = |path: &str| touched.is_none_or(|t| t.contains(path));
        let mut found: BTreeSet<&str> = BTreeSet::new();
        let (segs, receiver, dotted) = match w {
            Written::Name { segs, receiver, dotted } => (segs, receiver, *dotted),
            Written::Path { path, .. } => {
                let from = match scope {
                    Scope::Document(doc) => vec![resolved("", path), resolved(doc.rsplit_once('/').map_or("", |(folder, _)| folder), path)],
                    _ => vec![Some(path.clone())],
                };
                for p in from.iter().flatten().filter(|p| keep(p)) {
                    found.extend(self.files.get(p.as_str()).map(String::as_str));
                }
                return count(found);
            }
        };
        let named = |label: &str| self.names.get(label).into_iter().flatten().filter(|c| keep(c.path));
        match &segs[..] {
            [one] => {
                if let (Scope::File(_, code), false) = (scope, receiver) {
                    let params = code.iter().filter_map(|c| self.params.get(c)).flat_map(|p| p.iter());
                    found.extend(params.filter(|(label, _)| label == one).map(|(_, iri)| iri.as_str()));
                }
                if found.is_empty() {
                    let own = match scope {
                        Scope::File(p, _) => Some(*p),
                        Scope::Document(_) => return Resolved::NoScope,
                        Scope::Touched(_) => None,
                    };
                    found.extend(named(one).filter(|c| own.is_none_or(|p| c.path == p)).map(|c| c.iri));
                }
            }
            [owner, member] => {
                found.extend(named(member).filter(|c| c.owner == Some(owner.as_str())).map(|c| c.iri));
                if dotted {
                    self.by_module(segs, &keep, &mut found);
                }
            }
            _ if dotted => self.by_module(segs, &keep, &mut found),
            _ => {}
        }
        count(found)
    }

    /// A Python module path from the root: the module's file, an entity in
    /// it with no owner, or an owner's member in it.
    fn by_module<'s>(&'s self, segs: &[String], keep: &dyn Fn(&str) -> bool, found: &mut BTreeSet<&'s str>) {
        for k in segs.len().saturating_sub(2).max(1)..=segs.len() {
            let Some(paths) = self.modules.get(&segs[..k].join(".")) else { continue };
            for &path in paths.iter().filter(|p| keep(p)) {
                let named = |label: &str| self.names.get(label).into_iter().flatten().filter(move |c| c.path == path);
                match &segs[k..] {
                    [] => found.extend(self.files.get(path).map(String::as_str)),
                    [one] => found.extend(named(one).filter(|c| c.owner.is_none()).map(|c| c.iri)),
                    [owner, member, ..] => found.extend(named(member).filter(|c| c.owner == Some(owner.as_str())).map(|c| c.iri)),
                }
            }
        }
    }
}

/// What distinct candidates make: one links, more are ambiguous.
fn count(mut found: BTreeSet<&str>) -> Resolved {
    match found.len() {
        0 => Resolved::NoMatch,
        1 => Resolved::One(found.pop_first().unwrap_or_default().to_string()),
        n => Resolved::Many(n),
    }
}

/// `path` read from the folder `base` (`""` the root), its `.` and `..`
/// resolved; None when it climbs above the root.
fn resolved(base: &str, path: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    for seg in base.split('/').chain(path.split('/')) {
        match seg {
            "" | "." => {}
            ".." => _ = parts.pop()?,
            seg => parts.push(seg),
        }
    }
    Some(parts.join("/"))
}

/// A Python file's dotted module path: `a/b.py` is `a.b`, and so is
/// `a/b/__init__.py`; None for any other file.
fn module_of(path: &str) -> Option<String> {
    let stem = path.strip_suffix(".py")?;
    let stem = stem.strip_suffix("/__init__").unwrap_or(stem);
    (stem != "__init__").then(|| stem.replace('/', "."))
}

/// A mention as written.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Mention {
    pub iri: String,
    pub text: String,
    pub start: usize,
    pub end: usize,
    pub target: Option<String>,
    pub unlinked: Option<Reason>,
    pub candidates: Option<usize>,
    pub lines: Option<(usize, usize)>,
    pub resolved_at: Option<String>,
}

/// The mentions of a text, the n-th with the IRI `<of>/mention/<n>`.
/// A mention in a file whose working copy differs from its blob is
/// `FileChangedSinceCommit`, unresolved.
pub(crate) fn mentions(of: &str, text: &str, scope: &Scope, index: &Index, changed: bool) -> Vec<Mention> {
    scan(text)
        .into_iter()
        .enumerate()
        .map(|(i, f)| {
            let lines = match f.written {
                Written::Path { lines, .. } => lines,
                Written::Name { .. } => None,
            };
            let mut m = Mention { iri: format!("{of}/mention/{}", i + 1), text: text[f.start..f.end].to_string(), start: f.start, end: f.end, target: None, unlinked: None, candidates: None, lines, resolved_at: None };
            if changed {
                m.unlinked = Some(Reason::FileChangedSinceCommit);
                return m;
            }
            match index.resolve(scope, &f.written) {
                Resolved::One(iri) => m.target = Some(iri),
                Resolved::Many(n) => (m.unlinked, m.candidates) = (Some(Reason::AmbiguousMention), Some(n)),
                Resolved::NoMatch => m.unlinked = Some(Reason::NoMatch),
                Resolved::NoScope => m.unlinked = Some(Reason::NoScope),
            }
            m
        })
        .collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::narratives::facts::{Entity, FileFacts};

    fn names(text: &str) -> Vec<(&str, Vec<&str>)> {
        scan(text)
            .into_iter()
            .map(|f| {
                let Written::Name { segs, .. } = f.written else { unreachable!("names only") };
                (&text[f.start..f.end], segs.iter().map(|s| &*s.clone().leak()).collect())
            })
            .collect()
    }

    #[test]
    fn code_spans_name_identifiers() {
        let text = "Use `Foo::new()` and ``a.b`` but not `x + 1`, ```f```, `None` or `self`.";
        assert_eq!(names(text), [("Foo::new()", vec!["Foo", "new"]), ("a.b", vec!["a", "b"])]);
        assert_eq!(names("`@app.route` ` spaced ` `a::b.c` `a..b` `1x` `f(x)`"), [("@app.route", vec!["app", "route"]), ("spaced", vec!["spaced"]), ("a::b.c", vec!["a", "b", "c"])]);
        assert_eq!(names("an `unclosed span\nand `x`"), [("x", vec!["x"])], "a span never crosses a line");
        assert_eq!(code_spans(b"`a ``b`` c` `d`"), [(1, 10), (13, 14)], "a run of another length inside a span closes nothing");
    }

    #[test]
    fn receivers_leave_the_bare_name() {
        for text in ["`self.x`", "`this.x`", "`cls.x`", "`Self::x`"] {
            assert_eq!(names(text), [(&text[1..text.len() - 1], vec!["x"])]);
        }
        assert_eq!(names("`self::x` `Self.x` `self.None`"), [("self::x", vec!["self", "x"]), ("Self.x", vec!["Self", "x"])], "only the four receivers drop, and a literal alone names nothing");
    }

    #[test]
    fn a_fenced_block_holds_no_mention() {
        assert_eq!(names("```\n`a`\n```\n`b`\n"), [("b", vec!["b"])]);
        assert_eq!(names("/// ```rust\n/// `a`\n/// ``` \n/// `b`\n"), [("b", vec!["b"])], "a fence after a comment's markers");
        assert_eq!(names("~~~~\n`a`\n~~~\n`b`\n~~~~\n`c`"), [("c", vec!["c"])], "a shorter run closes nothing");
        assert_eq!(names("```x```\n`a`"), [("a", vec!["a"])], "a backtick run with a backtick after it opens no fence");
    }

    #[test]
    fn a_person_token_is_no_mention() {
        assert!(scan("By [person:0123456789abcdef] and `[person:0123456789abcdef]`.").is_empty());
    }

    /// Texts with paths, URLs and names, read by the scanner here and by the
    /// checker's own reading in `mentions_check`.
    pub(crate) const PATH_TEXTS: [&str; 5] = [
        "See src/a.rs:12, docs/x.md:3-5 and (lib/b.py).",
        "Ends a/b.py. Not src/, a/b, a.rs, x/y.c-d or a/b.; a/b.rs:0, c/d.rs:5-2 and e/f.rs:7-x.",
        "https://example.org/a/b.py and http://x/y.md, `file:///a/b.c`, me@host/a.b and //a/b.c",
        "`a.b` then `src/a.rs`, `src/a.rs:2` and x/y.rs; `cat a/b.rs` is code.",
        "```\nin/a.rs\n```\nout/b.rs",
    ];

    /// Each path a text writes: its span's text, the path and its lines.
    fn paths(text: &str) -> Vec<(&str, String, Option<(usize, usize)>)> {
        scan(text)
            .into_iter()
            .map(|f| {
                let Written::Path { path, lines } = f.written else { panic!("{:?} is no path", &text[f.start..f.end]) };
                (&text[f.start..f.end], path, lines)
            })
            .collect()
    }

    #[test]
    fn plain_text_paths_and_lines() {
        let p = |s: &str, path: &str, lines: Option<(usize, usize)>| (s.to_string(), path.to_string(), lines);
        let got = |text: &str| paths(text).into_iter().map(|(s, path, lines)| (s.to_string(), path, lines)).collect::<Vec<_>>();
        assert_eq!(got(PATH_TEXTS[0]), [p("src/a.rs:12", "src/a.rs", Some((12, 12))), p("docs/x.md:3-5", "docs/x.md", Some((3, 5))), p("lib/b.py", "lib/b.py", None)]);
        assert_eq!(got(PATH_TEXTS[1]), [p("a/b.py", "a/b.py", None), p("a/b.rs", "a/b.rs", None), p("c/d.rs", "c/d.rs", None), p("e/f.rs:7", "e/f.rs", Some((7, 7)))], "trailing dots dropped; no extension of letters and digits, no path; a line is 1 or more, a range never falls");
        assert_eq!(got(PATH_TEXTS[4]), [p("out/b.rs", "out/b.rs", None)], "a fenced block holds none");
    }

    #[test]
    fn a_url_is_not_a_path_mention() {
        assert!(scan(PATH_TEXTS[2]).is_empty());
    }

    #[test]
    fn a_code_span_path_is_a_path() {
        let text = PATH_TEXTS[3];
        let found = scan(text);
        let spans: Vec<&str> = found.iter().map(|f| &text[f.start..f.end]).collect();
        assert_eq!(spans, ["a.b", "src/a.rs", "src/a.rs:2", "x/y.rs"], "in text order, a span that is not wholly a path is no path");
        assert_eq!(found[1].written, Written::Path { path: "src/a.rs".into(), lines: None });
        assert_eq!(found[2].written, Written::Path { path: "src/a.rs".into(), lines: Some((2, 2)) });
        assert!(matches!(found[0].written, Written::Name { .. }));
    }

    pub(crate) fn entity(file: &str, label: &str, line: usize, ty: &str, owner: Option<&str>) -> Entity {
        let iri = format!("{file}/{ty}/{label}~{line}");
        Entity { iri, label: Some(label.to_string()), start: Some(line), end: Some(line), defs: 1, types: vec![ty.to_string()], owner: owner.map(String::from), ..Entity::default() }
    }

    /// Facts and files of `(path, [(label, line, type, owner)])`: each file's
    /// node is `f:<path>`.
    pub(crate) fn graph(files: &[(&str, &[(&str, usize, &str, Option<&str>)])]) -> (GraphFacts, BTreeMap<String, String>) {
        let mut g = GraphFacts { project_iri: "p:".into(), ..GraphFacts::default() };
        let mut paths = BTreeMap::new();
        for (path, entities) in files {
            let iri = format!("f:{path}");
            let entities = entities.iter().map(|&(l, n, t, o)| entity(&iri, l, n, t, o)).collect();
            g.files.insert(path.to_string(), FileFacts { iri: iri.clone(), entities, ..FileFacts::default() });
            paths.insert(path.to_string(), iri);
        }
        (g, paths)
    }

    fn name(s: &str) -> Written {
        Written::Name { segs: s.split(['.', ':']).filter(|p| !p.is_empty()).map(String::from).collect(), receiver: false, dotted: !s.contains("::") }
    }

    #[test]
    fn a_bare_name_resolves_only_in_its_own_file() {
        let (g, files) = graph(&[("a.py", &[("load", 3, "Function", None)]), ("b.py", &[("load", 1, "Function", None), ("save", 2, "Function", None)])]);
        let index = Index::new(&g, &files);
        assert_eq!(index.resolve(&Scope::File("a.py", &[]), &name("load")), Resolved::One("f:a.py/Function/load~3".into()));
        assert_eq!(index.resolve(&Scope::File("a.py", &[]), &name("save")), Resolved::NoMatch, "unique in the repository, not in its file");
        assert_eq!(index.resolve(&Scope::Document("a.md"), &name("load")), Resolved::NoScope);
        assert_eq!(index.resolve(&Scope::Touched(None), &name("load")), Resolved::NoScope);
        let touched: BTreeSet<String> = ["b.py".to_string()].into();
        assert_eq!(index.resolve(&Scope::Touched(Some(&touched)), &name("load")), Resolved::One("f:b.py/Function/load~1".into()));
    }

    #[test]
    fn a_name_defined_twice_in_its_file_is_ambiguous() {
        let (g, files) = graph(&[("a.rs", &[("new", 3, "Function", Some("A")), ("new", 9, "Function", Some("B"))])]);
        let index = Index::new(&g, &files);
        assert_eq!(index.resolve(&Scope::File("a.rs", &[]), &name("new")), Resolved::Many(2));
        let m = mentions("n:1", "Calls `new`.", &Scope::File("a.rs", &[]), &index, false);
        assert_eq!((m[0].target.clone(), m[0].unlinked, m[0].candidates), (None, Some(Reason::AmbiguousMention), Some(2)));
        assert_eq!((m[0].iri.as_str(), m[0].text.as_str(), m[0].start, m[0].end), ("n:1/mention/1", "new", 7, 10));
    }

    #[test]
    fn owner_and_member_resolve_anywhere() {
        let (g, files) = graph(&[
            ("a.rs", &[("S", 1, "Struct", None), ("m", 2, "Function", Some("S"))]),
            ("b.py", &[("C", 1, "Struct", None), ("load", 2, "Function", Some("C"))]),
            ("c.py", &[("C", 1, "Struct", None), ("load", 2, "Function", Some("C"))]),
        ]);
        let index = Index::new(&g, &files);
        assert_eq!(index.resolve(&Scope::File("b.py", &[]), &name("S.m")), Resolved::One("f:a.rs/Function/m~2".into()));
        assert_eq!(index.resolve(&Scope::File("b.py", &[]), &name("S::m")), Resolved::One("f:a.rs/Function/m~2".into()));
        assert_eq!(index.resolve(&Scope::File("b.py", &[]), &name("S::zzz")), Resolved::NoMatch);
        assert_eq!(index.resolve(&Scope::File("b.py", &[]), &name("C.load")), Resolved::Many(2));
        let touched: BTreeSet<String> = ["c.py".to_string()].into();
        assert_eq!(index.resolve(&Scope::Touched(Some(&touched)), &name("C.load")), Resolved::One("f:c.py/Function/load~2".into()), "kept to the touched files");
        assert_eq!(index.resolve(&Scope::Document("x.md"), &name("S.m")), Resolved::One("f:a.rs/Function/m~2".into()));
    }

    #[test]
    fn a_module_path_resolves_from_the_root() {
        let (g, files) = graph(&[
            ("pkg/__init__.py", &[("x", 1, "Constant", None)]),
            ("pkg/mod.py", &[("K", 1, "Struct", None), ("run", 2, "Function", Some("K")), ("top", 5, "Function", None)]),
            ("__init__.py", &[]),
            ("other.txt", &[]),
        ]);
        let index = Index::new(&g, &files);
        let one = |n: &str| index.resolve(&Scope::File("x.py", &[]), &name(n));
        assert_eq!(one("pkg.mod.K.run"), Resolved::One("f:pkg/mod.py/Function/run~2".into()));
        assert_eq!(one("pkg.mod.top"), Resolved::One("f:pkg/mod.py/Function/top~5".into()));
        assert_eq!(one("pkg.mod"), Resolved::One("f:pkg/mod.py".into()), "the module is the file");
        assert_eq!(one("pkg.x"), Resolved::One("f:pkg/__init__.py/Constant/x~1".into()), "a package is its __init__.py");
        assert_eq!(one("pkg.mod.run"), Resolved::NoMatch, "run has an owner");
        assert_eq!(one("other.pkg.mod.top"), Resolved::NoMatch);
        assert_eq!(one("x.K.run"), Resolved::NoMatch, "three segments, and no module x");
        assert_eq!(one("a.b.c.d.e"), Resolved::NoMatch);
        assert_eq!(one("pkg"), Resolved::NoMatch, "a bare name is no module path");
        assert_eq!(one("pkg::mod::K::run"), Resolved::NoMatch, "a module path is written with dots");
        assert_eq!(one("pkg::mod"), Resolved::NoMatch);
        assert_eq!(one("pkg.mod::top"), Resolved::NoMatch);
        assert_eq!(one("K::run"), Resolved::One("f:pkg/mod.py/Function/run~2".into()), "an owner's member, as C++ and Rust write it");
    }

    #[test]
    fn imports_parameters_and_impls_are_no_candidates() {
        let (mut g, files) = graph(&[("a.rs", &[("Read", 1, "Import", None), ("arg", 2, "Parameter", None), ("inherent-for-T", 3, "Implementation", None), ("T", 4, "TypeParameter", None), ("c", 5, "Comment", None)])]);
        g.files.get_mut("a.rs").unwrap().entities.push(Entity { iri: "f:a.rs/no-line".into(), label: Some("free".into()), ..Entity::default() });
        let index = Index::new(&g, &files);
        for n in ["Read", "arg", "inherent-for-T", "T", "c", "free"] {
            assert_eq!(index.resolve(&Scope::File("a.rs", &[]), &name(n)), Resolved::NoMatch, "{n}");
        }
    }

    #[test]
    fn a_parameter_of_its_function_shadows_the_file() {
        let (mut g, files) = graph(&[("a.rs", &[("Found", 1, "Struct", None), ("start", 2, "Field", Some("Found")), ("search", 5, "Function", None), ("find", 9, "Function", None), ("other", 12, "Function", None)])]);
        let (search, find) = ("f:a.rs/Function/search~5", "f:a.rs/Function/find~9");
        for e in &mut g.files.get_mut("a.rs").unwrap().entities {
            if e.iri == search || e.iri == find {
                e.params = vec![("start".into(), format!("{}/param/2", e.iri)), ("subject".into(), format!("{}/param/1", e.iri))];
            }
        }
        let index = Index::new(&g, &files);
        let field = Resolved::One("f:a.rs/Field/start~2".into());
        assert_eq!(index.resolve(&Scope::File("a.rs", &[search]), &name("start")), Resolved::One(format!("{search}/param/2")), "its function's parameter");
        assert_eq!(index.resolve(&Scope::File("a.rs", &[]), &name("start")), field, "no function: the file");
        assert_eq!(index.resolve(&Scope::File("a.rs", &["f:a.rs/Function/other~12"]), &name("start")), field, "a function with no such parameter");
        assert_eq!(index.resolve(&Scope::File("a.rs", &[search, find]), &name("start")), Resolved::Many(2), "two functions' parameters");
        assert_eq!(index.resolve(&Scope::File("a.rs", &[search]), &name("subject")), Resolved::One(format!("{search}/param/1")), "a parameter the file has nothing else named");
        let m = mentions("n:1", "`start` `start()` `self.start` `Found.start`", &Scope::File("a.rs", &[search]), &index, false);
        let got: Vec<(&str, Option<&str>)> = m.iter().map(|m| (m.text.as_str(), m.target.as_deref())).collect();
        let param = format!("{search}/param/2");
        assert_eq!(got, [("start", Some(param.as_str())), ("start()", Some(param.as_str())), ("self.start", Some("f:a.rs/Field/start~2")), ("Found.start", Some("f:a.rs/Field/start~2"))], "a receiver names no parameter");
    }

    #[test]
    fn a_path_resolves_only_to_a_file_of_the_built_commit() {
        let (g, mut files) = graph(&[("src/a.rs", &[("main", 1, "Function", None)])]);
        files.insert("docs/guide.md".into(), "t:docs/guide.md".into());
        let index = Index::new(&g, &files);
        let m = mentions("n:1", "See src/a.rs:2, docs/guide.md, src/gone.rs and src/; also `./src/a.rs`.", &Scope::File("x.rs", &[]), &index, false);
        let got: Vec<(&str, Option<&str>, Option<Reason>, Option<(usize, usize)>)> = m.iter().map(|m| (m.text.as_str(), m.target.as_deref(), m.unlinked, m.lines)).collect();
        assert_eq!(got, [
            ("src/a.rs:2", Some("f:src/a.rs"), None, Some((2, 2))),
            ("docs/guide.md", Some("t:docs/guide.md"), None, None),
            ("src/gone.rs", None, Some(Reason::NoMatch), None),
            ("./src/a.rs", None, Some(Reason::NoMatch), None),
        ], "the exact path from the root, the graph's File or a TextFile; a file not in the built commit is none");
        let touched: BTreeSet<String> = ["docs/guide.md".to_string()].into();
        assert_eq!(index.resolve(&Scope::Touched(Some(&touched)), &Written::Path { path: "src/a.rs".into(), lines: None }), Resolved::NoMatch, "a commit's paths are kept to its touched files");
    }

    #[test]
    fn a_document_resolves_paths_from_its_folder() {
        let (g, mut files) = graph(&[("src/a.rs", &[])]);
        for p in ["docs/img/x.png", "docs/guide.md", "a.md", "docs/a.md"] {
            files.insert(p.into(), format!("t:{p}"));
        }
        let index = Index::new(&g, &files);
        let path = |scope: &Scope, p: &str| index.resolve(scope, &Written::Path { path: p.into(), lines: None });
        let doc = Scope::Document("docs/guide.md");
        assert_eq!(path(&doc, "../src/a.rs"), Resolved::One("f:src/a.rs".into()));
        assert_eq!(path(&doc, "img/x.png"), Resolved::One("t:docs/img/x.png".into()), "from its folder");
        assert_eq!(path(&doc, "./img/x.png"), Resolved::One("t:docs/img/x.png".into()));
        assert_eq!(path(&doc, "src/a.rs"), Resolved::One("f:src/a.rs".into()), "from the root");
        assert_eq!(path(&doc, "../../x.rs"), Resolved::NoMatch, "above the root");
        assert_eq!(path(&doc, "./a.md"), Resolved::Many(2), "the root's and the folder's");
        assert_eq!(path(&Scope::Document("README.md"), "./src/a.rs"), Resolved::One("f:src/a.rs".into()), "one file both ways");
        assert_eq!(path(&Scope::File("docs/x.rs", &[]), "../src/a.rs"), Resolved::NoMatch, "a comment's path is from the root, as written");
    }

    #[test]
    fn a_bare_name_in_a_document_has_no_scope() {
        let (g, files) = graph(&[("a.py", &[("load", 3, "Function", None)]), ("pkg/mod.py", &[("top", 5, "Function", None)])]);
        let index = Index::new(&g, &files);
        let m = mentions("d:1", "`load` and `pkg.mod.top`", &Scope::Document("README.md"), &index, false);
        assert_eq!(m.iter().map(|m| (m.target.as_deref(), m.unlinked)).collect::<Vec<_>>(), [(None, Some(Reason::NoScope)), (Some("f:pkg/mod.py/Function/top~5"), None)]);
    }

    #[test]
    fn a_mention_in_a_changed_file_is_not_resolved() {
        let (g, files) = graph(&[("a.py", &[("load", 3, "Function", None)])]);
        let index = Index::new(&g, &files);
        let m = mentions("n:1", "`load` and `gone`", &Scope::File("a.py", &[]), &index, true);
        assert_eq!(m.iter().map(|m| (m.target.clone(), m.unlinked, m.candidates)).collect::<Vec<_>>(), vec![(None, Some(Reason::FileChangedSinceCommit), None); 2]);
        let m = mentions("n:1", "`load` and `gone`", &Scope::File("a.py", &[]), &index, false);
        assert_eq!(m.iter().map(|m| (m.target.clone(), m.unlinked)).collect::<Vec<_>>(), [(Some("f:a.py/Function/load~3".to_string()), None), (None, Some(Reason::NoMatch))]);
        assert_eq!(m[1].iri, "n:1/mention/2");
    }
}
