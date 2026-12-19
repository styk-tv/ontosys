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

use super::diff::{self, Analysis, Graph};
use oxigraph::io::{RdfFormat, RdfParseError, RdfParser};
use oxigraph::model::{NamedNode, Term};
use oxigraph::sparql::{QueryResults, SparqlEvaluator};
use oxigraph::store::Store;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Instant;

pub const BASELINE: &str = "urn:ontosys:baseline";

pub struct Loaded {
    pub store: Store,
    /// Present when a baseline was loaded: `a` = baseline, `b` = current.
    pub analysis: Option<Analysis>,
    current_only: Option<Graph>,
    pub triples_current: usize,
    pub triples_baseline: usize,
    /// Lines that were not valid N-Triples and were left out (both builds).
    pub skipped_lines: usize,
    pub load_ms: u128,
}

fn key(iri: &str) -> String {
    format!("<{}>", iri)
}

/// The files of a build that load beside its `graph.nt`, each when present:
/// one store answers questions that join the code, its complexity and the
/// build node.
pub const BESIDE_GRAPH: [&str; 2] = ["complexity.nt", "build.nt"];

impl Loaded {
    /// Load a build's `graph.nt` (and [`BESIDE_GRAPH`] from its folder) as the
    /// default graph, and a baseline's into [`BASELINE`]. Labels, types and
    /// the entity delta come from the two `graph.nt` files alone.
    pub fn load(current_nt: &Path, baseline_nt: Option<&Path>) -> anyhow::Result<Loaded> {
        let t = Instant::now();
        let store = Store::new()?;
        let (cur_text, mut skipped_lines) = load_lenient(&store, std::fs::read_to_string(current_nt)?, None)?;
        skipped_lines += load_beside(&store, current_nt, None)?;

        let (analysis, current_only) = match baseline_nt {
            Some(b) => {
                let (base_text, skipped) = load_lenient(&store, std::fs::read_to_string(b)?, Some(NamedNode::new(BASELINE)?))?;
                skipped_lines += skipped + load_beside(&store, b, Some(NamedNode::new(BASELINE)?))?;
                (Some(diff::analyze(&base_text, &cur_text)), None)
            }
            None => (None, Some(Graph::load(&cur_text))),
        };

        let mut loaded = Loaded {
            store,
            analysis,
            current_only,
            triples_current: 0,
            triples_baseline: 0,
            skipped_lines,
            load_ms: 0,
        };
        loaded.triples_current = loaded.cur().triples;
        loaded.triples_baseline = loaded.base().map_or(0, |g| g.triples);
        loaded.load_ms = t.elapsed().as_millis();
        Ok(loaded)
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
        match t {
            Term::NamedNode(n) => {
                let k = key(n.as_str());
                let g = if self.cur().labels.contains_key(&k) { self.cur() } else { self.base().unwrap_or(self.cur()) };
                let label = g.labels.get(&k).cloned();
                json!({ "type": "iri", "value": n.as_str(), "label": label, "short": diff::compact(&k) })
            }
            Term::BlankNode(b) => json!({ "type": "bnode", "value": b.as_str() }),
            Term::Literal(l) => json!({
                "type": "literal",
                "value": l.value(),
                "datatype": l.datatype().as_str(),
                "lang": l.language(),
            }),
            #[allow(unreachable_patterns)]
            _ => json!({ "type": "other", "value": t.to_string() }),
        }
    }

    /// Run a read-only SPARQL query; rows are capped at `limit` (`truncated` says so).
    pub fn sparql(&self, query: &str, limit: usize) -> anyhow::Result<Value> {
        let t = Instant::now();
        let prepared = SparqlEvaluator::new().parse_query(query).map_err(|e| anyhow::anyhow!("syntax: {}", e))?;
        let results = prepared.on_store(&self.store).execute().map_err(|e| anyhow::anyhow!("evaluation: {}", e))?;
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
                    for (v, term) in row.iter() {
                        m.insert(v.as_str().to_string(), self.term_json(term));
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
                        "s": self.term_json(&Term::from(tr.subject.clone())),
                        "p": self.term_json(&Term::from(tr.predicate.clone())),
                        "o": self.term_json(&tr.object),
                    }));
                }
                json!({ "kind": "graph", "vars": ["s", "p", "o"], "rows": rows, "truncated": truncated })
            }
        };
        let mut out = out;
        out["elapsed_ms"] = json!(t.elapsed().as_millis());
        Ok(out)
    }
}

/// Bulk-load N-Triples into `store`, leaving out lines that are not valid
/// N-Triples instead of refusing the file (the parser resumes at the next line).
/// Returns the text the label/type index should read — without the skipped
/// lines, so it describes exactly what the store holds — and how many were skipped.
/// Load the files beside `graph_nt` that exist; returns the lines skipped.
fn load_beside(store: &Store, graph_nt: &Path, graph: Option<NamedNode>) -> anyhow::Result<usize> {
    let mut skipped = 0;
    for name in BESIDE_GRAPH {
        let path = graph_nt.with_file_name(name);
        if path.is_file() {
            skipped += load_lenient(store, std::fs::read_to_string(&path)?, graph.clone())?.1;
        }
    }
    Ok(skipped)
}

fn load_lenient(store: &Store, text: String, graph: Option<NamedNode>) -> anyhow::Result<(String, usize)> {
    // Checked parsing: an IRI the store accepted but the API would refuse
    // (spaces, brackets) is skipped here rather than failing on selection.
    let parser = || {
        let p = RdfParser::from_format(RdfFormat::NTriples);
        match &graph {
            Some(g) => p.with_default_graph(g.clone()),
            None => p,
        }
    };
    let errors = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&errors);
    let mut loader = store.bulk_loader().on_parse_error(move |e| match e {
        RdfParseError::Syntax(_) => {
            counter.fetch_add(1, Ordering::Relaxed);
            Ok(())
        }
        e => Err(e),
    });
    loader.load_from_slice(parser(), text.as_bytes())?;
    loader.commit()?;
    if errors.load(Ordering::Relaxed) == 0 {
        return Ok((text, 0));
    }
    // Rare path: find the exact lines once, so the index skips the same ones.
    let bad: BTreeSet<u64> = parser()
        .for_slice(text.as_bytes())
        .filter_map(|r| r.err().and_then(|e| e.location()).map(|l| l.start.line))
        .collect();
    let clean: Vec<&str> = text.lines().enumerate().filter(|(i, _)| !bad.contains(&(*i as u64))).map(|(_, l)| l).collect();
    Ok((clean.join("\n") + "\n", bad.len()))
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
}
