//! # A build as HDT
//!
//! A build's files written as one HDT file, and an HDT file opened and queried by its IDs through oxigraph's query
//! engine, giving the answers [`Loaded::answer`] gives over the same files.

#[cfg(not(target_arch = "wasm32"))]
use super::store::Loaded;
use super::store::{render, term_value};
use ::hdt::{Hdt, IdKind};
#[cfg(not(target_arch = "wasm32"))]
use oxigraph::model::{dataset::CanonicalizationAlgorithm, Dataset};
use oxigraph::model::{BlankNode, Literal, NamedNode, Term};
use oxigraph::sparql::SparqlEvaluator;
use serde_json::Value;
use spareval::{InternalQuad, QueryableDataset};
use std::collections::HashMap;

/// The dataset an HDT file of ours names in its header: no path, no host.
#[cfg(not(target_arch = "wasm32"))]
const BASE: &str = "urn:ontosys:build";
const RDFS_LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
const XSD_STRING: &str = "http://www.w3.org/2001/XMLSchema#string";

/// The HDT bytes of a build's files, given as [`Loaded::from_bytes`] takes them and read the same way: every triple
/// the store holds, the same triples in any order giving the same bytes. The store names blank nodes afresh on every
/// load, so the file names each by its canonical name (oxrdf's, which a new oxrdf version may change). A term holding
/// U+0000, which HDT cannot store, is refused rather than its triple dropped. Not in WebAssembly: HDT's writer starts
/// threads.
#[cfg(not(target_arch = "wasm32"))]
pub fn write(files: &[(&str, &[u8])]) -> anyhow::Result<Vec<u8>> {
    let loaded = Loaded::from_bytes(files)?;
    let mut blank = Dataset::new();
    for quad in loaded.store.iter() {
        let quad = quad?;
        if quad.subject.is_blank_node() || quad.object.is_blank_node() {
            blank.insert(&quad);
        }
    }
    let names = blank.canonicalize_blank_nodes(CanonicalizationAlgorithm::Unstable);
    let canonical = |t: Term| match t {
        Term::BlankNode(b) => Term::BlankNode(names[&b.as_ref()].clone()),
        t => t,
    };
    let mut triples = Vec::with_capacity(loaded.store.len()?);
    for quad in loaded.store.iter() {
        let quad = quad?;
        let (subject, object) = (canonical(quad.subject.clone().into()), canonical(quad.object.clone()));
        let triple = [encode(&subject), quad.predicate.as_str().to_owned(), encode(&object)];
        if triple.iter().any(|t| t.contains('\0')) {
            anyhow::bail!("HDT cannot store U+0000, which a term of this triple holds: {quad}");
        }
        triples.push(triple);
    }
    let read = triples.len();
    let hdt = Hdt::from_triples(triples, BASE).map_err(|e| anyhow::anyhow!("HDT: {e}"))?;
    anyhow::ensure!(hdt.triples.adjlist_z.len() == read, "HDT kept {} of {read} triples", hdt.triples.adjlist_z.len());
    let mut out = Vec::new();
    hdt.write(&mut out).map_err(|e| anyhow::anyhow!("HDT: {e}"))?;
    Ok(out)
}

