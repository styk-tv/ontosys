//! # Docs Builder
//!
//! Builds structured documentation metadata (`docs.json`) from extracted
//! comments and markdown files.

use std::collections::BTreeMap;
use serde::Serialize;
use crate::ontology::{metadata, Literal, Term, TripleSet};
use crate::parser::comment_extractor::{CommentKind, ExtractedComment, FileComments};
use crate::parser::markdown_parser::MarkdownFile;
use crate::parser::AstNode;

/// Top-level docs metadata structure written to `docs.json`
#[derive(Debug, Clone, Serialize)]
pub struct DocsMetadata {
    pub version: String,
    pub generated: String,
    pub files: BTreeMap<String, FileDocsEntry>,
    pub markdown: BTreeMap<String, MarkdownEntry>,
    pub summary: DocsSummary,
}

/// Docs entry for a single source file
#[derive(Debug, Clone, Serialize)]
pub struct FileDocsEntry {
    pub language: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub module_doc: Option<String>,
    pub comments: Vec<CommentEntry>,
}

/// A single comment in the docs output
#[derive(Debug, Clone, Serialize)]
pub struct CommentEntry {
    pub kind: String,
    pub text: String,
    pub line: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_iri: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub marker: Option<String>,
}

/// A markdown file entry in the docs output
#[derive(Debug, Clone, Serialize)]
pub struct MarkdownEntry {
    pub headings: Vec<MarkdownHeadingEntry>,
    pub content: String,
}

/// A heading within a markdown file
#[derive(Debug, Clone, Serialize)]
pub struct MarkdownHeadingEntry {
    pub level: usize,
    pub text: String,
    pub line: usize,
}

/// Summary statistics for the docs metadata
#[derive(Debug, Clone, Serialize)]
pub struct DocsSummary {
    pub total_doc_comments: usize,
    pub total_regular_comments: usize,
    pub total_todos: usize,
    pub total_fixmes: usize,
    pub markdown_files: usize,
}

/// Builder that accumulates docs metadata from multiple files
pub struct DocsBuilder {
    files: BTreeMap<String, FileDocsEntry>,
    markdown: BTreeMap<String, MarkdownEntry>,
}

impl DocsBuilder {
    pub fn new() -> Self {
        Self {
            files: BTreeMap::new(),
            markdown: BTreeMap::new(),
        }
    }

    /// Add a source file's comments, each doc comment linked to the
    /// definition it sits on. With no graph at hand, the graph `ast_nodes`
    /// make is the one named: every IRI is scoped by its file, so a file's
    /// own nodes give the IRIs the whole graph gives them.
    pub fn add_source_file(
        &mut self,
        relative_path: &str,
        file_comments: FileComments,
        ast_nodes: &[AstNode],
        project_id: &str,
    ) {
        let graph = crate::graph::GraphBuilder::new(project_id)
            .build_from_ast(ast_nodes)
            .map(|t| GraphEntities::from_triples(&t))
            .unwrap_or_default();
        let mut entities: Vec<EntityAt> = graph.by_file.values().flatten().cloned().collect();
        entities.sort();
        self.add_comments(relative_path, file_comments, &entities, Some(&graph));
    }

    /// Add a source file's comments, each doc comment linked to the nearest
    /// of `entities` (the file's definitions in the graph, as
    /// [`GraphEntities::in_file`] gives them) that starts on or below it, at
    /// most ten lines down.
    pub fn add_source_file_at(&mut self, relative_path: &str, file_comments: FileComments, entities: &[EntityAt]) {
        self.add_comments(relative_path, file_comments, entities, None);
    }

    /// Add a source file's comments, each doc comment linked to the nearest
    /// definition `graph` places on or below it: within ten lines, or further
    /// when its doc block is, line for line, that definition's documentation
    /// in the graph (a long block, attributes between).
    pub fn add_source_file_from(&mut self, relative_path: &str, file_comments: FileComments, graph: &GraphEntities) {
        self.add_comments(relative_path, file_comments, graph.in_file(relative_path), Some(graph));
    }

