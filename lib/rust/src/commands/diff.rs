//! # Diff Command
//!
//! Semantic comparison of two builds of the same project.
//!
//! Instance IRIs are version-independent and `graph.nt` is written in canonical
//! (sorted, de-duplicated) order, so two builds compare as a streaming merge of
//! sorted lines. Differences are grouped by entity and reported in the terms of
//! the ontology — types, macros, globals, files, then C functions per directory
//! with the change to their profile — rather than as text hunks. Positional
//! facts (line numbers) are ignored.

use super::*;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

const RDF_TYPE: &str = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
const RDFS_LABEL: &str = "<http://www.w3.org/2000/01/rdf-schema#label>";
const CX: &str = "https://ontosys.io/ns/c#";
const CO_NS: &str = "http://codeontology.org/ontology/";
const CODE_NS: &str = "http://example.org/code/";
const OC_NS: &str = "https://ontosys.io/ns/code#";
/// The hash of a function's bytes: what changes when its code does.
const OC_DEFINITION_SHA256: &str = "https://ontosys.io/ns/code#definitionSha256";
/// The class of a function in every language but C.
pub(crate) const CO_FUNCTION: &str = "http://codeontology.org/ontology/Function";
/// `startLine`, `startColumn`, `endLine`, `endColumn`: where a declaration
/// sits, not what it is.
const CODE_POSITIONAL: &[&str] = &["startLine", "endLine", "startColumn", "endColumn", "line"];

/// Facts that move whenever unrelated lines are added above them.
const POSITIONAL: &[&str] = &["startLine", "endLine", "line", "parseErrors"];

/// Report order: the most specific class an entity has decides its section.
pub const SECTIONS: &[(&str, &str)] = &[
    ("cx:Function", "C functions"),
    ("cx:Prototype", "Header prototypes (published C interface)"),
    ("cx:Struct", "Structs"),
    ("cx:Union", "Unions"),
    ("cx:Field", "Struct fields"),
    ("cx:Enum", "Enums"),
    ("cx:EnumMember", "Enum members"),
    ("cx:Typedef", "Typedefs"),
    ("cx:Macro", "Header macros"),
    ("cx:GlobalVariable", "Global variables"),
    ("cx:SourceFile", "Source files"),
    ("cx:HeaderFile", "Header files"),
    // Every other language: functions and methods, types, constants, ...
    ("http://codeontology.org/ontology/Function", "Functions"),
    ("http://example.org/code/Struct", "Structs and classes"),
    ("http://example.org/code/Enum", "Enums"),
    ("http://example.org/code/Trait", "Traits and interfaces"),
    ("http://example.org/code/Implementation", "Implementations"),
    ("http://example.org/code/TypeAlias", "Type aliases"),
    ("http://example.org/code/Constant", "Constants"),
    ("http://example.org/code/Variable", "Variables"),
    ("http://codeontology.org/ontology/Field", "Fields"),
    ("http://codeontology.org/ontology/Parameter", "Parameters"),
    ("http://example.org/code/TypeParameter", "Type parameters"),
    ("http://example.org/code/Import", "Imports"),
    ("http://codeontology.org/ontology/Module", "Modules"),
    ("http://codeontology.org/ontology/File", "Files"),
    ("https://ontosys.io/ns/code#GoModule", "Go modules"),
];

/// Sections shown as counts only (bookkeeping, not meaning).
const COUNT_ONLY: &[&str] = &[
    "cx:ExternalSymbol",
    "cx:SystemHeader",
    "owl:Class",
    "owl:ObjectProperty",
    "owl:DatatypeProperty",
    "https://ontosys.io/ns/code#ExternalSymbol",
    // comment groups above a declaration's doc: comments are not changes
    "https://ontosys.io/ns/code#Comment",
    "http://example.org/code/LifetimeParameter",
    "http://usefulinc.com/ns/doap#Project",
];

/// Profile predicates of a function, with their reading.
pub const PROFILE: &[(&str, &str)] = &[
    ("rdf:type", "role"),
    ("cx:signature", "signature"),
    ("cx:calls", "calls"),
    ("cx:usesType", "uses type"),
    ("rdfs:comment", "comment"),
    ("https://ontosys.io/ns/code#calls", "calls"),
    ("http://codeontology.org/ontology/hasParameter", "parameters"),
    ("http://example.org/code/returnType", "returns"),
    ("http://example.org/code/visibility", "visibility"),
];

/// One graph: entity → set of (predicate, object), plus lookups for rendering.
#[derive(Default, Debug, PartialEq)]
pub struct Graph {
    pub labels: BTreeMap<String, String>,
    pub types: BTreeMap<String, BTreeSet<String>>,
    pub parent: BTreeMap<String, String>,
    pub defined_in: BTreeMap<String, String>,
    pub body_hash: BTreeMap<String, String>,
    /// Caller → what its calls name (`cx:calls`, `oc:calls`).
    pub calls: BTreeMap<String, BTreeSet<String>>,
    /// Symbol → the functions it may be (`oc:candidates`).
    pub candidates: BTreeMap<String, BTreeSet<String>>,
    pub visibility: BTreeMap<String, String>,
    /// Declaration → (first line, last line when the parser knows it).
    pub lines: BTreeMap<String, (usize, Option<usize>)>,
    pub triples: usize,
}

