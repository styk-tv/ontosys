//! # Query store
//!
//! An in-memory Oxigraph store over a build's `.ontosys/data/graph.nt`, with its
//! `complexity.nt` and `build.nt` beside it, optionally with a second build
//! loaded the same way as the named graph `urn:ontosys:baseline` so the two can
//! be queried side by side. `ontosys query` runs SPARQL over it; the explorer
//! builds its pages on it.
//!
//! Labels and types come from the same canonical files through `diff::Graph`,
//! so every IRI a query returns can carry a human label without another query,
//! and the entity-level delta is the same computation `ontosys diff` reports.
//!
//! Files stream in; no file's text is held. A file whose bytes are the ones
//! its build hashed after checking every line is read unchecked; any other
//! file is read checked, its invalid lines left out and counted. The index
//! reads the graphs on a second thread while the store loads.

use super::diff::{self, Analysis, Graph};
use crate::ontology::ErrorLines;
use oxigraph::io::{RdfFormat, RdfParseError, RdfParser};
use oxigraph::model::{NamedNode, Term};
use oxigraph::sparql::{QueryResults, SparqlEvaluator};
use oxigraph::store::{BulkLoader, Store};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::File;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

pub const BASELINE: &str = "urn:ontosys:baseline";

/// Why a file was read the way it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Basis {
    /// Its bytes are those its build hashed after checking every line
    /// (`build-meta.json`: `ntriples_checked`): read unchecked.
    Verified,
    /// No `build-meta.json` beside it records a checked hash for it: read checked.
    Unrecorded,
    /// Its bytes differ from the hash its build recorded: read checked.
    Changed,
}

impl Basis {
    /// One word for it: verified, unrecorded or changed.
    pub fn word(self) -> &'static str {
        match self {
            Basis::Verified => "verified",
            Basis::Unrecorded => "unrecorded",
            Basis::Changed => "changed",
        }
    }
}

/// How one file reached the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileRead {
    pub path: PathBuf,
    pub basis: Basis,
    /// Lines left out because they are not valid N-Triples.
    pub skipped: usize,
}

pub struct Loaded {
    pub store: Store,
    /// Present when a baseline was loaded: `a` = baseline, `b` = current.
    pub analysis: Option<Analysis>,
    current_only: Option<Graph>,
    pub triples_current: usize,
    pub triples_baseline: usize,
    /// Lines that were not valid N-Triples and were left out (both builds).
    pub skipped_lines: usize,
    /// How each file reached the store, in the order they were read.
    pub reads: Vec<FileRead>,
    pub load_ms: u128,
}

fn key(iri: &str) -> String {
    format!("<{}>", iri)
}

/// The files of a build that load beside its `graph.nt`, each when present:
/// one store answers questions that join the code, its complexity and the
/// build node.
pub const BESIDE_GRAPH: [&str; 3] = ["complexity.nt", "build.nt", "narratives.jsonl"];

impl Loaded {
    /// Load a build's files given as bytes, by name: `graph.nt` and any of
    /// [`BESIDE_GRAPH`], in any order. Each is read checked, as a file no
    /// record vouches for, in the order [`Loaded::load`] reads them. No thread
    /// is started and no clock read, so it runs where neither exists (a
    /// browser); `load_ms` is 0.
    pub fn from_bytes(files: &[(&str, &[u8])]) -> anyhow::Result<Loaded> {
        let mut by_name = std::collections::BTreeMap::new();
        for (name, bytes) in files {
            if *name != "graph.nt" && !BESIDE_GRAPH.contains(name) {
                anyhow::bail!("{name}: not a file of a build (graph.nt, {})", BESIDE_GRAPH.join(", "));
            }
            if by_name.insert(*name, *bytes).is_some() {
                anyhow::bail!("{name} is given twice");
            }
        }
        let Some(graph) = by_name.get("graph.nt").copied() else {
            anyhow::bail!("graph.nt is missing");
        };
        let store = Store::new()?;
        let mut reads = Vec::new();
        let mut skip_graph = BTreeSet::new();
        for name in std::iter::once("graph.nt").chain(BESIDE_GRAPH) {
            let Some(bytes) = by_name.get(name).copied() else { continue };
            let read = if is_lines(Path::new(name)) { read_lines_from(&store, bytes, None, None)? } else { read_from(&store, bytes, None, None)? };
            let bad = read.expect("a file read checked is always read");
            reads.push(FileRead { path: PathBuf::from(name), basis: Basis::Unrecorded, skipped: bad.len() });
            if name == "graph.nt" {
                skip_graph = bad;
            }
        }
        let mut lines = FileLines::of_bytes("graph.nt", graph, &skip_graph);
        let current_only = Some(Graph::from_lines(&mut lines));
        lines.done()?;
        let mut loaded = Loaded {
            store,
            analysis: None,
            current_only,
            triples_current: 0,
            triples_baseline: 0,
            skipped_lines: reads.iter().map(|r| r.skipped).sum(),
            reads,
            load_ms: 0,
        };
        loaded.triples_current = loaded.cur().triples;
        Ok(loaded)
    }