    fn add_comments(&mut self, relative_path: &str, file_comments: FileComments, entities: &[EntityAt], graph: Option<&GraphEntities>) {
        let blocks = graph.map(|g| block_links(&file_comments.comments, entities, g)).unwrap_or_default();
        let comments: Vec<CommentEntry> = file_comments.comments.iter().enumerate().map(|(i, c)| {
            let block = blocks.get(i).copied().flatten();
            let entity_iri = match c.kind {
                CommentKind::Doc => nearest(c.line, entities).or(block),
                CommentKind::Todo => block,
                CommentKind::Regular | CommentKind::ModuleDoc => None,
            }
            .map(str::to_string);

            CommentEntry {
                kind: comment_kind_str(&c.kind),
                text: c.text.clone(),
                line: c.line,
                entity_iri,
                marker: c.marker.clone(),
            }
        }).collect();

        self.files.insert(relative_path.to_string(), FileDocsEntry {
            language: file_comments.language,
            module_doc: file_comments.module_doc,
            comments,
        });
    }

    /// Add a parsed markdown file
    pub fn add_markdown_file(&mut self, relative_path: &str, md: MarkdownFile) {
        let headings = md.headings.into_iter().map(|h| MarkdownHeadingEntry {
            level: h.level,
            text: h.text,
            line: h.line,
        }).collect();

        self.markdown.insert(relative_path.to_string(), MarkdownEntry {
            headings,
            content: md.content,
        });
    }

    /// Build the final metadata, computing summary statistics
    pub fn build(self) -> DocsMetadata {
        let mut total_doc = 0usize;
        let mut total_regular = 0usize;
        let mut total_todos = 0usize;
        let mut total_fixmes = 0usize;

        for entry in self.files.values() {
            for c in &entry.comments {
                match c.kind.as_str() {
                    "doc" => total_doc += 1,
                    "regular" => total_regular += 1,
                    "todo" => {
                        if let Some(marker) = &c.marker {
                            match marker.as_str() {
                                "FIXME" => total_fixmes += 1,
                                _ => total_todos += 1,
                            }
                        } else {
                            total_todos += 1;
                        }
                    }
                    _ => {}
                }
            }
        }

        let markdown_files = self.markdown.len();

        DocsMetadata {
            version: "1.0".to_string(),
            generated: jiff::Timestamp::now().display_with_offset(jiff::tz::Offset::UTC).to_string(),
            files: self.files,
            markdown: self.markdown,
            summary: DocsSummary {
                total_doc_comments: total_doc,
                total_regular_comments: total_regular,
                total_todos,
                total_fixmes,
                markdown_files,
            },
        }
    }
}

/// Convert CommentKind to the string used in the JSON output
fn comment_kind_str(kind: &CommentKind) -> String {
    match kind {
        CommentKind::Doc => "doc".to_string(),
        CommentKind::ModuleDoc => "module_doc".to_string(),
        CommentKind::Regular => "regular".to_string(),
        CommentKind::Todo => "todo".to_string(),
    }
}

/// Where a definition of the graph starts, and its IRI.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct EntityAt {
    pub start_line: usize,
    pub start_column: usize,
    pub iri: String,
}

/// The definitions a graph places in each file, by the path it states.
#[derive(Debug, Clone, Default)]
pub struct GraphEntities {
    by_file: BTreeMap<String, Vec<EntityAt>>,
    /// The documentation the graph states for each of them.
    docs: BTreeMap<String, Vec<String>>,
}