struct Line<'a> {
    s: &'a str,
    p: &'a str,
    o: &'a str,
}

fn split(line: &str) -> Option<Line<'_>> {
    let line = line.strip_suffix(" .").unwrap_or(line);
    let (s, rest) = line.split_once(' ')?;
    let (p, o) = rest.split_once(' ')?;
    Some(Line { s, p, o })
}

pub fn compact(iri: &str) -> String {
    let inner = iri.trim_start_matches('<').trim_end_matches('>');
    for (ns, short) in [
        (CX, "cx"),
        ("http://www.w3.org/1999/02/22-rdf-syntax-ns#", "rdf"),
        ("http://www.w3.org/2000/01/rdf-schema#", "rdfs"),
        ("http://www.w3.org/2002/07/owl#", "owl"),
    ] {
        if let Some(local) = inner.strip_prefix(ns) {
            return format!("{}:{}", short, local);
        }
    }
    inner.to_string()
}

/// A name for a person to read: the namespaces ontosys owns get their
/// prefix. (`compact` leaves them whole: the explorer matches on that form.)
pub fn short(s: &str) -> String {
    for (ns, prefix) in [(CO_NS, "co"), (CODE_NS, "code"), (OC_NS, "oc")] {
        if let Some(local) = s.strip_prefix(ns) {
            return format!("{prefix}:{local}");
        }
    }
    s.to_string()
}

fn is_positional(p: &str) -> bool {
    // a comment group above a declaration is a comment, not a change of it
    if matches!(
        p,
        "<https://ontosys.io/ns/code#precededBy>" | "<https://ontosys.io/ns/code#docStartLine>" | "<https://ontosys.io/ns/code#docEndLine>"
    ) {
        return true;
    }
    let c = compact(p);
    c.strip_prefix("cx:").map_or(false, |l| POSITIONAL.contains(&l))
        || c.strip_prefix(CODE_NS).map_or(false, |l| CODE_POSITIONAL.contains(&l))
}

/// Lexical form of a literal object, unescaped.
pub fn literal_text(o: &str) -> Option<String> {
    if !o.starts_with('"') {
        return None;
    }
    let end = o.rfind('"')?;
    let raw = &o[1..end];
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('r') => out.push('\r'),
                Some(other) => out.push(other),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}

/// Builds a [`Graph`] from N-Triples lines handed to it one at a time.
#[derive(Default)]
struct GraphBuilder {
    g: Graph,
    files: BTreeMap<String, String>,
    cx_calls: BTreeMap<String, BTreeSet<String>>,
}

impl GraphBuilder {
    fn line(&mut self, line: &str) {
        let Some(l) = split(line) else { return };
        self.g.triples += 1;
        match l.p {
            RDFS_LABEL => {
                if let Some(t) = literal_text(l.o) {
                    self.g.labels.insert(l.s.to_string(), t);
                }
            }
            RDF_TYPE => {
                self.g.types.entry(l.s.to_string()).or_default().insert(compact(l.o));
            }
            _ => {
                let p = compact(l.p);
                match p.as_str() {
                    "cx:hasField" | "cx:hasMember" | "http://codeontology.org/ontology/hasParameter" => {
                        self.g.parent.insert(l.o.to_string(), l.s.to_string());
                    }
                    // Where a declaration of any other language lives.
                    "http://example.org/code/filePath" => {
                        if let Some(path) = literal_text(l.o) {
                            self.files.insert(l.s.to_string(), path);
                        }
                    }
                    "cx:calls" => {
                        self.cx_calls.entry(l.s.to_string()).or_default().insert(l.o.to_string());
                    }
                    "https://ontosys.io/ns/code#calls" => {
                        self.g.calls.entry(l.s.to_string()).or_default().insert(l.o.to_string());
                    }
                    "https://ontosys.io/ns/code#candidates" => {
                        self.g.candidates.entry(l.s.to_string()).or_default().insert(l.o.to_string());
                    }
                    "cx:startLine" | "http://example.org/code/startLine" => {
                        if let Some(n) = literal_text(l.o).and_then(|t| t.parse().ok()) {
                            self.g.lines.entry(l.s.to_string()).or_insert((n, None)).0 = n;
                        }
                    }
                    "cx:endLine" | "http://example.org/code/endLine" => {
                        if let Some(n) = literal_text(l.o).and_then(|t| t.parse().ok()) {
                            self.g.lines.entry(l.s.to_string()).or_insert((n, None)).1 = Some(n);
                        }
                    }
                    "http://example.org/code/visibility" => {
                        self.g.visibility.insert(l.s.to_string(), literal_text(l.o).unwrap_or_default());
                    }
                    "https://ontosys.io/ns/code#definitionSha256" => {
                        self.g.body_hash.insert(l.s.to_string(), literal_text(l.o).unwrap_or_default());
                    }
                    "cx:definedIn" => {
                        self.g.defined_in.insert(l.s.to_string(), l.o.to_string());
                    }
                    "cx:bodyHash" => {
                        self.g.body_hash.insert(l.s.to_string(), literal_text(l.o).unwrap_or_default());
                    }
                    _ => {}
                }
            }
        }
    }

