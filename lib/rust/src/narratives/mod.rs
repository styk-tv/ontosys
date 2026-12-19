//! Narratives: the texts of a repository (comments and docs), each a node with
//! the links that place it, written as JSON-LD lines against a context ontosys
//! ships.

#[allow(dead_code)] // wired by Task 13
mod git;

use oxigraph::io::{JsonLdProfile, LoadedDocument, RdfFormat, RdfParser, RdfSerializer};

/// The IRI every narratives line names as its `@context`.
pub const CONTEXT_IRI: &str = "https://ontosys.io/ns/narratives.jsonld";

/// The JSON-LD context served at [`CONTEXT_IRI`], as ontosys ships it.
pub const CONTEXT: &str = include_str!("../../ontology/narratives.context.jsonld");

/// The document for a context IRI: [`CONTEXT`] for [`CONTEXT_IRI`], an error
/// naming any other IRI. Nothing is fetched.
pub(crate) fn load_document(iri: &str) -> Result<LoadedDocument, Box<dyn std::error::Error + Send + Sync>> {
    if iri != CONTEXT_IRI {
        return Err(format!("narratives lines use only the context {CONTEXT_IRI}, not {iri}").into());
    }
    Ok(LoadedDocument {
        url: CONTEXT_IRI.to_string(),
        content: CONTEXT.as_bytes().to_vec(),
        format: RdfFormat::JsonLd { profile: JsonLdProfile::Context.into() },
    })
}

/// The triples of narratives lines (one JSON-LD object per line), as
/// N-Triples in line order. A line that does not parse, or that names a
/// context other than [`CONTEXT_IRI`], is an error.
pub fn to_ntriples(jsonl: &str) -> anyhow::Result<String> {
    let mut out = RdfSerializer::from_format(RdfFormat::NTriples).for_writer(Vec::new());
    for (n, line) in jsonl.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        let parser = RdfParser::from_format(RdfFormat::JsonLd { profile: JsonLdProfile::Streaming.into() })
            .for_slice(line)
            .with_document_loader(load_document);
        for quad in parser {
            let quad = quad.map_err(|e| anyhow::anyhow!("narratives line {}: {e}", n + 1))?;
            out.serialize_quad(&quad)?;
        }
    }
    Ok(String::from_utf8(out.finish()?)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    const OWL: &str = "http://www.w3.org/2002/07/owl#";

    /// The subjects of `a owl:*` in these Turtle texts.
    fn declared_in(ontologies: &[&str]) -> BTreeSet<String> {
        crate::ontology::declared::declared_terms(ontologies)
            .into_iter()
            .filter(|(_, types)| types.iter().any(|t| t.starts_with(OWL)))
            .map(|(term, _)| term)
            .collect()
    }

    /// Every IRI a term of this context expands to: its `@id` or `@reverse`,
    /// or `@vocab` and the term's name.
    fn context_term_iris(context: &str) -> Vec<String> {
        let doc: serde_json::Value = serde_json::from_str(context).expect("the context is JSON");
        let terms = doc["@context"].as_object().expect("the context is an object");
        let vocab = terms["@vocab"].as_str().expect("the context has a @vocab");
        let mut iris = Vec::new();
        for (term, value) in terms {
            if term.starts_with('@') {
                continue;
            }
            let named = match value {
                serde_json::Value::String(s) => Some(s.as_str()),
                serde_json::Value::Object(o) => o.get("@id").or_else(|| o.get("@reverse")).and_then(|v| v.as_str()),
                _ => panic!("{term}: a term is a string or an object"),
            };
            match named {
                Some(k) if k.starts_with('@') => {}
                Some(iri) => iris.push(iri.to_string()),
                None => iris.push(format!("{vocab}{term}")),
            }
        }
        iris
    }

    #[test]
    fn every_context_term_is_declared() {
        let declared = declared_in(&[crate::ontology::ONTOLOGY_FILES[0].1, include_str!("../../ontology/narratives.ttl")]);
        for iri in context_term_iris(CONTEXT) {
            assert!(declared.contains(&iri) || iri.starts_with("http://example.org/code/"), "{iri} is not declared");
        }
    }

    #[test]
    fn a_line_expands_to_its_triples() {
        let line = r#"{"@context":"https://ontosys.io/ns/narratives.jsonld","type":"Comment","id":"https://ontosys.io/id/p/narrative/a.rs/0123456789ab","text":"x","position":"Doc","startLine":3,"documents":"https://ontosys.io/id/p/e"}"#;
        let nt = to_ntriples(line).unwrap();
        assert!(nt.contains("<https://ontosys.io/id/p/narrative/a.rs/0123456789ab> <https://ontosys.io/ns/code#position> <https://ontosys.io/ns/code#Doc> ."), "{nt}");
        assert!(nt.contains("<http://example.org/code/startLine> \"3\"^^<http://www.w3.org/2001/XMLSchema#integer> ."), "{nt}");
    }

    #[test]
    fn a_reverse_term_states_the_projects_file() {
        let line = r#"{"@context":"https://ontosys.io/ns/narratives.jsonld","type":"TextFile","id":"https://ontosys.io/id/p/file/a.md","fileOf":"http://example.org/data/project/p"}"#;
        let nt = to_ntriples(line).unwrap();
        assert!(nt.contains("<http://example.org/data/project/p> <http://example.org/code/hasFile> <https://ontosys.io/id/p/file/a.md> ."), "{nt}");
    }

    #[test]
    fn any_other_context_is_refused() {
        let line = r#"{"@context":"https://example.com/ctx.jsonld","type":"Comment","id":"https://x/y"}"#;
        let err = to_ntriples(line).unwrap_err().to_string();
        assert!(err.contains("https://example.com/ctx.jsonld"), "{err}");
    }
}