    /// Load a build's `graph.nt` (and [`BESIDE_GRAPH`] from its folder) as the
    /// default graph, and a baseline's into [`BASELINE`]. Labels, types and
    /// the entity delta come from the two `graph.nt` files alone.
    pub fn load(current_nt: &Path, baseline_nt: Option<&Path>) -> anyhow::Result<Loaded> {
        let t = Instant::now();
        // A file whose bytes differ from the record it was trusted by is read
        // again, checked, with all the others: once per such file at most.
        let mut changed: BTreeSet<PathBuf> = BTreeSet::new();
        let mut loaded = loop {
            match Self::load_as(current_nt, baseline_nt, &changed)? {
                Ok(loaded) => break loaded,
                Err(path) => changed.insert(path),
            };
        };
        loaded.load_ms = t.elapsed().as_millis();
        Ok(loaded)
    }

    /// One attempt: `Err` names a file whose bytes were not those recorded.
    fn load_as(current: &Path, baseline: Option<&Path>, changed: &BTreeSet<PathBuf>) -> anyhow::Result<Result<Loaded, PathBuf>> {
        let store = Store::new()?;
        let mut files: Vec<(PathBuf, Option<NamedNode>)> = build_files(current).into_iter().map(|p| (p, None)).collect();
        let current_files = files.len();
        if let Some(b) = baseline {
            let g = NamedNode::new(BASELINE)?;
            files.extend(build_files(b).into_iter().map(|p| (p, Some(g.clone()))));
        }
        let nothing = BTreeSet::new();
        std::thread::scope(|scope| {
            let first = scope.spawn(|| index(current, baseline, &nothing, &nothing));
            let mut reads = Vec::new();
            let mut skips = Vec::new();
            for (path, graph) in &files {
                let record = if changed.contains(path) { None } else { checked_record(path) };
                let Some(bad) = read_into(&store, path, graph.clone(), record.as_deref())? else {
                    return Ok(Err(path.clone()));
                };
                let basis = match (record, changed.contains(path)) {
                    (Some(_), _) => Basis::Verified,
                    (None, true) => Basis::Changed,
                    (None, false) => Basis::Unrecorded,
                };
                reads.push(FileRead { path: path.clone(), basis, skipped: bad.len() });
                skips.push(bad);
            }
            let first = first.join().map_err(|_| anyhow::anyhow!("reading the graph's labels failed"))??;
            // Lines left out of the store are left out of the index too.
            let (skip_cur, skip_base) = (&skips[0], skips.get(current_files).unwrap_or(&nothing));
            let (analysis, current_only) = if skip_cur.is_empty() && skip_base.is_empty() { first } else { index(current, baseline, skip_cur, skip_base)? };
            let mut loaded = Loaded {
                store,
                analysis,
                current_only,
                triples_current: 0,
                triples_baseline: 0,
                skipped_lines: reads.iter().map(|r| r.skipped).sum(),
                reads,
                load_ms: 0,
            };
            loaded.triples_current = loaded.cur().triples;
            loaded.triples_baseline = loaded.base().map_or(0, |g| g.triples);
            Ok(Ok(loaded))
        })
    }

    /// What a reader should know about how the files were read: each one
    /// that differs from its build's record, and each that lost lines.
    pub fn notes(&self) -> Vec<String> {
        let mut notes = Vec::new();
        for r in &self.reads {
            if r.basis == Basis::Changed {
                notes.push(format!("{} differs from the sha256 its build-meta.json records: read checked", r.path.display()));
            }
            if r.skipped > 0 {
                let what = if is_lines(&r.path) { "narrative lines" } else { "N-Triples" };
                notes.push(format!("{}: left out {} lines that are not valid {what}", r.path.display(), r.skipped));
            }
        }
        notes
    }

    /// Label/type index of the current build.
    pub fn cur(&self) -> &Graph {
        match &self.analysis {
            Some(a) => &a.b,
            None => self.current_only.as_ref().expect("current graph index"),
        }
    }

    pub fn base(&self) -> Option<&Graph> {
        self.analysis.as_ref().map(|a| &a.a)
    }

    // ------------------------------------------------------------------------
    // SPARQL
    // ------------------------------------------------------------------------

    fn term_json(&self, t: &Term) -> Value {
        term_value(t, |iri| {
            let k = key(iri);
            let g = if self.cur().labels.contains_key(&k) { self.cur() } else { self.base().unwrap_or(self.cur()) };
            g.labels.get(&k).cloned()
        })
    }

