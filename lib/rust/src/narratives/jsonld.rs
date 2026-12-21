//! Narratives as JSON-LD lines: one object per node, each naming the
//! context ontosys ships, read back to triples one line at a time.

use super::documents::Section;
use super::history::{Commit, History, TRAILER_LINKS};
use super::link::{LinkKind, Narrative, Reason};
use super::mentions::Mention;
use super::{CONTEXT, CONTEXT_IRI};
use crate::ontology::instance_iri;
use oxigraph::io::{JsonLdProfile, LoadedDocument, RdfFormat, RdfParser, RdfSerializer};
use oxigraph::model::Quad;
use rayon::prelude::*;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// The data of the lines that are not comments.
pub(crate) struct Extra {
    pub project_id: String,
    /// The graph's project node.
    pub project_iri: String,
    /// The paths of the files read that the graph holds no File node for.
    pub text_files: Vec<String>,
    /// The ids of the people the texts name.
    pub persons: BTreeSet<String>,
    /// The submodules not read: path and gitlink commit.
    pub submodules: Vec<(String, String)>,
    pub read: ReadNode,
    /// The commits and refs read, after their checks.
    pub history: Option<History>,
    /// Each file of the built commit a commit touched, and its node: the
    /// graph's File, or a TextFile.
    pub file_iris: BTreeMap<String, String>,
    /// The documents' sections, after their checks.
    pub sections: Vec<Section>,
}

/// What a build read, the node `<build>/narratives`.
pub(crate) struct ReadNode {
    pub build_iri: String,
    pub shallow: bool,
    /// Totals by their term's local name, in the order written.
    pub totals: Vec<(&'static str, usize)>,
}

/// The lines of a build's narratives: text files by path, comments and
/// document sections by file and start byte (a file's sequence), people by id, unread submodules by
/// path, refs (HEAD first, then by name), commits by id (each followed by
/// its trailer nodes, in the trailers' order), merge requests by number,
/// annotated tags by name, notes by notes ref and object, and what was read
/// last. Each line is one JSON object whose keys
/// start with `@context`, `type` and `id`, the rest in a fixed order.
pub(crate) fn write_lines(narratives: &[Narrative], extra: &Extra) -> String {
    let p = extra.project_id.as_str();
    let mut out = String::new();
    let mut files: Vec<&str> = extra.text_files.iter().map(String::as_str).collect();
    files.sort_unstable();
    files.dedup();
    for path in files {
        out += &line("TextFile", instance_iri(p, "file", path).as_str(), vec![("path", path.into()), ("fileOf", extra.project_iri.as_str().into())]);
    }
    let mut texts: Vec<(&str, usize, Result<&Narrative, &Section>)> = narratives.iter().map(|n| (n.path.as_str(), n.run.start_byte, Ok(n))).collect();
    texts.extend(extra.sections.iter().map(|s| (s.path.as_str(), s.start_byte, Err(s))));
    texts.sort_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)));
    for (_, _, text) in texts {
        out += &match text {
            Ok(n) => line("Comment", &n.iri, comment(n, p)),
            Err(s) => line("DocumentSection", &s.iri, section(s, p)),
        };
        let (of, mentions) = match text {
            Ok(n) => (&n.iri, &n.mentions),
            Err(s) => (&s.iri, &s.mentions),
        };
        for m in mentions {
            out += &line("Mention", &m.iri, mention(m, of));
        }
    }
    for id in &extra.persons {
        out += &line("Person", instance_iri(p, "person", id).as_str(), Vec::new());
    }
    let mut submodules: Vec<&(String, String)> = extra.submodules.iter().collect();
    submodules.sort();
    let submodule_iri = |path: &str| instance_iri(p, "submodule", path).as_str().to_string();
    for (path, gitlink) in &submodules {
        out += &line("UnreadSubmodule", &submodule_iri(path), vec![("path", path.as_str().into()), ("gitlink", gitlink.as_str().into())]);
    }
    let read = &extra.read;
    if let Some(h) = &extra.history {
        let commit_iri = |id: &str| instance_iri(p, "commit", id).as_str().to_string();
        let ref_iri = |name: &str| instance_iri(p, "ref", name).as_str().to_string();
        let tag_iri = |name: &str| instance_iri(p, "tag", name.strip_prefix("refs/tags/").unwrap_or(name)).as_str().to_string();
        let persons = |ids: &BTreeSet<String>| -> Value { ids.iter().map(|id| instance_iri(p, "person", id).as_str().to_string()).collect() };
        for r in &h.refs {
            let mut fields: Vec<(&str, Value)> = vec![("refName", r.name.as_str().into())];
            fields.extend(r.tip.as_deref().map(|tip| ("tip", commit_iri(tip).into())));
            if h.tags.contains_key(&r.name) {
                fields.push(("tagObject", tag_iri(&r.name).into()));
            }
            fields.push(("refOf", extra.project_iri.as_str().into()));
            out += &line("Ref", &ref_iri(&r.name), fields);
        }
        for c in h.commits.values() {
            let built = (c.id == h.head).then_some(read.build_iri.as_str());
            out += &line("Commit", &commit_iri(&c.id), commit(c, p, built, &extra.file_iris));
            for t in &c.other_trailers {
                let persons: Vec<String> = t.persons.iter().map(|id| instance_iri(p, "person", id).as_str().to_string()).collect();
                out += &line("Trailer", &trailer_iri(p, &c.id, t.n), vec![("trailerKey", t.key.as_str().into()), ("person", persons.into())]);
            }
            let of = commit_iri(&c.id);
            for m in &c.mentions {
                out += &line("Mention", &m.iri, mention(m, &of));
            }
        }
        for mr in h.mrs.values() {
            let mut fields: Vec<(&str, Value)> = vec![("number", mr.number.into())];
            if !mr.titles.is_empty() {
                fields.push(("title", mr.titles.iter().map(String::as_str).collect()));
            }
            fields.push(("form", mr.forms.iter().map(|f| f.local()).collect()));
            fields.push(("mergedAs", mr.merged_as.iter().map(|id| commit_iri(id)).collect()));
            if !mr.includes.is_empty() {
                fields.push(("includesCommit", mr.includes.iter().map(|id| commit_iri(id)).collect()));
            }
            out += &line("MergeRequest", instance_iri(p, "mr", &mr.number.to_string()).as_str(), fields);
        }
        for t in h.tags.values() {
            let mut fields: Vec<(&str, Value)> = Vec::new();
            fields.extend(t.text.as_deref().map(|text| ("text", text.into())));
            fields.extend(t.tagger.as_deref().map(|id| ("taggedBy", instance_iri(p, "person", id).as_str().into())));
            fields.extend(t.target.as_deref().map(|id| ("tags", commit_iri(id).into())));
            if !t.persons.is_empty() {
                fields.push(("mentionsPerson", persons(&t.persons)));
            }
            out += &line("Tag", &tag_iri(&t.name), fields);
        }
        for n in h.notes.values() {
            let mut fields: Vec<(&str, Value)> = Vec::new();
            fields.extend(n.text.as_deref().map(|text| ("text", text.into())));
            if h.commits.contains_key(&n.object) {
                fields.push(("annotates", commit_iri(&n.object).into()));
            } else {
                fields.push(("unlinkedBecause", Reason::NotInHistory.local().into()));
            }
            fields.push(("inNotesRef", ref_iri(&n.notes_ref).into()));
            if !n.persons.is_empty() {
                fields.push(("mentionsPerson", persons(&n.persons)));
            }
            out += &line("Note", instance_iri(p, "note", &format!("{}/{}", n.notes_ref, n.object)).as_str(), fields);
        }
    }
    let mut fields: Vec<(&str, Value)> = vec![("ofBuild", read.build_iri.as_str().into()), ("shallow", read.shallow.into())];
    fields.extend(read.totals.iter().map(|&(k, v)| (k, v.into())));
    if !submodules.is_empty() {
        fields.push(("submoduleNotRead", submodules.iter().map(|(path, _)| submodule_iri(path)).collect()));
    }
    out += &line("NarrativesRead", &format!("{}/narratives", read.build_iri), fields);
    out
}