    fn finish(self) -> Graph {
        let GraphBuilder { mut g, files, cx_calls } = self;
        g.calls = prefer_shared_calls(cx_calls, std::mem::take(&mut g.calls));
        // A file is named by its path; `cx:definedIn` names it by entity.
        for (s, path) in files {
            if !g.defined_in.contains_key(&s) {
                let file = format!("<file:{path}>");
                g.labels.entry(file.clone()).or_insert(path);
                g.defined_in.insert(s, file);
            }
        }
        g
    }
}

impl Graph {
    pub fn load(text: &str) -> Graph {
        Graph::from_lines(text.lines())
    }

    /// The graph of N-Triples lines read one at a time, as from a file.
    pub fn from_lines<S: AsRef<str>>(lines: impl IntoIterator<Item = S>) -> Graph {
        let mut b = GraphBuilder::default();
        for line in lines {
            b.line(line.as_ref());
        }
        b.finish()
    }

    pub fn label(&self, iri: &str) -> String {
        let own = self.labels.get(iri).cloned().unwrap_or_else(|| {
            let t = iri.trim_end_matches('>');
            t.rsplit('/').next().unwrap_or(t).to_string()
        });
        match self.parent.get(iri) {
            Some(p) if !own.contains('.') => format!("{}.{}", self.label(p), own),
            _ => own,
        }
    }

    /// Label plus defining file, for telling same-named entities apart.
    pub fn locate(&self, o: &str) -> String {
        match self.defined_in.get(o) {
            Some(f) => format!("{} in {}", self.label(o), self.label(f)),
            None => compact(o),
        }
    }

    pub fn render(&self, o: &str) -> String {
        if let Some(t) = literal_text(o) {
            return t;
        }
        if o.starts_with('<') {
            let base = self.label(o);
            if self.types.contains_key(o) || self.labels.contains_key(o) {
                return base;
            }
            return short(&compact(o));
        }
        o.to_string()
    }

    /// The area of an entity: the directory of its defining file (or of
    /// itself, for a file). Any project layout works the same way.
    pub fn area_of(&self, iri: &str) -> Option<String> {
        let file = self.defined_in.get(iri).map(|s| s.as_str()).unwrap_or(iri);
        let path = self.label(file);
        path.rsplit_once('/').map(|(dir, _)| dir.to_string()).or_else(|| Some(".".to_string()))
    }

    pub fn section(&self, iri: &str) -> &'static str {
        let types = self.types.get(iri);
        for (class, _) in SECTIONS {
            if types.map_or(false, |t| t.contains(*class)) {
                return class;
            }
        }
        if let Some(t) = types {
            for c in COUNT_ONLY {
                if t.contains(*c) {
                    return c;
                }
            }
        }
        "other"
    }
}

#[derive(Default, Debug, PartialEq)]
pub struct EntityDiff {
    pub removed: Vec<(String, String)>,
    pub added: Vec<(String, String)>,
}

/// Entity-level comparison of two canonical graphs (old → new).
pub struct Analysis {
    pub a: Graph,
    pub b: Graph,
    /// Changed facts per subject (positional facts excluded)
    pub diffs: BTreeMap<String, EntityDiff>,
    /// Section (most specific class) → subjects only in the new graph
    pub added: BTreeMap<&'static str, Vec<String>>,
    /// Section → subjects only in the old graph
    pub removed: BTreeMap<&'static str, Vec<String>>,
    /// Section → subjects in both whose facts differ
    pub changed: BTreeMap<&'static str, Vec<String>>,
    /// Functions that moved file with the same name and body hash: (old, new)
    pub moves: Vec<(String, String)>,
    /// Functions that kept their file, name and body hash but not their IRI
    /// (graphs older than 0.11 told two of one name in a file apart by their
    /// line): not changes.
    pub shifted: Vec<(String, String)>,
}

fn is_symbol(g: &Graph, iri: &str) -> bool {
    g.types
        .get(iri)
        .map_or(false, |t| t.contains("https://ontosys.io/ns/code#ExternalSymbol") || t.contains("cx:ExternalSymbol"))
}

/// A call to an outside symbol calls a name. The symbol's IRI also says which
/// functions it may be, so it changes whenever one of them is added or removed
/// anywhere in the repository; a caller whose only difference is that its
/// symbol of the same name was re-keyed has not changed. The symbols
/// themselves are still counted, and `impact` still names such a caller as a
/// possible caller of the function that was added.
fn cancel_symbol_renames(diffs: &mut BTreeMap<String, EntityDiff>, a: &Graph, b: &Graph) {
    const CALLS: [&str; 2] = ["https://ontosys.io/ns/code#calls", "cx:calls"];
    diffs.retain(|_, e| {
        let mut added: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        for (i, (p, o)) in e.added.iter().enumerate() {
            if CALLS.contains(&p.as_str()) && is_symbol(b, o) {
                added.entry(b.label(o)).or_default().push(i);
            }
        }
        if added.is_empty() {
            return true;
        }
        let mut drop_added: BTreeSet<usize> = BTreeSet::new();
        let mut drop_removed: BTreeSet<usize> = BTreeSet::new();
        for (i, (p, o)) in e.removed.iter().enumerate() {
            if CALLS.contains(&p.as_str()) && is_symbol(a, o) {
                if let Some(j) = added.get_mut(&a.label(o)).and_then(|v| v.pop()) {
                    drop_added.insert(j);
                    drop_removed.insert(i);
                }
            }
        }
        let keep = |v: &mut Vec<(String, String)>, drop: &BTreeSet<usize>| {
            let mut i = 0;
            v.retain(|_| {
                i += 1;
                !drop.contains(&(i - 1))
            });
        };
        keep(&mut e.added, &drop_added);
        keep(&mut e.removed, &drop_removed);
        !(e.added.is_empty() && e.removed.is_empty())
    });
}

