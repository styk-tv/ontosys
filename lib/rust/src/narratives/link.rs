//! Narratives: each run a node with its stored text, anchored in its file
//! and linked to the graph by the rule its position names, or saying why
//! it is not.

use super::facts::{Entity, FileFacts, GraphFacts};
use super::kinds::{kinds, Kind};
use super::mentions::Mention;
use super::people::{tokenize, Mailmap, Salt};
use super::runs::{Family, Lang, Position, Run, Target};
use crate::ontology::instance_iri;
use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};

/// An evidence link from a narrative to an entity.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum LinkKind {
    Documents,
    Precedes,
    CommentsInside,
}

/// Why a narrative has no primary link.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub(crate) enum Reason {
    InSyntaxError,
    FileChangedSinceCommit,
    NotInGraph,
    /// A note on an object that is not among the commits read.
    NotInHistory,
    /// A mention whose name more than one candidate in scope has.
    AmbiguousMention,
    /// A mention that nothing in scope has the name of.
    NoMatch,
    /// A bare name in a text that has no scope for one.
    NoScope,
}

impl Reason {
    /// The term's local name in the narratives vocabulary (`code:<name>`).
    pub(crate) fn local(self) -> &'static str {
        match self {
            Reason::InSyntaxError => "InSyntaxError",
            Reason::FileChangedSinceCommit => "FileChangedSinceCommit",
            Reason::NotInGraph => "NotInGraph",
            Reason::NotInHistory => "NotInHistory",
            Reason::AmbiguousMention => "AmbiguousMention",
            Reason::NoMatch => "NoMatch",
            Reason::NoScope => "NoScope",
        }
    }
}

/// One narrative.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Narrative {
    pub iri: String,
    pub path: String,
    pub lang: Lang,
    pub blob: String,
    pub run: Run,
    /// The text, every identity replaced by its token.
    pub text: String,
    pub persons: BTreeSet<String>,
    pub kinds: Vec<Kind>,
    /// The graph's File node, or a TextFile node for a file it does not hold.
    pub in_file: String,
    pub links: Vec<(LinkKind, String)>,
    pub unlinked: Option<Reason>,
    /// A Go comment group of the graph's with the same file and lines.
    pub same_run_as: Option<String>,
    /// The code its text names, in text order.
    pub mentions: Vec<Mention>,
}

/// One file of the built commit.
pub(crate) struct FileInput<'a> {
    pub path: &'a str,
    pub lang: Lang,
    pub blob_oid: &'a str,
    pub blob: &'a [u8],
    /// The working file is there and its bytes differ from the blob.
    pub changed: bool,
}

/// The narratives of one file's runs.
pub(crate) fn narratives(project_id: &str, file: &FileInput, runs: Vec<Run>, facts: &GraphFacts, salt: &Salt, mailmap: &Mailmap) -> Vec<Narrative> {
    let held = facts.files.get(file.path);
    let in_file = held.map_or_else(|| instance_iri(project_id, "file", file.path).as_str().to_string(), |f| f.iri.clone());
    // A C field or member a leading doc documents takes no trailing one.
    let documented: BTreeSet<usize> = runs.iter().filter(|r| r.position == Position::Doc).filter_map(|r| r.target.as_ref().map(|t| t.line)).collect();
    let mut seen: HashMap<String, usize> = HashMap::new();
    runs.into_iter()
        .map(|run| {
            let (text, persons) = tokenize(&run.text, salt, mailmap, &facts.decorators);
            let key = numbered_key(file.path, &text, &mut seen);
            let (links, unlinked) = links(&run, file, held, &in_file, &documented);
            let same_run_as = held.and_then(|f| f.go_groups.iter().find(|g| (g.0, g.1) == (run.start_line, run.end_line))).map(|g| g.2.clone());
            Narrative {
                iri: instance_iri(project_id, "narrative", &key).as_str().to_string(),
                path: file.path.to_string(),
                lang: file.lang,
                blob: file.blob_oid.to_string(),
                kinds: kinds(&text),
                run,
                text,
                persons,
                in_file: in_file.clone(),
                links,
                unlinked,
                same_run_as,
                mentions: Vec::new(),
            }
        })
        .collect()
}