/// [`write`] of a build's N-Triples files on disk, each named as [`Loaded::from_bytes`] names it (`graph.nt`, and
/// `complexity.nt` or `build.nt` beside it), read a line at a time and written to `out`: the same bytes `write` gives
/// for them, with no file held whole. HDT holds each term once and three numbers a triple while it writes. A blank
/// node, a line that does not parse or a term holding U+0000 is refused, as `write` refuses the last: a build's own
/// files hold none of them. The triples written are returned.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_files(files: &[(&str, &std::path::Path)], out: &mut impl std::io::Write) -> anyhow::Result<usize> {
    use oxigraph::io::{RdfFormat, RdfParser};
    let mut seen = std::collections::BTreeSet::new();
    for (name, _) in files {
        anyhow::ensure!(*name == "graph.nt" || (name.ends_with(".nt") && super::store::BESIDE_GRAPH.contains(name)), "{name}: not an N-Triples file of a build (graph.nt, complexity.nt, build.nt)");
        anyhow::ensure!(seen.insert(*name), "{name} is given twice");
    }
    anyhow::ensure!(seen.contains("graph.nt"), "graph.nt is missing");
    let mut readers = Vec::new();
    for (name, path) in files {
        let file = std::fs::File::open(path).map_err(|e| anyhow::anyhow!("{name} ({}): {e}", path.display()))?;
        readers.push((*name, RdfParser::from_format(RdfFormat::NTriples).for_reader(std::io::BufReader::with_capacity(1 << 20, file))));
    }
    let failed: std::cell::RefCell<Option<anyhow::Error>> = std::cell::RefCell::new(None);
    let read = std::cell::Cell::new(0usize);
    let triples = readers.into_iter().flat_map(|(name, parser)| parser.map(move |q| (name, q))).map_while(|(name, quad)| {
        let fail = |e: anyhow::Error| {
            *failed.borrow_mut() = Some(e);
            None
        };
        let quad = match quad {
            Ok(q) => q,
            Err(e) => return fail(anyhow::anyhow!("{name}: {e}")),
        };
        if quad.subject.is_blank_node() || quad.object.is_blank_node() {
            return fail(anyhow::anyhow!("{name}: a blank node, which only write takes: {quad}"));
        }
        let triple = [encode(&quad.subject.clone().into()), quad.predicate.as_str().to_owned(), encode(&quad.object)];
        if triple.iter().any(|t| t.contains('\0')) {
            return fail(anyhow::anyhow!("HDT cannot store U+0000, which a term of this triple holds: {quad}"));
        }
        read.set(read.get() + 1);
        Some(triple)
    });
    let hdt = Hdt::from_triples(triples, BASE).map_err(|e| anyhow::anyhow!("HDT: {e}"))?;
    if let Some(e) = failed.into_inner() {
        return Err(e);
    }
    let kept = hdt.triples.adjlist_z.len();
    anyhow::ensure!(kept <= read.get(), "HDT holds {kept} triples of {} read", read.get());
    hdt.write(out).map_err(|e| anyhow::anyhow!("HDT: {e}"))?;
    Ok(kept)
}

/// A term as our HDT files hold it: an IRI as itself, a blank node as `_:` and its id, a literal as `"`, its value,
/// `"`, then `@` and its language or `^^<` its datatype `>` (none for xsd:string). The value is not escaped.
fn encode(term: &Term) -> String {
    match term {
        Term::NamedNode(n) => n.as_str().to_owned(),
        Term::Literal(l) => match l.language() {
            Some(lang) => format!("\"{}\"@{lang}", l.value()),
            None if l.datatype().as_str() == XSD_STRING => format!("\"{}\"", l.value()),
            None => format!("\"{}\"^^<{}>", l.value(), l.datatype().as_str()),
        },
        // A blank node as its N-Triples text, `_:` and its id; so too an RDF 1.2 triple term, when another crate
        // turns that on, which `decode` then refuses by name.
        other => other.to_string(),
    }
}

/// The term [`encode`] wrote as `s`. A literal ends at its last `"`, which no language tag or IRI holds.
fn decode(s: &str) -> Option<Term> {
    if let Some(rest) = s.strip_prefix('"') {
        let end = rest.rfind('"')?;
        let (value, tail) = (&rest[..end], &rest[end + 1..]);
        return Some(if tail.is_empty() {
            Literal::new_simple_literal(value).into()
        } else if let Some(lang) = tail.strip_prefix('@') {
            Literal::new_language_tagged_literal(value, lang).ok()?.into()
        } else {
            let datatype = tail.strip_prefix("^^<")?.strip_suffix('>')?;
            Literal::new_typed_literal(value, NamedNode::new(datatype).ok()?).into()
        });
    }
    if let Some(id) = s.strip_prefix("_:") {
        return BlankNode::new(id).ok().map(Into::into);
    }
    NamedNode::new(s).ok().map(Into::into)
}

/// A term of an opened file, by its place in the dictionary: equal nodes are equal terms. `S` is a subject ID (shared
/// IDs included, as subjects and objects share them), `O` an object-only ID, `P` a predicate that is no subject or
/// object, `Ext` a term the file does not hold.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Node {
    S(usize),
    O(usize),
    P(usize),
    Ext(Term),
}

/// A term a file of ours cannot give back: its dictionary entry is not written as [`encode`] writes terms.
#[derive(Debug)]
pub struct Unreadable(String);

impl std::fmt::Display for Unreadable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Unreadable {}