    /// Run a read-only SPARQL query; rows are capped at `limit` (`truncated`
    /// says so). The answer of [`Loaded::answer`], with the time it took
    /// (`elapsed_ms`).
    pub fn sparql(&self, query: &str, limit: usize) -> anyhow::Result<Value> {
        let t = Instant::now();
        let mut out = self.answer(query, limit)?;
        out["elapsed_ms"] = json!(t.elapsed().as_millis());
        Ok(out)
    }

    /// The answer to a read-only SPARQL query, rows capped at `limit`
    /// (`truncated` says so): `kind` (select, ask or graph), then `vars` and
    /// `rows`, or `boolean`. No clock is read, so the same query over the same
    /// files gives the same bytes wherever it runs.
    pub fn answer(&self, query: &str, limit: usize) -> anyhow::Result<Value> {
        let prepared = SparqlEvaluator::new().parse_query(query).map_err(|e| anyhow::anyhow!("syntax: {}", e))?;
        let results = prepared.on_store(&self.store).execute().map_err(|e| anyhow::anyhow!("evaluation: {}", e))?;
        render(results, limit, |t| self.term_json(t))
    }
}

/// A term of an answer as JSON: an IRI with its label (`label_of` the IRI) and its short form, a blank node, or a
/// literal with its datatype and language.
pub(crate) fn term_value(t: &Term, label_of: impl Fn(&str) -> Option<String>) -> Value {
    match t {
        Term::NamedNode(n) => {
            json!({ "type": "iri", "value": n.as_str(), "label": label_of(n.as_str()), "short": diff::compact(&key(n.as_str())) })
        }
        Term::Literal(l) => json!({
            "type": "literal",
            "value": l.value(),
            "datatype": l.datatype().as_str(),
            "lang": l.language(),
        }),
        // A blank node by its id; anything else (an RDF 1.2 triple term, when another crate turns that on) as
        // `other`, by its N-Triples text.
        other => {
            let text = other.to_string();
            json!({ "type": if other.is_blank_node() { "bnode" } else { "other" }, "value": text.strip_prefix("_:").unwrap_or(&text) })
        }
    }
}

/// The answer [`Loaded::answer`] gives for `results`, rows capped at `limit`, each term as `term` gives it.
pub(crate) fn render(results: QueryResults<'_>, limit: usize, term: impl Fn(&Term) -> Value) -> anyhow::Result<Value> {
    let out = match results {
        QueryResults::Solutions(sol) => {
            let vars: Vec<String> = sol.variables().iter().map(|v| v.as_str().to_string()).collect();
            let mut rows = Vec::new();
            let mut truncated = false;
            for row in sol {
                if rows.len() >= limit {
                    truncated = true;
                    break;
                }
                let row = row.map_err(|e| anyhow::anyhow!("evaluation: {}", e))?;
                let mut m = serde_json::Map::new();
                for (v, t) in row.iter() {
                    m.insert(v.as_str().to_string(), term(t));
                }
                rows.push(Value::Object(m));
            }
            json!({ "kind": "select", "vars": vars, "rows": rows, "truncated": truncated })
        }
        QueryResults::Boolean(b) => json!({ "kind": "ask", "boolean": b }),
        QueryResults::Graph(triples) => {
            let mut rows = Vec::new();
            let mut truncated = false;
            for tr in triples {
                if rows.len() >= limit {
                    truncated = true;
                    break;
                }
                let tr = tr.map_err(|e| anyhow::anyhow!("evaluation: {}", e))?;
                rows.push(json!({
                    "s": term(&Term::from(tr.subject.clone())),
                    "p": term(&Term::from(tr.predicate.clone())),
                    "o": term(&tr.object),
                }));
            }
            json!({ "kind": "graph", "vars": ["s", "p", "o"], "rows": rows, "truncated": truncated })
        }
    };
    Ok(out)
}

/// A build's files that load into the store: its `graph.nt`, then each of
/// [`BESIDE_GRAPH`] that is there.
fn build_files(graph_nt: &Path) -> Vec<PathBuf> {
    std::iter::once(graph_nt.to_path_buf())
        .chain(BESIDE_GRAPH.iter().map(|name| graph_nt.with_file_name(name)).filter(|p| p.is_file()))
        .collect()
}

/// The sha256 of `path` its build recorded after checking every line, from
/// the `build-meta.json` beside it; `None` when there is no such record.
fn checked_record(path: &Path) -> Option<String> {
    let key = match path.file_name()?.to_str()? {
        "graph.nt" => "graph_sha256",
        "complexity.nt" => "complexity_sha256",
        "narratives.jsonl" => "narratives_sha256",
        _ => return None,
    };
    let meta: Value = serde_json::from_slice(&std::fs::read(path.with_file_name("build-meta.json")).ok()?).ok()?;
    if meta["ntriples_checked"] != true {
        return None;
    }
    meta[key].as_str().map(str::to_owned)
}

