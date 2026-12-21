//! Narratives: the texts of a repository (comments and docs), each a node with
//! the links that place it, written as JSON-LD lines against a context ontosys
//! ships.

mod check;
mod count;
mod delimiter;
mod documents;
mod documents_check;
mod facts;
mod git;
mod history;
mod history_check;
mod jsonld;
mod kinds;
mod link;
mod mentions;
mod mentions_check;
mod people;
mod runs;
mod syntax;
#[cfg(test)]
mod testrepo;

#[doc(hidden)]
pub use facts::graph_facts_summary;
pub use jsonld::to_ntriples;
pub(crate) use jsonld::parse_line;
use std::collections::{BTreeMap, HashMap};


/// The IRI every narratives line names as its `@context`.
pub const CONTEXT_IRI: &str = "https://ontosys.io/ns/narratives.jsonld";

/// The JSON-LD context served at [`CONTEXT_IRI`], as ontosys ships it.
pub const CONTEXT: &str = include_str!("../../ontology/narratives.context.jsonld");

/// What a build gives narratives to read: the repository and its build's
/// identity, languages and records.
pub struct Input<'a> {
    pub repo: &'a std::path::Path,
    pub project_id: &'a str,
    /// `build.nt`'s build node.
    pub build_iri: &'a str,
    pub languages: &'a [crate::commands::Language],
    pub graph_nt: &'a str,
    pub complexity_nt: &'a str,
    pub build_nt: &'a str,
    /// The build redacts addresses in the graph's texts.
    pub redact_emails: bool,
    /// The macros the graph's C parse erased; C files are read through the
    /// same erasure, every comment kept. Without them C is read as written.
    pub c_macros: Option<&'a crate::lang_c::prepass::MacroLists>,
}

/// What narratives read and proved, for `build-meta.json`. Counts are keyed
/// `lang/Position` (found, kept) or by method (verified, failed) or reason
/// (unlinked).
#[derive(serde::Serialize, Default, Debug, Clone, PartialEq, Eq)]
pub struct Meta {
    pub notes: Vec<String>,
    pub shallow: bool,
    pub files: usize,
    pub blobs_missing: usize,
    pub lossy_files: usize,
    pub found: BTreeMap<String, usize>,
    pub kept: BTreeMap<String, usize>,
    pub verified: BTreeMap<String, usize>,
    pub failed: BTreeMap<String, usize>,
    pub unlinked: BTreeMap<String, usize>,
    pub texts_checked: usize,
    pub texts_differing: usize,
    /// The commits git's own walk reaches from HEAD and the refs read, and
    /// those written.
    pub commits_found: usize,
    pub commits_kept: usize,
    pub lossy_messages: usize,
    /// The merge requests written, after their checks.
    pub merge_requests: usize,
    /// The tag objects git's tag refs name, and the tags written.
    pub tags_found: usize,
    pub tags_kept: usize,
    /// The notes git lists for the notes refs read, and the notes written.
    pub notes_found: usize,
    pub notes_kept: usize,
    /// The commits kept whose touched paths were not read.
    pub touched_unread: usize,
    /// The documents read, the sections the checker finds in them, and the
    /// sections written.
    pub documents: usize,
    pub sections_found: usize,
    pub sections_kept: usize,
    /// The names the checker finds in the texts' code spans, the mentions
    /// written, and those that link.
    pub mentions_found: usize,
    pub mentions_kept: usize,
    pub mentions_linked: usize,
    pub islands: usize,
    /// The first failures, at most [`FIRST_FAILURES`].
    pub first_failures: Vec<String>,
    pub timings_ms: BTreeMap<&'static str, u128>,
}

impl Meta {
    /// Adds what a file's checks verified and failed, and the first failures.
    fn absorb(&mut self, t: check::Tally) {
        for (into, from) in [(&mut self.verified, t.verified), (&mut self.failed, t.failed)] {
            from.into_iter().for_each(|(k, v)| *into.entry(k.to_string()).or_default() += v);
        }
        self.texts_checked += t.texts_checked;
        self.texts_differing += t.texts_differing;
        let room = FIRST_FAILURES.saturating_sub(self.first_failures.len());
        self.first_failures.extend(t.failures.into_iter().take(room));
    }

    fn absorb_mentions(&mut self, t: mentions_check::MentionTally) {
        self.mentions_found += t.found;
        self.mentions_kept += t.kept;
        self.mentions_linked += t.linked;
        self.absorb(t.tally);
    }
}

/// How many failures `build-meta.json` lists.
pub const FIRST_FAILURES: usize = 20;

/// Narratives as written: the lines, and what was read and proved.
pub struct Output {
    pub jsonl: String,
    pub meta: Meta,
}

/// The methods whose failures are links (or reasons, or history's facts)
/// not written.
const LINK_METHODS: [&str; 27] = [
    "documents",
    "precedes",
    "commentsInside",
    "unlinkedBecause",
    "reverse",
    "commits",
    "parent",
    "authoredBy",
    "committedBy",
    "committedAt",
    "tip",
    "builtAs",
    "mergedAs",
    "form",
    "title",
    "includesCommit",
    "trailers",
    "tagObject",
    "tags",
    "taggedBy",
    "annotates",
    "touched",
    "sections",
    "tiling",
    "mentionSpans",
    "mentionTexts",
    "mentions",
];