/// Compare two canonical N-Triples texts: a streaming merge of sorted lines.
pub fn analyze(old_text: &str, new_text: &str) -> Analysis {
    analyze_lines(old_text.lines(), new_text.lines())
}

/// [`analyze`] over the lines of two canonical (sorted) graphs read one at a
/// time, as from their files: one pass indexes both and merges them.
pub fn analyze_lines<A: AsRef<str>, B: AsRef<str>>(old: impl IntoIterator<Item = A>, new: impl IntoIterator<Item = B>) -> Analysis {
    let (mut ga, mut gb) = (GraphBuilder::default(), GraphBuilder::default());
    let mut diffs: BTreeMap<String, EntityDiff> = BTreeMap::new();
    let mut ia = old.into_iter().peekable();
    let mut ib = new.into_iter().peekable();
    loop {
        // true: the next line exists only in the old graph; false: only in the new one
        let only_old = match (ia.peek(), ib.peek()) {
            (None, None) => break,
            (Some(_), None) => true,
            (None, Some(_)) => false,
            (Some(x), Some(y)) => match x.as_ref().cmp(y.as_ref()) {
                std::cmp::Ordering::Less => true,
                std::cmp::Ordering::Greater => false,
                std::cmp::Ordering::Equal => {
                    ga.line(ia.next().unwrap().as_ref());
                    gb.line(ib.next().unwrap().as_ref());
                    continue;
                }
            },
        };
        if only_old {
            let line = ia.next().unwrap();
            ga.line(line.as_ref());
            record_change(&mut diffs, line.as_ref(), true);
        } else {
            let line = ib.next().unwrap();
            gb.line(line.as_ref());
            record_change(&mut diffs, line.as_ref(), false);
        }
    }
    let (a, b) = (ga.finish(), gb.finish());

    cancel_symbol_renames(&mut diffs, &a, &b);

    // Classify: added / removed / changed, and pair function moves.
    let mut added: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut removed: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    let mut changed: BTreeMap<&str, Vec<String>> = BTreeMap::new();
    for (s, _) in &diffs {
        let in_a = a.types.contains_key(s) || a.labels.contains_key(s);
        let in_b = b.types.contains_key(s) || b.labels.contains_key(s);
        match (in_a, in_b) {
            (false, true) => added.entry(b.section(s)).or_default().push(s.clone()),
            (true, false) => removed.entry(a.section(s)).or_default().push(s.clone()),
            _ => changed.entry(b.section(s)).or_default().push(s.clone()),
        }
    }
    let mut moves: Vec<(String, String)> = Vec::new();
    let mut shifted: Vec<(String, String)> = Vec::new();
    for class in ["cx:Function", CO_FUNCTION] {
        let (Some(ra), Some(ab)) = (removed.get(class), added.get(class)) else { continue };
        let mut by_key: BTreeMap<(String, String), Vec<&String>> = BTreeMap::new();
        for s in ab {
            by_key.entry((b.label(s), b.body_hash.get(s).cloned().unwrap_or_default())).or_default().push(s);
        }
        let mut found: Vec<(String, String)> = Vec::new();
        for s in ra {
            let key = (a.label(s), a.body_hash.get(s).cloned().unwrap_or_default());
            if let Some(v) = by_key.get_mut(&key) {
                if let Some(t) = v.pop() {
                    found.push((s.clone(), t.clone()));
                }
            }
        }
        let moved_from: BTreeSet<&String> = found.iter().map(|m| &m.0).collect();
        let moved_to: BTreeSet<&String> = found.iter().map(|m| &m.1).collect();
        removed.get_mut(class).unwrap().retain(|s| !moved_from.contains(s));
        added.get_mut(class).unwrap().retain(|s| !moved_to.contains(s));
        for (from, to) in found {
            let file = |g: &Graph, s: &String| g.defined_in.get(s).map(|f| g.label(f));
            if file(&a, &from) == file(&b, &to) {
                shifted.push((from, to));
            } else {
                moves.push((from, to));
            }
        }
    }

    Analysis { a, b, diffs, added, removed, changed, moves, shifted }
}

/// A line only one graph holds, as a removed (old) or added (new) fact of its subject.
fn record_change(diffs: &mut BTreeMap<String, EntityDiff>, line: &str, removed: bool) {
    let Some(l) = split(line) else { return };
    if is_positional(l.p) {
        return;
    }
    let e = diffs.entry(l.s.to_string()).or_default();
    let po = (compact(l.p), l.o.to_string());
    if removed {
        e.removed.push(po);
    } else {
        e.added.push(po);
    }
}

