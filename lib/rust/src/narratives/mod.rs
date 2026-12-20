//! Narratives: the texts of a repository (comments and docs), each a node with
//! the links that place it, written as JSON-LD lines against a context ontosys
//! ships.

#[allow(dead_code)] // used once the build reads narratives
mod delimiter;
#[allow(dead_code)] // used once the build reads narratives
mod facts;
#[allow(dead_code)] // used once the build reads narratives
mod git;
#[allow(dead_code)] // used once the build reads narratives
mod jsonld;
#[allow(dead_code)] // used once the build reads narratives
mod kinds;
#[allow(dead_code)] // used once the build reads narratives
mod link;
#[allow(dead_code)] // used once the build reads narratives
mod people;
#[allow(dead_code)] // used once the build reads narratives
mod runs;
#[allow(dead_code)] // used once the build reads narratives
mod syntax;

#[doc(hidden)]
pub use facts::graph_facts_summary;
pub use jsonld::to_ntriples;


/// The IRI every narratives line names as its `@context`.
pub const CONTEXT_IRI: &str = "https://ontosys.io/ns/narratives.jsonld";

/// The JSON-LD context served at [`CONTEXT_IRI`], as ontosys ships it.
pub const CONTEXT: &str = include_str!("../../ontology/narratives.context.jsonld");

/// The narratives of a repository's built commit (its HEAD), each linked to
/// the graph in `graph_nt`; `None` when HEAD is unborn. Files come from the
/// commit's tree, in the build's languages; a working file whose lines
/// differ from its blob's is marked changed, and a blob the repository does
/// not hold is skipped.
pub(crate) fn narratives_of(repo: &std::path::Path, graph_nt: &str, languages: &[crate::commands::Language], project_id: &str) -> anyhow::Result<Option<Vec<link::Narrative>>> {
    let git = git::Git::open(repo);
    let Some(head) = git.head()? else { return Ok(None) };
    let tree = git.tree(&head)?;
    let files: Vec<(&git::TreeEntry, runs::Lang)> = tree.iter().filter(|e| matches!(e.mode.as_str(), "100644" | "100755")).filter_map(|e| runs::lang_of(&e.path, languages).map(|l| (e, l))).collect();
    let mailmap_entry = tree.iter().find(|e| e.path == ".mailmap" && e.mode.starts_with("100"));
    let mut oids: Vec<String> = files.iter().map(|(e, _)| e.oid.clone()).collect();
    oids.extend(mailmap_entry.map(|e| e.oid.clone()));
    let mut blobs = git.blobs(&oids)?;
    let mailmap_text = mailmap_entry.and_then(|_| blobs.pop().flatten()).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let mailmap = people::Mailmap::parse(&mailmap_text);
    let salt = people::salt(&git.roots(&head)?).ok_or_else(|| anyhow::anyhow!("{head} reaches no root commit"))?;
    let facts = facts::GraphFacts::read(graph_nt);
    let mut out = Vec::new();
    for ((entry, lang), blob) in files.iter().zip(&blobs) {
        let Some(blob) = blob else { continue };
        let changed = std::fs::read(repo.join(&entry.path)).is_ok_and(|w| !same_lines(&w, blob));
        let file = link::FileInput { path: &entry.path, lang: *lang, blob_oid: &entry.oid, blob, changed };
        out.extend(link::narratives(project_id, &file, runs::runs(*lang, blob).runs, &facts, &salt, &mailmap));
    }
    Ok(Some(out))
}

/// Whether a working file holds its blob's lines: the bytes are the same
/// once each `\r` before a `\n` is dropped from both, as a checkout that
/// converts line endings leaves them. Any other byte is content.
fn same_lines(working: &[u8], blob: &[u8]) -> bool {
    fn lf(b: &[u8]) -> impl Iterator<Item = u8> + '_ {
        b.iter().enumerate().filter(|&(i, &c)| !(c == b'\r' && b.get(i + 1) == Some(&b'\n'))).map(|(_, &c)| c)
    }
    working == blob || lf(working).eq(lf(blob))
}