/// A comment's fields after its id: its text, position and kinds, its exact
/// place, its anchor, its links or why it has none, the people it names and
/// the Go comment group it is.
fn comment(n: &Narrative, project_id: &str) -> Vec<(&'static str, Value)> {
    let mut fields: Vec<(&str, Value)> = vec![("text", n.text.as_str().into()), ("position", n.run.position.local().into())];
    if !n.kinds.is_empty() {
        fields.push(("kind", n.kinds.iter().map(|k| k.local()).collect()));
    }
    fields.extend([
        ("blob", n.blob.as_str().into()),
        ("startLine", n.run.start_line.into()),
        ("endLine", n.run.end_line.into()),
        ("startByte", n.run.start_byte.into()),
        ("endByte", n.run.end_byte.into()),
        ("inFile", n.in_file.as_str().into()),
    ]);
    for (kind, key) in [(LinkKind::Documents, "documents"), (LinkKind::Precedes, "precedes"), (LinkKind::CommentsInside, "commentsInside")] {
        // one entity is a string; a doc of several names documents each, an array
        let iris: Vec<&str> = n.links.iter().filter(|l| l.0 == kind).map(|l| l.1.as_str()).collect();
        match iris[..] {
            [] => {}
            [one] => fields.push((key, one.into())),
            _ => fields.push((key, iris.into())),
        }
    }
    if let Some(why) = n.unlinked {
        fields.push(("unlinkedBecause", why.local().into()));
    }
    if !n.persons.is_empty() {
        fields.push(("mentionsPerson", n.persons.iter().map(|id| instance_iri(project_id, "person", id).as_str().to_string()).collect()));
    }
    if let Some(group) = &n.same_run_as {
        fields.push(("sameRunAs", group.as_str().into()));
    }
    fields
}

/// A section's fields after its id: its text, heading and level, kinds, its
/// exact place, its anchor and the people it names.
fn section(s: &Section, project_id: &str) -> Vec<(&'static str, Value)> {
    let mut fields: Vec<(&str, Value)> = vec![("text", s.text.as_str().into())];
    fields.extend(s.heading.as_deref().map(|h| ("heading", h.into())));
    fields.extend(s.level.map(|l| ("level", l.into())));
    if !s.kinds.is_empty() {
        fields.push(("kind", s.kinds.iter().map(|k| k.local()).collect()));
    }
    fields.extend([
        ("blob", s.blob.as_str().into()),
        ("startLine", s.start_line.into()),
        ("endLine", s.end_line.into()),
        ("startByte", s.start_byte.into()),
        ("endByte", s.end_byte.into()),
        ("inFile", s.in_file.as_str().into()),
    ]);
    if !s.persons.is_empty() {
        fields.push(("mentionsPerson", s.persons.iter().map(|id| instance_iri(project_id, "person", id).as_str().to_string()).collect()));
    }
    fields
}

/// A mention's fields after its id: its text and offsets, the text it is
/// in, then its target or the reason it has none (with the count when
/// ambiguous), the lines a path names, and the commit it was resolved at.
fn mention<'a>(m: &'a Mention, of: &'a str) -> Vec<(&'static str, Value)> {
    let mut fields: Vec<(&str, Value)> = vec![("text", m.text.as_str().into()), ("startOffset", m.start.into()), ("endOffset", m.end.into()), ("mentionIn", of.into())];
    fields.extend(m.target.as_deref().map(|t| ("mentions", t.into())));
    fields.extend(m.unlinked.map(|why| ("unlinkedBecause", why.local().into())));
    fields.extend(m.candidates.map(|n| ("candidateCount", n.into())));
    if let Some((first, last)) = m.lines {
        fields.extend([("mentionsLine", first.into()), ("mentionsEndLine", last.into())]);
    }
    fields.extend(m.resolved_at.as_deref().map(|c| ("resolvedAt", c.into())));
    fields
}

/// A commit's fields after its id: its text and subject, date, parents,
/// author and committer, the people its trailers name (each known key's
/// link, then the nodes of the other `-by` trailers), the files of the
/// built commit it touched (by path), the people its text names, whether it
/// is a shallow boundary, and the build it was built as. A fact its checks
/// removed is absent.
fn commit(c: &Commit, project_id: &str, built_as: Option<&str>, file_iris: &BTreeMap<String, String>) -> Vec<(&'static str, Value)> {
    let person = |id: &str| Value::from(instance_iri(project_id, "person", id).as_str());
    let mut fields: Vec<(&str, Value)> = Vec::new();
    if let Some(text) = &c.text {
        fields.push(("text", text.as_str().into()));
        fields.push(("subject", text.split('\n').next().unwrap_or_default().into()));
    }
    fields.extend(c.committed_at.as_deref().map(|at| ("committedAt", at.into())));
    if !c.parents.is_empty() {
        fields.push(("parent", c.parents.iter().map(|id| instance_iri(project_id, "commit", id).as_str().to_string()).collect()));
    }
    fields.extend(c.author.as_deref().map(|id| ("authoredBy", person(id))));
    fields.extend(c.committer.as_deref().map(|id| ("committedBy", person(id))));
    for (_, link) in TRAILER_LINKS {
        let ids: Vec<Value> = c.trailer_links.iter().filter(|(l, _)| *l == link).map(|(_, id)| person(id)).collect();
        if !ids.is_empty() {
            fields.push((link, ids.into()));
        }
    }
    if !c.other_trailers.is_empty() {
        fields.push(("trailerPerson", c.other_trailers.iter().map(|t| trailer_iri(project_id, &c.id, t.n)).collect()));
    }
    let touched: Vec<&str> = c.touched.iter().flatten().filter_map(|path| file_iris.get(path)).map(String::as_str).collect();
    if !touched.is_empty() {
        fields.push(("touched", touched.into()));
    }
    if !c.persons.is_empty() {
        fields.push(("mentionsPerson", c.persons.iter().map(|id| person(id)).collect()));
    }
    if c.boundary {
        fields.push(("shallowBoundary", true.into()));
    }
    fields.extend(built_as.map(|build| ("builtAs", build.into())));
    fields
}