/// The key of a file's next narrative with this text: `<path>/<12 hex of
/// its sha256>`, and `-<n>` for its n-th repeat in the file.
pub(crate) fn numbered_key(path: &str, text: &str, seen: &mut HashMap<String, usize>) -> String {
    let hex: String = Sha256::digest(text.as_bytes()).iter().take(6).map(|b| format!("{b:02x}")).collect();
    let n = seen.entry(hex.clone()).or_insert(0);
    *n += 1;
    if *n == 1 {
        format!("{path}/{hex}")
    } else {
        format!("{path}/{hex}-{n}")
    }
}

/// A run's links, sorted, and the reason it has no primary link when its
/// position names one.
fn links(run: &Run, file: &FileInput, held: Option<&FileFacts>, file_iri: &str, documented: &BTreeSet<usize>) -> (Vec<(LinkKind, String)>, Option<Reason>) {
    let primary = match run.position {
        Position::Doc => Some(LinkKind::Documents),
        Position::AboveDeclaration => Some(LinkKind::Precedes),
        Position::InsideBody => Some(LinkKind::CommentsInside),
        Position::Trailing => run.target.as_ref().filter(|t| !documented.contains(&t.line)).map(|_| LinkKind::Documents),
        Position::FileHeader | Position::Elsewhere => None,
    };
    let refuse = |why| (Vec::new(), primary.map(|_| why));
    if run.in_error {
        return refuse(Reason::InSyntaxError);
    }
    if file.changed {
        return refuse(Reason::FileChangedSinceCommit);
    }
    let Some(held) = held else { return refuse(Reason::NotInGraph) };
    // a doc of a declaration of several names documents each one the graph
    // holds; two of one name on one line (a type and its variable) are two
    let mut documents: Vec<String> = Vec::new();
    match (primary, &run.target, run.family) {
        (Some(LinkKind::Documents), None, Family::InnerDoc | Family::Docstring) => documents.push(file_iri.to_string()),
        (Some(LinkKind::Documents), Some(t), _) => {
            for t in std::iter::once(t).chain(&run.also) {
                if let Some(e) = entities_at(held, t).find(|e| !documents.contains(&e.iri)) {
                    documents.push(e.iri.clone());
                }
            }
        }
        _ => {}
    }
    let precedes = match (primary, &run.target) {
        (Some(LinkKind::Precedes), Some(t)) => entities_at(held, t).next().map(|e| e.iri.clone()),
        _ => None,
    };
    let inside = encloser(held, run, &documents).map(|e| e.iri.clone());
    let found = match primary {
        Some(LinkKind::Documents) => !documents.is_empty(),
        Some(LinkKind::Precedes) => precedes.is_some(),
        Some(LinkKind::CommentsInside) => inside.is_some(),
        None => true,
    };
    let mut out: Vec<(LinkKind, String)> = documents.into_iter().map(|i| (LinkKind::Documents, i)).collect();
    out.extend([(LinkKind::Precedes, precedes), (LinkKind::CommentsInside, inside)].into_iter().filter_map(|(k, iri)| iri.map(|i| (k, i))));
    out.sort();
    (out, (!found).then_some(Reason::NotInGraph))
}

/// The entities a target names, lowest IRI first: those starting on its
/// line, with its name for a label when both are known; never a Go `impl`
/// holder, which starts on its first method's line.
fn entities_at<'f>(file: &'f FileFacts, t: &Target) -> impl Iterator<Item = &'f Entity> {
    let mut at: Vec<&Entity> = file
        .entities
        .iter()
        .filter(|e| e.start == Some(t.line) && !e.go_impl)
        .filter(|e| match (&e.label, &t.name) {
            (Some(label), Some(name)) => label == name,
            _ => true,
        })
        .collect();
    at.sort_by(|a, b| a.iri.cmp(&b.iri));
    at.into_iter()
}