pub fn run(old: &Path, new: &Path, out: Option<PathBuf>, json: Option<PathBuf>) -> anyhow::Result<()> {
    let old_nt = resolve_graph(old)?;
    let new_nt = resolve_graph(new)?;
    info(&format!("Old: {}", old_nt.display()));
    info(&format!("New: {}", new_nt.display()));
    let old_text = fs::read_to_string(&old_nt)?;
    let new_text = fs::read_to_string(&new_nt)?;
    let Analysis { a, b, diffs, added, removed, changed, moves, shifted } = analyze(&old_text, &new_text);

    // ---- report -------------------------------------------------------------
    let mut r = String::new();
    let (va, vb) = ("old", "new");
    writeln!(r, "# Semantic diff: {} → {}\n", va, vb)?;
    writeln!(
        r,
        "Generated by `ontosys diff` from two canonical graphs ({} → {} triples). \
         Entities are matched by version-independent IRI; line-number facts are ignored, \
         so moving code without changing it does not register.\n",
        a.triples, b.triples
    )?;

    writeln!(r, "## Summary\n")?;
    writeln!(r, "| Kind | Added | Removed | Changed |")?;
    writeln!(r, "|---|---:|---:|---:|")?;
    let mut keys: Vec<&str> = SECTIONS.iter().map(|(c, _)| *c).collect();
    keys.extend(COUNT_ONLY.iter().copied());
    keys.push("other");
    for k in &keys {
        let (na, nr, nc) = (
            added.get(k).map_or(0, |v| v.len()),
            removed.get(k).map_or(0, |v| v.len()),
            changed.get(k).map_or(0, |v| v.len()),
        );
        if na + nr + nc > 0 {
            writeln!(r, "| {} | {} | {} | {} |", section_title(k), na, nr, nc)?;
        }
    }
    if !moves.is_empty() {
        writeln!(r, "| Functions moved unchanged (same name and body hash) | {} | | |", moves.len())?;
    }
    writeln!(r)?;

    // Domain sections first, then code.
    for (class, title) in SECTIONS {
        let (na, nr, nc) = (added.get(class), removed.get(class), changed.get(class));
        if na.is_none() && nr.is_none() && nc.is_none() {
            continue;
        }
        writeln!(r, "## {}\n", title)?;
        if *class == "cx:Function" || *class == CO_FUNCTION {
            let own: Vec<(String, String)> = moves.iter().filter(|m| a.section(&m.0) == *class).cloned().collect();
            function_section(&mut r, &a, &b, &diffs, na, nr, nc, &own)?;
            continue;
        }
        if let Some(v) = na {
            writeln!(r, "**Added ({})**\n", v.len())?;
            for s in sorted_by_label(v, &b) {
                writeln!(r, "- `{}`{}", b.label(s), describe(&b, s))?;
            }
            writeln!(r)?;
        }
        if let Some(v) = nr {
            writeln!(r, "**Removed ({})**\n", v.len())?;
            for s in sorted_by_label(v, &a) {
                writeln!(r, "- `{}`{}", a.label(s), describe(&a, s))?;
            }
            writeln!(r)?;
        }
        if let Some(v) = nc {
            writeln!(r, "**Changed ({})**\n", v.len())?;
            for s in sorted_by_label(v, &b) {
                writeln!(r, "- `{}`{}", b.label(s), area_suffix(&b, s))?;
                property_changes(&mut r, &a, &b, &diffs[s], "  ")?;
            }
            writeln!(r)?;
        }
    }

    let out_path = out.unwrap_or_else(|| PathBuf::from(format!("ontosys-diff-{}-{}.md", sanitize(&va), sanitize(&vb))));
    fs::write(&out_path, &r)?;
    success(&format!("Report: {} ({} entities differ)", out_path.display(), diffs.len()));

    if let Some(jp) = json {
        // A function that moved unchanged is one fact (below), not an add and a
        // remove of it and of its parameters.
        let mut moved: BTreeSet<&String> = BTreeSet::new();
        for (from, to) in moves.iter().chain(&shifted) {
            moved.insert(from);
            moved.insert(to);
        }
        let in_moved = |s: &String| moved.contains(s) || a.parent.get(s).is_some_and(|p| moved.contains(p)) || b.parent.get(s).is_some_and(|p| moved.contains(p));
        let entities: Vec<serde_json::Value> = diffs
            .iter()
            .filter(|(s, _)| !in_moved(s))
            .map(|(s, d)| {
                let in_b = b.labels.contains_key(s) || b.types.contains_key(s);
                let g = if in_b { &b } else { &a };
                let path = |g: &Graph| g.defined_in.get(s).map(|f| g.label(f));
                serde_json::json!({
                    "iri": s.trim_matches(|c| c == '<' || c == '>'),
                    "label": g.label(s),
                    "class": short(g.section(s)),
                    "file": path(g),
                    "parent": g.parent.get(s).map(|p| p.trim_matches(|c| c == '<' || c == '>')),
                    "removed": d.removed.iter().map(|(p, o)| serde_json::json!({"p": short(p), "o": a.render(o)})).collect::<Vec<_>>(),
                    "added": d.added.iter().map(|(p, o)| serde_json::json!({"p": short(p), "o": b.render(o)})).collect::<Vec<_>>(),
                })
            })
            .collect();
        let moves_json: Vec<serde_json::Value> = moves
            .iter()
            .map(|(from, to)| {
                serde_json::json!({
                    "label": b.label(to),
                    "from": from.trim_matches(|c| c == '<' || c == '>'),
                    "to": to.trim_matches(|c| c == '<' || c == '>'),
                    "from_file": a.defined_in.get(from).map(|f| a.label(f)),
                    "to_file": b.defined_in.get(to).map(|f| b.label(f)),
                })
            })
            .collect();
        fs::write(&jp, serde_json::to_string_pretty(&serde_json::json!({ "old": va, "new": vb, "entities": entities, "moves": moves_json }))?)?;
        success(&format!("JSON: {}", jp.display()));
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn function_section(
    r: &mut String,
    a: &Graph,
    b: &Graph,
    diffs: &BTreeMap<String, EntityDiff>,
    na: Option<&Vec<String>>,
    nr: Option<&Vec<String>>,
    nc: Option<&Vec<String>>,
    moves: &[(String, String)],
) -> anyhow::Result<()> {
    // Bucket every function change under its code area.
    #[derive(Default)]
    struct Area<'a> {
        added: Vec<&'a String>,
        removed: Vec<&'a String>,
        changed: Vec<&'a String>,
        moved: Vec<&'a (String, String)>,
    }
    let mut areas: BTreeMap<String, Area> = BTreeMap::new();
    let unk = || "(no area)".to_string();
    for s in na.into_iter().flatten() {
        areas.entry(b.area_of(s).unwrap_or_else(unk)).or_default().added.push(s);
    }
    for s in nr.into_iter().flatten() {
        areas.entry(a.area_of(s).unwrap_or_else(unk)).or_default().removed.push(s);
    }
    for s in nc.into_iter().flatten() {
        areas.entry(b.area_of(s).unwrap_or_else(unk)).or_default().changed.push(s);
    }
    for m in moves {
        areas.entry(b.area_of(&m.1).unwrap_or_else(unk)).or_default().moved.push(m);
    }

    // Changed functions by kind of change.
    let mut kinds: BTreeMap<&'static str, usize> = BTreeMap::new();
    for s in nc.into_iter().flatten() {
        *kinds.entry(change_kind(&diffs[s])).or_default() += 1;
    }
    writeln!(r, "Changed functions by the most significant kind of change:\n")?;
    writeln!(r, "| Kind | Meaning | Functions |")?;
    writeln!(r, "|---|---|---:|")?;
    for (k, meaning) in [
        ("contract", "signature or parameters changed"),
        ("role", "classes it is typed with changed"),
        ("dependencies", "calls or types used changed, observable profile unchanged"),
        ("implementation", "code changed, profile and dependencies unchanged"),
        ("docs", "header comment only"),
        ("other", "metrics only"),
    ] {
        if let Some(n) = kinds.get(k) {
            writeln!(r, "| {} | {} | {} |", k, meaning, n)?;
        }
    }
    writeln!(r)?;

    for (area, d) in &areas {
        writeln!(r, "### `{}`\n", area)?;
        for s in sorted_by_label(&d.added.iter().map(|s| (*s).clone()).collect::<Vec<_>>(), b) {
            writeln!(r, "- **added** `{}`{}", b.label(s), describe(b, s))?;
            profile_lines(r, b, &diffs[s].added, "+")?;
        }
        for s in sorted_by_label(&d.removed.iter().map(|s| (*s).clone()).collect::<Vec<_>>(), a) {
            writeln!(r, "- **removed** `{}`{}", a.label(s), describe(a, s))?;
        }
        for (from, to) in &d.moved {
            writeln!(
                r,
                "- **moved** `{}`: `{}` → `{}`",
                b.label(to),
                a.defined_in.get(from).map(|f| a.label(f)).unwrap_or_default(),
                b.defined_in.get(to).map(|f| b.label(f)).unwrap_or_default()
            )?;
        }
        for s in sorted_by_label(&d.changed.iter().map(|s| (*s).clone()).collect::<Vec<_>>(), b) {
            let e = &diffs[s];
            writeln!(r, "- **changed** `{}` — *{}*{}", b.label(s), change_kind(e), file_suffix(b, s))?;
            property_changes(r, a, b, e, "  ")?;
        }
        writeln!(r)?;
    }
    Ok(())
}

/// The most significant kind of change to a function, for triage.
pub fn change_kind(e: &EntityDiff) -> &'static str {
    let preds: BTreeSet<String> = e.removed.iter().chain(e.added.iter()).map(|(p, _)| short(p)).collect();
    let has = |p: &str| preds.contains(p);
    if has("cx:signature") || has("cx:parameters") || has("co:hasParameter") || has("code:returnType") {
        "contract"
    } else if has("rdf:type") {
        "role"
    } else if has("cx:calls") || has("cx:usesType") || has("oc:calls") {
        "dependencies"
    } else if has("cx:bodyHash") || has("oc:definitionSha256") {
        "implementation"
    } else if has("rdfs:comment") {
        "docs"
    } else {
        "other"
    }
}

