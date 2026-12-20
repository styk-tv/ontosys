//! What narratives need to know of the code graph, read back from
//! `graph.nt` in one pass over its lines: each file's node and doc, and each
//! entity's span, label and doc.

use std::collections::{BTreeMap, HashMap};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
const COMMENT: &str = "http://www.w3.org/2000/01/rdf-schema#comment";
const EX: &str = "http://example.org/code/";
const CODE: &str = "https://ontosys.io/ns/code#";
const CX: &str = "https://ontosys.io/ns/c#";
const MODULE: &str = "http://codeontology.org/ontology/Module";

/// An entity the graph places in a file.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(crate) struct Entity {
    pub iri: String,
    pub label: Option<String>,
    pub start: Option<usize>,
    pub end: Option<usize>,
    /// Its `ex:documentation`, or a C entity's `rdfs:comment`.
    pub doc: Option<String>,
    /// A Go `/impl/` holder, whose span runs from its first method to its last.
    pub go_impl: bool,
    pub is_mod: bool,
}

/// One file the graph holds.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(crate) struct FileFacts {
    pub iri: String,
    pub doc: Option<String>,
    /// Sorted by (start, IRI).
    pub entities: Vec<Entity>,
    /// Go comment groups: first line, last line, IRI.
    pub go_groups: Vec<(usize, usize, String)>,
}

/// The files of a graph, by path.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(crate) struct GraphFacts {
    pub project_iri: String,
    pub files: BTreeMap<String, FileFacts>,
}

/// What one subject states, of the predicates read.
#[derive(Default)]
struct Node {
    types: Vec<String>,
    label: Option<String>,
    path: Option<String>,
    start: Option<usize>,
    end: Option<usize>,
    doc: Option<String>,
    comment: Option<String>,
    file: Option<String>,
    children: Vec<String>,
}

impl GraphFacts {
    pub fn read(graph_nt: &str) -> GraphFacts {
        let mut nodes: HashMap<String, Node> = HashMap::new();
        let mut project_iri = String::new();
        let mut files = Vec::new();
        for line in graph_nt.lines() {
            let Some((s, p, o)) = triple(line) else { continue };
            let Some(pred) = Pred::of(p) else { continue };
            let n = nodes.entry(s.to_string()).or_default();
            match (pred, o) {
                (Pred::Type, Obj::Iri(t)) => n.types.push(t.to_string()),
                (Pred::Label, Obj::Literal(v)) => n.label = Some(v),
                (Pred::Comment, Obj::Literal(v)) => n.comment = Some(v),
                (Pred::Path, Obj::Literal(v)) => n.path = Some(v),
                (Pred::Start, Obj::Literal(v)) => n.start = v.parse().ok().or(n.start),
                (Pred::End, Obj::Literal(v)) => n.end = v.parse().ok().or(n.end),
                (Pred::Doc, Obj::Literal(v)) => n.doc = Some(v),
                (Pred::InFile, Obj::Iri(f)) => n.file = Some(f.to_string()),
                (Pred::Child, Obj::Iri(c)) => n.children.push(c.to_string()),
                (Pred::HasFile, Obj::Iri(f)) => {
                    project_iri = s.to_string();
                    files.push(f.to_string());
                }
                _ => {}
            }
        }
        // C fields and members take their parent's file.
        let mut adopted = Vec::new();
        for n in nodes.values() {
            if let Some(f) = &n.file {
                adopted.extend(n.children.iter().map(|c| (c.clone(), f.clone())));
            }
        }
        for (child, file) in adopted {
            nodes.entry(child).or_default().file.get_or_insert(file);
        }
        let mut by_iri: BTreeMap<String, FileFacts> = BTreeMap::new();
        let mut paths: HashMap<String, String> = HashMap::new();
        for f in &files {
            let n = nodes.get(f);
            let path = n.and_then(|n| n.path.clone().or_else(|| n.label.clone())).unwrap_or_default();
            paths.insert(f.clone(), path);
            by_iri.insert(f.clone(), FileFacts { iri: f.clone(), doc: n.and_then(|n| n.doc.clone()), ..FileFacts::default() });
        }
        for (iri, n) in &nodes {
            let Some(file) = n.file.as_ref().and_then(|f| by_iri.get_mut(f)) else { continue };
            if n.types.iter().any(|t| t == &format!("{CODE}Comment")) {
                if let (Some(s), Some(e)) = (n.start, n.end) {
                    file.go_groups.push((s, e, iri.clone()));
                }
                continue;
            }
            let go = paths.get(&file.iri).is_some_and(|p| p.ends_with(".go"));
            file.entities.push(Entity {
                iri: iri.clone(),
                label: n.label.clone(),
                start: n.start,
                end: n.end,
                doc: n.doc.clone().or_else(|| n.comment.clone()),
                go_impl: go && iri.rsplit_once("/impl/").is_some_and(|(_, rest)| !rest.contains('/')),
                is_mod: n.types.iter().any(|t| t == MODULE),
            });
        }
        let mut out = BTreeMap::new();
        for (iri, mut f) in by_iri {
            f.entities.sort_by(|a, b| (a.start, &a.iri).cmp(&(b.start, &b.iri)));
            f.go_groups.sort();
            out.insert(paths.remove(&iri).unwrap_or_default(), f);
        }
        GraphFacts { project_iri, files: out }
    }
}