/// Stream `path` into `store`. With `record` (the sha256 its build wrote
/// after checking every line) it is read unchecked and hashed on the way in:
/// `None` when the bytes were not those. Without, it is read checked: the
/// lines that are not N-Triples are left out, and returned (0-based).
fn read_into(store: &Store, path: &Path, graph: Option<NamedNode>, record: Option<&str>) -> anyhow::Result<Option<BTreeSet<u64>>> {
    if is_lines(path) {
        return read_lines_from(store, &std::fs::read(path)?, graph, record);
    }
    read_from(store, BufReader::with_capacity(1 << 20, File::open(path)?), graph, record)
}

/// [`read_into`] of N-Triples from any reader.
fn read_from(store: &Store, from: impl Read, graph: Option<NamedNode>, record: Option<&str>) -> anyhow::Result<Option<BTreeSet<u64>>> {
    let mut parser = RdfParser::from_format(RdfFormat::NTriples);
    if let Some(g) = graph {
        parser = parser.with_default_graph(g);
    }
    if record.is_some() {
        parser = parser.lenient();
    }
    #[derive(Default)]
    struct Refused {
        errors: usize,
        lines: BTreeSet<u64>,
        at: ErrorLines,
    }
    let refused = Arc::new(Mutex::new(Refused::default()));
    let found = Arc::clone(&refused);
    let mut loader = bulk_loader(store).on_parse_error(move |e| match e {
        RdfParseError::Syntax(e) => {
            let mut r = found.lock().expect("refused lines");
            r.errors += 1;
            if let Some(line) = e.location().and_then(|at| r.at.line(&at)) {
                r.lines.insert(line);
            }
            Ok(())
        }
        e => Err(e),
    });
    let mut reader = Hashed { inner: from, sha: record.map(|_| Sha256::new()) };
    loader.load_from_reader(parser, &mut reader)?;
    let refused = std::mem::take(&mut *refused.lock().expect("refused lines"));
    if let (Some(want), Some(sha)) = (record, reader.sha.take()) {
        let got: String = sha.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if got != want || refused.errors > 0 {
            return Ok(None);
        }
    }
    loader.commit()?;
    Ok(Some(refused.lines))
}

/// Quads held at once while loading. Left to itself, oxigraph's bulk loader reserves room for a million whatever the
/// input, about 160 MiB in WebAssembly, whose memory never shrinks. Into the memory store a batch is only a buffer,
/// each quad inserted in turn, so its size changes no answer.
const LOAD_BATCH_QUADS: usize = 10_000;

/// A bulk loader into `store` that holds [`LOAD_BATCH_QUADS`] at a time. oxigraph divides its batch among the threads
/// it would use; one thread keeps the batch the same on every machine, and the memory store loads on one anyway.
fn bulk_loader(store: &Store) -> BulkLoader<'_> {
    store.bulk_loader().with_num_threads(1).with_max_memory_size_in_megabytes(LOAD_BATCH_QUADS / 1000)
}

/// Whether a file holds JSON-LD lines (narratives) rather than N-Triples.
fn is_lines(path: &Path) -> bool {
    path.extension().is_some_and(|e| e == "jsonl")
}

/// Load a narratives file's bytes into `store` through the narratives line
/// parser, its lines parsed in parallel. With `record` its bytes must hash to it and
/// every line must parse, else `None` (it is read again, checked). Without,
/// the lines that do not parse are left out, and returned (0-based).
fn read_lines_from(store: &Store, bytes: &[u8], graph: Option<NamedNode>, record: Option<&str>) -> anyhow::Result<Option<BTreeSet<u64>>> {
    use rayon::prelude::*;
    if let Some(want) = record {
        let got: String = Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect();
        if got != want {
            return Ok(None);
        }
    }
    let text = String::from_utf8_lossy(bytes);
    let lines: Vec<&str> = text.lines().collect();
    let parsed: Vec<Option<Vec<oxigraph::model::Quad>>> = lines.par_iter().map(|l| crate::narratives::parse_line(l).ok()).collect();
    let mut refused = BTreeSet::new();
    let mut quads = Vec::new();
    for (i, q) in parsed.into_iter().enumerate() {
        match q {
            Some(q) => quads.extend(q),
            None if record.is_some() => return Ok(None),
            None => {
                refused.insert(i as u64);
            }
        }
    }
    if let Some(g) = graph {
        for q in &mut quads {
            q.graph_name = g.clone().into();
        }
    }
    let mut loader = bulk_loader(store);
    loader.load_quads(quads)?;
    loader.commit()?;
    Ok(Some(refused))
}