impl GraphEntities {
    /// Every subject of `triples` that states its file path, start line and
    /// start column. A comment node and a file state no start column, so
    /// neither is a definition a comment documents. A subject with several
    /// start lines (two definitions given one IRI) is a definition at each:
    /// the k-th line with the k-th column, or the last column there is.
    /// Each keeps the documentation the graph states for it.
    pub fn from_triples(triples: &TripleSet) -> Self {
        #[derive(Default)]
        struct Seen<'a> {
            path: Option<&'a str>,
            lines: Vec<usize>,
            columns: Vec<usize>,
            docs: Vec<&'a str>,
        }
        let (file_path, start_line, start_column) = (metadata::file_path(), metadata::start_line(), metadata::start_column());
        let documentation = metadata::documentation();
        let mut seen: std::collections::HashMap<&str, Seen> = std::collections::HashMap::new();
        for t in triples.iter() {
            let (Term::Iri(s), Term::Literal(o)) = (&t.subject, &t.object) else { continue };
            let (Literal::String(value) | Literal::Typed { value, .. } | Literal::LangString { value, .. }) = o;
            let value = value.as_str();
            if t.predicate == file_path {
                seen.entry(s.as_str()).or_default().path = Some(value);
            } else if t.predicate == start_line {
                seen.entry(s.as_str()).or_default().lines.extend(value.parse::<usize>().ok());
            } else if t.predicate == start_column {
                seen.entry(s.as_str()).or_default().columns.extend(value.parse::<usize>().ok());
            } else if t.predicate == documentation {
                seen.entry(s.as_str()).or_default().docs.push(value);
            }
        }
        let mut by_file: BTreeMap<String, Vec<EntityAt>> = BTreeMap::new();
        let mut docs: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (iri, mut s) in seen {
            let Some(path) = s.path else { continue };
            s.lines.sort_unstable();
            s.columns.sort_unstable();
            let Some(&last) = s.columns.last() else { continue };
            let at = by_file.entry(path.to_string()).or_default();
            for (k, &start_line) in s.lines.iter().enumerate() {
                let start_column = s.columns.get(k).copied().unwrap_or(last);
                at.push(EntityAt { start_line, start_column, iri: iri.to_string() });
            }
            if !s.docs.is_empty() {
                docs.insert(iri.to_string(), s.docs.iter().map(|d| d.to_string()).collect());
            }
        }
        for v in by_file.values_mut() {
            v.sort();
        }
        GraphEntities { by_file, docs }
    }

    /// Whether `lines` are a documentation the graph states for `iri`: its
    /// lines in order, each trimmed.
    pub fn documentation_is(&self, iri: &str, lines: &[&str]) -> bool {
        self.docs.get(iri).is_some_and(|docs| docs.iter().any(|d| d.split('\n').map(str::trim).eq(lines.iter().map(|l| l.trim()))))
    }

    /// The definitions in `path`, in the order they start.
    pub fn in_file(&self, path: &str) -> &[EntityAt] {
        self.by_file.get(path).map_or(&[], Vec::as_slice)
    }
}

/// The IRI of the definition a doc comment on `comment_line` documents: of
/// `entities`, the nearest that starts on or below it, at most ten lines
/// down; on one line the one that starts first, then the least IRI.
fn nearest(comment_line: usize, entities: &[EntityAt]) -> Option<&str> {
    entities
        .iter()
        .filter(|e| e.start_line >= comment_line && e.start_line - comment_line <= 10)
        .min()
        .map(|e| e.iri.as_str())
}

