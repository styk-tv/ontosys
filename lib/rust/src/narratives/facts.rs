//! What narratives need to know of the code graph, read back from
//! `graph.nt` in one pass over its lines: each file's node and doc, and each
//! entity's span, label and doc.

use std::collections::{BTreeMap, BTreeSet, HashMap};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
const COMMENT: &str = "http://www.w3.org/2000/01/rdf-schema#comment";
const EX: &str = "http://example.org/code/";
const CODE: &str = "https://ontosys.io/ns/code#";
const CX: &str = "https://ontosys.io/ns/c#";
const CO: &str = "http://codeontology.org/ontology/";
const MODULE: &str = "http://codeontology.org/ontology/Module";

/// An entity the graph places in a file: one record per definition when the
/// graph states several (a C macro or function defined in each branch of a
/// guard is one IRI with a line, an end line and a doc for each).
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub(crate) struct Entity {
    pub iri: String,
    pub label: Option<String>,
    /// This definition's lines.
    pub start: Option<usize>,
    pub end: Option<usize>,
    /// Its `ex:documentation` values, or a C entity's `rdfs:comment` ones,
    /// sorted: every definition's.
    pub docs: Vec<String>,
    /// How many definitions the IRI has, so how many records.
    pub defs: usize,
    /// A Go `/impl/` holder, whose span runs from its first method to its last.
    pub go_impl: bool,
    pub is_mod: bool,
    /// The local names of its `rdf:type` values, sorted.
    pub types: Vec<String>,
    /// The name of the type it is a member of: the node that states it as
    /// a member, when that is no file or module; else the innermost Struct,
    /// Enum, Trait or (not Go) Implementation, by its `ex:forType`, whose
    /// lines hold its lines with no Function between.
    pub owner: Option<String>,
    /// Its parameters by `co:hasParameter`: each one's label and IRI,
    /// sorted.
    pub params: Vec<(String, String)>,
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
    /// The names the code applies as decorators (`code:hasAttribute
    /// "@name…"`), lower-cased: each dotted name's first and last part. An
    /// `@` word that is one of them is no person.
    pub decorators: BTreeSet<String>,
}

/// What one subject states, of the predicates read.
#[derive(Default)]
struct Node {
    types: Vec<String>,
    label: Option<String>,
    path: Option<String>,
    start: Vec<usize>,
    end: Vec<usize>,
    doc: Vec<String>,
    comment: Vec<String>,
    file: Option<String>,
    children: Vec<String>,
    members: Vec<String>,
    for_type: Option<String>,
    params: Vec<String>,
}