/// A reader that hashes what passes through it, when asked to.
struct Hashed<R> {
    inner: R,
    sha: Option<Sha256>,
}

impl<R: Read> Read for Hashed<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let n = self.inner.read(buf)?;
        if let Some(sha) = &mut self.sha {
            sha.update(&buf[..n]);
        }
        Ok(n)
    }
}

/// Read the graphs line by line, without the lines in the skip sets: the
/// delta when there is a baseline (its `b` is the current build's index),
/// else the current build's label/type index alone.
fn index(current: &Path, baseline: Option<&Path>, skip_cur: &BTreeSet<u64>, skip_base: &BTreeSet<u64>) -> anyhow::Result<(Option<Analysis>, Option<Graph>)> {
    let mut cur = FileLines::open(current, skip_cur)?;
    let index = match baseline {
        None => (None, Some(Graph::from_lines(&mut cur))),
        Some(b) => {
            let mut base = FileLines::open(b, skip_base)?;
            let delta = diff::analyze_lines(&mut base, &mut cur);
            base.done()?;
            (Some(delta), None)
        }
    };
    cur.done()?;
    Ok(index)
}

/// A file's lines as they are needed, without the 0-based lines in `skip`.
/// A read error ends them; [`FileLines::done`] returns it.
struct FileLines<'a> {
    path: PathBuf,
    lines: std::io::Lines<Box<dyn BufRead + 'a>>,
    at: u64,
    skip: &'a BTreeSet<u64>,
    error: Option<std::io::Error>,
}

impl<'a> FileLines<'a> {
    fn open(path: &Path, skip: &'a BTreeSet<u64>) -> anyhow::Result<FileLines<'a>> {
        let file = File::open(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        let reader: Box<dyn BufRead> = Box::new(BufReader::with_capacity(1 << 20, file));
        Ok(FileLines { path: path.to_path_buf(), lines: reader.lines(), at: 0, skip, error: None })
    }

    /// The lines of a file given as bytes, named `name` in an error.
    fn of_bytes(name: &str, bytes: &'a [u8], skip: &'a BTreeSet<u64>) -> FileLines<'a> {
        let reader: Box<dyn BufRead + 'a> = Box::new(bytes);
        FileLines { path: PathBuf::from(name), lines: reader.lines(), at: 0, skip, error: None }
    }

    fn done(self) -> anyhow::Result<()> {
        match self.error {
            Some(e) => Err(anyhow::anyhow!("{}: {e}", self.path.display())),
            None => Ok(()),
        }
    }
}

impl Iterator for FileLines<'_> {
    type Item = String;
    fn next(&mut self) -> Option<String> {
        loop {
            let line = match self.lines.next()? {
                Ok(line) => line,
                Err(e) => {
                    self.error = Some(e);
                    return None;
                }
            };
            self.at += 1;
            if !self.skip.contains(&(self.at - 1)) {
                return Some(line);
            }
        }
    }
}

/// The last segment of an IRI (after `#`, else after `/`).
pub fn local_name(iri: &str) -> &str {
    let t = iri.trim_end_matches(['/', '#']);
    t.rsplit(['#', '/']).next().filter(|s| !s.is_empty()).unwrap_or(t)
}

