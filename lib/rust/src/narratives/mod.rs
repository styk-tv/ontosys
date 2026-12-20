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
/// N-Triples in line order. Blank lines are skipped. A line that does not
/// parse, or whose `@context` is anything but the string [`CONTEXT_IRI`]
/// given once (another IRI, an inline object, an array, none at all), is an
/// error that names the line.
pub fn to_ntriples(jsonl: &str) -> anyhow::Result<String> {
    let mut out = RdfSerializer::from_format(RdfFormat::NTriples).for_writer(Vec::new());
    for (n, line) in jsonl.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()) {
        shipped_context(line).map_err(|e| anyhow::anyhow!("narratives line {}: {e}", n + 1))?;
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

/// Whether a line is a JSON object whose `@context` is the string
/// [`CONTEXT_IRI`], given once; if not, what is wrong.
fn shipped_context(line: &str) -> Result<(), String> {
    match serde_json::from_str::<LineContext>(line) {
        Ok(LineContext(Some(c))) if c == CONTEXT_IRI => Ok(()),
        Ok(LineContext(Some(c))) => Err(format!("the @context is {c}, not \"{CONTEXT_IRI}\"")),
        Ok(LineContext(None)) => Err(format!("no @context; every line names \"{CONTEXT_IRI}\"")),
        Err(e) => Err(e.to_string()),
    }
}

/// A line's `@context`, read without building the rest of the line. Only a
/// JSON object deserializes into it.
struct LineContext(Option<serde_json::Value>);

impl<'de> serde::Deserialize<'de> for LineContext {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Object;
        impl<'de> serde::de::Visitor<'de> for Object {
            type Value = LineContext;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a JSON object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<LineContext, A::Error> {
                let mut context = None;
                while let Some(key) = map.next_key::<String>()? {
                    if key != "@context" {
                        map.next_value::<serde::de::IgnoredAny>()?;
                    } else if context.replace(map.next_value()?).is_some() {
                        return Err(serde::de::Error::duplicate_field("@context"));
                    }
                }
                Ok(LineContext(context))
            }
        }
        d.deserialize_map(Object)
    }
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

    const LINE: &str = r#"{"@context":"https://ontosys.io/ns/narratives.jsonld","type":"Comment","id":"https://ontosys.io/id/p/narrative/a.rs/1","text":"x"}"#;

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

    #[test]
    fn a_blank_line_between_lines_is_skipped() {
        let other = LINE.replace("a.rs/1", "a.rs/2");
        let both = to_ntriples(&format!("{LINE}\n  \n{other}\n")).unwrap();
        assert_eq!(both, to_ntriples(LINE).unwrap() + &to_ntriples(&other).unwrap());
    }

    /// The streaming profile wants `type` right after `@context`, so this
    /// third line (blank lines count) fails in the JSON-LD parser itself.
    #[test]
    fn an_error_names_its_line_blank_lines_counted() {
        let bad = r#"{"@context":"https://ontosys.io/ns/narratives.jsonld","id":"https://x/y","type":"Comment"}"#;
        let err = to_ntriples(&format!("{LINE}\n\n{bad}\n")).unwrap_err().to_string();
        assert!(err.starts_with("narratives line 3: "), "{err}");
    }

    #[test]
    fn an_inline_context_is_refused() {
        let line = r#"{"@context":{"@vocab":"http://other.example/"},"type":"Comment","id":"https://x/y"}"#;
        let err = to_ntriples(&format!("{LINE}\n{line}")).unwrap_err().to_string();
        assert!(err.starts_with("narratives line 2: the @context is {"), "{err}");
    }

    #[test]
    fn an_array_context_is_refused() {
        let line = r#"{"@context":["https://ontosys.io/ns/narratives.jsonld",{"text":"http://other.example/t"}],"type":"Comment","id":"https://x/y","text":"x"}"#;
        let err = to_ntriples(line).unwrap_err().to_string();
        assert!(err.starts_with("narratives line 1: the @context is ["), "{err}");
    }

    #[test]
    fn a_line_with_no_context_is_refused() {
        let err = to_ntriples(r#"{"type":"Comment","id":"https://x/y","text":"x"}"#).unwrap_err().to_string();
        assert!(err.starts_with("narratives line 1: no @context"), "{err}");
    }

    #[test]
    fn a_context_given_twice_is_refused() {
        let line = r#"{"@context":"https://ontosys.io/ns/narratives.jsonld","@context":{"text":"http://other.example/t"},"type":"Comment","id":"https://x/y"}"#;
        let err = to_ntriples(line).unwrap_err().to_string();
        assert!(err.starts_with("narratives line 1: ") && err.contains("duplicate field `@context`"), "{err}");
    }

    #[test]
    fn a_line_that_is_not_an_object_is_refused() {
        let err = to_ntriples(&format!("[{LINE}]")).unwrap_err().to_string();
        assert!(err.starts_with("narratives line 1: invalid type: sequence"), "{err}");
    }

    #[test]
    fn the_loader_serves_only_the_shipped_context() {
        assert_eq!(load_document(CONTEXT_IRI).unwrap().content, CONTEXT.as_bytes());
        let err = load_document("https://example.com/ctx.jsonld").err().unwrap().to_string();
        assert!(err.contains("https://example.com/ctx.jsonld"), "{err}");
    }
}