/// For each of `comments`, the definition its doc block documents, however
/// far above that definition the comment stands. A block is a run of doc
/// comments on consecutive lines; a doc line with a marker word (TODO, NOTE,
/// ...) is one of them. It
/// documents the first of `entities` that starts below it when that one
/// starts at most ten lines under the block's last line and `graph` states
/// the block, line for line, as its documentation.
fn block_links<'e>(comments: &[ExtractedComment], entities: &'e [EntityAt], graph: &GraphEntities) -> Vec<Option<&'e str>> {
    let mut out = vec![None; comments.len()];
    let mut i = 0;
    while i < comments.len() {
        let in_block = |c: &ExtractedComment| matches!(c.kind, CommentKind::Doc | CommentKind::Todo);
        if !in_block(&comments[i]) {
            i += 1;
            continue;
        }
        let mut j = i;
        let mut next = comments[i].line;
        while j < comments.len() && in_block(&comments[j]) && comments[j].line == next {
            next += comments[j].text.split('\n').count();
            j += 1;
        }
        let lines: Vec<&str> = comments[i..j].iter().flat_map(|c| c.text.split('\n')).collect();
        let e = entities.iter().filter(|e| e.start_line >= comments[i].line).min();
        if let Some(e) = e.filter(|e| e.start_line >= next && e.start_line - next < 10 && graph.documentation_is(&e.iri, &lines)) {
            out[i..j].fill(Some(e.iri.as_str()));
        }
        i = j;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::*;
    use crate::parser::comment_extractor::*;
    use crate::parser::markdown_parser;

    #[test]
    fn build_empty_docs() {
        let builder = DocsBuilder::new();
        let docs = builder.build();
        assert_eq!(docs.version, "1.0");
        assert!(docs.files.is_empty());
        assert!(docs.markdown.is_empty());
        assert_eq!(docs.summary.total_doc_comments, 0);
    }

    #[test]
    fn add_source_file_with_comments() {
        let mut builder = DocsBuilder::new();
        let comments = FileComments {
            language: "rust".to_string(),
            module_doc: Some("Module docs".to_string()),
            comments: vec![
                ExtractedComment {
                    kind: CommentKind::Doc,
                    text: "A doc comment".to_string(),
                    line: 5,
                    marker: None,
                },
                ExtractedComment {
                    kind: CommentKind::Regular,
                    text: "A regular comment".to_string(),
                    line: 10,
                    marker: None,
                },
                ExtractedComment {
                    kind: CommentKind::Todo,
                    text: "fix this".to_string(),
                    line: 15,
                    marker: Some("TODO".to_string()),
                },
            ],
        };

        let nodes = vec![
            AstNode::Struct(StructNode {
                name: "Point".to_string(),
                visibility: Visibility::Public,
                generics: vec![],
                fields: vec![],
                is_tuple: false,
                is_unit: false,
                doc_comment: Some("A doc comment".to_string()),
                attributes: vec![],
                location: Some(SourceLocation::new("src/lib.rs", 6, 0, 10, 1)),
            }),
        ];

        builder.add_source_file("src/lib.rs", comments, &nodes, "test-project");

        let docs = builder.build();
        assert_eq!(docs.files.len(), 1);
        let entry = &docs.files["src/lib.rs"];
        assert_eq!(entry.module_doc, Some("Module docs".to_string()));
        assert_eq!(entry.comments.len(), 3);
        assert_eq!(entry.comments[0].kind, "doc");
        // The doc comment on line 5 should be matched to the struct on line 6
        assert!(entry.comments[0].entity_iri.is_some());
        assert!(entry.comments[0].entity_iri.as_ref().unwrap().contains("struct/Point"));

        assert_eq!(docs.summary.total_doc_comments, 1);
        assert_eq!(docs.summary.total_regular_comments, 1);
        assert_eq!(docs.summary.total_todos, 1);
    }

    #[test]
    fn add_markdown_file() {
        let mut builder = DocsBuilder::new();
        let md = markdown_parser::parse_markdown("# Title\n\nContent here\n");
        builder.add_markdown_file("README.md", md);

        let docs = builder.build();
        assert_eq!(docs.markdown.len(), 1);
        assert_eq!(docs.markdown["README.md"].headings[0].text, "Title");
        assert_eq!(docs.summary.markdown_files, 1);
    }

    #[test]
    fn fixme_counted_separately() {
        let mut builder = DocsBuilder::new();
        let comments = FileComments {
            language: "rust".to_string(),
            module_doc: None,
            comments: vec![
                ExtractedComment {
                    kind: CommentKind::Todo,
                    text: "fix this".to_string(),
                    line: 1,
                    marker: Some("FIXME".to_string()),
                },
                ExtractedComment {
                    kind: CommentKind::Todo,
                    text: "do this".to_string(),
                    line: 2,
                    marker: Some("TODO".to_string()),
                },
            ],
        };
        builder.add_source_file("src/main.rs", comments, &[], "proj");

        let docs = builder.build();
        assert_eq!(docs.summary.total_fixmes, 1);
        assert_eq!(docs.summary.total_todos, 1);
    }

    fn at(line: usize, column: usize, iri: &str) -> EntityAt {
        EntityAt { start_line: line, start_column: column, iri: iri.to_string() }
    }

    /// A definition states its file, line and column. A comment node and a
    /// file state no column, so neither is one a comment documents.
    #[test]
    fn graph_entities_are_what_states_a_file_a_line_and_a_column() {
        use crate::ontology::{metadata, Iri, Literal, Triple, TripleSet};
        let mut t = TripleSet::new();
        let mut add = |s: &str, path: &str, line: Option<i64>, column: Option<i64>| {
            t.add(Triple::new(Iri::new(s), metadata::file_path(), Literal::string(path)));
            if let Some(l) = line {
                t.add(Triple::new(Iri::new(s), metadata::start_line(), Literal::integer(l)));
            }
            if let Some(c) = column {
                t.add(Triple::new(Iri::new(s), metadata::start_column(), Literal::integer(c)));
            }
        };
        add("http://e/f/fn/run", "src/lib.rs", Some(8), Some(4));
        add("http://e/f/struct/S", "src/lib.rs", Some(1), Some(0));
        add("http://e/f/fn/run/comment/1", "src/lib.rs", Some(6), None);
        add("http://e/f", "src/lib.rs", None, None);
        add("http://e/g/fn/x", "src/g.rs", Some(1), Some(0));
        let g = GraphEntities::from_triples(&t);
        assert_eq!(g.in_file("src/lib.rs"), &[at(1, 0, "http://e/f/struct/S"), at(8, 4, "http://e/f/fn/run")]);
        assert_eq!(g.in_file("src/g.rs"), &[at(1, 0, "http://e/g/fn/x")]);
        assert!(g.in_file("src/none.rs").is_empty());
    }

    /// Two definitions a graph gives one IRI (two `impl` blocks of a type)
    /// are one node with two start lines: the node is a definition at each,
    /// the k-th line with the k-th column, or the last column there is.
    #[test]
    fn a_node_with_several_start_lines_is_a_definition_at_each() {
        use crate::ontology::{metadata, Iri, Literal, Triple, TripleSet};
        let mut t = TripleSet::new();
        let s = Iri::new("http://e/f/impl/inherent-for-S");
        t.add(Triple::new(s.clone(), metadata::file_path(), Literal::string("src/lib.rs")));
        for (line, column) in [(30, 4), (10, 0)] {
            t.add(Triple::new(s.clone(), metadata::start_line(), Literal::integer(line)));
            t.add(Triple::new(s.clone(), metadata::start_column(), Literal::integer(column)));
        }
        let u = Iri::new("http://e/f/impl/inherent-for-U");
        t.add(Triple::new(u.clone(), metadata::file_path(), Literal::string("src/lib.rs")));
        t.add(Triple::new(u.clone(), metadata::start_line(), Literal::integer(50)));
        t.add(Triple::new(u.clone(), metadata::start_line(), Literal::integer(60)));
        t.add(Triple::new(u.clone(), metadata::start_column(), Literal::integer(4)));
        let g = GraphEntities::from_triples(&t);
        assert_eq!(
            g.in_file("src/lib.rs"),
            &[
                at(10, 0, "http://e/f/impl/inherent-for-S"),
                at(30, 4, "http://e/f/impl/inherent-for-S"),
                at(50, 4, "http://e/f/impl/inherent-for-U"),
                at(60, 4, "http://e/f/impl/inherent-for-U"),
            ]
        );
    }

    fn doc(line: usize, text: &str) -> ExtractedComment {
        ExtractedComment { kind: CommentKind::Doc, text: text.to_string(), line, marker: None }
    }

    fn todo(line: usize, text: &str) -> ExtractedComment {
        ExtractedComment { kind: CommentKind::Todo, text: text.to_string(), line, marker: Some("NOTE".to_string()) }
    }

    fn documented(iri: &str, line: i64, doc: &str) -> GraphEntities {
        use crate::ontology::{metadata, Iri, Literal, Triple, TripleSet};
        let mut t = TripleSet::new();
        let s = Iri::new(iri);
        t.add(Triple::new(s.clone(), metadata::file_path(), Literal::string("src/lib.rs")));
        t.add(Triple::new(s.clone(), metadata::start_line(), Literal::integer(line)));
        t.add(Triple::new(s.clone(), metadata::start_column(), Literal::integer(4)));
        t.add(Triple::new(s, metadata::documentation(), Literal::string(doc)));
        GraphEntities::from_triples(&t)
    }

    /// What docs.json links each comment to, one file read with `graph`.
    fn linked_with(comments: Vec<ExtractedComment>, graph: &GraphEntities) -> Vec<Option<String>> {
        let mut b = DocsBuilder::new();
        b.add_source_file_from("src/lib.rs", FileComments { language: "rust".to_string(), module_doc: None, comments }, graph);
        b.build().files["src/lib.rs"].comments.iter().map(|c| c.entity_iri.clone()).collect()
    }

    /// A doc block may start more than ten lines above its definition (a
    /// long block, attributes between). Its lines link there when the block
    /// ends at most ten lines above the definition and the graph states it,
    /// line for line, as that definition's documentation: the parser
    /// attached that block there.
    #[test]
    fn a_doc_block_far_above_its_definition_links_when_the_graph_has_it_as_its_doc() {
        let x = "http://e/f/struct/S/field/x";
        let g = documented(x, 21, "First line.\n\nLast line.");
        let some = Some(x.to_string());
        let block = vec![doc(9, "First line."), doc(10, ""), doc(11, "Last line.")];
        assert_eq!(linked_with(block, &g), [some.clone(), some.clone(), some.clone()]);
        let tail = vec![doc(9, "Other."), doc(10, ""), doc(11, "Last line.")];
        assert_eq!(linked_with(tail, &g), [None, None, some.clone()], "a block whose tail is the doc is not that doc; ten lines away the window still links");
        let far = vec![doc(5, "First line."), doc(6, ""), doc(7, "Last line.")];
        assert_eq!(linked_with(far, &g), [None, None, None], "a block that ends more than ten lines above");
        let spans = vec![doc(9, "First line.\n"), doc(11, "Last line.")];
        assert_eq!(linked_with(spans, &g), [some.clone(), some.clone()], "a comment of two lines");
        let noted = vec![doc(9, "First line."), todo(10, ""), doc(11, "Last line.")];
        assert_eq!(linked_with(noted, &g), [some.clone(), some.clone(), some], "a doc line with a marker is a line of its block");
        let alone = vec![todo(11, "Last line.")];
        assert_eq!(linked_with(alone, &g), [None], "one with a marker links only as a line of a block that is the doc");
    }

    /// A documentation is its lines in order, each trimmed.
    #[test]
    fn a_documentation_is_its_lines_in_order() {
        let x = "http://e/f/fn/f";
        let g = documented(x, 3, "  a\n\nb  ");
        assert!(g.documentation_is(x, &["a", "", "b"]));
        assert!(g.documentation_is(x, &[" a ", "", "b"]));
        assert!(!g.documentation_is(x, &["a", "b"]));
        assert!(!g.documentation_is(x, &["", "b"]), "a tail is not the doc");
        assert!(!g.documentation_is(x, &["a", "", "b", ""]));
        assert!(!g.documentation_is("http://e/f/fn/none", &["a"]));
    }

    /// Positions alone: the ten-line window, nothing more.
    #[test]
    fn add_source_file_at_links_by_position_alone() {
        let comments = FileComments { language: "rust".to_string(), module_doc: None, comments: vec![doc(10, "x"), doc(25, "y")] };
        let mut b = DocsBuilder::new();
        b.add_source_file_at("a.rs", comments, &[at(30, 0, "far")]);
        let docs = b.build();
        let iris: Vec<Option<&str>> = docs.files["a.rs"].comments.iter().map(|c| c.entity_iri.as_deref()).collect();
        assert_eq!(iris, [None, Some("far")]);
    }

    #[test]
    fn a_comment_names_the_nearest_definition_on_or_below_its_line() {
        let defs = [at(3, 4, "field"), at(8, 4, "method"), at(12, 0, "next")];
        assert_eq!(nearest(2, &defs), Some("field"));
        assert_eq!(nearest(3, &defs), Some("field"), "one on the comment's own line");
        assert_eq!(nearest(7, &defs), Some("method"));
        assert_eq!(nearest(13, &defs), None, "nothing below");
        assert_eq!(nearest(2, &[at(12, 0, "edge")]), Some("edge"), "ten lines below is near enough");
        assert_eq!(nearest(1, &[at(12, 0, "far")]), None, "eleven is too far");
    }

    /// A function and its parameters start on one line: the one that starts
    /// first is named, and of two at one place the IRI decides.
    #[test]
    fn on_one_line_the_definition_that_starts_first_is_named() {
        assert_eq!(nearest(4, &[at(5, 11, "param"), at(5, 0, "fn-b"), at(5, 0, "fn-a")]), Some("fn-a"));
    }

    /// With no graph at hand, the graph a file's own nodes make is the one
    /// named: every IRI is scoped by its file. A trait method's doc is the
    /// method's, never the next top-level function's.
    #[test]
    fn without_a_graph_a_files_own_nodes_name_its_definitions() {
        let src = "pub trait Shape {\n    /// The area.\n    fn area(&self) -> f64;\n}\npub fn other() {}\n";
        let nodes = crate::parser::RustParser::new().unwrap().parse_file(std::path::Path::new("lib.rs"), src).unwrap();
        let graph = crate::graph::GraphBuilder::new("proj").build_from_ast(&nodes).unwrap().to_ntriples();
        let mut builder = DocsBuilder::new();
        builder.add_source_file("lib.rs", extract_rust_comments(src), &nodes, "proj");
        let docs = builder.build();
        let iri = docs.files["lib.rs"].comments[0].entity_iri.clone().unwrap();
        assert_eq!(iri, "http://example.org/data/project/proj/file/lib.rs/trait/Shape/fn/area");
        assert!(graph.contains(&format!("<{iri}> <http://www.w3.org/2000/01/rdf-schema#label> \"area\"")), "{graph}");
    }

    /// A file's own doc is no entity a comment is matched to: the comment
    /// still goes to the definition below it.
    #[test]
    fn a_files_doc_is_never_a_comments_entity() {
        let at = |line| Some(SourceLocation::new("m.py", line, 0, line, 10));
        let nodes = vec![
            AstNode::FileDoc(FileDocNode { text: "The module.".to_string(), location: at(1) }),
            AstNode::Struct(StructNode {
                name: "K".to_string(), visibility: Visibility::Public, generics: vec![], fields: vec![], is_tuple: false,
                is_unit: false, doc_comment: None, attributes: vec![], location: at(3),
            }),
        ];
        let comments = FileComments {
            language: "python".to_string(),
            module_doc: None,
            comments: vec![ExtractedComment { kind: CommentKind::Doc, text: "The module.".to_string(), line: 1, marker: None }],
        };
        let mut builder = DocsBuilder::new();
        builder.add_source_file("m.py", comments, &nodes, "proj");
        let docs = builder.build();
        assert_eq!(
            docs.files["m.py"].comments[0].entity_iri.as_deref(),
            Some("http://example.org/data/project/proj/file/m.py/struct/K")
        );
    }
}