/// `cx:Foo` → full IRI (only the prefixes ontosys emits).
pub fn expand(c: &str) -> String {
    for (short, ns) in [
        ("cx:", "https://ontosys.io/ns/c#"),
        ("rdf:", "http://www.w3.org/1999/02/22-rdf-syntax-ns#"),
        ("rdfs:", "http://www.w3.org/2000/01/rdf-schema#"),
        ("owl:", "http://www.w3.org/2002/07/owl#"),
    ] {
        if let Some(local) = c.strip_prefix(short) {
            return format!("{}{}", ns, local);
        }
    }
    c.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(dir: &Path, depth: u8) -> std::path::PathBuf {
        std::fs::create_dir_all(dir).unwrap();
        std::fs::write(dir.join("graph.nt"), "<urn:f> <http://www.w3.org/2000/01/rdf-schema#label> \"f\" .\n").unwrap();
        std::fs::write(
            dir.join("complexity.nt"),
            format!("<urn:f> <https://ontosys.io/ns/code#transitiveLoopDepth> \"{depth}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n"),
        )
        .unwrap();
        dir.join("graph.nt")
    }

    fn depths(l: &Loaded, query: &str) -> Vec<String> {
        let r = l.sparql(query, 10).unwrap();
        r["rows"].as_array().unwrap().iter().map(|row| row["d"]["value"].as_str().unwrap().to_string()).collect()
    }

    fn sha(bytes: &[u8]) -> String {
        use sha2::{Digest, Sha256};
        Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
    }

    /// A build as ontosys writes it: its build-meta.json records both files'
    /// hashes, and says the build checked them when `checked` (0.19 did not).
    fn recorded(dir: &Path, depth: u8, checked: bool) -> std::path::PathBuf {
        let graph = build(dir, depth);
        let mut meta = json!({
            "graph_sha256": sha(&std::fs::read(&graph).unwrap()),
            "complexity_sha256": sha(&std::fs::read(dir.join("complexity.nt")).unwrap()),
        });
        if checked {
            meta["ntriples_checked"] = json!(true);
        }
        std::fs::write(dir.join("build-meta.json"), meta.to_string()).unwrap();
        graph
    }

    fn bases(l: &Loaded) -> Vec<(String, Basis)> {
        l.reads.iter().map(|r| (r.path.file_name().unwrap().to_string_lossy().into_owned(), r.basis)).collect()
    }

    fn pairs(v: &[(&str, Basis)]) -> Vec<(String, Basis)> {
        v.iter().map(|(n, b)| (n.to_string(), *b)).collect()
    }

    #[test]
    fn files_whose_bytes_match_a_checked_record_are_read_unchecked() {
        let tmp = tempfile::tempdir().unwrap();
        let l = Loaded::load(&recorded(&tmp.path().join("b"), 3, true), None).unwrap();
        assert_eq!(bases(&l), pairs(&[("graph.nt", Basis::Verified), ("complexity.nt", Basis::Verified)]));
        let p = "<https://ontosys.io/ns/code#transitiveLoopDepth>";
        assert_eq!(depths(&l, &format!("SELECT ?d WHERE {{ <urn:f> {p} ?d }}")), ["3"]);
    }

    /// No record, or one from a build that did not check its lines (0.19).
    #[test]
    fn files_without_a_checked_record_are_read_checked() {
        let tmp = tempfile::tempdir().unwrap();
        for graph in [build(&tmp.path().join("bare"), 1), recorded(&tmp.path().join("old"), 1, false)] {
            let l = Loaded::load(&graph, None).unwrap();
            assert_eq!(bases(&l), pairs(&[("graph.nt", Basis::Unrecorded), ("complexity.nt", Basis::Unrecorded)]));
        }
    }

    /// A file changed after its build recorded it is read checked: its line
    /// that is not N-Triples stays out of the store and out of the index.
    #[test]
    fn a_file_changed_after_its_record_is_read_checked() {
        let tmp = tempfile::tempdir().unwrap();
        let graph = recorded(&tmp.path().join("b"), 1, true);
        let mut text = std::fs::read_to_string(&graph).unwrap();
        text.push_str("<http://e/a b> <http://www.w3.org/2000/01/rdf-schema#label> \"bad\" .\n");
        std::fs::write(&graph, text).unwrap();
        let l = Loaded::load(&graph, None).unwrap();
        assert_eq!(bases(&l), pairs(&[("graph.nt", Basis::Changed), ("complexity.nt", Basis::Verified)]));
        assert_eq!((l.reads[0].skipped, l.skipped_lines), (1, 1));
        let r = l.sparql("SELECT ?s WHERE { ?s <http://www.w3.org/2000/01/rdf-schema#label> \"bad\" }", 10).unwrap();
        assert_eq!(r["rows"].as_array().unwrap().len(), 0, "{r}");
        assert!(!l.cur().labels.contains_key("<http://e/a b>"));
        assert_eq!(l.triples_current, 1);
    }

    fn sorted(lines: &[&str]) -> String {
        let mut v = lines.to_vec();
        v.sort();
        v.iter().map(|l| format!("{l}\n")).collect()
    }

    const TYPE: &str = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
    const LABEL: &str = "<http://www.w3.org/2000/01/rdf-schema#label>";
    const FUNCTION: &str = "<http://codeontology.org/ontology/Function>";

    fn graph_of(name: &str, label: &str, hash: &str, file: &str, calls: Option<&str>) -> Vec<String> {
        let mut v = vec![
            format!("<http://e/{name}> {TYPE} {FUNCTION} ."),
            format!("<http://e/{name}> {LABEL} \"{label}\" ."),
            format!("<http://e/{name}> <https://ontosys.io/ns/code#definitionSha256> \"{hash}\" ."),
            format!("<http://e/{name}> <http://example.org/code/filePath> \"{file}\" ."),
            format!("<http://e/{name}> <http://example.org/code/startLine> \"3\"^^<http://www.w3.org/2001/XMLSchema#integer> ."),
        ];
        if let Some(c) = calls {
            v.push(format!("<http://e/{name}> <https://ontosys.io/ns/code#calls> <http://e/{c}> ."));
        }
        v
    }

    fn write_graph(dir: &Path, lines: &[String]) -> (std::path::PathBuf, String) {
        std::fs::create_dir_all(dir).unwrap();
        let text = sorted(&lines.iter().map(String::as_str).collect::<Vec<_>>());
        std::fs::write(dir.join("graph.nt"), &text).unwrap();
        (dir.join("graph.nt"), text)
    }

    /// Read from the file, the index is the one `Graph::load` builds from its text.
    #[test]
    fn the_index_is_the_one_graph_load_builds_from_the_text() {
        let tmp = tempfile::tempdir().unwrap();
        let lines = [graph_of("f1", "one", "h1", "a.py", None), graph_of("f2", "two", "h2", "a.py", Some("f1"))].concat();
        let (graph, text) = write_graph(&tmp.path().join("b"), &lines);
        let l = Loaded::load(&graph, None).unwrap();
        assert_eq!(l.cur(), &Graph::load(&text));
        assert_eq!(l.triples_current, 11);
    }

    /// Read from the files, the delta is the one `diff::analyze` computes from the texts.
    #[test]
    fn a_baseline_delta_is_the_one_analyze_computes_from_the_texts() {
        let tmp = tempfile::tempdir().unwrap();
        let old = [graph_of("f1", "one", "h1", "a.py", None), graph_of("f2", "two", "h2", "a.py", Some("f1"))].concat();
        let new = [
            graph_of("g1", "one", "h1", "b.py", None),
            graph_of("f2", "two", "h9", "a.py", Some("g1")),
            graph_of("f3", "three", "h3", "a.py", None),
        ]
        .concat();
        let (base, old_text) = write_graph(&tmp.path().join("old"), &old);
        let (cur, new_text) = write_graph(&tmp.path().join("new"), &new);
        let l = Loaded::load(&cur, Some(&base)).unwrap();
        let got = l.analysis.as_ref().unwrap();
        let want = diff::analyze(&old_text, &new_text);
        assert_eq!((&got.a, &got.b, &got.diffs), (&want.a, &want.b, &want.diffs));
        assert_eq!((&got.added, &got.removed, &got.changed), (&want.added, &want.removed, &want.changed));
        assert_eq!((&got.moves, &got.shifted), (&want.moves, &want.shifted));
        assert_eq!(got.moves.len(), 1, "f1 moved to b.py as g1: {:?}", got.moves);
    }

    /// A baseline's files beside its graph load into the baseline graph, the
    /// current build's into the default one.
    #[test]
    fn each_build_loads_with_its_own_complexity() {
        let tmp = tempfile::tempdir().unwrap();
        let cur = build(&tmp.path().join("new"), 2);
        let base = build(&tmp.path().join("old"), 1);
        let l = Loaded::load(&cur, Some(&base)).unwrap();
        let p = "<https://ontosys.io/ns/code#transitiveLoopDepth>";
        assert_eq!(depths(&l, &format!("SELECT ?d WHERE {{ <urn:f> {p} ?d }}")), ["2"]);
        assert_eq!(depths(&l, &format!("SELECT ?d WHERE {{ GRAPH <{BASELINE}> {{ <urn:f> {p} ?d }} }}")), ["1"]);
    }

    /// A build's files, by name, as the bytes a reader without a folder holds.
    fn bytes_of(dir: &Path) -> Vec<(String, Vec<u8>)> {
        ["narratives.jsonl", "build.nt", "complexity.nt", "graph.nt"]
            .iter()
            .filter_map(|n| std::fs::read(dir.join(n)).ok().map(|b| (n.to_string(), b)))
            .collect()
    }

    fn named(files: &[(String, Vec<u8>)]) -> Vec<(&str, &[u8])> {
        files.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect()
    }

    const QUERIES: [&str; 4] = [
        "SELECT ?s ?p ?o WHERE { ?s ?p ?o } ORDER BY ?s ?p ?o",
        "SELECT ?f ?d WHERE { ?f <https://ontosys.io/ns/code#transitiveLoopDepth> ?d } ORDER BY ?f",
        "ASK { <http://e/f2> <https://ontosys.io/ns/code#calls> <http://e/f1> }",
        "CONSTRUCT { ?s <urn:named> ?l } WHERE { ?s <http://www.w3.org/2000/01/rdf-schema#label> ?l }",
    ];

    /// Given as bytes, in any order, a build's files answer as they do read
    /// from its folder: the same rows, the same labels, read checked, with no
    /// time in the answer.
    #[test]
    fn from_bytes_answers_as_load_does() {
        let tmp = tempfile::tempdir().unwrap();
        let lines = [graph_of("f1", "one", "h1", "a.py", None), graph_of("f2", "two", "h2", "a.py", Some("f1"))].concat();
        let (graph, text) = write_graph(&tmp.path().join("b"), &lines);
        let depth = "<http://e/f1> <https://ontosys.io/ns/code#transitiveLoopDepth> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n";
        std::fs::write(graph.with_file_name("complexity.nt"), depth).unwrap();
        let line = "{\"@context\":\"https://ontosys.io/ns/narratives.jsonld\",\"type\":\"Comment\",\"id\":\"urn:c\",\"text\":\"t\"}\n";
        std::fs::write(graph.with_file_name("narratives.jsonl"), line).unwrap();
        let files = bytes_of(graph.parent().unwrap());
        let mem = Loaded::from_bytes(&named(&files)).unwrap();
        let disk = Loaded::load(&graph, None).unwrap();
        assert_eq!(mem.cur(), &Graph::load(&text));
        assert_eq!((mem.triples_current, mem.triples_baseline, mem.skipped_lines), (disk.triples_current, 0, 0));
        let read = [("graph.nt", Basis::Unrecorded), ("complexity.nt", Basis::Unrecorded), ("narratives.jsonl", Basis::Unrecorded)];
        assert_eq!(bases(&mem), pairs(&read));
        for q in QUERIES {
            let (got, mut want) = (mem.answer(q, 100).unwrap(), disk.sparql(q, 100).unwrap());
            assert!(got.get("elapsed_ms").is_none(), "{got}");
            want.as_object_mut().unwrap().remove("elapsed_ms");
            assert_eq!(got, want, "{q}");
        }
        assert_eq!(mem.answer(QUERIES[0], 2).unwrap()["truncated"], json!(true));
    }

    /// A line that is not N-Triples stays out of the store and the index, and
    /// is counted, as `load` leaves it out of a file no record vouches for.
    #[test]
    fn from_bytes_leaves_out_lines_that_are_not_n_triples() {
        let text = format!("<urn:f> {LABEL} \"f\" .\n<http://e/a b> {LABEL} \"bad\" .\n<urn:g> {LABEL} \"g\" .\n");
        let l = Loaded::from_bytes(&[("graph.nt", text.as_bytes())]).unwrap();
        assert_eq!((l.reads[0].skipped, l.skipped_lines, l.triples_current), (1, 1, 2));
        assert!(!l.cur().labels.contains_key("<http://e/a b>"));
        assert_eq!(l.answer(&format!("SELECT ?s WHERE {{ ?s {LABEL} ?l }} ORDER BY ?s"), 10).unwrap()["rows"].as_array().unwrap().len(), 2);
        assert_eq!(l.notes(), ["graph.nt: left out 1 lines that are not valid N-Triples"]);
    }

    /// Only a build's own files are read, and never without its graph.
    #[test]
    fn from_bytes_reads_a_builds_files_only() {
        let nt = format!("<urn:f> {LABEL} \"f\" .\n");
        let e = Loaded::from_bytes(&[("graph.nt", nt.as_bytes()), ("docs.json", b"{}")]).err().unwrap();
        assert_eq!(e.to_string(), "docs.json: not a file of a build (graph.nt, complexity.nt, build.nt, narratives.jsonl)");
        let e = Loaded::from_bytes(&[("complexity.nt", nt.as_bytes())]).err().unwrap();
        assert_eq!(e.to_string(), "graph.nt is missing");
        let e = Loaded::from_bytes(&[("graph.nt", nt.as_bytes()), ("graph.nt", nt.as_bytes())]).err().unwrap();
        assert_eq!(e.to_string(), "graph.nt is given twice");
    }

    /// Narratives load beside their graph too, a baseline's into its graph.
    #[test]
    fn each_build_loads_with_its_own_narratives() {
        let tmp = tempfile::tempdir().unwrap();
        let (cur, base) = (build(&tmp.path().join("new"), 2), build(&tmp.path().join("old"), 1));
        for (graph, text) in [(&cur, "new"), (&base, "old")] {
            let line = format!("{{\"@context\":\"https://ontosys.io/ns/narratives.jsonld\",\"type\":\"Comment\",\"id\":\"urn:c\",\"text\":\"{text}\"}}\n");
            std::fs::write(graph.with_file_name("narratives.jsonl"), line).unwrap();
        }
        let l = Loaded::load(&cur, Some(&base)).unwrap();
        let p = "<https://ontosys.io/ns/code#text>";
        assert_eq!(depths(&l, &format!("SELECT ?d WHERE {{ <urn:c> {p} ?d }}")), ["new"]);
        assert_eq!(depths(&l, &format!("SELECT ?d WHERE {{ GRAPH <{BASELINE}> {{ <urn:c> {p} ?d }} }}")), ["old"]);
    }
}
