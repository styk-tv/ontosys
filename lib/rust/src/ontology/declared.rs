//! # Declared terms
//!
//! Whether every term a build uses is declared by the ontology files ontosys
//! ships. A term is used when a triple has it as its predicate, as the class
//! of an `rdf:type`, or as an object in one of ontosys' vocabulary namespaces
//! (a growth class, a reason kind). It is declared when an ontology file gives
//! it a type. W3C terms (`rdf:`, `rdfs:`, `owl:`, `xsd:`) need no declaration.

use super::{CO, CODE, CX, DOAP, OC};

/// The ontology files ontosys ships, by the name a build writes each under
/// beside its graph: together they declare every term a build uses.
pub const ONTOLOGY_FILES: [(&str, &str); 3] = [
    ("code.ttl", include_str!("../../ontology/code.ttl")),
    ("c.ttl", include_str!("../../ontology/c.ttl")),
    ("structure.ttl", include_str!("../../ontology/structure.ttl")),
];
use oxigraph::io::{RdfFormat, RdfParser};
use oxigraph::model::NamedOrBlankNode;
use std::collections::{BTreeSet, HashSet};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const W3C: &str = "http://www.w3.org/";

/// The terms the N-Triples `graphs` use that the Turtle `ontologies` do not
/// declare. An ontology file that does not parse panics: it ships with ontosys.
pub fn undeclared(graphs: &[&str], ontologies: &[&str]) -> BTreeSet<String> {
    let mut declared: HashSet<String> = HashSet::new();
    for ttl in ontologies {
        for q in RdfParser::from_format(RdfFormat::Turtle).for_slice(ttl.as_bytes()) {
            let q = q.expect("a shipped ontology file parses");
            if let (RDF_TYPE, NamedOrBlankNode::NamedNode(s)) = (q.predicate.as_str(), &q.subject) {
                declared.insert(s.as_str().to_string());
            }
        }
    }
    let vocabulary = [&CO, &CODE, &CX, &DOAP, &OC];
    let is_term = |iri: &str| vocabulary.iter().any(|ns| iri.starts_with(ns.prefix()));
    let mut used: BTreeSet<&str> = BTreeSet::new();
    for text in graphs {
        for line in text.lines() {
            // subject (an IRI or a blank node: no spaces in either), predicate, object
            let Some((_, rest)) = line.split_once(' ') else { continue };
            let Some((p, object)) = rest.strip_prefix('<').and_then(|r| r.split_once("> ")) else { continue };
            if !p.starts_with(W3C) {
                used.insert(p);
            }
            if let Some((o, _)) = object.strip_prefix('<').and_then(|o| o.split_once('>')) {
                if (p == RDF_TYPE && !o.starts_with(W3C)) || is_term(o) {
                    used.insert(o);
                }
            }
        }
    }
    used.into_iter().filter(|t| !declared.contains(*t)).map(str::to_string).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const ONTOLOGY: &str = "@prefix code: <https://ontosys.io/ns/code#> .\n\
        @prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
        code:Loop a owl:Class .\n\
        code:inFunction a owl:ObjectProperty .\n";

    fn set(v: &[&str]) -> BTreeSet<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_term_the_ontology_types_is_declared_and_one_it_does_not_is_reported() {
        let nt = "<urn:l> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://ontosys.io/ns/code#Loop> .\n\
            <urn:l> <https://ontosys.io/ns/code#inFunction> <urn:f> .\n\
            <urn:l> <https://ontosys.io/ns/code#loopDepth> \"1\" .\n";
        assert_eq!(undeclared(&[nt], &[ONTOLOGY]), set(&["https://ontosys.io/ns/code#loopDepth"]));
    }

    #[test]
    fn w3c_terms_need_no_declaration() {
        let nt = "<urn:l> <http://www.w3.org/2000/01/rdf-schema#label> \"l\" .\n\
            <urn:c> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://www.w3.org/2002/07/owl#Class> .\n";
        assert!(undeclared(&[nt], &[ONTOLOGY]).is_empty());
    }

    #[test]
    fn a_vocabulary_object_is_a_term_an_instance_object_is_not() {
        let nt = "<urn:e> <https://ontosys.io/ns/code#inFunction> <https://ontosys.io/ns/code#ON> .\n\
            <urn:e> <https://ontosys.io/ns/code#inFunction> <http://example.org/data/project/p> .\n\
            <urn:e> <https://ontosys.io/ns/code#inFunction> <https://ontosys.io/id/p/fn/f> .\n";
        assert_eq!(undeclared(&[nt], &[ONTOLOGY]), set(&["https://ontosys.io/ns/code#ON"]));
    }

    #[test]
    fn graphs_and_ontologies_are_read_together() {
        let a = "<urn:l> <https://ontosys.io/ns/code#loopDepth> \"1\" .\n";
        let b = "_:b <https://ontosys.io/ns/c#line> \"2\" .\n";
        let more = "@prefix code: <https://ontosys.io/ns/code#> .\n@prefix owl: <http://www.w3.org/2002/07/owl#> .\n\
            code:loopDepth a owl:DatatypeProperty .\n";
        assert_eq!(undeclared(&[a, b], &[ONTOLOGY, more]), set(&["https://ontosys.io/ns/c#line"]));
    }
}