fn property_changes(r: &mut String, a: &Graph, b: &Graph, e: &EntityDiff, indent: &str) -> anyhow::Result<()> {
    let mut preds: BTreeSet<&str> = BTreeSet::new();
    for (p, _) in e.removed.iter().chain(e.added.iter()) {
        preds.insert(p);
    }
    let ordered: Vec<&str> = PROFILE
        .iter()
        .map(|(p, _)| *p)
        .filter(|p| preds.contains(p))
        .chain(preds.iter().copied().filter(|p| !PROFILE.iter().any(|(q, _)| q == p)))
        .collect();
    for p in ordered {
        let short_p = short(p);
        let reading = PROFILE.iter().find(|(q, _)| *q == p).map(|(_, rd)| *rd).unwrap_or(short_p.as_str());
        let old: Vec<String> = e.removed.iter().filter(|(q, _)| q == p).map(|(_, o)| a.render(o)).collect();
        let new: Vec<String> = e.added.iter().filter(|(q, _)| q == p).map(|(_, o)| b.render(o)).collect();
        if p == OC_DEFINITION_SHA256 {
            writeln!(r, "{}- code changed", indent)?;
            continue;
        }
        if p == "cx:bodyHash" || p == "cx:statementCount" || p == "cx:complexity" {
            if p == "cx:complexity" {
                writeln!(r, "{}- complexity {} → {}", indent, old.join(","), new.join(","))?;
            }
            if p == "cx:bodyHash" {
                writeln!(r, "{}- code changed", indent)?;
            }
            continue;
        }
        if old.len() == 1 && new.len() == 1 {
            let (o, n) = if old[0] == new[0] {
                // Same name, different entity: say where each one lives.
                let ro = e.removed.iter().find(|(q, _)| q == p).map(|(_, o)| a.locate(o)).unwrap_or_default();
                let rn = e.added.iter().find(|(q, _)| q == p).map(|(_, o)| b.locate(o)).unwrap_or_default();
                (ro, rn)
            } else {
                text_delta(&old[0], &new[0])
            };
            writeln!(r, "{}- {}: `{}` → `{}`", indent, reading, o, n)?;
            continue;
        }
        for o in &new {
            writeln!(r, "{}- + {}: `{}`", indent, reading, clip(o))?;
        }
        for o in &old {
            writeln!(r, "{}- − {}: `{}`", indent, reading, clip(o))?;
        }
    }
    Ok(())
}