/// A commit's trailer node: `commit/<id>/trailer/<n>`.
fn trailer_iri(project_id: &str, commit: &str, n: usize) -> String {
    instance_iri(project_id, "commit", &format!("{commit}/trailer/{n}")).as_str().to_string()
}

/// One JSON object on one line: `@context`, `type`, `id`, then `fields` in
/// their order.
fn line(kind: &str, id: &str, fields: Vec<(&str, Value)>) -> String {
    let string = |s: &str| Value::from(s).to_string();
    let mut out = format!("{{\"@context\":{},\"type\":{},\"id\":{}", string(CONTEXT_IRI), string(kind), string(id));
    for (key, value) in fields {
        out.push(',');
        out += &string(key);
        out.push(':');
        out += &value.to_string();
    }
    out + "}\n"
}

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
/// N-Triples in line order. Blank lines are skipped. Lines are read in
/// parallel, each on its own. A line that does not parse, or whose
/// `@context` is anything but the string [`CONTEXT_IRI`] given once
/// (another IRI, an inline object, an array, none at all), is an error that
/// names the line, the first such line if there are several.
pub fn to_ntriples(jsonl: &str) -> anyhow::Result<String> {
    let lines: Vec<(usize, &str)> = jsonl.lines().enumerate().filter(|(_, l)| !l.trim().is_empty()).collect();
    let parts: Vec<anyhow::Result<Vec<u8>>> = lines
        .par_iter()
        .map(|&(n, line)| {
            let quads = parse_line(line).map_err(|e| anyhow::anyhow!("narratives line {}: {e}", n + 1))?;
            let mut out = RdfSerializer::from_format(RdfFormat::NTriples).for_writer(Vec::new());
            for quad in &quads {
                out.serialize_quad(quad)?;
            }
            Ok(out.finish()?)
        })
        .collect();
    let mut all = Vec::new();
    for part in parts {
        all.extend(part?);
    }
    Ok(String::from_utf8(all)?)
}

