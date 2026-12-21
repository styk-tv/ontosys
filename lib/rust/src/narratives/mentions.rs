//! Mentions: the code names a text writes in code spans, resolved against
//! the graph by scope. A bare name resolves only in its text's own scope; a
//! qualified one anywhere, as `Owner.member` or as a Python module path from
//! the repository root. Exactly one candidate links; more is ambiguous;
//! none is no match. Nothing is guessed: never the first of several, never
//! a wider scope.

use super::facts::GraphFacts;
use super::link::Reason;
use std::collections::{BTreeMap, BTreeSet, HashMap};

/// Language literals and receivers, which name nothing alone.
pub(crate) const LITERALS: [&str; 14] = ["None", "True", "False", "null", "nil", "true", "false", "undefined", "NaN", "self", "Self", "cls", "this", "super"];

/// How a mention is written.
#[allow(dead_code)]
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) enum Written {
    /// A name's segments, and whether a receiver before them was dropped.
    Name { segs: Vec<String>, receiver: bool },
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

/// The names a text writes in code spans: one or two backticks, closed on
/// the same line by as many; a run of three or more opens nothing. Lines in
/// a fenced block hold none.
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
        for (s, e) in code_spans(line.as_bytes()) {
            let raw = &line[s..e];
            let content = raw.trim();
            let start = at + s + (raw.len() - raw.trim_start().len());
            if let Some(written) = name_of(content) {
                out.push(Found { start, end: start + content.len(), written });
            }
        }
    }
    out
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
    }
    if let [one] = segs[..] {
        if LITERALS.contains(&one) {
            return None;
        }
    }
    Some(Written::Name { segs: segs.into_iter().map(String::from).collect(), receiver })
}

/// Where a text's bare names resolve.
#[allow(dead_code)]
#[derive(Clone, Copy, Debug)]
pub(crate) enum Scope<'a> {
    /// A comment's file, and the code it documents or sits inside, whose
    /// parameters its bare names name first.
    File(&'a str, &'a [&'a str]),
    /// A section's document: bare names have no scope there.
    Document(&'a str),
    /// A commit's touched files that are in the built commit; None when its
    /// touched files were not read.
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
    /// `Owner.member` anywhere and as a module path; more as a module path
    /// only. A commit's candidates are kept to its touched files.
    pub(crate) fn resolve(&self, scope: &Scope, w: &Written) -> Resolved {
        let Written::Name { segs, receiver } = w else { return Resolved::NoMatch };
        let touched = match scope {
            Scope::Touched(None) => return Resolved::NoScope,
            Scope::Touched(Some(t)) => Some(*t),
            _ => None,
        };
        let keep = |path: &str| touched.is_none_or(|t| t.contains(path));
        let named = |label: &str| self.names.get(label).into_iter().flatten().filter(|c| keep(c.path));
        let mut found: BTreeSet<&str> = BTreeSet::new();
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
                self.by_module(segs, &keep, &mut found);
            }
            _ => self.by_module(segs, &keep, &mut found),
        }
        match found.len() {
            0 => Resolved::NoMatch,
            1 => Resolved::One(found.pop_first().unwrap_or_default().to_string()),
            n => Resolved::Many(n),
        }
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
            let mut m = Mention { iri: format!("{of}/mention/{}", i + 1), text: text[f.start..f.end].to_string(), start: f.start, end: f.end, target: None, unlinked: None, candidates: None, lines: None, resolved_at: None };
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
        Written::Name { segs: s.split(['.', ':']).filter(|p| !p.is_empty()).map(String::from).collect(), receiver: false }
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