/// For a newly added function: its grounded profile, as the reason it matters.
fn profile_lines(r: &mut String, g: &Graph, facts: &[(String, String)], _sign: &str) -> anyhow::Result<()> {
    for (p, reading) in PROFILE {
        if matches!(*p, "cx:calls" | "cx:usesType" | "cx:signature" | "rdfs:comment") {
            continue;
        }
        let vals: Vec<String> = facts
            .iter()
            .filter(|(q, o)| q == p && !(*p == "rdf:type" && compact(o).starts_with("cx:")))
            .map(|(_, o)| g.render(o))
            .collect();
        if !vals.is_empty() {
            writeln!(r, "  - {}: {}", reading, vals.iter().map(|v| format!("`{}`", clip(v))).collect::<Vec<_>>().join(", "))?;
        }
    }
    Ok(())
}

fn describe(g: &Graph, s: &str) -> String {
    let mut parts = Vec::new();
    if let Some(f) = g.defined_in.get(s) {
        parts.push(format!("in `{}`", g.label(f)));
    }
    if parts.is_empty() {
        String::new()
    } else {
        format!(" — {}", parts.join("; "))
    }
}

fn area_suffix(g: &Graph, s: &str) -> String {
    g.defined_in.get(s).map(|f| format!(" (`{}`)", g.label(f))).unwrap_or_default()
}

fn file_suffix(g: &Graph, s: &str) -> String {
    g.defined_in
        .get(s)
        .map(|f| format!(" (`{}`)", g.label(f).rsplit('/').next().unwrap_or_default()))
        .unwrap_or_default()
}

fn sorted_by_label<'a>(v: &'a [String], g: &Graph) -> Vec<&'a String> {
    let mut out: Vec<&String> = v.iter().collect();
    out.sort_by_cached_key(|s| (g.label(s), (*s).clone()));
    out
}

fn section_title(class: &str) -> String {
    SECTIONS
        .iter()
        .find(|(c, _)| *c == class)
        .map(|(_, t)| t.to_string())
        .unwrap_or_else(|| format!("{} (count only)", short(class)))
}