/// The narratives of a repository's built commit (its HEAD), checked and
/// written as JSON-LD lines; `None` when HEAD is unborn. The lines are
/// checked to join the project with the build's other records (V4), and the
/// node of what was read carries every total, zeros included.
pub fn read(input: &Input) -> anyhow::Result<Option<Output>> {
    let Some(Checked { narratives, sections, text_files, submodules, project_iri, history, file_iris, mut meta }) = read_checked(input)? else { return Ok(None) };
    let clock = std::time::Instant::now();
    let mut persons: std::collections::BTreeSet<String> = narratives.iter().flat_map(|n| n.persons.iter().cloned()).collect();
    persons.extend(sections.iter().flat_map(|s| s.persons.iter().cloned()));
    for c in history.commits.values() {
        persons.extend(c.persons.iter().chain(&c.author).chain(&c.committer).cloned());
        persons.extend(c.trailer_links.iter().map(|(_, id)| id).chain(c.other_trailers.iter().flat_map(|t| &t.persons)).cloned());
    }
    for t in history.tags.values() {
        persons.extend(t.persons.iter().chain(&t.tagger).cloned());
    }
    persons.extend(history.notes.values().flat_map(|n| n.persons.iter().cloned()));
    let failed_links: usize = LINK_METHODS.iter().filter_map(|m| meta.failed.get(*m)).sum();
    let totals = |meta: &Meta| {
        vec![
            ("commentsFound", meta.found.values().sum()),
            ("commentsKept", narratives.len()),
            ("textsDiffering", meta.texts_differing),
            ("linksFailed", failed_links),
            ("unlinkedCount", meta.unlinked.values().sum()),
            ("islands", meta.islands),
            ("blobsMissing", meta.blobs_missing),
            ("lossyFiles", meta.lossy_files),
            ("commitsFound", meta.commits_found),
            ("commitsKept", meta.commits_kept),
            ("lossyMessages", meta.lossy_messages),
            ("mergeRequests", meta.merge_requests),
            ("tagsFound", meta.tags_found),
            ("tagsKept", meta.tags_kept),
            ("notesFound", meta.notes_found),
            ("notesKept", meta.notes_kept),
            ("touchedUnread", meta.touched_unread),
            ("documentsRead", meta.documents),
            ("sectionsFound", meta.sections_found),
            ("sectionsKept", meta.sections_kept),
            ("mentionsFound", meta.mentions_found),
            ("mentionsKept", meta.mentions_kept),
            ("mentionsLinked", meta.mentions_linked),
        ]
    };
    let read = jsonld::ReadNode { build_iri: input.build_iri.to_string(), shallow: meta.shallow, totals: totals(&meta) };
    let mut extra = jsonld::Extra { project_id: input.project_id.to_string(), project_iri, text_files, persons, submodules, read, history: Some(history), file_iris, sections };
    let lines = jsonld::write_lines(&narratives, &extra);
    meta.timings_ms.insert("write", clock.elapsed().as_millis());
    let clock = std::time::Instant::now();
    meta.islands = crate::closure::check(&[input.graph_nt, input.complexity_nt, input.build_nt, &to_ntriples(&lines)?]).island_nodes();
    extra.read.totals = totals(&meta);
    meta.timings_ms.insert("closure", clock.elapsed().as_millis());
    Ok(Some(Output { jsonl: jsonld::write_lines(&narratives, &extra), meta }))
}

/// A repository's narratives after V1–V3, with what the lines besides them
/// need and what was found.
struct Checked {
    narratives: Vec<link::Narrative>,
    sections: Vec<documents::Section>,
    /// The paths of the files read that the graph holds no File node for.
    text_files: Vec<String>,
    submodules: Vec<(String, String)>,
    project_iri: String,
    /// The commits and refs, after their checks.
    history: history::History,
    /// Each file of the built commit a commit touched, and its node.
    file_iris: BTreeMap<String, String>,
    meta: Meta,
}