/// A build's HDT file, opened: questions are answered by its IDs, with the answers [`Loaded::answer`] gives.
pub struct Opened {
    hdt: Hdt,
    /// IDs up to this one are shared by subjects and objects.
    shared: usize,
    /// Each predicate ID's node (index 0 unused): its subject or object node when it is one too.
    predicate_node: Vec<Node>,
    /// The predicate ID of each subject or object node that is also a predicate.
    predicate_of: HashMap<Node, usize>,
    /// The predicate ID of `rdfs:label`, 0 when no triple has it.
    label: usize,
}

impl Opened {
    /// Opens HDT bytes; what is not an HDT file is refused.
    pub fn from_bytes(bytes: &[u8]) -> anyhow::Result<Opened> {
        let hdt = Hdt::read(std::io::Cursor::new(bytes)).map_err(|e| anyhow::anyhow!("not an HDT file: {e}"))?;
        let shared = hdt.dict.shared.num_strings;
        let mut predicate_node = vec![Node::P(0)];
        let mut predicate_of = HashMap::new();
        for id in 1..=hdt.dict.predicates.num_strings {
            let iri = hdt.dict.id_to_string(id, IdKind::Predicate).map_err(|e| anyhow::anyhow!("not an HDT file: {e}"))?;
            let node = match (hdt.dict.string_to_id(&iri, IdKind::Subject), hdt.dict.string_to_id(&iri, IdKind::Object)) {
                (0, 0) => Node::P(id),
                (0, object) => object_node(object, shared),
                (subject, _) => Node::S(subject),
            };
            if !matches!(node, Node::P(_)) {
                predicate_of.insert(node.clone(), id);
            }
            predicate_node.push(node);
        }
        let label = hdt.dict.string_to_id(RDFS_LABEL, IdKind::Predicate);
        Ok(Opened { hdt, shared, predicate_node, predicate_of, label })
    }

    /// The triples the file holds.
    pub fn triples(&self) -> usize {
        self.hdt.triples.adjlist_z.len()
    }

    /// The answer to a read-only SPARQL query, rows capped at `limit`, as [`Loaded::answer`] gives it. An IRI's
    /// label is its `rdfs:label`; with several, the last in the file's order.
    pub fn answer(&self, query: &str, limit: usize) -> anyhow::Result<Value> {
        let prepared = SparqlEvaluator::new().parse_query(query).map_err(|e| anyhow::anyhow!("syntax: {}", e))?;
        let results = prepared.on_queryable_dataset(self).execute().map_err(|e| anyhow::anyhow!("evaluation: {}", e))?;
        render(results, limit, |t| term_value(t, |iri| self.label_of(iri)))
    }

    fn label_of(&self, iri: &str) -> Option<String> {
        let subject = self.hdt.dict.string_to_id(iri, IdKind::Subject);
        if self.label == 0 || subject == 0 {
            return None;
        }
        self.hdt
            .triple_ids_with_id_pattern([subject, self.label, 0])
            .filter_map(|[_, _, o]| match decode(&self.hdt.dict.id_to_string(o, IdKind::Object).ok()?)? {
                Term::Literal(l) => Some(l.value().to_owned()),
                _ => None,
            })
            .last()
    }

    /// The node of `term`: its dictionary ID whenever the file holds it.
    fn node(&self, term: Term) -> Node {
        let s = encode(&term);
        if !matches!(term, Term::Literal(_)) {
            let id = self.hdt.dict.string_to_id(&s, IdKind::Subject);
            if id > 0 {
                return Node::S(id);
            }
        }
        let id = self.hdt.dict.string_to_id(&s, IdKind::Object);
        if id > 0 {
            return object_node(id, self.shared);
        }
        if matches!(term, Term::NamedNode(_)) {
            let id = self.hdt.dict.string_to_id(&s, IdKind::Predicate);
            if id > 0 {
                return self.predicate_node[id].clone();
            }
        }
        Node::Ext(term)
    }

    /// The term of `node`.
    fn term(&self, node: Node) -> Result<Term, Unreadable> {
        let (id, kind) = match node {
            Node::S(id) => (id, IdKind::Subject),
            Node::O(id) => (id, IdKind::Object),
            Node::P(id) => (id, IdKind::Predicate),
            Node::Ext(term) => return Ok(term),
        };
        let s = self.hdt.dict.id_to_string(id, kind).map_err(|e| Unreadable(format!("{kind:?} {id}: {e}")))?;
        decode(&s).ok_or_else(|| Unreadable(format!("a term not written as ontosys writes them: {s}")))
    }

