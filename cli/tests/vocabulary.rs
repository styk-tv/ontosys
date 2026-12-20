//! A build of every language is one connected whole, every term it uses is
//! declared by the ontology files the build writes beside its graph, and the
//! graph carries none of those declarations itself.

mod common;
use common::{every_language, read};

#[test]
fn every_term_a_build_uses_is_declared() {
    let data = every_language("terms");
    let ontologies: Vec<String> = ["code.ttl", "c.ttl", "structure.ttl", "narratives.ttl"].iter().map(|f| read(&data, f)).collect();
    for (f, text) in ["code.ttl", "c.ttl", "structure.ttl", "narratives.ttl"].iter().zip(&ontologies) {
        assert!(!text.is_empty(), "{f} is not written beside the graph");
    }
    let graphs = [read(&data, "graph.nt"), read(&data, "complexity.nt"), read(&data, "build.nt")];
    assert!(!graphs[2].is_empty(), "no build.nt");
    let missing = ontosys::ontology::declared::undeclared(
        &graphs.iter().map(String::as_str).collect::<Vec<_>>(),
        &ontologies.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    assert!(missing.is_empty(), "{} undeclared:\n{}", missing.len(), missing.iter().cloned().collect::<Vec<_>>().join("\n"));
}

#[test]
fn the_graph_carries_no_vocabulary_declarations() {
    let data = every_language("decls");
    let nt = read(&data, "graph.nt");
    let declarations: Vec<&str> = nt.lines().filter(|l| l.contains("> <http://www.w3.org/2002/07/owl#")).collect();
    assert!(declarations.is_empty(), "{} declarations, e.g. {}", declarations.len(), declarations[0]);
}

#[test]
fn every_language_builds_one_connected_graph() {
    let data = every_language("closed");
    let texts = ["graph.nt", "complexity.nt", "build.nt"].map(|f| read(&data, f));
    let c = ontosys::closure::check(&texts.iter().map(String::as_str).collect::<Vec<_>>());
    assert!(c.nodes > 150, "{} nodes", c.nodes);
    assert!(c.islands.is_empty(), "{} islands: {:#?}", c.island_nodes(), c.islands);
    let meta: serde_json::Value = serde_json::from_str(&read(&data, "build-meta.json")).unwrap();
    assert_eq!(meta["closure"]["island_nodes"], 0);
}