/// The quads of one narratives line, its `@context` checked first.
pub(crate) fn parse_line(line: &str) -> anyhow::Result<Vec<Quad>> {
    shipped_context(line).map_err(anyhow::Error::msg)?;
    let parser = RdfParser::from_format(RdfFormat::JsonLd { profile: JsonLdProfile::Streaming.into() })
        .for_slice(line)
        .with_document_loader(load_document);
    Ok(parser.collect::<Result<Vec<_>, _>>()?)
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
    use super::super::kinds::Kind;
    use super::super::link::Reason;
    use super::super::history::{Commit, History, MergeRequest, MrForm, Note, Ref, Tag, Trailer};
    use super::super::runs::{Family, Lang, Position, Run};
    use super::*;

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

    fn narrative(path: &str, bytes: (usize, usize), lines: (usize, usize), position: Position) -> Narrative {
        Narrative {
            iri: format!("https://ontosys.io/id/p/narrative/{path}/{}", bytes.0),
            path: path.to_string(),
            lang: Lang::Rust,
            blob: "b1".to_string(),
            run: Run {
                family: Family::Plain,
                position,
                start_byte: bytes.0,
                end_byte: bytes.1,
                start_line: lines.0,
                end_line: lines.1,
                tokens: vec![bytes],
                text: "t".to_string(),
                target: None,
                also: Vec::new(),
                inner_of_mod: false,
                in_error: false,
            },
            text: "t".to_string(),
            persons: BTreeSet::new(),
            kinds: Vec::new(),
            in_file: format!("http://example.org/data/project/p/file/{path}"),
            links: Vec::new(),
            unlinked: None,
            same_run_as: None,
            mentions: Vec::new(),
        }
    }

    fn mention(of: &str, n: usize, target: Option<&str>, unlinked: Option<Reason>, candidates: Option<usize>) -> Mention {
        Mention { iri: format!("{of}/mention/{n}"), text: format!("m{n}"), start: n * 4, end: n * 4 + 2, target: target.map(String::from), unlinked, candidates, lines: None, resolved_at: None }
    }

    /// A mention's line follows its comment's, its keys in order, each only
    /// when set; the mentions join the graph through the comment.
    #[test]
    fn mention_lines_follow_their_narrative() {
        let mut b = narrative("b.rs", (0, 4), (1, 1), Position::Doc);
        let f = "http://example.org/data/project/p/file/a.rs/fn/f";
        let mut third = mention(&b.iri, 3, Some(f), None, None);
        (third.lines, third.resolved_at) = (Some((4, 6)), Some("https://ontosys.io/id/p/commit/c".into()));
        b.mentions = vec![mention(&b.iri, 1, Some(f), None, None), mention(&b.iri, 2, None, Some(Reason::AmbiguousMention), Some(2)), third];
        let out = write_lines(&[narrative("c.rs", (0, 4), (1, 1), Position::Doc), b], &extra());
        let types: Vec<&str> = out.lines().filter(|l| l.contains("narrative/")).map(|l| l.split("\"type\":\"").nth(1).unwrap().split('"').next().unwrap()).collect();
        assert_eq!(types, ["Comment", "Mention", "Mention", "Mention", "Comment"], "b.rs's mentions right after it, before c.rs");
        let line = |n: usize| out.lines().find(|l| l.contains(&format!("b.rs/0/mention/{n}\""))).unwrap();
        let head = ["@context", "type", "id", "text", "startOffset", "endOffset", "mentionIn"];
        assert_eq!(keys(line(1)).unwrap(), [&head[..], &["mentions"]].concat());
        assert_eq!(keys(line(2)).unwrap(), [&head[..], &["unlinkedBecause", "candidateCount"]].concat());
        assert_eq!(keys(line(3)).unwrap(), [&head[..], &["mentions", "mentionsLine", "mentionsEndLine", "resolvedAt"]].concat());
        let nt = to_ntriples(&out).unwrap();
        let m = "https://ontosys.io/id/p/narrative/b.rs/0/mention";
        for triple in [
            format!("<{m}/1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://ontosys.io/ns/code#Mention> ."),
            format!("<{m}/1> <https://ontosys.io/ns/code#mentionIn> <https://ontosys.io/id/p/narrative/b.rs/0> ."),
            format!("<{m}/1> <https://ontosys.io/ns/code#mentions> <{f}> ."),
            format!("<{m}/1> <https://ontosys.io/ns/code#startOffset> \"4\"^^<http://www.w3.org/2001/XMLSchema#integer> ."),
            format!("<{m}/2> <https://ontosys.io/ns/code#unlinkedBecause> <https://ontosys.io/ns/code#AmbiguousMention> ."),
            format!("<{m}/2> <https://ontosys.io/ns/code#candidateCount> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> ."),
        ] {
            assert!(nt.contains(&triple), "{triple}\n{nt}");
        }
    }

    fn extra() -> Extra {
        Extra {
            project_id: "p".to_string(),
            project_iri: "http://example.org/data/project/p".to_string(),
            text_files: ["z.md", "a.md", "a.md"].map(String::from).to_vec(),
            persons: ["abcd", "00ff"].map(String::from).into(),
            submodules: vec![("vendor/z".to_string(), "c2".to_string()), ("vendor/a".to_string(), "c1".to_string())],
            read: ReadNode { build_iri: "https://ontosys.io/id/p/build/7".to_string(), shallow: false, totals: vec![("commentsFound", 3), ("commentsKept", 2)] },
            history: None,
            file_iris: BTreeMap::new(),
            sections: Vec::new(),
        }
    }

    fn section(path: &str, start: usize, heading: Option<&str>) -> Section {
        Section {
            iri: format!("https://ontosys.io/id/p/narrative/{path}/{start}"),
            path: path.to_string(),
            blob: "b2".to_string(),
            heading: heading.map(String::from),
            level: heading.map(|_| 2),
            text: "## H\nBy [person:abcd].\n".to_string(),
            persons: ["abcd".to_string()].into(),
            kinds: vec![Kind::Task],
            start_line: 3,
            end_line: 4,
            start_byte: start,
            end_byte: start + 5,
            in_file: format!("https://ontosys.io/id/p/file/{path}"),
            changed: false,
            mentions: Vec::new(),
        }
    }

    #[test]
    fn a_section_line_has_its_keys_in_order() {
        let sections = vec![section("c.md", 9, Some("H")), section("a.md", 0, None)];
        let out = write_lines(&[narrative("b.rs", (0, 4), (1, 1), Position::Doc)], &Extra { text_files: vec!["a.md".into(), "c.md".into()], submodules: Vec::new(), sections, ..extra() });
        let ids: Vec<&str> = out.lines().filter(|l| l.contains("\"DocumentSection\"") || l.contains("\"Comment\"")).map(|l| l.split("\"id\":\"").nth(1).unwrap().split('"').next().unwrap()).collect();
        assert_eq!(ids, ["https://ontosys.io/id/p/narrative/a.md/0", "https://ontosys.io/id/p/narrative/b.rs/0", "https://ontosys.io/id/p/narrative/c.md/9"], "one sequence, by path and start byte");
        let line = |id: &str| out.lines().find(|l| l.contains(&format!("\"id\":\"{id}\""))).unwrap();
        let c = keys(line(ids[2])).unwrap();
        assert_eq!(c, ["@context", "type", "id", "text", "heading", "level", "kind", "blob", "startLine", "endLine", "startByte", "endByte", "inFile", "mentionsPerson"]);
        let a = keys(line(ids[0])).unwrap();
        assert!(!a.iter().any(|k| k == "heading" || k == "level"), "{a:?}");
        let nt = to_ntriples(&out).unwrap();
        for triple in [
            "<https://ontosys.io/id/p/narrative/c.md/9> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://ontosys.io/ns/code#DocumentSection> .",
            "<https://ontosys.io/id/p/narrative/c.md/9> <https://ontosys.io/ns/code#heading> \"H\" .",
            "<https://ontosys.io/id/p/narrative/c.md/9> <https://ontosys.io/ns/code#level> \"2\"^^<http://www.w3.org/2001/XMLSchema#integer> .",
            "<https://ontosys.io/id/p/narrative/c.md/9> <https://ontosys.io/ns/code#inFile> <https://ontosys.io/id/p/file/c.md> .",
        ] {
            assert!(nt.contains(triple), "{triple}\n{nt}");
        }
    }

    /// Two commits, the second a shallow boundary-free merge of nothing: a
    /// root C1 and its child C2 (HEAD), one with every fact, one stripped
    /// of what failed its checks; refs HEAD, a branch and a tag of a tree.
    fn history() -> History {
        let (c1, c2) = ("1".repeat(40), "2".repeat(40));
        let commit = |id: &str, parents: Vec<String>| Commit {
            id: id.to_string(),
            parents,
            author: Some("aaaa".to_string()),
            committer: Some("bbbb".to_string()),
            committed_at: Some("2026-12-20T20:36:25+01:30".to_string()),
            text: Some("Subject [person:cccc].\n\nBody.\n".to_string()),
            lossy: false,
            boundary: false,
            persons: ["cccc".to_string()].into(),
            trailer_links: Vec::new(),
            other_trailers: Vec::new(),
            touched: None,
            mentions: Vec::new(),
        };
        let stripped = Commit { author: None, committer: None, committed_at: None, text: None, persons: BTreeSet::new(), boundary: true, ..commit(&c1, Vec::new()) };
        History {
            refs: vec![
                Ref { name: "HEAD".to_string(), tip: Some(c2.clone()) },
                Ref { name: "refs/heads/main".to_string(), tip: Some(c2.clone()) },
                Ref { name: "refs/tags/t".to_string(), tip: None },
            ],
            commits: [(c1.clone(), stripped), (c2.clone(), commit(&c2, vec![c1.clone()]))].into(),
            head: c2,
            mrs: Default::default(),
            tags: Default::default(),
            notes: Default::default(),
            notes_unread: Default::default(),
            trees_missing: false,
        }
    }

    #[test]
    fn a_history_is_refs_then_commits_each_with_what_passed() {
        let out = write_lines(&[], &Extra { text_files: Vec::new(), submodules: Vec::new(), history: Some(history()), ..extra() });
        let types: Vec<String> = out.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(types, ["Person", "Person", "Ref", "Ref", "Ref", "Commit", "Commit", "NarrativesRead"]);
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(keys(lines[5]).unwrap()[3..], ["shallowBoundary"], "a stripped boundary commit: {}", lines[5]);
        assert_eq!(keys(lines[6]).unwrap()[3..], ["text", "subject", "committedAt", "parent", "authoredBy", "committedBy", "mentionsPerson", "builtAs"]);
        assert_eq!(keys(lines[4]).unwrap()[3..], ["refName", "refOf"], "a tag of a tree names no commit");
        let nt = to_ntriples(&out).unwrap();
        let (c1, c2) = ("https://ontosys.io/id/p/commit/".to_string() + &"1".repeat(40), "https://ontosys.io/id/p/commit/".to_string() + &"2".repeat(40));
        for want in [
            format!("<{c2}> <https://ontosys.io/ns/code#parent> <{c1}> ."),
            format!("<{c2}> <https://ontosys.io/ns/code#authoredBy> <https://ontosys.io/id/p/person/aaaa> ."),
            format!("<{c2}> <https://ontosys.io/ns/code#committedBy> <https://ontosys.io/id/p/person/bbbb> ."),
            format!("<{c2}> <https://ontosys.io/ns/code#subject> \"Subject [person:cccc].\" ."),
            format!("<{c2}> <https://ontosys.io/ns/code#committedAt> \"2026-12-20T20:36:25+01:30\"^^<http://www.w3.org/2001/XMLSchema#dateTime> ."),
            format!("<{c2}> <https://ontosys.io/ns/code#builtAs> <https://ontosys.io/id/p/build/7> ."),
            format!("<{c2}> <https://ontosys.io/ns/code#mentionsPerson> <https://ontosys.io/id/p/person/cccc> ."),
            format!("<{c1}> <https://ontosys.io/ns/code#shallowBoundary> \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean> ."),
            format!("<https://ontosys.io/id/p/ref/HEAD> <https://ontosys.io/ns/code#tip> <{c2}> ."),
            "<https://ontosys.io/id/p/ref/refs/heads/main> <https://ontosys.io/ns/code#refName> \"refs/heads/main\" .".to_string(),
            "<https://ontosys.io/id/p/ref/refs/tags/t> <https://ontosys.io/ns/code#refOf> <http://example.org/data/project/p> .".to_string(),
            format!("<{c2}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://ontosys.io/ns/code#Commit> ."),
        ] {
            assert!(nt.contains(&want), "{want}\n{nt}");
        }
    }

    #[test]
    fn merge_requests_follow_the_commits_by_number() {
        let mut h = history();
        let (c1, c2) = ("1".repeat(40), "2".repeat(40));
        let request = |number, form, title: &str, includes: &[&String]| MergeRequest {
            number,
            titles: [title.to_string()].into_iter().filter(|t| !t.is_empty()).collect(),
            forms: [form].into(),
            merged_as: [c2.clone()].into(),
            includes: includes.iter().map(|id| id.to_string()).collect(),
        };
        h.mrs = [(12, request(12, MrForm::SquashSubject, "Add c", &[])), (7, request(7, MrForm::MergePullRequest, "", &[&c1]))].into();
        let out = write_lines(&[], &Extra { text_files: Vec::new(), submodules: Vec::new(), history: Some(h), ..extra() });
        let lines: Vec<&str> = out.lines().collect();
        let types: Vec<String> = lines.iter().map(|l| serde_json::from_str::<Value>(l).unwrap()["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(types[5..], ["Commit", "Commit", "MergeRequest", "MergeRequest", "NarrativesRead"]);
        assert_eq!(keys(lines[7]).unwrap()[3..], ["number", "form", "mergedAs", "includesCommit"], "no title: {}", lines[7]);
        assert_eq!(keys(lines[8]).unwrap()[3..], ["number", "title", "form", "mergedAs"]);
        let nt = to_ntriples(&out).unwrap();
        let (mr7, mr12) = ("<https://ontosys.io/id/p/mr/7>", "<https://ontosys.io/id/p/mr/12>");
        let (c1, c2) = ("https://ontosys.io/id/p/commit/".to_string() + &c1, "https://ontosys.io/id/p/commit/".to_string() + &c2);
        for want in [
            format!("{mr7} <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://ontosys.io/ns/code#MergeRequest> ."),
            format!("{mr7} <https://ontosys.io/ns/code#number> \"7\"^^<http://www.w3.org/2001/XMLSchema#integer> ."),
            format!("{mr7} <https://ontosys.io/ns/code#form> <https://ontosys.io/ns/code#MergePullRequest> ."),
            format!("{mr7} <https://ontosys.io/ns/code#mergedAs> <{c2}> ."),
            format!("{mr7} <https://ontosys.io/ns/code#includesCommit> <{c1}> ."),
            format!("{mr12} <https://ontosys.io/ns/code#title> \"Add c\" ."),
            format!("{mr12} <https://ontosys.io/ns/code#form> <https://ontosys.io/ns/code#SquashSubject> ."),
        ] {
            assert!(nt.contains(&want), "{want}\n{nt}");
        }
    }

    /// A section's mentions follow the section; a commit's follow its
    /// trailers, each with where it was resolved.
    #[test]
    fn mention_lines_follow_trailers() {
        let mut h = history();
        let c2 = "2".repeat(40);
        let commit = format!("https://ontosys.io/id/p/commit/{c2}");
        let head = h.commits.get_mut(&c2).unwrap();
        head.other_trailers = vec![Trailer { n: 3, key: "Approved-by".to_string(), persons: ["dddd".to_string()].into() }];
        head.mentions = vec![Mention { resolved_at: Some(commit.clone()), ..mention(&commit, 1, Some("https://ontosys.io/id/p/file/a.md"), None, None) }];
        let mut s = section("a.md", 0, None);
        s.mentions = vec![mention(&s.iri, 1, None, Some(Reason::NoScope), None)];
        let out = write_lines(&[], &Extra { text_files: Vec::new(), submodules: Vec::new(), history: Some(h), sections: vec![s], ..extra() });
        let lines: Vec<&str> = out.lines().collect();
        let types: Vec<String> = lines.iter().map(|l| serde_json::from_str::<Value>(l).unwrap()["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(types[..2], ["DocumentSection", "Mention"]);
        assert_eq!(types[types.len() - 4..], ["Commit", "Trailer", "Mention", "NarrativesRead"]);
        let m = lines[lines.len() - 2];
        assert_eq!(keys(m).unwrap()[3..], ["text", "startOffset", "endOffset", "mentionIn", "mentions", "resolvedAt"]);
        let nt = to_ntriples(&out).unwrap();
        for want in [
            format!("<{commit}/mention/1> <https://ontosys.io/ns/code#mentionIn> <{commit}> ."),
            format!("<{commit}/mention/1> <https://ontosys.io/ns/code#resolvedAt> <{commit}> ."),
            "<https://ontosys.io/id/p/narrative/a.md/0/mention/1> <https://ontosys.io/ns/code#unlinkedBecause> <https://ontosys.io/ns/code#NoScope> .".to_string(),
        ] {
            assert!(nt.contains(&want), "{want}\n{nt}");
        }
    }

    #[test]
    fn trailer_links_and_nodes_follow_their_commit() {
        let mut h = history();
        let c2 = "2".repeat(40);
        let head = h.commits.get_mut(&c2).unwrap();
        head.trailer_links = vec![("signedOffBy", "aaaa".to_string()), ("coAuthoredBy", "cccc".to_string())];
        head.other_trailers = vec![Trailer { n: 3, key: "Approved-by".to_string(), persons: ["dddd".to_string()].into() }];
        let out = write_lines(&[], &Extra { text_files: Vec::new(), submodules: Vec::new(), history: Some(h), ..extra() });
        let lines: Vec<&str> = out.lines().collect();
        let types: Vec<String> = lines.iter().map(|l| serde_json::from_str::<Value>(l).unwrap()["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(types[5..], ["Commit", "Commit", "Trailer", "NarrativesRead"]);
        assert_eq!(keys(lines[6]).unwrap()[3..], ["text", "subject", "committedAt", "parent", "authoredBy", "committedBy", "signedOffBy", "coAuthoredBy", "trailerPerson", "mentionsPerson", "builtAs"]);
        assert_eq!(keys(lines[7]).unwrap()[3..], ["trailerKey", "person"]);
        let nt = to_ntriples(&out).unwrap();
        let commit = format!("https://ontosys.io/id/p/commit/{c2}");
        let node = format!("<{commit}/trailer/3>");
        for want in [
            format!("<{commit}> <https://ontosys.io/ns/code#signedOffBy> <https://ontosys.io/id/p/person/aaaa> ."),
            format!("<{commit}> <https://ontosys.io/ns/code#coAuthoredBy> <https://ontosys.io/id/p/person/cccc> ."),
            format!("<{commit}> <https://ontosys.io/ns/code#trailerPerson> {node} ."),
            format!("{node} <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://ontosys.io/ns/code#Trailer> ."),
            format!("{node} <https://ontosys.io/ns/code#trailerKey> \"Approved-by\" ."),
            format!("{node} <https://ontosys.io/ns/code#person> <https://ontosys.io/id/p/person/dddd> ."),
        ] {
            assert!(nt.contains(&want), "{want}\n{nt}");
        }
    }

    #[test]
    fn a_commit_links_the_files_it_touched_that_the_built_commit_holds() {
        let mut h = history();
        let c2 = "2".repeat(40);
        h.commits.get_mut(&c2).unwrap().touched = Some(["notes.md", "gone.rs", "a.rs"].map(String::from).into());
        let file_iris: BTreeMap<String, String> = [("a.rs", "http://example.org/data/project/p/file/a.rs"), ("notes.md", "https://ontosys.io/id/p/file/notes.md")].map(|(p, i)| (p.to_string(), i.to_string())).into();
        let out = write_lines(&[], &Extra { text_files: Vec::new(), submodules: Vec::new(), history: Some(h), file_iris, ..extra() });
        let lines: Vec<&str> = out.lines().collect();
        assert_eq!(keys(lines[6]).unwrap()[3..], ["text", "subject", "committedAt", "parent", "authoredBy", "committedBy", "touched", "mentionsPerson", "builtAs"]);
        let commit: Value = serde_json::from_str(lines[6]).unwrap();
        assert_eq!(commit["touched"], serde_json::json!(["http://example.org/data/project/p/file/a.rs", "https://ontosys.io/id/p/file/notes.md"]), "by path; a path the built commit lacks is no link");
        let nt = to_ntriples(&out).unwrap();
        assert!(nt.contains(&format!("<https://ontosys.io/id/p/commit/{c2}> <https://ontosys.io/ns/code#touched> <http://example.org/data/project/p/file/a.rs> .")), "{nt}");
        assert_eq!(keys(lines[5]).unwrap()[3..], ["shallowBoundary"], "a commit with no set read links none");
    }

    #[test]
    fn tags_and_notes_follow_the_requests() {
        let mut h = history();
        let (c2, unread) = ("2".repeat(40), "3".repeat(40));
        let r = |name: &str, tip: Option<&String>| Ref { name: name.to_string(), tip: tip.cloned() };
        h.refs = vec![r("HEAD", Some(&c2)), r("refs/heads/main", Some(&c2)), r("refs/notes/commits", None), r("refs/tags/t", None), r("refs/tags/v1", Some(&c2))];
        let tag = |name: &str, text: &str, target: Option<&String>, persons: &[&str]| {
            let t = Tag { name: name.to_string(), text: Some(text.to_string()), tagger: Some("aaaa".to_string()), target: target.cloned(), persons: persons.iter().map(|p| p.to_string()).collect() };
            (name.to_string(), t)
        };
        h.tags = [tag("refs/tags/v1", "One by [person:cccc].\n", Some(&c2), &["cccc"]), tag("refs/tags/t", "A tree.\n", None, &[])].into();
        let note = |object: &String, text: Option<&str>| {
            let n = Note { notes_ref: "refs/notes/commits".to_string(), object: object.clone(), blob: "4".repeat(40), text: text.map(str::to_string), persons: BTreeSet::new() };
            ((n.notes_ref.clone(), object.clone()), n)
        };
        h.notes = [note(&unread, None), note(&c2, Some("Seen.\n"))].into();
        let out = write_lines(&[], &Extra { text_files: Vec::new(), submodules: Vec::new(), history: Some(h), ..extra() });
        let lines: Vec<&str> = out.lines().collect();
        let types: Vec<String> = lines.iter().map(|l| serde_json::from_str::<Value>(l).unwrap()["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(types[2..], ["Ref", "Ref", "Ref", "Ref", "Ref", "Commit", "Commit", "Tag", "Tag", "Note", "Note", "NarrativesRead"]);
        assert_eq!(keys(lines[4]).unwrap()[3..], ["refName", "refOf"], "a notes ref names no tip");
        assert_eq!(keys(lines[5]).unwrap()[3..], ["refName", "tagObject", "refOf"]);
        assert_eq!(keys(lines[6]).unwrap()[3..], ["refName", "tip", "tagObject", "refOf"]);
        assert_eq!(keys(lines[9]).unwrap()[3..], ["text", "taggedBy"], "a tag of a tree tags no commit");
        assert_eq!(keys(lines[10]).unwrap()[3..], ["text", "taggedBy", "tags", "mentionsPerson"]);
        assert_eq!(keys(lines[11]).unwrap()[3..], ["text", "annotates", "inNotesRef"]);
        assert_eq!(keys(lines[12]).unwrap()[3..], ["unlinkedBecause", "inNotesRef"], "a note on a commit not read, its blob not held");
        let nt = to_ntriples(&out).unwrap();
        let id = "https://ontosys.io/id/p";
        let code = "https://ontosys.io/ns/code#";
        let (v1, note_c2, note_unread) = (format!("<{id}/tag/v1>"), format!("<{id}/note/refs/notes/commits/{c2}>"), format!("<{id}/note/refs/notes/commits/{unread}>"));
        for want in [
            format!("<{id}/ref/refs/tags/v1> <{code}tagObject> {v1} ."),
            format!("{v1} <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{code}Tag> ."),
            format!("{v1} <{code}tags> <{id}/commit/{c2}> ."),
            format!("{v1} <{code}taggedBy> <{id}/person/aaaa> ."),
            format!("{v1} <{code}mentionsPerson> <{id}/person/cccc> ."),
            format!("{note_c2} <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{code}Note> ."),
            format!("{note_c2} <{code}annotates> <{id}/commit/{c2}> ."),
            format!("{note_c2} <{code}inNotesRef> <{id}/ref/refs/notes/commits> ."),
            format!("{note_unread} <{code}unlinkedBecause> <{code}NotInHistory> ."),
        ] {
            assert!(nt.contains(&want), "{want}\n{nt}");
        }
    }

    /// A narrative with every field set.
    fn full() -> Narrative {
        let mut n = narrative("a.rs", (10, 20), (2, 3), Position::Doc);
        n.kinds = vec![Kind::Caution, Kind::Task];
        n.persons = ["abcd".to_string()].into();
        n.links = vec![
            (LinkKind::Documents, "http://example.org/data/project/p/file/a.rs/fn/f".to_string()),
            (LinkKind::Precedes, "http://example.org/data/project/p/file/a.rs/fn/g".to_string()),
            (LinkKind::CommentsInside, "http://example.org/data/project/p/file/a.rs/mod/m".to_string()),
        ];
        n.unlinked = Some(Reason::NotInGraph);
        n.same_run_as = Some("https://ontosys.io/id/p/narrative/a.rs/go".to_string());
        n.mentions = vec![mention(&n.iri, 1, Some("http://example.org/data/project/p/file/a.rs/fn/f"), None, None)];
        n
    }

    /// A line's keys in the order they are written.
    fn keys(line: &str) -> Result<Vec<String>, serde_json::Error> {
        struct Keys;
        impl<'de> serde::de::Visitor<'de> for Keys {
            type Value = Vec<String>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Vec<String>, A::Error> {
                let mut keys = Vec::new();
                while let Some(k) = map.next_key::<String>()? {
                    map.next_value::<serde::de::IgnoredAny>()?;
                    keys.push(k);
                }
                Ok(keys)
            }
        }
        serde::Deserializer::deserialize_map(&mut serde_json::Deserializer::from_str(line), Keys)
    }

    #[test]
    fn keys_start_with_context_type_id() {
        assert!(keys("[1]").is_err(), "only an object has keys");
        let out = write_lines(&[full()], &extra());
        let lines: Vec<&str> = out.lines().collect();
        let all: Vec<Vec<String>> = lines.iter().map(|l| keys(l).unwrap()).collect();
        let types: Vec<String> = lines.iter().map(|l| serde_json::from_str::<Value>(l).unwrap()["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(types, ["TextFile", "TextFile", "Comment", "Mention", "Person", "Person", "UnreadSubmodule", "UnreadSubmodule", "NarrativesRead"]);
        for k in &all {
            assert_eq!(k[..3], ["@context", "type", "id"]);
        }
        let rest = |i: usize| all[i][3..].to_vec();
        assert_eq!(rest(0), ["path", "fileOf"]);
        assert_eq!(
            rest(2),
            ["text", "position", "kind", "blob", "startLine", "endLine", "startByte", "endByte", "inFile", "documents", "precedes", "commentsInside", "unlinkedBecause", "mentionsPerson", "sameRunAs"]
        );
        assert_eq!(rest(3), ["text", "startOffset", "endOffset", "mentionIn", "mentions"]);
        assert!(rest(4).is_empty(), "a person has nothing but its links");
        assert_eq!(rest(6), ["path", "gitlink"]);
        assert_eq!(rest(8), ["ofBuild", "shallow", "commentsFound", "commentsKept", "submoduleNotRead"]);
        assert!(out.ends_with("}\n") && lines.iter().all(|l| l.starts_with(&format!("{{\"@context\":\"{CONTEXT_IRI}\",\"type\":"))));
    }

    /// A doc of several names documents each: one name is a string, more an
    /// array, in the order the rule gives them.
    #[test]
    fn several_documented_names_are_an_array() {
        let mut n = narrative("a.go", (0, 9), (1, 1), Position::Doc);
        let (a, b) = ("http://example.org/data/project/p/file/a.go/const/B", "http://example.org/data/project/p/file/a.go/const/A");
        n.links = vec![(LinkKind::Documents, a.to_string()), (LinkKind::Documents, b.to_string())];
        let out = write_lines(&[n], &Extra { text_files: Vec::new(), submodules: Vec::new(), persons: BTreeSet::new(), ..extra() });
        let line = out.lines().find(|l| l.contains("\"Comment\"")).unwrap();
        assert_eq!(serde_json::from_str::<Value>(line).unwrap()["documents"], serde_json::json!([a, b]));
        let nt = to_ntriples(&out).unwrap();
        assert!([a, b].iter().all(|iri| nt.contains(&format!("<https://ontosys.io/ns/code#documents> <{iri}> ."))), "{nt}");
    }

    #[test]
    fn a_line_round_trips_to_its_triples() {
        let nt = to_ntriples(&write_lines(&[full()], &extra())).unwrap();
        let got: Vec<&str> = nt.lines().collect();
        let (c, x, xsd) = ("https://ontosys.io/ns/code#", "http://example.org/code/", "http://www.w3.org/2001/XMLSchema#");
        let ty = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
        let (id, data) = ("https://ontosys.io/id/p", "http://example.org/data/project/p");
        let int = |n: usize| format!("\"{n}\"^^<{xsd}integer>");
        let s = format!("<{id}/narrative/a.rs/10>");
        let read = format!("<{id}/build/7/narratives>");
        let want: BTreeSet<String> = [
            format!("<{id}/file/a.md> {ty} <{c}TextFile> ."),
            format!("<{id}/file/a.md> <{x}filePath> \"a.md\" ."),
            format!("<{data}> <{x}hasFile> <{id}/file/a.md> ."),
            format!("<{id}/file/z.md> {ty} <{c}TextFile> ."),
            format!("<{id}/file/z.md> <{x}filePath> \"z.md\" ."),
            format!("<{data}> <{x}hasFile> <{id}/file/z.md> ."),
            format!("{s} {ty} <{c}Comment> ."),
            format!("{s} <{c}text> \"t\" ."),
            format!("{s} <{c}position> <{c}Doc> ."),
            format!("{s} <{c}kind> <{c}Caution> ."),
            format!("{s} <{c}kind> <{c}Task> ."),
            format!("{s} <{c}blob> \"b1\" ."),
            format!("{s} <{x}startLine> {} .", int(2)),
            format!("{s} <{x}endLine> {} .", int(3)),
            format!("{s} <{c}startByte> {} .", int(10)),
            format!("{s} <{c}endByte> {} .", int(20)),
            format!("{s} <{c}inFile> <{data}/file/a.rs> ."),
            format!("{s} <{c}documents> <{data}/file/a.rs/fn/f> ."),
            format!("{s} <{c}precedes> <{data}/file/a.rs/fn/g> ."),
            format!("{s} <{c}commentsInside> <{data}/file/a.rs/mod/m> ."),
            format!("{s} <{c}unlinkedBecause> <{c}NotInGraph> ."),
            format!("{s} <{c}mentionsPerson> <{id}/person/abcd> ."),
            format!("{s} <{c}sameRunAs> <{id}/narrative/a.rs/go> ."),
            format!("<{id}/narrative/a.rs/10/mention/1> {ty} <{c}Mention> ."),
            format!("<{id}/narrative/a.rs/10/mention/1> <{c}text> \"m1\" ."),
            format!("<{id}/narrative/a.rs/10/mention/1> <{c}startOffset> {} .", int(4)),
            format!("<{id}/narrative/a.rs/10/mention/1> <{c}endOffset> {} .", int(6)),
            format!("<{id}/narrative/a.rs/10/mention/1> <{c}mentionIn> {s} ."),
            format!("<{id}/narrative/a.rs/10/mention/1> <{c}mentions> <{data}/file/a.rs/fn/f> ."),
            format!("<{id}/person/00ff> {ty} <{c}Person> ."),
            format!("<{id}/person/abcd> {ty} <{c}Person> ."),
            format!("<{id}/submodule/vendor/a> {ty} <{c}UnreadSubmodule> ."),
            format!("<{id}/submodule/vendor/a> <{x}filePath> \"vendor/a\" ."),
            format!("<{id}/submodule/vendor/a> <{c}gitlink> \"c1\" ."),
            format!("<{id}/submodule/vendor/z> {ty} <{c}UnreadSubmodule> ."),
            format!("<{id}/submodule/vendor/z> <{x}filePath> \"vendor/z\" ."),
            format!("<{id}/submodule/vendor/z> <{c}gitlink> \"c2\" ."),
            format!("{read} {ty} <{c}NarrativesRead> ."),
            format!("{read} <{c}ofBuild> <{id}/build/7> ."),
            format!("{read} <{c}shallow> \"false\"^^<{xsd}boolean> ."),
            format!("{read} <{c}commentsFound> {} .", int(3)),
            format!("{read} <{c}commentsKept> {} .", int(2)),
            format!("{read} <{c}submoduleNotRead> <{id}/submodule/vendor/a> ."),
            format!("{read} <{c}submoduleNotRead> <{id}/submodule/vendor/z> ."),
        ]
        .into_iter()
        .collect();
        assert_eq!(got.iter().map(|l| l.to_string()).collect::<BTreeSet<_>>(), want);
        assert_eq!(got.len(), want.len(), "each fact once:\n{nt}");
    }

    #[test]
    fn texts_with_quotes_newlines_and_unicode_survive() {
        let text = "say \"hi\" \\ back\nline two\ttab é 字 🦀 \u{1} \u{2028} [person:abcd]";
        let mut n = narrative("a.rs", (0, 9), (1, 2), Position::FileHeader);
        n.text = text.to_string();
        let out = write_lines(&[n], &extra());
        let comment = out.lines().find(|l| l.contains("\"type\":\"Comment\"")).unwrap();
        assert_eq!(out.lines().count(), 8, "a text stays on its line");
        let quads = parse_line(comment).unwrap();
        let held: Vec<&str> = quads.iter().filter(|q| q.predicate.as_str() == "https://ontosys.io/ns/code#text").filter_map(|q| if let oxigraph::model::Term::Literal(l) = &q.object { Some(l.value()) } else { None }).collect();
        assert_eq!(held, [text]);
    }

    /// Within a file, comments come in their file's order, each with its
    /// exact place, linked or not.
    #[test]
    fn comments_follow_their_file_sequence() {
        let mut linked = narrative("a.rs", (40, 50), (4, 4), Position::InsideBody);
        linked.links = vec![(LinkKind::CommentsInside, "http://example.org/data/project/p/file/a.rs/fn/f".to_string())];
        let mut refused = narrative("b.rs", (50, 60), (6, 6), Position::Doc);
        refused.unlinked = Some(Reason::FileChangedSinceCommit);
        let given = [refused, narrative("a.rs", (90, 99), (9, 9), Position::Elsewhere), narrative("a.rs", (10, 20), (1, 2), Position::FileHeader), narrative("b.rs", (5, 9), (1, 1), Position::Trailing), linked];
        let out = write_lines(&given, &extra());
        let comments: Vec<Value> = out.lines().map(|l| serde_json::from_str::<Value>(l).unwrap()).filter(|v| v["type"] == "Comment").collect();
        let order: Vec<(String, u64)> = comments.iter().map(|v| (v["inFile"].as_str().unwrap().rsplit('/').next().unwrap().to_string(), v["startByte"].as_u64().unwrap())).collect();
        assert_eq!(order, [("a.rs", 10), ("a.rs", 40), ("a.rs", 90), ("b.rs", 5), ("b.rs", 50)].map(|(f, b)| (f.to_string(), b)));
        for v in &comments {
            for key in ["blob", "startByte", "endByte", "startLine", "endLine", "position"] {
                assert!(v.get(key).is_some(), "{key} in {v}");
            }
        }
        let empty = Extra { text_files: Vec::new(), persons: BTreeSet::new(), submodules: Vec::new(), ..extra() };
        let none = write_lines(&[], &empty);
        assert_eq!(keys(none.trim_end()).unwrap()[3..], ["ofBuild", "shallow", "commentsFound", "commentsKept"], "no submodule, no list: {none}");
    }

    #[test]
    fn each_position_and_reason_names_its_term() {
        let ttl = include_str!("../../ontology/narratives.ttl");
        use Position::*;
        let positions: Vec<&str> = [Doc, Trailing, InsideBody, AboveDeclaration, FileHeader, Elsewhere].iter().map(|p| p.local()).collect();
        assert_eq!(positions, ["Doc", "Trailing", "InsideBody", "AboveDeclaration", "FileHeader", "Elsewhere"]);
        for n in positions {
            assert!(ttl.contains(&format!("code:{n} a owl:NamedIndividual, code:CommentPosition")), "{n}");
        }
        let reasons: Vec<&str> = [Reason::InSyntaxError, Reason::FileChangedSinceCommit, Reason::NotInGraph, Reason::NotInHistory].iter().map(|r| r.local()).collect();
        assert_eq!(reasons, ["InSyntaxError", "FileChangedSinceCommit", "NotInGraph", "NotInHistory"]);
        for n in reasons {
            assert!(ttl.contains(&format!("code:{n} a owl:NamedIndividual, code:UnlinkedReason")), "{n}");
        }
    }

    /// Lines are read in parallel and joined in line order; of two bad
    /// lines, the first is named.
    #[test]
    fn many_lines_join_in_line_order() {
        let lines: Vec<String> = (0..400).map(|i| LINE.replace("a.rs/1", &format!("a.rs/{i}"))).collect();
        let each: String = lines.iter().map(|l| to_ntriples(l).unwrap()).collect();
        assert_eq!(to_ntriples(&lines.join("\n")).unwrap(), each);
        let mut bad = lines.clone();
        bad[3] = "{}".to_string();
        bad[300] = "[]".to_string();
        let err = to_ntriples(&bad.join("\n")).unwrap_err().to_string();
        assert!(err.starts_with("narratives line 4: no @context"), "{err}");
    }

    /// V4: what the lines name joins the project; a node nothing links to
    /// it, such as a person no comment mentions, is an island.
    #[test]
    fn an_unlinked_person_node_is_an_island() {
        let graph = "<http://example.org/data/project/p> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://usefulinc.com/ns/doap#Project> .\n\
                     <http://example.org/data/project/p> <http://example.org/code/hasFile> <http://example.org/data/project/p/file/a.rs> .\n\
                     <https://ontosys.io/id/p/build/7> <http://example.org/code/ofProject> <http://example.org/data/project/p> .\n";
        let islands = |extra: &Extra| crate::closure::check(&[graph, &to_ntriples(&write_lines(&[full()], extra)).unwrap()]);
        let joined = Extra { persons: ["abcd".to_string()].into(), ..extra() };
        assert_eq!(islands(&joined).island_nodes(), 0, "{:?}", islands(&joined).islands);
        let alone = islands(&extra());
        assert_eq!((alone.island_nodes(), alone.islands.keys().map(String::as_str).collect::<Vec<_>>()), (1, vec!["https://ontosys.io/ns/code#Person"]));
    }
}