/// Reads, links and checks the narratives of the built commit's files, in
/// the build's languages, in parallel. A working file whose lines differ
/// from its blob's is changed; a blob the repository does not hold is
/// counted, never fetched.
fn read_checked(input: &Input) -> anyhow::Result<Option<Checked>> {
    use rayon::prelude::*;
    let clock = std::time::Instant::now();
    let mut meta = Meta::default();
    let git = git::Git::open(input.repo);
    let Some(head) = git.head()? else { return Ok(None) };
    let tree = git.tree(&head)?;
    let submodules = tree.iter().filter(|e| e.mode == "160000").map(|e| (e.path.clone(), e.oid.clone())).collect();
    let files: Vec<(&git::TreeEntry, runs::Lang)> = tree.iter().filter(|e| matches!(e.mode.as_str(), "100644" | "100755")).filter_map(|e| runs::lang_of(&e.path, input.languages).map(|l| (e, l))).collect();
    let docs: Vec<(&git::TreeEntry, documents::Format)> = tree.iter().filter(|e| matches!(e.mode.as_str(), "100644" | "100755")).filter_map(|e| documents::format_of(&e.path).map(|f| (e, f))).collect();
    let mailmap_entry = tree.iter().find(|e| e.path == ".mailmap" && e.mode.starts_with("100"));
    let mut oids: Vec<String> = files.iter().map(|(e, _)| e.oid.clone()).collect();
    oids.extend(docs.iter().map(|(e, _)| e.oid.clone()));
    oids.extend(mailmap_entry.map(|e| e.oid.clone()));
    let mut blobs = git.blobs(&oids)?;
    let mailmap_text = mailmap_entry.and_then(|_| blobs.pop().flatten()).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let doc_blobs = blobs.split_off(files.len());
    let mailmap = people::Mailmap::parse(&mailmap_text);
    let salt = people::salt(&git.roots(&head)?).ok_or_else(|| anyhow::anyhow!("{head} reaches no root commit"))?;
    meta.shallow = git.is_shallow()?;
    meta.timings_ms.insert("git", clock.elapsed().as_millis());
    let clock = std::time::Instant::now();
    let facts = facts::GraphFacts::read(input.graph_nt);
    anyhow::ensure!(!facts.project_iri.is_empty(), "the graph names no project; narratives link to one");
    let text_file = |path: &str| crate::ontology::instance_iri(input.project_id, "file", path).as_str().to_string();
    let all_files: BTreeMap<String, String> = tree.iter().filter(|e| matches!(e.mode.as_str(), "100644" | "100755")).map(|e| (e.path.clone(), facts.files.get(&e.path).map_or_else(|| text_file(&e.path), |f| f.iri.clone()))).collect();
    let index = mentions::Index::new(&facts, &all_files);
    let lookup = mentions_check::Lookup::new(&facts, &all_files);
    meta.timings_ms.insert("facts", clock.elapsed().as_millis());
    let clock = std::time::Instant::now();
    let present: Vec<(&git::TreeEntry, runs::Lang, &Vec<u8>)> = files.iter().zip(&blobs).filter_map(|((e, l), b)| b.as_ref().map(|b| (*e, *l, b))).collect();
    meta.files = present.len();
    meta.blobs_missing = files.len() - present.len();
    let per_file: Vec<(Vec<link::Narrative>, check::Tally, bool, mentions_check::MentionTally)> = present
        .par_iter()
        .map_init(crate::lang_c::new_parser, |parser, &(entry, lang, blob)| {
            let changed = std::fs::read(input.repo.join(&entry.path)).is_ok_and(|w| !same_lines(&w, blob));
            let file = link::FileInput { path: &entry.path, lang, blob_oid: &entry.oid, blob, changed };
            let parsed = match (lang, input.c_macros, std::str::from_utf8(blob)) {
                (runs::Lang::C, Some(lists), Ok(text)) => std::borrow::Cow::Owned(crate::lang_c::narrative_text(parser, text, lists)),
                _ => std::borrow::Cow::Borrowed(blob.as_slice()),
            };
            let runs = runs::runs_parsed(lang, &parsed, blob);
            let mut narratives = link::narratives(input.project_id, &file, runs.runs, &facts, &salt, &mailmap);
            let checked = check::Checked { file: &file, parsed: &parsed, held: facts.files.get(&entry.path), salt: &salt, mailmap: &mailmap, decorators: &facts.decorators, redact: input.redact_emails };
            let tally = check::check_file(&checked, &mut narratives);
            let mut found = mentions_check::MentionTally::default();
            for n in &mut narratives {
                let code: Vec<&str> = n.links.iter().filter(|(k, _)| matches!(k, link::LinkKind::Documents | link::LinkKind::CommentsInside)).map(|(_, iri)| iri.as_str()).collect();
                let scope = mentions::Scope::File(&entry.path, &code);
                let mut m = mentions::mentions(&n.iri, &n.text, &scope, &index, changed);
                found.add(mentions_check::check_mentions(&n.text, &scope, &lookup, changed, &mut m));
                n.mentions = m;
            }
            (narratives, tally, runs.lossy, found)
        })
        .collect();
    let mut narratives = Vec::new();
    for (ns, mut tally, lossy, found) in per_file {
        meta.absorb_mentions(found);
        meta.lossy_files += usize::from(lossy);
        for (into, from) in [(&mut meta.found, std::mem::take(&mut tally.found)), (&mut meta.kept, std::mem::take(&mut tally.kept))] {
            from.into_iter().for_each(|(k, v)| *into.entry(k).or_default() += v);
        }
        meta.absorb(tally);
        for why in ns.iter().filter_map(|n| n.unlinked) {
            *meta.unlinked.entry(why.local().to_string()).or_default() += 1;
        }
        narratives.extend(ns);
    }
    let present_docs: Vec<(&git::TreeEntry, documents::Format, &Vec<u8>)> = docs.iter().zip(&doc_blobs).filter_map(|((e, f), b)| b.as_ref().map(|b| (*e, *f, b))).collect();
    meta.documents = present_docs.len();
    meta.blobs_missing += docs.len() - present_docs.len();
    let per_doc: Vec<(Vec<documents::Section>, check::Tally, bool, mentions_check::MentionTally)> = present_docs
        .par_iter()
        .map(|&(entry, format, blob)| {
            let changed = std::fs::read(input.repo.join(&entry.path)).is_ok_and(|w| !same_lines(&w, blob));
            let in_file = facts.files.get(&entry.path).map_or_else(|| crate::ontology::instance_iri(input.project_id, "file", &entry.path).as_str().to_string(), |f| f.iri.clone());
            let d = documents::DocInput { project_id: input.project_id, path: &entry.path, blob_oid: &entry.oid, blob, changed, in_file: &in_file };
            let (mut sections, lossy) = documents::sections(&d, format, &salt, &mailmap, &facts.decorators);
            let tally = documents_check::check_sections(&entry.path, format, blob, &mut sections, &salt, &mailmap, &facts.decorators);
            let scope = mentions::Scope::Document(&entry.path);
            let mut found = mentions_check::MentionTally::default();
            for s in &mut sections {
                let mut m = mentions::mentions(&s.iri, &s.text, &scope, &index, changed);
                found.add(mentions_check::check_mentions(&s.text, &scope, &lookup, changed, &mut m));
                s.mentions = m;
            }
            (sections, tally, lossy, found)
        })
        .collect();
    let mut sections = Vec::new();
    for (ss, tally, lossy, found) in per_doc {
        meta.absorb_mentions(found);
        meta.lossy_files += usize::from(lossy);
        meta.sections_found += tally.found.values().sum::<usize>();
        meta.sections_kept += tally.kept.values().sum::<usize>();
        meta.absorb(tally);
        sections.extend(ss);
    }
    if meta.shallow {
        meta.notes.push("the clone is shallow: its person ids differ from a full clone's".to_string());
    }
    if meta.blobs_missing > 0 {
        meta.notes.push(format!("{} blobs are not in the local repository; they were not read", meta.blobs_missing));
    }
    meta.timings_ms.insert("files", clock.elapsed().as_millis());
    let clock = std::time::Instant::now();
    let mut history = history::read_history(&git, &head, &salt, &mailmap, &facts.decorators)?;
    let tally = history_check::check_history(&git, &mut history, &salt, &mailmap, &facts.decorators)?;
    (meta.commits_found, meta.commits_kept, meta.lossy_messages, meta.merge_requests) = (tally.found, tally.kept, tally.lossy, history.mrs.len());
    (meta.tags_found, meta.tags_kept, meta.notes_found, meta.notes_kept) = (tally.tags_found, history.tags.len(), tally.notes_found, history.notes.len());
    meta.touched_unread = tally.touched_unread;
    if history.trees_missing {
        meta.notes.push("trees are not in the local repository; touched was not read".to_string());
    }
    if !history.notes_unread.is_empty() {
        meta.notes.push(format!("the trees of {} notes refs are not in the local repository; their notes were not read", history.notes_unread.len()));
    }
    meta.texts_checked += tally.texts_checked;
    meta.texts_differing += tally.texts_differing;
    for (into, from) in [(&mut meta.verified, tally.verified), (&mut meta.failed, tally.failed)] {
        from.into_iter().for_each(|(k, v)| *into.entry(k.to_string()).or_default() += v);
    }
    let room = FIRST_FAILURES.saturating_sub(meta.first_failures.len());
    meta.first_failures.extend(tally.failures.into_iter().take(room));
    let built = crate::ontology::instance_iri(input.project_id, "commit", &head).as_str().to_string();
    let per_commit: Vec<mentions_check::MentionTally> = history
        .commits
        .par_iter_mut()
        .filter_map(|(id, c)| {
            let text = c.text.as_deref()?;
            let scope = mentions::Scope::Touched(c.touched.as_ref());
            let mut m = mentions::mentions(crate::ontology::instance_iri(input.project_id, "commit", id).as_str(), text, &scope, &index, false);
            let found = mentions_check::check_mentions(text, &scope, &lookup, false, &mut m);
            m.iter_mut().for_each(|m| m.resolved_at = Some(built.clone()));
            c.mentions = m;
            Some(found)
        })
        .collect();
    per_commit.into_iter().for_each(|t| meta.absorb_mentions(t));
    meta.timings_ms.insert("history", clock.elapsed().as_millis());
    let touched: std::collections::BTreeSet<&String> = history.commits.values().flat_map(|c| c.touched.iter().flatten()).collect();
    let head_files = tree.iter().filter(|e| matches!(e.mode.as_str(), "100644" | "100755") && touched.contains(&e.path));
    let file_iris: BTreeMap<String, String> = head_files.filter_map(|e| all_files.get_key_value(&e.path)).map(|(p, iri)| (p.clone(), iri.clone())).collect();
    let unheld = file_iris.keys().filter(|path| !facts.files.contains_key(*path)).cloned();
    let held_by_none = |path: &String| !facts.files.contains_key(path);
    let unheld_iris: HashMap<&str, &String> = all_files.iter().filter(|(p, _)| held_by_none(p)).map(|(p, iri)| (iri.as_str(), p)).collect();
    let mentioned = narratives.iter().flat_map(|n| &n.mentions).chain(sections.iter().flat_map(|s| &s.mentions));
    let targets = mentioned.filter_map(|m| m.target.as_deref().and_then(|t| unheld_iris.get(t))).map(|p| (*p).clone());
    let text_files = narratives.iter().map(|n| &n.path).chain(sections.iter().map(|s| &s.path)).filter(|p| held_by_none(p)).cloned().chain(unheld).chain(targets).collect();
    Ok(Some(Checked { narratives, sections, text_files, submodules, project_iri: facts.project_iri, history, file_iris, meta }))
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

/// One line per narrative of a repository, checked, for the integration
/// tests: `path first-last position in-file links reason`, every language
/// read, each followed by its mentions (`  mention text target-or-reason`);
/// then the failures, if any.
#[doc(hidden)]
pub fn narratives_summary(repo: &std::path::Path, graph_nt: &str) -> anyhow::Result<String> {
    use crate::commands::Language;
    let project = facts::GraphFacts::read(graph_nt).project_iri.rsplit('/').next().unwrap_or_default().to_string();
    let all = [Language::Rust, Language::Python, Language::TypeScript, Language::JavaScript, Language::C, Language::Go];
    let input = Input { repo, project_id: &project, build_iri: "", languages: &all, graph_nt, complexity_nt: "", build_nt: "", redact_emails: true, c_macros: None };
    let Some(checked) = read_checked(&input)? else { return Ok(String::new()) };
    let mut out = String::new();
    for n in &checked.narratives {
        out += &format!("{} {}-{} {:?} {} {:?} {:?}\n", n.path, n.run.start_line, n.run.end_line, n.run.position, n.in_file, n.links, n.unlinked);
        for m in &n.mentions {
            out += &format!("  mention {} {}\n", m.text, m.target.clone().or(m.unlinked.map(|why| why.local().to_string())).unwrap_or_default());
        }
    }
    for failure in &checked.meta.first_failures {
        out += &format!("FAILED {failure}\n");
    }
    Ok(out)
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
                other => other.as_object().unwrap_or_else(|| panic!("{term}: a term is a string or an object")).get("@id").or_else(|| other.get("@reverse")).and_then(|v| v.as_str()),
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
        let line = r#"{"@context":"https://ontosys.io/ns/narratives.jsonld","type":"Comment","id":"https://ontosys.io/id/p/narrative/a.rs/1","text":"x","path":"a.rs","startLine":3,"endLine":4,"shallow":true,"fileOf":"https://ontosys.io/id/p/project","inFile":"https://ontosys.io/id/p/file/a.rs","documents":"https://ontosys.io/id/p/e/1","precedes":"https://ontosys.io/id/p/e/2","commentsInside":"https://ontosys.io/id/p/e/3","position":"Doc","kind":["Task","Caution"],"unlinkedBecause":"NotInGraph","mentionsPerson":["https://ontosys.io/id/p/person/abc"],"sameRunAs":"https://ontosys.io/id/p/narrative/a.rs/2","ofBuild":"https://ontosys.io/id/p/build/1","submoduleNotRead":"https://ontosys.io/id/p/file/sub","parent":["https://ontosys.io/id/p/commit/1"],"authoredBy":"https://ontosys.io/id/p/person/a","committedBy":"https://ontosys.io/id/p/person/b","tip":"https://ontosys.io/id/p/commit/2","refOf":"https://ontosys.io/id/p/project","builtAs":"https://ontosys.io/id/p/build/1","committedAt":"2026-12-20T20:36:25+01:30","title":["t"],"form":["SquashSubject"],"mergedAs":["https://ontosys.io/id/p/commit/3"],"includesCommit":["https://ontosys.io/id/p/commit/4"],"signedOffBy":["https://ontosys.io/id/p/person/signedoffby"],"coAuthoredBy":["https://ontosys.io/id/p/person/coauthoredby"],"reviewedBy":["https://ontosys.io/id/p/person/reviewedby"],"ackedBy":["https://ontosys.io/id/p/person/ackedby"],"testedBy":["https://ontosys.io/id/p/person/testedby"],"reportedBy":["https://ontosys.io/id/p/person/reportedby"],"suggestedBy":["https://ontosys.io/id/p/person/suggestedby"],"helpedBy":["https://ontosys.io/id/p/person/helpedby"],"cc":["https://ontosys.io/id/p/person/cc"],"trailerPerson":["https://ontosys.io/id/p/commit/5/trailer/1"],"person":["https://ontosys.io/id/p/person/t"],"tagObject":"https://ontosys.io/id/p/tag/v1","tags":"https://ontosys.io/id/p/commit/6","taggedBy":"https://ontosys.io/id/p/person/tagger","annotates":"https://ontosys.io/id/p/commit/7","inNotesRef":"https://ontosys.io/id/p/ref/refs/notes/commits","touched":["https://ontosys.io/id/p/file/a.rs"],"mentions":"https://ontosys.io/id/p/e/4","mentionIn":"https://ontosys.io/id/p/narrative/a.rs/0","resolvedAt":"https://ontosys.io/id/p/commit/8"}"#;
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
            format!("{s} <{c}mentions> <{i}e/4> ."),
            format!("{s} <{c}mentionIn> <{i}narrative/a.rs/0> ."),
            format!("{s} <{c}resolvedAt> <{i}commit/8> ."),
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
            format!("{s} <{c}parent> <{i}commit/1> ."),
            format!("{s} <{c}authoredBy> <{i}person/a> ."),
            format!("{s} <{c}committedBy> <{i}person/b> ."),
            format!("{s} <{c}tip> <{i}commit/2> ."),
            format!("{s} <{c}refOf> <{i}project> ."),
            format!("{s} <{c}builtAs> <{i}build/1> ."),
            format!("{s} <{c}committedAt> \"2026-12-20T20:36:25+01:30\"^^<{xsd}dateTime> ."),
            format!("{s} <{c}title> \"t\" ."),
            format!("{s} <{c}form> <{c}SquashSubject> ."),
            format!("{s} <{c}mergedAs> <{i}commit/3> ."),
            format!("{s} <{c}includesCommit> <{i}commit/4> ."),
            format!("{s} <{c}signedOffBy> <{i}person/signedoffby> ."),
            format!("{s} <{c}coAuthoredBy> <{i}person/coauthoredby> ."),
            format!("{s} <{c}reviewedBy> <{i}person/reviewedby> ."),
            format!("{s} <{c}ackedBy> <{i}person/ackedby> ."),
            format!("{s} <{c}testedBy> <{i}person/testedby> ."),
            format!("{s} <{c}reportedBy> <{i}person/reportedby> ."),
            format!("{s} <{c}suggestedBy> <{i}person/suggestedby> ."),
            format!("{s} <{c}helpedBy> <{i}person/helpedby> ."),
            format!("{s} <{c}cc> <{i}person/cc> ."),
            format!("{s} <{c}trailerPerson> <{i}commit/5/trailer/1> ."),
            format!("{s} <{c}person> <{i}person/t> ."),
            format!("{s} <{c}tagObject> <{i}tag/v1> ."),
            format!("{s} <{c}tags> <{i}commit/6> ."),
            format!("{s} <{c}taggedBy> <{i}person/tagger> ."),
            format!("{s} <{c}annotates> <{i}commit/7> ."),
            format!("{s} <{c}inNotesRef> <{i}ref/refs/notes/commits> ."),
            format!("{s} <{c}touched> <{i}file/a.rs> ."),
        ]
        .into_iter()
        .collect();
        let got: BTreeSet<String> = to_ntriples(line).unwrap().lines().map(str::to_string).collect();
        assert_eq!(got, want);
    }

    /// Runs git in `dir` with no user or system configuration, and no
    /// identity guessed from the machine: a commit names its author, as on
    /// any CI runner.
    fn git_in(dir: &std::path::Path, args: &[&str]) {
        let out = std::process::Command::new("git").args(["-c", "user.useConfigOnly=true"]).args(args).current_dir(dir).env("GIT_CONFIG_GLOBAL", "/dev/null").env("GIT_CONFIG_NOSYSTEM", "1").output().unwrap();
        assert!(out.status.success(), "{args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    /// A repository holding `a.rs` with `text`, committed `commits` times.
    fn repo(dir: &std::path::Path, text: &str, commits: usize) {
        std::fs::create_dir_all(dir).unwrap();
        git_in(dir, &["init", "-q"]);
        std::fs::write(dir.join("a.rs"), text).unwrap();
        git_in(dir, &["add", "a.rs"]);
        for n in 0..commits {
            git_in(dir, &["-c", "user.name=Ann Example", "-c", "user.email=ann@example.org", "commit", "-q", "--allow-empty", "-m", &n.to_string()]);
        }
    }

    fn input<'a>(repo: &'a std::path::Path, graph_nt: &'a str) -> Input<'a> {
        Input { repo, project_id: "p", build_iri: "", languages: &[crate::commands::Language::Rust], graph_nt, complexity_nt: "", build_nt: "", redact_emails: true, c_macros: None }
    }

    #[test]
    fn a_graph_that_names_no_project_is_refused() {
        let dir = std::env::temp_dir().join(format!("ontosys-narratives-noproject-{}", std::process::id()));
        repo(&dir, "// a\n", 1);
        let err = read(&input(&dir, "")).err().map(|e| e.to_string());
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(err.as_deref(), Some("the graph names no project; narratives link to one"));
    }

    /// The project's graph for `a.rs` holding `f`, documented `doc`.
    fn graph_of(doc: &str) -> String {
        let (p, int) = ("http://example.org/data/project/p", "^^<http://www.w3.org/2001/XMLSchema#integer>");
        let f = format!("{p}/file/a.rs");
        format!(
            "<{p}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://usefulinc.com/ns/doap#Project> .\n\
             <{p}> <http://example.org/code/hasFile> <{f}> .\n<{f}> <http://example.org/code/filePath> \"a.rs\" .\n\
             <{f}/fn/f> <https://ontosys.io/ns/code#inFile> <{f}> .\n<{f}/fn/f> <http://example.org/code/startLine> \"2\"{int} .\n\
             <{f}/fn/f> <http://example.org/code/endLine> \"2\"{int} .\n<{f}/fn/f> <http://example.org/code/documentation> \"{doc}\" .\n"
        )
    }

    #[test]
    fn history_lines_join_the_project() {
        let dir = tempfile::Builder::new().prefix("ontosys-narratives-history-").tempdir().unwrap();
        repo(dir.path(), "/// A.\nfn f() {}\n", 2);
        git_in(dir.path(), &["tag", "v1", "HEAD~1"]);
        git_in(dir.path(), &["-c", "user.name=Ann Example", "-c", "user.email=ann@example.org", "commit", "-q", "--allow-empty", "-m", "Add b (#3)\n\nCo-authored-by: Bo\n  Example <bo@example.org>"]);
        git_in(dir.path(), &["-c", "user.name=Cy Example", "-c", "user.email=cy@example.org", "tag", "-a", "v2", "-m", "By Dee Example <dee@example.org>."]);
        git_in(dir.path(), &["-c", "user.name=Ann Example", "-c", "user.email=ann@example.org", "notes", "add", "-m", "Seen by Eve Example <eve@example.org>.", "HEAD"]);
        let graph = graph_of("A.");
        let build = "<https://ontosys.io/id/p/build/7> <http://example.org/code/ofProject> <http://example.org/data/project/p> .\n";
        let input = Input { build_iri: "https://ontosys.io/id/p/build/7", build_nt: build, ..input(dir.path(), &graph) };
        let out = read(&input).unwrap().unwrap();
        let types: Vec<String> = out.jsonl.lines().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()["type"].as_str().unwrap().to_string()).collect();
        assert_eq!(types.iter().filter(|t| *t == "Commit").count(), 3);
        assert_eq!(types.iter().filter(|t| *t == "MergeRequest").count(), 1);
        assert_eq!(types.iter().filter(|t| *t == "Ref").count(), 5, "HEAD, main, the notes, v1 and v2");
        assert_eq!((types.iter().filter(|t| *t == "Tag").count(), types.iter().filter(|t| *t == "Note").count()), (1, 1));
        let m = &out.meta;
        assert_eq!((m.commits_found, m.commits_kept, m.islands, m.failed.values().sum::<usize>()), (3, 3, 0, 0), "{:?}", m.first_failures);
        assert!(m.verified.get("parent") == Some(&3) && m.verified.get("tip") == Some(&3) && m.verified.get("mergedAs") == Some(&1), "{:?}", m.verified);
        assert!(m.verified.get("taggedBy") == Some(&1) && m.verified.get("annotates") == Some(&1), "{:?}", m.verified);
        assert!(m.timings_ms.contains_key("history"));
        let read_node = out.jsonl.lines().last().unwrap();
        for total in ["\"commitsFound\":3", "\"commitsKept\":3", "\"lossyMessages\":0", "\"mergeRequests\":1", "\"tagsFound\":1", "\"tagsKept\":1", "\"notesFound\":1", "\"notesKept\":1", "\"touchedUnread\":0", "\"linksFailed\":0"] {
            assert!(read_node.contains(total), "{total}: {read_node}");
        }
        for who in ["ann@example.org", "Ann Example", "Cy Example", "dee@example.org", "eve@example.org"] {
            assert!(!out.jsonl.contains(who), "no person is written as text: {who}");
        }
        let typed: BTreeSet<&str> = out.jsonl.lines().filter(|l| l.contains("\"type\":\"Person\"")).filter_map(|l| l.split("\"id\":\"").nth(1)?.split('"').next()).collect();
        let linked: BTreeSet<&str> = out.jsonl.match_indices("https://ontosys.io/id/p/person/").map(|(i, _)| &out.jsonl[i..i + out.jsonl[i..].find('"').unwrap()]).collect();
        assert_eq!(linked, typed, "every person a line names is a Person node, a folded trailer's too");
        assert!(out.jsonl.contains("\"coAuthoredBy\""));
        assert_eq!(read(&input).unwrap().unwrap().jsonl, out.jsonl, "the same state, the same bytes");
    }

    #[test]
    fn documents_are_read_whatever_the_languages() {
        let dir = tempfile::Builder::new().prefix("ontosys-narratives-documents-").tempdir().unwrap();
        repo(dir.path(), "/// A.\nfn f() {}\n", 0);
        std::fs::create_dir_all(dir.path().join("docs")).unwrap();
        for (file, text) in [("README.md", "Intro.\n\n# Use\nRun it.\n"), ("docs/a.rst", "Title\n=====\n\nText.\n"), ("x.py", "# not read\n"), ("requirements.txt", "requests>=2\n"), ("CMakeLists.txt", "# no\n")] {
            std::fs::write(dir.path().join(file), text).unwrap();
        }
        git_in(dir.path(), &["add", "-A"]);
        git_in(dir.path(), &["-c", "user.name=Ann Example", "-c", "user.email=ann@example.org", "commit", "-q", "-m", "Docs."]);
        let graph = graph_of("A.");
        let out = read(&input(dir.path(), &graph)).unwrap().unwrap();
        let lines: Vec<serde_json::Value> = out.jsonl.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let sections: Vec<(&str, Option<&str>)> = lines.iter().filter(|l| l["type"] == "DocumentSection").map(|l| (l["inFile"].as_str().unwrap().rsplit_once("/file/").unwrap().1, l["heading"].as_str())).collect();
        assert_eq!(sections, [("README.md", None), ("README.md", Some("Use")), ("docs/a.rst", Some("Title")), ("requirements.txt", None)]);
        let text_files: Vec<&str> = lines.iter().filter(|l| l["type"] == "TextFile").map(|l| l["path"].as_str().unwrap()).collect();
        assert_eq!(text_files, ["CMakeLists.txt", "README.md", "docs/a.rst", "requirements.txt", "x.py"], "each file the commit touched, the documents among them");
        let m = &out.meta;
        assert_eq!((m.documents, m.sections_found, m.sections_kept, m.islands, m.failed.values().sum::<usize>()), (3, 4, 4, 0, 0), "{:?}", m.first_failures);
        assert!(m.verified.get("sections") == Some(&4) && m.verified.get("tiling") == Some(&4), "{:?}", m.verified);
        let read_node = out.jsonl.lines().last().unwrap();
        assert!(read_node.contains("\"touchedUnread\":0,\"documentsRead\":3,\"sectionsFound\":4,\"sectionsKept\":4"), "{read_node}");
        assert_eq!(read(&input(dir.path(), &graph)).unwrap().unwrap().jsonl, out.jsonl, "the same state, the same bytes");
    }

    /// A comment's code spans become mentions: a name its file defines
    /// links, one nothing defines is no match, and a module path links the
    /// module's file, a TextFile when the graph does not hold it.
    #[test]
    fn comments_link_the_code_they_name() {
        let dir = tempfile::Builder::new().prefix("ontosys-narratives-mentions-").tempdir().unwrap();
        let doc = "Calls `f`, `g`, `n` and `pkg.m`; reads conf/x.json:2 and conf/gone.json.";
        repo(dir.path(), &format!("/// {doc}\nfn f(n: u8) {{}}\n"), 0);
        std::fs::create_dir_all(dir.path().join("pkg")).unwrap();
        std::fs::write(dir.path().join("pkg/m.py"), "x = 1\n").unwrap();
        std::fs::create_dir_all(dir.path().join("conf")).unwrap();
        std::fs::write(dir.path().join("conf/x.json"), "{\n}\n").unwrap();
        git_in(dir.path(), &["add", "-A"]);
        git_in(dir.path(), &["-c", "user.name=Ann Example", "-c", "user.email=ann@example.org", "commit", "-q", "-m", "Code."]);
        let f = "http://example.org/data/project/p/file/a.rs/fn/f";
        let graph = graph_of(doc) + &format!("<{f}> <http://www.w3.org/2000/01/rdf-schema#label> \"f\" .\n<{f}> <http://codeontology.org/ontology/hasParameter> <{f}/param/0> .\n<{f}/param/0> <http://www.w3.org/2000/01/rdf-schema#label> \"n\" .\n");
        let out = read(&input(dir.path(), &graph)).unwrap().unwrap();
        let lines: Vec<serde_json::Value> = out.jsonl.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let got: Vec<(&str, &str)> = lines.iter().filter(|l| l["type"] == "Mention").map(|l| (l["text"].as_str().unwrap(), l["mentions"].as_str().or(l["unlinkedBecause"].as_str()).unwrap())).collect();
        let param = format!("{f}/param/0");
        let json = "https://ontosys.io/id/p/file/conf/x.json";
        assert_eq!(got, [("f", f), ("g", "NoMatch"), ("n", param.as_str()), ("pkg.m", "https://ontosys.io/id/p/file/pkg/m.py"), ("conf/x.json:2", json), ("conf/gone.json", "NoMatch")], "`n` is f's parameter: the doc documents f");
        let path = lines.iter().find(|l| l["text"] == "conf/x.json:2").unwrap();
        assert_eq!((&path["mentionsLine"], &path["mentionsEndLine"]), (&serde_json::json!(2), &serde_json::json!(2)));
        assert!(lines.iter().any(|l| l["type"] == "TextFile" && l["id"] == json), "a path's file the graph does not hold is written as a TextFile");
        let m = &out.meta;
        assert_eq!((m.mentions_found, m.mentions_kept, m.mentions_linked, m.islands, m.failed.values().sum::<usize>()), (6, 6, 4, 0, 0), "{:?}", m.first_failures);
        assert_eq!((m.verified.get("mentionSpans"), m.verified.get("mentions"), m.verified.get("unlinkedBecause").is_some()), (Some(&6), Some(&4), true));
        let read_node = out.jsonl.lines().last().unwrap();
        assert!(read_node.contains("\"sectionsKept\":0,\"mentionsFound\":6,\"mentionsKept\":6,\"mentionsLinked\":4"), "{read_node}");
    }

    /// A document's mentions resolve from its folder and the root, its bare
    /// names in no scope; a commit's are kept to the files it touched that
    /// the built commit holds, and record the built commit; a shallow
    /// boundary's have no scope.
    #[test]
    fn documents_and_commits_link_what_they_name() {
        let dir = tempfile::Builder::new().prefix("ontosys-narratives-scopes-").tempdir().unwrap();
        let d = dir.path().join("src");
        repo(&d, "/// A.\nfn f() {}\n", 1);
        let commit = |msg: &str| git_in(&d, &["-c", "user.name=Ann Example", "-c", "user.email=ann@example.org", "commit", "-q", "-m", msg]);
        let write = |path: &str, text: &str| {
            std::fs::create_dir_all(d.join(path).parent().unwrap()).unwrap();
            std::fs::write(d.join(path), text).unwrap();
        };
        write("README.md", "# Read\n\nSee `f`, `x.y.z`, docs/b.md, conf/run.sh and ./a.rs.\n");
        write("conf/run.sh", "true\n");
        write("docs/b.md", "Back to ../a.rs and ./c.md.\n");
        write("docs/c.md", "C.\n");
        git_in(&d, &["add", "-A"]);
        commit("Docs.");
        write("a.rs", "/// A.\nfn f() {}\n\n");
        write("docs/c.md", "C, again.\n");
        write("tmp/gone.txt", "x\n");
        git_in(&d, &["add", "-A"]);
        commit("Uses `f`, `g`, docs/b.md, docs/c.md and tmp/gone.txt.");
        git_in(&d, &["rm", "-q", "tmp/gone.txt"]);
        commit("Drops tmp/gone.txt.");
        let graph = graph_of("A.") + "<http://example.org/data/project/p/file/a.rs/fn/f> <http://www.w3.org/2000/01/rdf-schema#label> \"f\" .\n";
        let mention_lines = |repo: &std::path::Path| -> Vec<(String, String, String, Option<String>)> {
            let out = read(&input(repo, &graph)).unwrap().unwrap();
            let text_file = r#""type":"TextFile","id":"https://ontosys.io/id/p/file/conf/run.sh""#;
            assert!(out.jsonl.contains(text_file), "what a document names has a node, shallow or not");
            assert_eq!((out.meta.islands, out.meta.failed.values().sum::<usize>(), out.meta.mentions_found, out.meta.mentions_kept), (0, 0, out.meta.mentions_kept, out.meta.mentions_found), "{:?}", out.meta.first_failures);
            let short = |s: &str| s.rsplit_once("/id/p/").map_or(s.to_string(), |(_, r)| r.split("/mention/").next().unwrap().to_string()).replace("http://example.org/data/project/p/", "");
            out.jsonl.lines().map(|l| serde_json::from_str::<serde_json::Value>(l).unwrap()).filter(|l| l["type"] == "Mention").map(|l| {
                let to = l["mentions"].as_str().map(short).or(l["unlinkedBecause"].as_str().map(String::from)).unwrap();
                (short(l["mentionIn"].as_str().unwrap()), l["text"].as_str().unwrap().to_string(), to, l["resolvedAt"].as_str().map(short))
            }).collect()
        };
        let head = format!("commit/{}", String::from_utf8(std::process::Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&d).output().unwrap().stdout).unwrap().trim());
        let uses = format!("commit/{}", String::from_utf8(std::process::Command::new("git").args(["rev-parse", "HEAD~1"]).current_dir(&d).output().unwrap().stdout).unwrap().trim());
        let got = mention_lines(&d);
        let of = |who: &str| -> Vec<(&str, &str, Option<&str>)> { got.iter().filter(|g| g.0.starts_with(who)).map(|g| (g.1.as_str(), g.2.as_str(), g.3.as_deref())).collect() };
        assert_eq!(of("narrative/README.md"), [("f", "NoScope", None), ("x.y.z", "NoMatch", None), ("docs/b.md", "file/docs/b.md", None), ("conf/run.sh", "file/conf/run.sh", None), ("./a.rs", "file/a.rs", None)]);
        assert_eq!(of("narrative/docs/b.md"), [("../a.rs", "file/a.rs", None), ("./c.md", "file/docs/c.md", None)]);
        assert_eq!(of(&uses), [("f", "file/a.rs/fn/f", Some(head.as_str())), ("g", "NoMatch", Some(head.as_str())), ("docs/b.md", "NoMatch", Some(head.as_str())), ("docs/c.md", "file/docs/c.md", Some(head.as_str())), ("tmp/gone.txt", "NoMatch", Some(head.as_str()))], "only what it touched and the built commit holds");
        assert_eq!(of(&head), [("tmp/gone.txt", "NoMatch", Some(head.as_str()))]);
        write("docs/b.md", "Back to ../a.rs and ./c.md, edited.\n");
        let edited = mention_lines(&d);
        let b: Vec<(&str, &str)> = edited.iter().filter(|g| g.0.starts_with("narrative/docs/b.md")).map(|g| (g.1.as_str(), g.2.as_str())).collect();
        assert_eq!(b, [("../a.rs", "FileChangedSinceCommit"), ("./c.md", "FileChangedSinceCommit")], "the working copy is not the blob read");
        write("docs/b.md", "Back to ../a.rs and ./c.md.\n");
        let url = format!("file://{}", d.display());
        git_in(dir.path(), &["clone", "-q", "--depth", "1", &url, "shallow"]);
        let shallow = mention_lines(&dir.path().join("shallow"));
        let boundary: Vec<(&str, &str)> = shallow.iter().filter(|g| g.0 == head).map(|g| (g.1.as_str(), g.2.as_str())).collect();
        assert_eq!(boundary, [("tmp/gone.txt", "NoScope")], "a boundary's touched files were not read");
    }

    #[test]
    fn only_files_at_the_built_commit_are_linked() {
        let dir = tempfile::Builder::new().prefix("ontosys-narratives-touched-").tempdir().unwrap();
        repo(dir.path(), "/// A.\nfn f() {}\n", 1);
        for (n, file, text) in [(1, "gone.md", Some("Gone.\n")), (2, "notes.md", Some("Notes.\n")), (3, "gone.md", None)] {
            match text {
                Some(text) => std::fs::write(dir.path().join(file), text).unwrap(),
                None => std::fs::remove_file(dir.path().join(file)).unwrap(),
            }
            git_in(dir.path(), &["add", "-A"]);
            git_in(dir.path(), &["-c", "user.name=Ann Example", "-c", "user.email=ann@example.org", "commit", "-q", "-m", &format!("Step {n}.")]);
        }
        let graph = graph_of("A.");
        let out = read(&input(dir.path(), &graph)).unwrap().unwrap();
        let lines: Vec<serde_json::Value> = out.jsonl.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let text_files: Vec<&str> = lines.iter().filter(|l| l["type"] == "TextFile").map(|l| l["id"].as_str().unwrap()).collect();
        assert_eq!(text_files, ["https://ontosys.io/id/p/file/notes.md"], "a file the graph does not hold, at the built commit");
        let touched: BTreeSet<&str> = lines.iter().filter(|l| l["type"] == "Commit").flat_map(|l| l["touched"].as_array().into_iter().flatten()).map(|v| v.as_str().unwrap()).collect();
        assert_eq!(touched, ["http://example.org/data/project/p/file/a.rs", "https://ontosys.io/id/p/file/notes.md"].into(), "gone.md is no link");
        assert!(!out.jsonl.contains("gone.md"));
        let m = &out.meta;
        assert_eq!((m.verified.get("touched"), m.touched_unread, m.islands, m.failed.values().sum::<usize>()), (Some(&4), 0, 0, 0), "{:?}", m.first_failures);
    }

    #[test]
    fn read_notes_shallow_clones_missing_blobs_and_failures() {
        let base = std::env::temp_dir().join(format!("ontosys-narratives-read-{}", std::process::id()));
        let src = base.join("src");
        repo(&src, "/// A.\nfn f() {}\n", 2);
        git_in(&src, &["config", "uploadpack.allowfilter", "true"]);
        let url = format!("file://{}", src.display());
        git_in(&base, &["clone", "-q", "--depth", "1", &url, "shallow"]);
        git_in(&base, &["clone", "-q", "--filter=blob:none", "--no-checkout", &url, "partial"]);
        git_in(&src, &["-c", "user.name=Ann Example", "-c", "user.email=ann@example.org", "notes", "add", "-m", "A note.", "HEAD"]);
        git_in(&base, &["clone", "-q", "--filter=tree:0", "--no-checkout", &url, "treeless"]);
        git_in(&base.join("treeless"), &["fetch", "-q", "origin", "refs/notes/commits:refs/notes/commits"]);
        git_in(&base, &["clone", "-q", "--filter=tree:0", "--no-checkout", &url, "no-trees"]);
        let (p, int) = ("http://example.org/data/project/p", "^^<http://www.w3.org/2001/XMLSchema#integer>");
        let f = format!("{p}/file/a.rs");
        let graph = format!(
            "<{p}> <http://example.org/code/hasFile> <{f}> .\n<{f}> <http://example.org/code/filePath> \"a.rs\" .\n\
             <{f}/fn/f> <https://ontosys.io/ns/code#inFile> <{f}> .\n<{f}/fn/f> <http://example.org/code/startLine> \"2\"{int} .\n\
             <{f}/fn/f> <http://example.org/code/endLine> \"2\"{int} .\n<{f}/fn/f> <http://example.org/code/documentation> \"B.\" .\n"
        );
        let shallow = read(&input(&base.join("shallow"), &graph)).unwrap().unwrap().meta;
        let summary = narratives_summary(&base.join("shallow"), &graph).unwrap();
        let partial = read(&input(&base.join("partial"), &graph)).unwrap().unwrap().meta;
        let treeless = read(&input(&base.join("treeless"), &graph)).unwrap().unwrap().meta;
        // fetching the notes ref brought HEAD's tree along; this clone holds no tree
        let no_trees = read(&input(&base.join("no-trees"), &graph)).unwrap().unwrap().meta;
        std::fs::remove_dir_all(&base).unwrap();
        assert!(shallow.shallow && shallow.notes[0].contains("shallow"), "{:?}", shallow.notes);
        assert_eq!(shallow.failed.get("documents"), Some(&1), "the graph's doc says B., the comment A.: {:?}", shallow.first_failures);
        assert!(summary.contains("\nFAILED documents a.rs:1 "), "{summary}");
        assert_eq!((partial.files, partial.blobs_missing), (0, 1), "a blob the clone does not hold is counted, never fetched");
        assert!(partial.notes.iter().any(|n| n == "1 blobs are not in the local repository; they were not read"), "{:?}", partial.notes);
        assert!(treeless.notes.iter().any(|n| n == "the trees of 1 notes refs are not in the local repository; their notes were not read"), "{:?}", treeless.notes);
        assert_eq!(treeless.failed.get("annotates"), None, "git cannot list them either");
        assert!(no_trees.notes.iter().any(|n| n == "trees are not in the local repository; touched was not read"), "{:?}", no_trees.notes);
        assert_eq!((no_trees.touched_unread, no_trees.failed.get("touched")), (2, None), "every commit, and git cannot list them either");
    }
}