impl GraphFacts {
    pub fn read(graph_nt: &str) -> GraphFacts {
        let mut nodes: HashMap<String, Node> = HashMap::new();
        let mut project_iri = String::new();
        let mut files = Vec::new();
        let mut decorators = BTreeSet::new();
        for line in graph_nt.lines() {
            let Some((s, p, o)) = triple(line) else { continue };
            let Some(pred) = Pred::of(p) else { continue };
            let n = nodes.entry(s.to_string()).or_default();
            match (pred, o) {
                (Pred::Type, Obj::Iri(t)) => n.types.push(t.to_string()),
                (Pred::Label, Obj::Literal(v)) => n.label = Some(v),
                (Pred::Comment, Obj::Literal(v)) => n.comment.push(v),
                (Pred::Path, Obj::Literal(v)) => n.path = Some(v),
                (Pred::Start, Obj::Literal(v)) => n.start.extend(v.parse::<usize>().ok()),
                (Pred::End, Obj::Literal(v)) => n.end.extend(v.parse::<usize>().ok()),
                (Pred::Doc, Obj::Literal(v)) => n.doc.push(v),
                (Pred::InFile, Obj::Iri(f)) => n.file = Some(f.to_string()),
                (Pred::Child, Obj::Iri(c)) => {
                    n.children.push(c.to_string());
                    n.members.push(c.to_string());
                }
                (Pred::Member, Obj::Iri(m)) => n.members.push(m.to_string()),
                (Pred::ForType, Obj::Literal(v)) => n.for_type = Some(v),
                (Pred::Param, Obj::Iri(p)) => n.params.push(p.to_string()),
                (Pred::Attribute, Obj::Literal(v)) => decorators.extend(decorator_names(&v)),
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
        // Owners stated: every node that states a member and is no file or
        // module, by its name; taken when the stating nodes agree on one.
        let file_set: BTreeSet<&String> = files.iter().collect();
        let mut stated: HashMap<&str, BTreeSet<&str>> = HashMap::new();
        for (iri, n) in &nodes {
            let container = |t: &String| matches!(local(t), "File" | "SourceFile" | "SystemHeader" | "Module" | "GoModule");
            if n.members.is_empty() || file_set.contains(iri) || n.types.iter().any(container) {
                continue;
            }
            if let Some(name) = holder_name(n) {
                n.members.iter().for_each(|m| _ = stated.entry(m.as_str()).or_default().insert(name));
            }
        }
        let mut by_iri: BTreeMap<String, FileFacts> = BTreeMap::new();
        let mut paths: HashMap<String, String> = HashMap::new();
        for f in &files {
            let n = nodes.get(f);
            let path = n.and_then(|n| n.path.clone().or_else(|| n.label.clone())).unwrap_or_default();
            paths.insert(f.clone(), path);
            by_iri.insert(f.clone(), FileFacts { iri: f.clone(), doc: n.and_then(|n| n.doc.last().cloned()), ..FileFacts::default() });
        }
        for (iri, n) in &nodes {
            let Some(file) = n.file.as_ref().and_then(|f| by_iri.get_mut(f)) else { continue };
            if n.types.iter().any(|t| t == &format!("{CODE}Comment")) {
                if let (Some(&s), Some(&e)) = (n.start.last(), n.end.last()) {
                    file.go_groups.push((s, e, iri.clone()));
                }
                continue;
            }
            let go = paths.get(&file.iri).is_some_and(|p| p.ends_with(".go"));
            let mut docs = if n.doc.is_empty() { n.comment.clone() } else { n.doc.clone() };
            docs.sort();
            docs.dedup();
            let spans = spans(&n.start, &n.end);
            let mut types: Vec<String> = n.types.iter().map(|t| local(t).to_string()).collect();
            types.sort();
            types.dedup();
            let owner = stated.get(iri.as_str()).filter(|o| o.len() == 1).and_then(|o| o.first()).map(|o| o.to_string());
            let mut params: Vec<(String, String)> = n.params.iter().filter_map(|p| Some((nodes.get(p)?.label.clone()?, p.clone()))).collect();
            params.sort();
            params.dedup();
            for &(start, end) in &spans {
                file.entities.push(Entity {
                    iri: iri.clone(),
                    label: n.label.clone(),
                    start,
                    end,
                    docs: docs.clone(),
                    defs: spans.len(),
                    go_impl: go && iri.rsplit_once("/impl/").is_some_and(|(_, rest)| !rest.contains('/')),
                    is_mod: n.types.iter().any(|t| t == MODULE),
                    types: types.clone(),
                    owner: owner.clone(),
                    params: params.clone(),
                });
            }
        }
        let mut out = BTreeMap::new();
        for (iri, mut f) in by_iri {
            f.entities.sort_by(|a, b| (a.start, &a.iri).cmp(&(b.start, &b.iri)));
            owners_by_lines(&mut f.entities, &nodes);
            f.go_groups.sort();
            out.insert(paths.remove(&iri).unwrap_or_default(), f);
        }
        GraphFacts { project_iri, files: out, decorators }
    }
}

/// A type's name for its members: a Struct's, Enum's or Trait's label, an
/// Implementation's `ex:forType`; None for any other node.
fn holder_name(n: &Node) -> Option<&str> {
    if n.types.iter().any(|t| local(t) == "Implementation") {
        return n.for_type.as_deref();
    }
    n.types.iter().any(|t| matches!(local(t), "Struct" | "Enum" | "Trait")).then_some(n.label.as_deref()).flatten()
}

/// An IRI's local name: what follows its last `#` or `/`.
fn local(iri: &str) -> &str {
    iri.rsplit(['#', '/']).next().unwrap_or(iri)
}

/// Each entity with no stated owner takes the innermost type or Function
/// whose lines hold its lines: a type's name, or none for a Function. A Go
/// impl holder spans its first method to its last, so it holds nothing.
fn owners_by_lines(entities: &mut [Entity], nodes: &HashMap<String, Node>) {
    let holders: Vec<(usize, usize, &str, Option<String>)> = entities
        .iter()
        .filter(|e| !e.go_impl)
        .filter_map(|e| {
            let (start, end) = (e.start?, e.end?);
            let name = if e.types.iter().any(|t| t == "Function") { None } else { Some(holder_name(nodes.get(&e.iri)?)?.to_string()) };
            Some((start, end, e.iri.as_str(), name))
        })
        .collect();
    let owners: Vec<Option<Option<String>>> = entities
        .iter()
        .map(|e| {
            let start = e.start.filter(|_| e.owner.is_none())?;
            let end = e.end.unwrap_or(start);
            let holds = holders.iter().filter(|h| h.2 != e.iri && h.0 <= start && end <= h.1);
            holds.max_by(|a, b| (a.0, std::cmp::Reverse(a.1), b.2).cmp(&(b.0, std::cmp::Reverse(b.1), a.2))).map(|h| h.3.clone())
        })
        .collect();
    for (e, owner) in entities.iter_mut().zip(owners) {
        if let Some(owner) = owner {
            e.owner = owner;
        }
    }
}

/// A decorator's names as an `@` word could write them: the first and the
/// last part of its dotted name, lower-cased (`@pytest.mark.parametrize(…)`:
/// `pytest`, `parametrize`); none for an attribute that is no decorator.
fn decorator_names(attribute: &str) -> Vec<String> {
    let Some(rest) = attribute.strip_prefix('@') else { return Vec::new() };
    let end = rest.find(|c: char| !(c.is_alphanumeric() || c == '_' || c == '.')).unwrap_or(rest.len());
    let parts: Vec<&str> = rest[..end].split('.').filter(|p| !p.is_empty()).collect();
    let mut names: Vec<String> = parts.first().into_iter().chain(parts.last()).map(|p| p.to_lowercase()).collect();
    names.dedup();
    names
}

/// An entity's definitions from the lines and end lines the graph states:
/// one span for at most one line; else each line, in order, with the end
/// line of the same rank (definitions do not overlap), or the first end
/// line after it when the counts differ.
fn spans(starts: &[usize], ends: &[usize]) -> Vec<(Option<usize>, Option<usize>)> {
    let (mut starts, mut ends) = (starts.to_vec(), ends.to_vec());
    for v in [&mut starts, &mut ends] {
        v.sort_unstable();
        v.dedup();
    }
    if starts.len() <= 1 {
        return vec![(starts.last().copied(), ends.last().copied())];
    }
    let paired = starts.len() == ends.len();
    starts.iter().enumerate().map(|(i, &s)| (Some(s), if paired { Some(ends[i]) } else { ends.iter().copied().find(|&e| e >= s) })).collect()
}

/// One line per entity, in path order then by start: `path start end label
/// has-doc` (`-` for a missing value). For the integration tests.
pub fn graph_facts_summary(graph_nt: &str) -> String {
    let g = GraphFacts::read(graph_nt);
    let mut out = String::new();
    for (path, f) in &g.files {
        for e in &f.entities {
            let n = |v: Option<usize>| v.map_or("-".to_string(), |v| v.to_string());
            out += &format!("{path} {} {} {} {}\n", n(e.start), n(e.end), e.label.as_deref().unwrap_or("-"), !e.docs.is_empty());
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
    Member,
    ForType,
    Param,
    HasFile,
    Attribute,
}

impl Pred {
    fn of(iri: &str) -> Option<Pred> {
        Some(match iri {
            RDF_TYPE => Pred::Type,
            LABEL => Pred::Label,
            COMMENT => Pred::Comment,
            _ => {
                let (ns, local) = [EX, CODE, CX, CO].iter().find_map(|ns| iri.strip_prefix(ns).map(|l| (*ns, l)))?;
                match (ns, local) {
                    (EX, "filePath") => Pred::Path,
                    (EX, "startLine") | (CX, "line" | "startLine") => Pred::Start,
                    (EX, "endLine") | (CX, "endLine") => Pred::End,
                    (EX, "documentation") => Pred::Doc,
                    (EX, "hasFile") => Pred::HasFile,
                    (EX, "hasAttribute") => Pred::Attribute,
                    (CODE, "inFile") | (CX, "definedIn" | "declaredIn") => Pred::InFile,
                    (CX, "hasField" | "hasMember") => Pred::Child,
                    (CO, "hasMethod" | "hasField") | (EX, "hasVariant" | "hasStruct") => Pred::Member,
                    (EX, "forType") => Pred::ForType,
                    (CO, "hasParameter") => Pred::Param,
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

    /// Each decorator the graph states gives its first and last dotted part,
    /// lower-cased; an attribute that is no decorator gives none.
    #[test]
    fn decorators_are_read_from_the_graphs_attributes() {
        let a = "<http://example.org/code/hasAttribute>";
        let g = GraphFacts::read(&[
            format!("<g:f> {a} \"@staticmethod\" ."),
            format!("<g:g> {a} \"@pytest.mark.parametrize(\\\"x\\\", [1])\" ."),
            format!("<g:h> {a} \"@onlyCUDA\" ."),
            format!("<g:i> {a} \"#[derive(Debug)]\" ."),
            format!("<g:j> {a} \"@\" ."),
        ].join("\n"));
        assert_eq!(g.decorators.into_iter().collect::<Vec<_>>(), ["onlycuda", "parametrize", "pytest", "staticmethod"]);
    }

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
        let run = Entity { iri: format!("{P}/file/src/lib.rs/fn/run"), label: Some("run".into()), start: Some(3), end: Some(9), docs: vec!["Runs.".into()], defs: 1, ..Entity::default() };
        let m = Entity { iri: format!("{P}/file/src/lib.rs/mod/m"), is_mod: true, defs: 1, types: vec!["Module".into()], ..Entity::default() };
        assert_eq!(rs.entities, [m, run], "sorted by start, a missing start first");
        let go = &g.files["m.go"];
        assert_eq!(go.entities.iter().map(|e| (e.iri.rsplit('/').next().unwrap(), e.go_impl)).collect::<Vec<_>>(), [("inherent-for-File", true), ("Read", false)]);
        assert_eq!(go.go_groups, [(4, 5, format!("{P}/file/m.go/fn/New/comment/1"))]);
        let c = &g.files["a.h"];
        assert_eq!(c.entities.iter().map(|e| (e.start, e.end, e.docs.clone())).collect::<Vec<_>>(), [(Some(2), Some(5), vec![]), (Some(3), Some(3), vec!["the x".to_string()])], "a field takes its struct's file");
    }

    /// The graph states an entity defined twice (a macro in each branch of a
    /// guard) as one IRI with two lines, two end lines and a doc for each:
    /// it is read as one record per definition, each with every doc.
    #[test]
    fn an_entity_defined_twice_is_one_record_per_definition() {
        let c = format!("{ID}/file/a.h");
        let m = format!("{ID}/macro/a.h/M");
        let mut s = format!("<{P}> <http://example.org/code/hasFile> <{c}> .\n<{c}> <http://www.w3.org/2000/01/rdf-schema#label> \"a.h\" .\n<{m}> <https://ontosys.io/ns/c#definedIn> <{c}> .\n");
        for (p, v) in [("line", "3"), ("line", "5"), ("endLine", "3"), ("endLine", "6")] {
            s += &format!("<{m}> <https://ontosys.io/ns/c#{p}> \"{v}\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n");
        }
        s += &format!("<{m}> <http://www.w3.org/2000/01/rdf-schema#comment> \"B\" .\n<{m}> <http://www.w3.org/2000/01/rdf-schema#comment> \"A\" .\n");
        let g = GraphFacts::read(&s);
        let got: Vec<_> = g.files["a.h"].entities.iter().map(|e| (e.start, e.end, e.docs.clone(), e.defs)).collect();
        let ab = vec!["A".to_string(), "B".to_string()];
        assert_eq!(got, [(Some(3), Some(3), ab.clone(), 2), (Some(5), Some(6), ab, 2)]);
    }

    /// A member's owner: the node that states it, when that is no file or
    /// module; else the innermost Struct, Enum, Trait or (not Go)
    /// Implementation whose lines hold it, unless a Function lies between.
    #[test]
    fn owners_come_from_member_links_or_the_innermost_type() {
        let ex = |s: &str, p: &str, o: &str| format!("<{s}> <http://example.org/code/{p}> {o} .\n");
        let int = |n: usize| format!("\"{n}\"^^<http://www.w3.org/2001/XMLSchema#integer>");
        let mut s = String::new();
        let mut node = |iri: &str, file: &str, ty: &str, label: &str, lines: (usize, usize)| {
            s += &format!("<{iri}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{ty}> .\n");
            s += &format!("<{iri}> <http://www.w3.org/2000/01/rdf-schema#label> \"{label}\" .\n");
            s += &format!("<{iri}> <https://ontosys.io/ns/code#inFile> <{file}> .\n");
            s += &ex(iri, "startLine", &int(lines.0));
            s += &ex(iri, "endLine", &int(lines.1));
        };
        let (rs, py, go) = (format!("{P}/file/a.rs"), format!("{P}/file/b.py"), format!("{P}/file/m.go"));
        let (st, fun, imp, en) = ("http://example.org/code/Struct", "http://codeontology.org/ontology/Function", "http://example.org/code/Implementation", "http://example.org/code/Enum");
        node(&format!("{rs}/struct/S"), &rs, st, "S", (1, 10));
        node(&format!("{rs}/fn/m"), &rs, fun, "m", (2, 3));
        node(&format!("{rs}/impl/inherent-for-T"), &rs, imp, "inherent-for-T", (12, 20));
        node(&format!("{rs}/fn/n~inherent-for-T"), &rs, fun, "n", (13, 14));
        node(&format!("{rs}/enum/E"), &rs, en, "E", (30, 35));
        node(&format!("{rs}/enum/E/variant/V"), &rs, "http://example.org/code/EnumVariant", "V", (40, 40));
        node(&format!("{py}/struct/C"), &py, st, "C", (40, 60));
        node(&format!("{py}/fn/meth~C"), &py, fun, "meth", (41, 50));
        node(&format!("{py}/fn/inner"), &py, fun, "inner", (42, 43));
        node(&format!("{go}/impl/inherent-for-File"), &go, imp, "inherent-for-File", (3, 9));
        node(&format!("{go}/fn/Read"), &go, fun, "Read", (4, 5));
        let mut s = s;
        for f in [&rs, &py, &go] {
            s += &ex(P, "hasFile", &format!("<{f}>"));
            s += &ex(f, "filePath", &format!("\"{}\"", f.rsplit('/').next().unwrap()));
            s += &format!("<{f}> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <http://codeontology.org/ontology/File> .\n");
        }
        s += &format!("<{rs}> <http://codeontology.org/ontology/hasMethod> <{rs}/fn/m> .\n");
        s += &ex(&format!("{rs}/impl/inherent-for-T"), "forType", "\"T\"");
        s += &ex(&format!("{rs}/enum/E"), "hasVariant", &format!("<{rs}/enum/E/variant/V>"));
        s += &ex(&format!("{go}/impl/inherent-for-File"), "forType", "\"File\"");
        let g = GraphFacts::read(&s);
        let owners = |path: &str| -> Vec<(String, Option<String>)> { g.files[path].entities.iter().map(|e| (e.label.clone().unwrap(), e.owner.clone())).collect() };
        let some = |l: &str, o: &str| (l.to_string(), Some(o.to_string()));
        let none = |l: &str| (l.to_string(), None);
        assert_eq!(owners("a.rs"), [none("S"), some("m", "S"), none("inherent-for-T"), some("n", "T"), none("E"), some("V", "E")], "V lies outside E's lines; E states it");
        assert_eq!(owners("b.py"), [none("C"), some("meth", "C"), none("inner")], "a function lies between C and inner");
        assert_eq!(owners("m.go"), [none("inherent-for-File"), none("Read")], "a Go impl holder holds nothing by lines");
        assert_eq!(g.files["a.rs"].entities[0].types, ["Struct"]);
    }

    /// A function's parameters, by `co:hasParameter`: each one's label and
    /// IRI, sorted; one with no label is left out.
    #[test]
    fn a_function_carries_its_parameters() {
        let f = format!("{P}/file/a.rs");
        let fun = format!("{f}/fn/search");
        let t = |s: &str, p: &str, o: &str| format!("<{s}> <{p}> {o} .\n");
        let mut s = t(P, "http://example.org/code/hasFile", &format!("<{f}>"));
        s += &t(&f, "http://example.org/code/filePath", "\"a.rs\"");
        s += &t(&fun, "http://www.w3.org/2000/01/rdf-schema#label", "\"search\"");
        s += &t(&fun, "https://ontosys.io/ns/code#inFile", &format!("<{f}>"));
        s += &t(&fun, "http://example.org/code/startLine", "\"3\"");
        for (n, label) in [(2, Some("start")), (1, Some("subject")), (0, None)] {
            let p = format!("{fun}/param/{n}");
            s += &t(&fun, "http://codeontology.org/ontology/hasParameter", &format!("<{p}>"));
            if let Some(l) = label {
                s += &t(&p, "http://www.w3.org/2000/01/rdf-schema#label", &format!("\"{l}\""));
            }
        }
        let g = GraphFacts::read(&s);
        let e = &g.files["a.rs"].entities;
        assert_eq!(e.len(), 1, "a parameter is no entity of the file: {e:?}");
        assert_eq!(e[0].params, [("start".to_string(), format!("{fun}/param/2")), ("subject".to_string(), format!("{fun}/param/1"))]);
    }

    #[test]
    fn a_line_that_is_not_a_triple_is_skipped() {
        let g = GraphFacts::read(&format!("# a comment\n\n<{P}> <http://example.org/code/hasFile> \"not an iri\" .\n<x> broken\n<{P}> <http://example.org/code/filePath> \"bad \\q escape\" .\n"));
        assert!(g.files.is_empty());
        assert_eq!(unescape("open"), None, "an unclosed literal");
        assert_eq!(unescape("\\t\\b\\r\\f\\'\\\\\\U0001F600\""), Some("\t\u{8}\r\u{c}'\\😀".into()));
    }
}