/// Show only the differing middle of two long texts, with some context.
pub fn text_delta(old: &str, new: &str) -> (String, String) {
    let (a, b): (Vec<char>, Vec<char>) = (old.replace('\n', " ").chars().collect(), new.replace('\n', " ").chars().collect());
    if a.len() <= 200 && b.len() <= 200 {
        return (clip(old), clip(new));
    }
    let pre = a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count();
    let max_suf = a.len().min(b.len()) - pre;
    let suf = a.iter().rev().zip(b.iter().rev()).take(max_suf).take_while(|(x, y)| x == y).count();
    let ctx = 50;
    let cut = |v: &[char]| -> String {
        let start = pre.saturating_sub(ctx);
        let end = (v.len() - suf + ctx).min(v.len());
        format!(
            "{}{}{}",
            if start > 0 { "…" } else { "" },
            v[start..end].iter().collect::<String>().replace('`', "'"),
            if end < v.len() { "…" } else { "" }
        )
    };
    (cut(&a), cut(&b))
}

fn clip(s: &str) -> String {
    let one = s.replace('\n', " ").replace('`', "'");
    if one.chars().count() > 220 {
        format!("{}…", one.chars().take(220).collect::<String>())
    } else {
        one
    }
}

fn sanitize(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect()
}

/// Accept a repository (uses its `.ontosys/data/graph.nt`) or an `.nt` file.
pub fn resolve_graph(p: &Path) -> anyhow::Result<PathBuf> {
    if p.is_file() {
        return Ok(p.to_path_buf());
    }
    let nt = p.join(ONTOSYS_DIR).join("data/graph.nt");
    if nt.is_file() {
        Ok(nt)
    } else {
        Err(anyhow::anyhow!("No graph at {} (run 'ontosys build' there first)", nt.display()))
    }
}

/// The calls of a graph: `oc:calls`, and `cx:calls` only for a graph whose C
/// functions do not state `oc:calls` (one built before C did). `cx:calls` adds a
/// nearest-directory guess between two definitions; `oc:calls` names those as
/// candidates.
pub fn prefer_shared_calls(cx: BTreeMap<String, BTreeSet<String>>, mut oc: BTreeMap<String, BTreeSet<String>>) -> BTreeMap<String, BTreeSet<String>> {
    let c_states_oc = cx.keys().any(|s| oc.contains_key(s));
    if !c_states_oc {
        for (s, v) in cx {
            oc.entry(s).or_default().extend(v);
        }
    }
    oc
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A graph that states `code:calls` for its C functions is read through
    /// them (certain edges, candidates for the rest); `cx:calls` adds a
    /// nearest-directory guess an older graph is read through alone.
    #[test]
    fn c_callers_are_read_from_code_calls_when_the_graph_states_them() {
        let cx = "<https://ontosys.io/ns/c#calls>";
        let oc = "<https://ontosys.io/ns/code#calls>";
        let new = format!("<u:run> {cx} <u:guess> .\n<u:run> {oc} <u:sym> .\n<u:go> {oc} <u:other> .\n");
        let g = Graph::load(&new);
        assert_eq!(g.calls.get("<u:run>").map(|s| s.iter().cloned().collect::<Vec<_>>()), Some(vec!["<u:sym>".to_string()]));
        assert!(g.calls.contains_key("<u:go>"));
        let old = format!("<u:run> {cx} <u:guess> .\n<u:go> {oc} <u:other> .\n");
        let g = Graph::load(&old);
        assert_eq!(g.calls.get("<u:run>").map(|s| s.len()), Some(1), "an older C graph has cx:calls only");
    }

    fn sorted(text: String) -> String {
        let mut lines: Vec<&str> = text.lines().collect();
        lines.sort_unstable();
        lines.join("\n") + "\n"
    }

    /// A caller is unchanged when its call names a symbol of the same name
    /// whose key moved (another candidate appeared); it is changed when its
    /// call went from a function of the repository to an outside symbol.
    #[test]
    fn a_rekeyed_symbol_is_no_change_of_its_callers_but_a_lost_function_is() {
        let oc = "<https://ontosys.io/ns/code#calls>";
        let ty = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
        let label = "<http://www.w3.org/2000/01/rdf-schema#label>";
        let sym = "<https://ontosys.io/ns/code#ExternalSymbol>";
        let fun = "<http://codeontology.org/ontology/Function>";
        let common = format!(
            "<u:caller> {ty} {fun} .\n<u:caller> {label} \"caller\" .\n<u:other> {ty} {fun} .\n<u:other> {label} \"other\" .\n"
        );
        let old = sorted(format!(
            "{common}<u:caller> {oc} <x:write~1> .\n<x:write~1> {ty} {sym} .\n<x:write~1> {label} \"*.write\" .\n\
             <u:other> {oc} <u:helper> .\n<u:helper> {ty} {fun} .\n<u:helper> {label} \"helper\" .\n"
        ));
        let new = sorted(format!(
            "{common}<u:caller> {oc} <x:write~2> .\n<x:write~2> {ty} {sym} .\n<x:write~2> {label} \"*.write\" .\n\
             <u:other> {oc} <x:helper> .\n<x:helper> {ty} {sym} .\n<x:helper> {label} \"helper\" .\n"
        ));
        let an = analyze(&old, &new);
        assert!(!an.diffs.contains_key("<u:caller>"), "only the symbol's key moved");
        let other = an.diffs.get("<u:other>").expect("helper is gone: its caller changed");
        assert_eq!(other.removed, vec![("https://ontosys.io/ns/code#calls".to_string(), "<u:helper>".to_string())]);
    }
}