    /// The IDs of a triple pattern, 0 where it is open; `None` when no triple can match it (a term in a place it
    /// never takes in this file).
    fn ids(&self, s: Option<&Node>, p: Option<&Node>, o: Option<&Node>) -> Option<[usize; 3]> {
        let s = match s {
            None => 0,
            Some(Node::S(id)) => *id,
            Some(_) => return None,
        };
        let p = match p {
            None => 0,
            Some(Node::P(id)) => *id,
            Some(node) => *self.predicate_of.get(node)?,
        };
        let o = match o {
            None => 0,
            Some(Node::S(id)) if *id <= self.shared => *id,
            Some(Node::O(id)) => *id,
            Some(_) => return None,
        };
        Some([s, p, o])
    }
}

/// The node of an object ID: shared IDs are subject nodes.
fn object_node(id: usize, shared: usize) -> Node {
    if id <= shared {
        Node::S(id)
    } else {
        Node::O(id)
    }
}

impl<'a> QueryableDataset<'a> for &'a Opened {
    type InternalTerm = Node;
    type Error = Unreadable;

    fn internal_quads_for_pattern(
        &self,
        subject: Option<&Node>,
        predicate: Option<&Node>,
        object: Option<&Node>,
        graph_name: Option<Option<&Node>>,
    ) -> impl Iterator<Item = Result<InternalQuad<Node>, Unreadable>> + use<'a> {
        let opened: &'a Opened = self;
        // An HDT file holds the default graph only.
        let pattern = match graph_name {
            Some(None) => opened.ids(subject, predicate, object),
            _ => None,
        };
        pattern.into_iter().flat_map(move |pattern| {
            opened.hdt.triple_ids_with_id_pattern(pattern).map(move |[s, p, o]| {
                Ok(InternalQuad {
                    subject: Node::S(s),
                    predicate: opened.predicate_node[p].clone(),
                    object: object_node(o, opened.shared),
                    graph_name: None,
                })
            })
        })
    }

    fn internalize_term(&self, term: Term) -> Result<Node, Unreadable> {
        Ok(self.node(term))
    }

    fn externalize_term(&self, node: Node) -> Result<Term, Unreadable> {
        self.term(node)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::build::{from_files, FilesOptions};

    const LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
    const CALLS: &str = "https://ontosys.io/ns/code#calls";
    const DEPTH: &str = "https://ontosys.io/ns/code#transitiveLoopDepth";
    const INT: &str = "http://www.w3.org/2001/XMLSchema#integer";
    const PREFIXES: &str = "PREFIX code: <https://ontosys.io/ns/code#>\nPREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>\n";

    /// A graph with what an HDT dictionary must carry: labels (one of them no literal), a predicate that is also a
    /// subject and an object, one that is also an object only, subject-only and object-only terms, blank nodes, and
    /// literals with quotes, a backslash, a newline, a language and a type.
    fn graph() -> String {
        [
            format!("<http://e/f1> <{LABEL}> \"one\" ."),
            format!("<http://e/f2> <{CALLS}> <http://e/f1> ."),
            format!("<http://e/f2> <{LABEL}> \"two\" ."),
            "<http://e/f2> <http://e/says> \"a \\\"quoted\\\" word, a back\\\\slash and\\na newline\" .".to_string(),
            "<http://e/f2> <http://e/says> \"hej\"@sv .".to_string(),
            format!("<http://e/f1> <http://e/size> \"3\"^^<{INT}> ."),
            format!("<{CALLS}> <{LABEL}> \"calls\" ."),
            format!("<http://e/f3> <http://e/rel> <{CALLS}> ."),
            format!("<http://e/f3> <{LABEL}> \"three\" ."),
            "<http://e/f4> <http://e/rel2> <http://e/says> .".to_string(),
            format!("<http://e/f4> <{LABEL}> <http://e/f1> ."),
            "_:b1 <http://e/says> \"anonymous\" .".to_string(),
            "<http://e/f3> <http://e/rel> _:b1 .".to_string(),
            String::new(),
        ]
        .join("\n")
    }

    fn complexity() -> String {
        format!("<http://e/f1> <{DEPTH}> \"2\"^^<{INT}> .\n")
    }

    /// The answers over the N-Triples and over their HDT, with each answer's rows sorted unless `ordered`. A blank
    /// node's id is the store's on one side (new on every load) and its canonical name on the other, so both read `_`.
    fn both(files: &[(&str, &[u8])], query: &str, limit: usize, ordered: bool) -> (Value, Value) {
        let nt = blanked(Loaded::from_bytes(files).unwrap().answer(query, limit).unwrap());
        let hdt = blanked(Opened::from_bytes(&write(files).unwrap()).unwrap().answer(query, limit).unwrap());
        if ordered {
            (nt, hdt)
        } else {
            (sorted(nt), sorted(hdt))
        }
    }

    fn blanked(mut answer: Value) -> Value {
        for row in answer["rows"].as_array_mut().into_iter().flatten() {
            for term in row.as_object_mut().unwrap().values_mut().filter(|t| t["type"] == "bnode") {
                term["value"] = "_".into();
            }
        }
        answer
    }

    fn sorted(mut answer: Value) -> Value {
        if let Some(rows) = answer.get_mut("rows").and_then(Value::as_array_mut) {
            rows.sort_by_key(|r| r.to_string());
        }
        answer
    }

    #[test]
    fn every_answer_over_hdt_is_the_answer_over_its_n_triples() {
        let (g, c) = (graph(), complexity());
        let files: &[(&str, &[u8])] = &[("graph.nt", g.as_bytes()), ("complexity.nt", c.as_bytes())];
        let unordered = [
            format!("{PREFIXES}SELECT ?f ?d WHERE {{ ?f code:transitiveLoopDepth ?d }}"),
            format!("{PREFIXES}CONSTRUCT {{ ?s <urn:named> ?l }} WHERE {{ ?s rdfs:label ?l }}"),
            "SELECT ?s ?p ?o WHERE { ?s ?p ?o }".to_string(),
            // a join through a predicate that is also a subject, and through one that is also an object
            format!("{PREFIXES}SELECT ?p ?l WHERE {{ ?s ?p ?o . ?p rdfs:label ?l }}"),
            "SELECT ?x ?a ?b WHERE { <http://e/f3> <http://e/rel> ?x . ?a ?x ?b }".to_string(),
            // literals read back whole, a language and a datatype kept
            "SELECT ?w (LANG(?w) AS ?lang) (DATATYPE(?w) AS ?type) WHERE { ?s <http://e/says> ?w }".to_string(),
            // constants and computed values the file does not hold, and one it does
            format!("{PREFIXES}SELECT ?f WHERE {{ ?f rdfs:label ?l FILTER(?l != \"nowhere\") }}"),
            format!("{PREFIXES}SELECT ?s WHERE {{ VALUES ?s {{ <http://e/f1> <http://e/nothing> }} ?s rdfs:label ?l }}"),
            format!("{PREFIXES}SELECT ?f WHERE {{ BIND(\"one\" AS ?l) ?f rdfs:label ?l }}"),
            format!("{PREFIXES}SELECT ?f WHERE {{ ?f code:transitiveLoopDepth 2 }}"),
            // a subject-only term asked as an object, an object-only term as a subject
            "SELECT ?s WHERE { ?s ?p <http://e/f2> }".to_string(),
            "SELECT ?p WHERE { \"one\" ?p ?o }".to_string(),
            "SELECT ?s ?p ?o WHERE { GRAPH ?g { ?s ?p ?o } }".to_string(),
            "SELECT ?p (COUNT(*) AS ?n) WHERE { ?s ?p ?o } GROUP BY ?p".to_string(),
            // a predicate that is also an object but no subject, joined through; an IRI labelled by no literal
            "SELECT ?f ?w WHERE { ?f <http://e/rel2> ?p . ?s ?p ?w }".to_string(),
            "SELECT ?f WHERE { ?f <http://e/rel2> ?o }".to_string(),
            // a blank node, as subject and as object
            "SELECT ?b ?w WHERE { <http://e/f3> <http://e/rel> ?b . ?b <http://e/says> ?w }".to_string(),
            "ASK { ?s ?p ?o }".to_string(),
        ];
        for q in &unordered {
            let (nt, hdt) = both(files, q, usize::MAX, false);
            assert_eq!(nt, hdt, "{q}");
        }
        let ordered = [
            (format!("{PREFIXES}SELECT ?f ?w WHERE {{ ?f rdfs:label ?l OPTIONAL {{ ?f <http://e/says> ?w FILTER(LANG(?w) = \"sv\") }} }} ORDER BY ?f"), usize::MAX),
            ("SELECT * WHERE { ?s ?p ?o } ORDER BY ?s ?p ?o".to_string(), 3),
            (format!("ASK {{ <http://e/f2> <{CALLS}> <http://e/f1> }}"), usize::MAX),
            ("ASK { <http://e/f1> <http://e/f1> <http://e/f1> }".to_string(), usize::MAX),
        ];
        for (q, limit) in &ordered {
            let (nt, hdt) = both(files, q, *limit, true);
            assert_eq!(nt, hdt, "{q}");
        }
        let capped = both(files, "SELECT * WHERE { ?s ?p ?o } ORDER BY ?s ?p ?o", 3, true).1;
        assert_eq!((capped["rows"].as_array().unwrap().len(), &capped["truncated"]), (3, &Value::Bool(true)));
        let construct = format!("{PREFIXES}CONSTRUCT {{ ?s <urn:named> ?l }} WHERE {{ ?s rdfs:label ?l }} ORDER BY ?l");
        let (nt, hdt) = both(files, &construct, 2, true);
        assert_eq!(nt, hdt);
        assert_eq!((hdt["rows"].as_array().unwrap().len(), &hdt["truncated"]), (2, &Value::Bool(true)));
        let blank = both(files, "SELECT ?b WHERE { ?b <http://e/says> \"anonymous\" }", 10, true).1;
        assert_eq!(blank["rows"][0]["b"]["type"], "bnode", "{blank}");
        let unlabelled = both(files, "SELECT ?f WHERE { ?f <http://e/rel2> ?o }", 10, true).1;
        assert_eq!(unlabelled["rows"][0]["f"]["label"], Value::Null, "{unlabelled}");
    }

    #[test]
    fn a_build_made_in_memory_answers_the_same_over_hdt() {
        let shop = [
            ("orders.py", "def contains(items, value):\n    for item in items:\n        if item == value:\n            return True\n    return False\n\n\ndef common(a, b):\n    found = []\n    for x in a:\n        if contains(b, x):\n            found.append(x)\n    return found\n"),
            ("README.md", "# shop \"quoted\"\n"),
        ];
        let named: Vec<(&str, &[u8])> = shop.iter().map(|(n, t)| (*n, t.as_bytes())).collect();
        let out = from_files(&named, &FilesOptions::default()).unwrap();
        let built: Vec<(&str, Vec<u8>)> = out.files().into_iter().map(|(n, t)| (n, t.as_bytes().to_vec())).collect();
        let files: Vec<(&str, &[u8])> = built.iter().map(|(n, b)| (*n, b.as_slice())).collect();
        let opened = Opened::from_bytes(&write(&files).unwrap()).unwrap();
        assert_eq!(opened.triples(), Loaded::from_bytes(&files).unwrap().store.len().unwrap());
        for q in [
            format!("{PREFIXES}SELECT ?type (COUNT(?thing) AS ?count) WHERE {{ ?thing a ?type }} GROUP BY ?type"),
            format!("{PREFIXES}SELECT ?function ?depth WHERE {{ ?e code:estimates ?function ; code:upperClass code:ON2 . ?function code:transitiveLoopDepth ?depth }}"),
            format!("{PREFIXES}SELECT ?function (COUNT(DISTINCT ?caller) AS ?callers) WHERE {{ ?caller code:calls ?function }} GROUP BY ?function"),
            "SELECT ?s ?p ?o WHERE { ?s ?p ?o }".to_string(),
        ] {
            let (nt, hdt) = both(&files, &q, usize::MAX, false);
            assert_eq!(nt, hdt, "{q}");
        }
    }

    /// A build's files written from disk a line at a time are the bytes `write` gives for them; a repeat across files
    /// is one triple, as it is in the store.
    #[test]
    fn a_build_written_from_its_files_on_disk_is_the_hdt_write_gives() {
        let shop = [
            ("orders.py", "def contains(items, value):\n    for item in items:\n        if item == value:\n            return True\n    return False\n"),
            ("web/app.ts", "export function twice(n: number): number {\n  return n * 2;\n}\n"),
        ];
        let named: Vec<(&str, &[u8])> = shop.iter().map(|(n, t)| (*n, t.as_bytes())).collect();
        let out = from_files(&named, &FilesOptions::default()).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let mut paths = Vec::new();
        for (name, text) in out.files() {
            std::fs::write(dir.path().join(name), text).unwrap();
            paths.push((name, dir.path().join(name)));
        }
        let files: Vec<(&str, &[u8])> = out.files().into_iter().map(|(n, t)| (n, t.as_bytes())).collect();
        let on_disk: Vec<(&str, &std::path::Path)> = paths.iter().map(|(n, p)| (*n, p.as_path())).collect();
        let mut streamed = Vec::new();
        let kept = write_files(&on_disk, &mut streamed).unwrap();
        assert_eq!(streamed, write(&files).unwrap());
        assert_eq!(kept, Loaded::from_bytes(&files).unwrap().store.len().unwrap());
        // build.nt's lines again, as complexity.nt: each one is still one triple.
        std::fs::copy(dir.path().join("build.nt"), dir.path().join("again.nt")).unwrap();
        let mut twice = Vec::new();
        write_files(&[("graph.nt", &dir.path().join("graph.nt")), ("complexity.nt", &dir.path().join("again.nt")), ("build.nt", &dir.path().join("build.nt"))], &mut twice).unwrap();
        let only: Vec<(&str, &[u8])> = files.iter().filter(|(n, _)| *n != "complexity.nt").copied().collect();
        assert_eq!(twice, write(&only).unwrap());
    }

    /// What `write_files` does not take: a file not of a build, one given twice, no graph.nt, a file that cannot be
    /// opened, a line that does not parse, a blank node and a term HDT cannot store.
    #[test]
    fn what_write_files_does_not_take_is_refused_by_name() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, text: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, text).unwrap();
            p
        };
        let ok = file("ok.nt", "<http://e/a> <http://e/p> <http://e/b> .\n");
        let err = |files: &[(&str, &std::path::Path)]| write_files(files, &mut Vec::new()).unwrap_err().to_string();
        assert!(err(&[("graph.nt", &ok), ("narratives.jsonl", &ok)]).contains("narratives.jsonl: not an N-Triples file of a build"));
        assert!(err(&[("graph.nt", &ok), ("graph.nt", &ok)]).contains("graph.nt is given twice"));
        assert_eq!(err(&[("build.nt", &ok)]), "graph.nt is missing");
        assert!(err(&[("graph.nt", &dir.path().join("none.nt"))]).starts_with("graph.nt ("));
        let bad = file("bad.nt", "<http://e/a> <http://e/p> .\n");
        assert!(err(&[("graph.nt", &bad)]).starts_with("graph.nt: "));
        let blank = file("blank.nt", "_:x <http://e/p> <http://e/b> .\n");
        assert!(err(&[("graph.nt", &blank)]).contains("a blank node, which only write takes"));
        let nul = file("nul.nt", &format!("<http://e/f1> <{LABEL}> \"a\\u0000b\" .\n"));
        assert!(err(&[("graph.nt", &nul)]).contains("U+0000"));
    }

    #[test]
    fn the_same_triples_in_any_order_write_the_same_bytes() {
        let g = graph();
        let mut lines: Vec<&str> = g.lines().filter(|l| !l.is_empty()).collect();
        let a = write(&[("graph.nt", g.as_bytes())]).unwrap();
        lines.reverse();
        let reversed = lines.join("\n") + "\n";
        assert_eq!(a, write(&[("graph.nt", reversed.as_bytes())]).unwrap());
        assert!(a.starts_with(b"$HDT"));
        assert!(!String::from_utf8_lossy(&a).contains("file:"), "no path in the header");
    }

    #[test]
    fn a_term_hdt_cannot_store_is_refused_by_name_and_nothing_is_dropped() {
        let g = format!("<http://e/f1> <{LABEL}> \"a\\u0000b\" .\n");
        let e = write(&[("graph.nt", g.as_bytes())]).unwrap_err().to_string();
        assert!(e.contains("U+0000") && e.contains("http://e/f1"), "{e}");
    }

    #[test]
    fn what_is_not_hdt_or_holds_a_term_not_written_as_ours_is_refused() {
        let e = Opened::from_bytes(b"not hdt").err().unwrap().to_string();
        assert!(e.starts_with("not an HDT file: "), "{e}");
        let foreign = ::hdt::Hdt::from_triples([["http://e/a", "http://e/b", "\"abc\"junk"]], "urn:e").unwrap();
        let mut bytes = Vec::new();
        foreign.write(&mut bytes).unwrap();
        let e = Opened::from_bytes(&bytes).unwrap().answer("SELECT ?o WHERE { ?s ?p ?o }", 10).unwrap_err().to_string();
        assert!(e.contains("\"abc\"junk"), "{e}");
    }
}
