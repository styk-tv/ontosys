//! A doc comment that docs.json links to an entity names a node of graph.nt:
//! the graph's own IRI, and the definition the comment sits on, even inside a
//! struct, an impl or a class.

mod common;

use std::collections::HashSet;

const LIB: &str = "pub struct Engine {
    /// How many runs so far.
    pub runs: u32,
}

impl Engine {
    /// Run once.
    pub fn run(&mut self) {}
}

/// The next one.
pub fn next() {}
";

const APP: &str = "/** Adds two numbers. */
export function add(a: number, b: number): number {
    return a + b;
}

export class Counter {
    /** Count one more. */
    increment(): void {}
}
";

fn subjects(nt: &str) -> HashSet<&str> {
    nt.lines()
        .filter_map(|l| l.split(' ').next())
        .map(|s| s.trim_start_matches('<').trim_end_matches('>'))
        .collect()
}

/// The `rdfs:label` the graph gives `iri`.
fn label<'a>(nt: &'a str, iri: &str) -> Option<&'a str> {
    let head = format!("<{iri}> <http://www.w3.org/2000/01/rdf-schema#label> \"");
    nt.lines().find_map(|l| l.strip_prefix(head.as_str())).map(|rest| rest.trim_end_matches("\" ."))
}

/// Each comment of docs.json that names an entity: (file, text, IRI).
fn linked(docs: &serde_json::Value) -> Vec<(String, String, String)> {
    let mut out = Vec::new();
    for (file, entry) in docs["files"].as_object().unwrap() {
        for c in entry["comments"].as_array().unwrap() {
            if let Some(iri) = c["entity_iri"].as_str() {
                out.push((file.clone(), c["text"].as_str().unwrap().to_string(), iri.to_string()));
            }
        }
    }
    out
}

/// One build for every test here: graph.nt and docs.json.
fn built() -> &'static (String, serde_json::Value) {
    static BUILT: std::sync::OnceLock<(String, serde_json::Value)> = std::sync::OnceLock::new();
    BUILT.get_or_init(|| {
        let data = common::build("docs-links", &[("src/lib.rs", LIB), ("web/app.ts", APP)]);
        let nt = common::read(&data, "graph.nt");
        let docs = serde_json::from_str(&common::read(&data, "docs.json")).unwrap();
        (nt, docs)
    })
}

#[test]
fn every_entity_iri_in_docs_json_is_a_node_of_the_graph() {
    let (nt, docs) = built();
    let nodes = subjects(nt);
    let links = linked(docs);
    assert_eq!(links.len(), 5, "{links:#?}");
    for (file, text, iri) in &links {
        assert!(nodes.contains(iri.as_str()), "{file}: {text:?} names {iri}, which is no node of graph.nt");
    }
}

#[test]
fn a_doc_inside_a_struct_an_impl_or_a_class_names_that_definition() {
    let (nt, docs) = built();
    let links = linked(docs);
    let names = |wanted: &str| {
        let (_, _, iri) = links.iter().find(|(_, text, _)| text == wanted).unwrap_or_else(|| panic!("{wanted:?} is not linked: {links:#?}"));
        label(nt, iri).map(str::to_string)
    };
    assert_eq!(names("How many runs so far.").as_deref(), Some("runs"), "a field's doc");
    assert_eq!(names("Run once.").as_deref(), Some("run"), "an impl method's doc");
    assert_eq!(names("The next one.").as_deref(), Some("next"));
    assert_eq!(names("Adds two numbers.").as_deref(), Some("add"));
    assert_eq!(names("Count one more.").as_deref(), Some("increment"), "a class method's doc");
}