/// One line per entity, in path order then by start: `path start end label
/// has-doc` (`-` for a missing value). For the integration tests.
pub fn graph_facts_summary(graph_nt: &str) -> String {
    let g = GraphFacts::read(graph_nt);
    let mut out = String::new();
    for (path, f) in &g.files {
        for e in &f.entities {
            let n = |v: Option<usize>| v.map_or("-".to_string(), |v| v.to_string());
            out += &format!("{path} {} {} {} {}\n", n(e.start), n(e.end), e.label.as_deref().unwrap_or("-"), e.doc.is_some());
        }
    }
    out
}

/// The predicates read.
#[derive(Clone, Copy)]
enum Pred {
    Type,
    Label,
    Comment,
    Path,
    Start,
    End,
    Doc,
    InFile,
    Child,
    HasFile,
}

impl Pred {
    fn of(iri: &str) -> Option<Pred> {
        Some(match iri {
            RDF_TYPE => Pred::Type,
            LABEL => Pred::Label,
            COMMENT => Pred::Comment,
            _ => {
                let (ns, local) = [EX, CODE, CX].iter().find_map(|ns| iri.strip_prefix(ns).map(|l| (*ns, l)))?;
                match (ns, local) {
                    (EX, "filePath") => Pred::Path,
                    (EX, "startLine") | (CX, "line" | "startLine") => Pred::Start,
                    (EX, "endLine") | (CX, "endLine") => Pred::End,
                    (EX, "documentation") => Pred::Doc,
                    (EX, "hasFile") => Pred::HasFile,
                    (CODE, "inFile") | (CX, "definedIn" | "declaredIn") => Pred::InFile,
                    (CX, "hasField" | "hasMember") => Pred::Child,
                    _ => return None,
                }
            }
        })
    }
}

enum Obj<'a> {
    Iri(&'a str),
    Literal(String),
}

/// One N-Triples line's subject, predicate and object: IRIs without their
/// brackets, a literal unescaped and without its datatype or language.
fn triple(line: &str) -> Option<(&str, &str, Obj<'_>)> {
    let rest = line.strip_prefix('<')?;
    let (s, rest) = rest.split_once("> <")?;
    let (p, rest) = rest.split_once("> ")?;
    let o = if let Some(iri) = rest.strip_prefix('<') {
        Obj::Iri(iri.split_once('>')?.0)
    } else {
        Obj::Literal(unescape(rest.strip_prefix('"')?)?)
    };
    Some((s, p, o))
}

/// A literal's value: the text up to its closing quote, unescaped.
fn unescape(body: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = body.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                't' => out.push('\t'),
                'b' => out.push('\u{8}'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                'f' => out.push('\u{c}'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                '\\' => out.push('\\'),
                'u' => out.push(hex(&mut chars, 4)?),
                'U' => out.push(hex(&mut chars, 8)?),
                _ => return None,
            },
            c => out.push(c),
        }
    }
    None
}