/// One line per narrative of a repository, for the integration tests:
/// `path first-last position in-file links reason`, every language read.
#[doc(hidden)]
pub fn narratives_summary(repo: &std::path::Path, graph_nt: &str) -> anyhow::Result<String> {
    use crate::commands::Language;
    let project = facts::GraphFacts::read(graph_nt).project_iri.rsplit('/').next().unwrap_or_default().to_string();
    let all = [Language::Rust, Language::Python, Language::TypeScript, Language::JavaScript, Language::C, Language::Go];
    let narratives = narratives_of(repo, graph_nt, &all, &project)?.unwrap_or_default();
    Ok(narratives
        .iter()
        .map(|n| format!("{} {}-{} {:?} {} {:?} {:?}\n", n.path, n.run.start_line, n.run.end_line, n.run.position, n.in_file, n.links, n.unlinked))
        .collect())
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
    fn line_endings_alone_leave_a_file_unchanged() {
        assert!(super::same_lines(b"a\r\nb\r\n", b"a\nb\n"));
        assert!(super::same_lines(b"a\nb", b"a\r\nb"));
        assert!(!super::same_lines(b"a\r\r\n", b"a\r\n"), "a \\r not before a \\n is content");
        assert!(!super::same_lines(b"a\rb\n", b"a\nb\n"), "a lone \\r is not a line ending");
        assert!(!super::same_lines(b"a\n", b"a\nb\n"));
    }

    #[test]
    fn every_context_term_is_declared() {
        let declared = declared_in(&[crate::ontology::ONTOLOGY_FILES[0].1, include_str!("../../ontology/narratives.ttl")]);
        for iri in context_term_iris(CONTEXT) {
            assert!(declared.contains(&iri) || iri.starts_with("http://example.org/code/"), "{iri} is not declared");
        }
    }

    /// One line that uses every term of the context, and the exact triples it
    /// gives: a change to any one mapping (a link that becomes a literal, a
    /// term that moves to another IRI, a reverse that is no longer reversed)
    /// changes the set.
    #[test]
    fn every_context_entry_maps_as_it_says() {
        let line = r#"{"@context":"https://ontosys.io/ns/narratives.jsonld","type":"Comment","id":"https://ontosys.io/id/p/narrative/a.rs/1","text":"x","path":"a.rs","startLine":3,"endLine":4,"shallow":true,"fileOf":"https://ontosys.io/id/p/project","inFile":"https://ontosys.io/id/p/file/a.rs","documents":"https://ontosys.io/id/p/e/1","precedes":"https://ontosys.io/id/p/e/2","commentsInside":"https://ontosys.io/id/p/e/3","position":"Doc","kind":["Task","Caution"],"unlinkedBecause":"NotInGraph","mentionsPerson":["https://ontosys.io/id/p/person/abc"],"sameRunAs":"https://ontosys.io/id/p/narrative/a.rs/2","ofBuild":"https://ontosys.io/id/p/build/1","submoduleNotRead":"https://ontosys.io/id/p/file/sub"}"#;
        let used: serde_json::Value = serde_json::from_str(line).unwrap();
        let context: serde_json::Value = serde_json::from_str(CONTEXT).unwrap();
        for term in context["@context"].as_object().unwrap().keys().filter(|t| !t.starts_with('@')) {
            assert!(used.get(term).is_some(), "the line does not use {term}");
        }
        let s = "<https://ontosys.io/id/p/narrative/a.rs/1>";
        let (c, x, i) = ("https://ontosys.io/ns/code#", "http://example.org/code/", "https://ontosys.io/id/p/");
        let xsd = "http://www.w3.org/2001/XMLSchema#";
        let want: BTreeSet<String> = [
            format!("{s} <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{c}Comment> ."),
            format!("{s} <{c}text> \"x\" ."),
            format!("{s} <{x}filePath> \"a.rs\" ."),
            format!("{s} <{x}startLine> \"3\"^^<{xsd}integer> ."),
            format!("{s} <{x}endLine> \"4\"^^<{xsd}integer> ."),
            format!("{s} <{c}shallow> \"true\"^^<{xsd}boolean> ."),
            format!("<{i}project> <{x}hasFile> {s} ."),
            format!("{s} <{c}inFile> <{i}file/a.rs> ."),
            format!("{s} <{c}documents> <{i}e/1> ."),
            format!("{s} <{c}precedes> <{i}e/2> ."),
            format!("{s} <{c}commentsInside> <{i}e/3> ."),
            format!("{s} <{c}position> <{c}Doc> ."),
            format!("{s} <{c}kind> <{c}Task> ."),
            format!("{s} <{c}kind> <{c}Caution> ."),
            format!("{s} <{c}unlinkedBecause> <{c}NotInGraph> ."),
            format!("{s} <{c}mentionsPerson> <{i}person/abc> ."),
            format!("{s} <{c}sameRunAs> <{i}narrative/a.rs/2> ."),
            format!("{s} <{c}ofBuild> <{i}build/1> ."),
            format!("{s} <{c}submoduleNotRead> <{i}file/sub> ."),
        ]
        .into_iter()
        .collect();
        let got: BTreeSet<String> = to_ntriples(line).unwrap().lines().map(str::to_string).collect();
        assert_eq!(got, want);
    }


}