/// The innermost entity that encloses a run: it starts on or before the
/// run's first line and ends on or after its last. Not an entity the run
/// documents, not one without an end line, not a Go `impl` holder (its span
/// runs from its first method to its last). Ties go to the later start,
/// then the lowest IRI.
fn encloser<'f>(file: &'f FileFacts, run: &Run, documented: &[String]) -> Option<&'f Entity> {
    file.entities
        .iter()
        .filter(|e| !e.go_impl && !documented.contains(&e.iri))
        .filter(|e| e.start.is_some_and(|s| s <= run.start_line) && e.end.is_some_and(|end| end >= run.end_line))
        .max_by(|a, b| a.start.cmp(&b.start).then_with(|| b.iri.cmp(&a.iri)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::people::salt;
    use Family::*;
    use LinkKind::*;
    use Position::*;

    fn run(position: Position, family: Family, lines: (usize, usize), target: Option<(usize, Option<&str>)>, text: &str) -> Run {
        Run {
            family,
            position,
            start_byte: 0,
            end_byte: 1,
            start_line: lines.0,
            end_line: lines.1,
            tokens: vec![(0, 1)],
            text: text.into(),
            target: target.map(|(line, name)| Target { line, name: name.map(String::from) }),
            also: Vec::new(),
            inner_of_mod: false,
            in_error: false,
        }
    }

    fn entity(iri: &str, label: Option<&str>, span: (usize, usize)) -> Entity {
        Entity { iri: iri.into(), label: label.map(String::from), start: Some(span.0), end: Some(span.1), ..Entity::default() }
    }

    fn facts(path: &str, entities: Vec<Entity>) -> GraphFacts {
        let file = FileFacts { iri: format!("g:{path}"), entities, ..FileFacts::default() };
        GraphFacts { project_iri: "g:p".into(), files: [(path.to_string(), file)].into(), ..GraphFacts::default() }
    }

    fn input(path: &str) -> FileInput<'_> {
        FileInput { path, lang: Lang::Rust, blob_oid: "b0", blob: b"", changed: false }
    }

    fn read(file: &FileInput, runs: Vec<Run>, facts: &GraphFacts) -> Vec<Narrative> {
        narratives("p", file, runs, facts, &salt(&["r".into()]).unwrap(), &Mailmap::parse(""))
    }

    fn links_of(n: &Narrative) -> Vec<(LinkKind, &str)> {
        n.links.iter().map(|(k, i)| (*k, i.as_str())).collect()
    }

    #[test]
    fn repeats_are_numbered_in_byte_order() {
        let g = facts("a.rs", vec![]);
        let runs = vec![run(Elsewhere, Plain, (1, 1), None, "x"), run(Elsewhere, Plain, (2, 2), None, "y"), run(Elsewhere, Plain, (3, 3), None, "x")];
        let n = read(&input("a.rs"), runs, &g);
        let x: String = Sha256::digest(b"x").iter().take(6).map(|b| format!("{b:02x}")).collect();
        assert_eq!(n[0].iri, format!("https://ontosys.io/id/p/narrative/a.rs/{x}"));
        assert_eq!(n[2].iri, format!("https://ontosys.io/id/p/narrative/a.rs/{x}-2"));
        assert!(!n[1].iri.ends_with("-2"));
        assert_eq!((n[0].in_file.as_str(), n[0].blob.as_str(), n[0].path.as_str()), ("g:a.rs", "b0", "a.rs"));
    }

    #[test]
    fn a_field_doc_documents_the_field_not_its_struct() {
        let g = facts("a.rs", vec![entity("g:S", Some("S"), (1, 5)), entity("g:S/f", Some("f"), (3, 3))]);
        let n = read(&input("a.rs"), vec![run(Doc, OuterDoc, (2, 2), Some((3, Some("f"))), "the f")], &g);
        assert_eq!(links_of(&n[0]), [(Documents, "g:S/f"), (CommentsInside, "g:S")]);
        assert_eq!(n[0].unlinked, None);
    }

    #[test]
    fn inside_body_names_the_innermost_function() {
        let g = facts("a.rs", vec![entity("g:outer", Some("outer"), (1, 10)), entity("g:inner", Some("inner"), (3, 6)), entity("g:b", None, (3, 6)), entity("g:a", None, (3, 6))]);
        let n = read(&input("a.rs"), vec![run(InsideBody, Plain, (4, 5), None, "c"), run(InsideBody, Plain, (8, 8), None, "d")], &g);
        assert_eq!(links_of(&n[0]), [(CommentsInside, "g:a")], "the later start, then the lowest IRI");
        assert_eq!(links_of(&n[1]), [(CommentsInside, "g:outer")]);
    }

    #[test]
    fn go_impl_holders_never_enclose() {
        let mut holder = entity("g:impl/File", None, (1, 20));
        holder.go_impl = true;
        let g = facts("m.go", vec![holder, entity("g:impl/File/fn/Read", Some("Read"), (5, 8)), entity("g:no-end", None, (1, 1))]);
        let mut no_end = g.clone();
        no_end.files.get_mut("m.go").unwrap().entities[2].end = None;
        let n = read(&input("m.go"), vec![run(InsideBody, Plain, (6, 6), None, "in"), run(Elsewhere, Plain, (12, 12), None, "between")], &no_end);
        assert_eq!(links_of(&n[0]), [(CommentsInside, "g:impl/File/fn/Read")]);
        assert!(n[1].links.is_empty() && n[1].unlinked.is_none(), "{:?}", n[1].links);
    }

    #[test]
    fn a_go_method_doc_names_the_method_not_its_impl_holder() {
        let mut holder = entity("g:impl/File", None, (5, 20));
        holder.go_impl = true;
        let g = facts("m.go", vec![holder, entity("g:impl/File/fn/Read", Some("Read"), (5, 8))]);
        let n = read(&input("m.go"), vec![run(Doc, Plain, (4, 4), Some((5, Some("Read"))), "Read reads.")], &g);
        assert_eq!(links_of(&n[0]), [(Documents, "g:impl/File/fn/Read")], "the holder starts on its first method's line");
    }

    #[test]
    fn a_go_group_names_its_graph_node() {
        let mut g = facts("m.go", vec![]);
        g.files.get_mut("m.go").unwrap().go_groups = vec![(3, 4, "g:m.go/fn/New/comment/1".into())];
        let n = read(&input("m.go"), vec![run(Elsewhere, Plain, (3, 4), None, "a"), run(Elsewhere, Plain, (3, 3), None, "b")], &g);
        assert_eq!(n[0].same_run_as.as_deref(), Some("g:m.go/fn/New/comment/1"));
        assert_eq!(n[1].same_run_as, None);
    }

    #[test]
    fn a_module_doc_documents_the_file() {
        let g = facts("a.rs", vec![entity("g:m", Some("m"), (4, 9))]);
        let mut inner = run(Doc, InnerDoc, (5, 5), Some((4, Some("m"))), "the m");
        inner.inner_of_mod = true;
        let runs = vec![run(Doc, InnerDoc, (1, 1), None, "the crate"), run(Doc, Docstring, (2, 2), None, "a module"), inner];
        let n = read(&input("a.rs"), runs, &g);
        assert_eq!(links_of(&n[0]), [(Documents, "g:a.rs")]);
        assert_eq!(links_of(&n[1]), [(Documents, "g:a.rs")]);
        assert_eq!(links_of(&n[2]), [(Documents, "g:m")], "an inline module's inner doc documents the module");
    }

    #[test]
    fn a_doc_with_no_declaration_after_it_is_not_in_the_graph() {
        let g = facts("a.rs", vec![entity("g:f", Some("f"), (3, 3))]);
        let runs = vec![
            run(Doc, OuterDoc, (1, 1), None, "end of block"),
            run(Doc, OuterDoc, (2, 2), Some((3, Some("g"))), "another name"),
            run(Doc, OuterDoc, (4, 4), Some((5, None)), "nothing there"),
            run(Doc, OuterDoc, (6, 6), Some((3, None)), "no name to compare"),
        ];
        let n = read(&input("a.rs"), runs, &g);
        assert_eq!(n.iter().map(|n| n.unlinked).collect::<Vec<_>>(), [Some(Reason::NotInGraph), Some(Reason::NotInGraph), Some(Reason::NotInGraph), None]);
        assert_eq!(links_of(&n[3]), [(Documents, "g:f")]);
    }

    #[test]
    fn a_plain_comment_above_a_method_precedes_it_inside_its_class() {
        let g = facts("a.py", vec![entity("g:C", Some("C"), (1, 9)), entity("g:C/m", Some("m"), (3, 5))]);
        let n = read(&input("a.py"), vec![run(AboveDeclaration, Plain, (2, 2), Some((3, Some("m"))), "above m"), run(AboveDeclaration, Plain, (7, 7), Some((8, Some("x"))), "nothing")], &g);
        assert_eq!(links_of(&n[0]), [(Precedes, "g:C/m"), (CommentsInside, "g:C")]);
        assert_eq!((links_of(&n[1]), n[1].unlinked), (vec![(CommentsInside, "g:C")], Some(Reason::NotInGraph)), "the encloser stays; the missing primary is said");
    }

    #[test]
    fn a_c_trailing_comment_documents_only_an_undocumented_member() {
        let g = facts("a.h", vec![entity("g:s", Some("s"), (1, 6)), entity("g:s/a", Some("a"), (2, 2)), entity("g:s/b", Some("b"), (4, 4))]);
        let runs = vec![
            run(Trailing, Plain, (2, 2), Some((2, Some("a"))), "the a"),
            run(Doc, Plain, (3, 3), Some((4, Some("b"))), "the b"),
            run(Trailing, Plain, (4, 4), Some((4, Some("b"))), "b again"),
            run(Trailing, Plain, (5, 5), None, "no member"),
        ];
        let n = read(&input("a.h"), runs, &g);
        assert_eq!(links_of(&n[0]), [(Documents, "g:s/a"), (CommentsInside, "g:s")]);
        assert_eq!(links_of(&n[2]), [(CommentsInside, "g:s/b")], "b has a leading doc; the comment sits inside b's line");
        assert_eq!((n[2].unlinked, n[3].unlinked), (None, None), "no primary was due");
    }

    #[test]
    fn a_reason_stands_in_for_a_missing_primary_link() {
        let g = facts("a.rs", vec![entity("g:f", Some("f"), (2, 9))]);
        let mut broken = run(Doc, OuterDoc, (1, 1), Some((2, Some("f"))), "doc");
        broken.in_error = true;
        let n = read(&input("a.rs"), vec![broken], &g);
        assert_eq!((n[0].links.is_empty(), n[0].unlinked), (true, Some(Reason::InSyntaxError)));
        let changed = FileInput { changed: true, ..input("a.rs") };
        let n = read(&changed, vec![run(Doc, OuterDoc, (1, 1), Some((2, Some("f"))), "doc"), run(InsideBody, Plain, (3, 3), None, "in"), run(FileHeader, Plain, (1, 1), None, "h")], &g);
        assert_eq!(n.iter().map(|n| (n.links.len(), n.unlinked)).collect::<Vec<_>>(), [(0, Some(Reason::FileChangedSinceCommit)), (0, Some(Reason::FileChangedSinceCommit)), (0, None)]);
        let n = read(&input("other.rs"), vec![run(Doc, OuterDoc, (1, 1), Some((2, Some("f"))), "doc"), run(Elsewhere, Plain, (5, 5), None, "e")], &g);
        assert_eq!(n[0].in_file, "https://ontosys.io/id/p/file/other.rs", "a file the graph does not hold is a text file");
        assert_eq!((n[0].unlinked, n[1].unlinked), (Some(Reason::NotInGraph), None));
    }

    /// Each reason's term, as the vocabulary names it; `NoScope` is written
    /// for a document's or an unread commit's bare names.
    #[test]
    fn each_reason_names_its_term() {
        use Reason::*;
        let all = [InSyntaxError, FileChangedSinceCommit, NotInGraph, NotInHistory, AmbiguousMention, NoMatch, NoScope];
        assert_eq!(all.map(Reason::local), ["InSyntaxError", "FileChangedSinceCommit", "NotInGraph", "NotInHistory", "AmbiguousMention", "NoMatch", "NoScope"]);
    }

    #[test]
    fn the_stored_text_holds_tokens_and_its_kinds() {
        let g = facts("a.rs", vec![]);
        let n = read(&input("a.rs"), vec![run(Elsewhere, Plain, (1, 1), None, "TODO ask jane@x.org")], &g);
        assert!(n[0].text.starts_with("TODO ask [person:") && !n[0].text.contains('@'), "{}", n[0].text);
        assert_eq!((n[0].persons.len(), n[0].kinds.as_slice()), (1, [Kind::Task].as_slice()));
        assert_eq!(n[0].run.text, "TODO ask jane@x.org", "the run keeps the text as read");
    }
}