fn hex(chars: &mut std::str::Chars, n: usize) -> Option<char> {
    let digits: String = chars.take(n).collect();
    char::from_u32(u32::from_str_radix(&digits, 16).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "http://example.org/data/project/p";
    const ID: &str = "https://ontosys.io/id/p";

    fn lines() -> String {
        let ex = |s: &str, p: &str, o: &str| format!("<{s}> <http://example.org/code/{p}> {o} .\n");
        let int = |n: usize| format!("\"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer>");
        let rs = format!("{P}/file/src/lib.rs");
        let f = format!("{rs}/fn/run");
        let go = format!("{P}/file/m.go");
        let imp = format!("{go}/impl/inherent-for-File");
        let c = format!("{ID}/file/a.h");
        let st = format!("{ID}/struct/a.h/s");
        let fd = format!("{st}/field/x");
        let mut s = String::new();
        s += &ex(P, "hasFile", &format!("<{rs}>"));
        s += &ex(P, "hasFile", &format!("<{go}>"));
        s += &ex(P, "hasFile", &format!("<{c}>"));
        s += &ex(&rs, "filePath", "\"src/lib.rs\"");
        s += &ex(&rs, "documentation", "\"The crate.\\nTwo \\\"lines\\\" \\u00E9.\"");
        s += &format!("<{f}> <http://www.w3.org/2000/01/rdf-schema#label> \"run\" .\n");
        s += &format!("<{f}> <https://ontosys.io/ns/code#inFile> <{rs}> .\n");
        s += &ex(&f, "startLine", &int(3));
        s += &ex(&f, "endLine", &int(9));
        s += &ex(&f, "documentation", "\"Runs.\"");
        s += &format!("<{f}> <http://example.org/code/visibility> \"public\" .\n");
        s += &format!("<{rs}/mod/m> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://codeontology.org/ontology/Module> .\n");
        s += &format!("<{rs}/mod/m> <https://ontosys.io/ns/code#inFile> <{rs}> .\n");
        s += &ex(&go, "filePath", "\"m.go\"");
        s += &format!("<{imp}> <https://ontosys.io/ns/code#inFile> <{go}> .\n");
        s += &format!("<{imp}/fn/Read> <https://ontosys.io/ns/code#inFile> <{go}> .\n");
        s += &format!("<{go}/fn/New/comment/1> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://ontosys.io/ns/code#Comment> .\n");
        s += &format!("<{go}/fn/New/comment/1> <https://ontosys.io/ns/code#inFile> <{go}> .\n");
        s += &format!("<{go}/fn/New/comment/1> <https://ontosys.io/ns/code#text> \"a group\" .\n");
        s += &ex(&format!("{go}/fn/New/comment/1"), "startLine", &int(4));
        s += &ex(&format!("{go}/fn/New/comment/1"), "endLine", &int(5));
        s += &format!("<{c}> <http://www.w3.org/2000/01/rdf-schema#label> \"a.h\" .\n");
        s += &format!("<{st}> <https://ontosys.io/ns/c#definedIn> <{c}> .\n");
        s += &format!("<{st}> <https://ontosys.io/ns/c#line> {} .\n", int(2));
        s += &format!("<{st}> <https://ontosys.io/ns/c#endLine> {} .\n", int(5));
        s += &format!("<{st}> <https://ontosys.io/ns/c#hasField> <{fd}> .\n");
        s += &format!("<{fd}> <https://ontosys.io/ns/c#line> {} .\n", int(3));
        s += &format!("<{fd}> <https://ontosys.io/ns/c#endLine> {} .\n", int(3));
        s += &format!("<{fd}> <http://www.w3.org/2000/01/rdf-schema#comment> \"the x\" .\n");
        s
    }

    #[test]
    fn facts_are_read_from_the_lines_that_state_them() {
        let g = GraphFacts::read(&lines());
        assert_eq!(g.project_iri, P);
        assert_eq!(g.files.keys().collect::<Vec<_>>(), ["a.h", "m.go", "src/lib.rs"]);
        let rs = &g.files["src/lib.rs"];
        assert_eq!(rs.iri, format!("{P}/file/src/lib.rs"));
        assert_eq!(rs.doc.as_deref(), Some("The crate.\nTwo \"lines\" é."), "values are unescaped");
        let run = Entity { iri: format!("{P}/file/src/lib.rs/fn/run"), label: Some("run".into()), start: Some(3), end: Some(9), doc: Some("Runs.".into()), go_impl: false, is_mod: false };
        let m = Entity { iri: format!("{P}/file/src/lib.rs/mod/m"), is_mod: true, ..Entity::default() };
        assert_eq!(rs.entities, [m, run], "sorted by start, a missing start first");
        let go = &g.files["m.go"];
        assert_eq!(go.entities.iter().map(|e| (e.iri.rsplit('/').next().unwrap(), e.go_impl)).collect::<Vec<_>>(), [("inherent-for-File", true), ("Read", false)]);
        assert_eq!(go.go_groups, [(4, 5, format!("{P}/file/m.go/fn/New/comment/1"))]);
        let c = &g.files["a.h"];
        assert_eq!(c.entities.iter().map(|e| (e.start, e.end, e.doc.as_deref())).collect::<Vec<_>>(), [(Some(2), Some(5), None), (Some(3), Some(3), Some("the x"))], "a field takes its struct's file");
    }

    #[test]
    fn a_line_that_is_not_a_triple_is_skipped() {
        let g = GraphFacts::read(&format!("# a comment\n\n<{P}> <http://example.org/code/hasFile> \"not an iri\" .\n<x> broken\n<{P}> <http://example.org/code/filePath> \"bad \\q escape\" .\n"));
        assert!(g.files.is_empty());
        assert_eq!(unescape("open"), None, "an unclosed literal");
        assert_eq!(unescape("\\t\\b\\r\\f\\'\\\\\\U0001F600\""), Some("\t\u{8}\r\u{c}'\\😀".into()));
    }
}
