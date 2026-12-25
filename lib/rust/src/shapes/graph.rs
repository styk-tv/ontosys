//! A graph held for checking: every term once, by number, and its triples
//! sorted two ways, by subject and by predicate and object.

use std::collections::{BTreeSet, HashMap};

use oxigraph::io::{RdfFormat, RdfParser};
use oxigraph::model::{NamedNode, Term};

/// The triples of one or more RDF texts, each term numbered once.
#[derive(Debug, Default)]
pub struct Graph {
    terms: Vec<Term>,
    ids: HashMap<Term, u32>,
    /// `[subject, predicate, object]`, sorted, each once.
    spo: Vec<[u32; 3]>,
    /// `[predicate, object, subject]`, sorted.
    pos: Vec<[u32; 3]>,
}

impl Graph {
    /// The triples of every text, read in its format; one that does not read
    /// is an error naming the text by its position.
    pub fn read(texts: &[(&str, RdfFormat)]) -> anyhow::Result<Graph> {
        let mut g = Graph::default();
        for (n, (text, format)) in texts.iter().enumerate() {
            for q in RdfParser::from_format(format.clone()).for_slice(text.as_bytes()) {
                let q = q.map_err(|e| anyhow::anyhow!("text {} does not read as {}: {e}", n + 1, format.name()))?;
                let s = g.intern(Term::from(q.subject));
                let p = g.intern(Term::NamedNode(q.predicate));
                let o = g.intern(q.object);
                g.spo.push([s, p, o]);
            }
        }
        g.spo.sort_unstable();
        g.spo.dedup();
        g.pos = g.spo.iter().map(|&[s, p, o]| [p, o, s]).collect();
        g.pos.sort_unstable();
        Ok(g)
    }

    fn intern(&mut self, t: Term) -> u32 {
        if let Some(&id) = self.ids.get(&t) {
            return id;
        }
        let id = self.terms.len() as u32;
        self.terms.push(t.clone());
        self.ids.insert(t, id);
        id
    }

    /// The number of a term the graph holds.
    pub fn id(&self, t: &Term) -> Option<u32> {
        self.ids.get(t).copied()
    }

    /// The number of an IRI the graph holds.
    pub fn iri(&self, iri: &str) -> Option<u32> {
        self.id(&Term::NamedNode(NamedNode::new_unchecked(iri)))
    }

    /// The term of a number below [`Graph::terms`].
    pub fn term(&self, id: u32) -> &Term {
        &self.terms[id as usize]
    }

    /// How many different terms the graph holds.
    pub fn terms(&self) -> usize {
        self.terms.len()
    }

    /// How many different triples the graph holds.
    pub fn triples(&self) -> usize {
        self.spo.len()
    }

    /// The objects of `s` by `p`, in order.
    pub fn objects(&self, s: u32, p: u32) -> impl Iterator<Item = u32> + '_ {
        let lo = self.spo.partition_point(|t| (t[0], t[1]) < (s, p));
        let hi = self.spo.partition_point(|t| (t[0], t[1]) <= (s, p));
        self.spo[lo..hi].iter().map(|t| t[2])
    }

    /// The subjects with `o` by `p`, in order.
    pub fn subjects(&self, p: u32, o: u32) -> impl Iterator<Item = u32> + '_ {
        let lo = self.pos.partition_point(|t| (t[0], t[1]) < (p, o));
        let hi = self.pos.partition_point(|t| (t[0], t[1]) <= (p, o));
        self.pos[lo..hi].iter().map(|t| t[2])
    }

    /// Every triple with predicate `p`, as `[p, object, subject]`, by object.
    pub fn with_predicate(&self, p: u32) -> &[[u32; 3]] {
        let lo = self.pos.partition_point(|t| t[0] < p);
        let hi = self.pos.partition_point(|t| t[0] <= p);
        &self.pos[lo..hi]
    }

    /// The single object of `s` by the IRI `p`, when there is exactly one.
    pub fn one(&self, s: u32, p: &str) -> Option<u32> {
        let p = self.iri(p)?;
        let mut it = self.objects(s, p);
        let first = it.next()?;
        it.next().is_none().then_some(first)
    }

    /// Every object of `s` by the IRI `p`.
    pub fn all(&self, s: u32, p: &str) -> Vec<u32> {
        match self.iri(p) {
            Some(p) => self.objects(s, p).collect(),
            None => Vec::new(),
        }
    }

    /// The nodes of the graph: the subject and the object of every triple,
    /// each once.
    pub fn nodes(&self) -> BTreeSet<u32> {
        self.spo.iter().flat_map(|t| [t[0], t[2]]).collect()
    }

    /// Every triple of `s`, as `(predicate, object)`.
    pub fn about(&self, s: u32) -> &[[u32; 3]] {
        let lo = self.spo.partition_point(|t| t[0] < s);
        let hi = self.spo.partition_point(|t| t[0] <= s);
        &self.spo[lo..hi]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn g(ttl: &str) -> Graph {
        Graph::read(&[(&format!("@prefix : <http://e/> .\n{ttl}"), RdfFormat::Turtle)]).unwrap()
    }

    fn e(local: &str) -> String {
        format!("http://e/{local}")
    }

    #[test]
    fn terms_are_numbered_once_and_triples_kept_once() {
        let g = g(":a :p :b . :a :p :b . :a :p :c . :c :q :a .");
        assert_eq!((g.terms(), g.triples()), (5, 3));
        let id = |l: &str| g.iri(&e(l)).unwrap();
        let (a, p, b, c, q) = (id("a"), id("p"), id("b"), id("c"), id("q"));
        assert_eq!(g.objects(a, p).collect::<Vec<_>>(), vec![b, c]);
        assert_eq!(g.subjects(p, c).collect::<Vec<_>>(), vec![a]);
        assert_eq!(g.subjects(q, b).count(), 0);
        assert_eq!(g.with_predicate(p).len(), 2);
        assert_eq!(g.about(a).len(), 2);
        assert_eq!(g.one(a, &e("p")), None, "two objects are not one");
        assert_eq!(g.one(c, &e("q")), Some(a));
        assert_eq!(g.one(c, &e("absent")), None);
        assert_eq!(g.all(a, &e("p")), vec![b, c]);
        assert!(g.all(a, &e("absent")).is_empty());
        assert_eq!(g.term(a), &Term::NamedNode(NamedNode::new_unchecked(e("a"))));
    }

    #[test]
    fn a_text_that_does_not_read_is_named() {
        let err = Graph::read(&[("<http://e/a> <http://e/p> <http://e/b> .", RdfFormat::NTriples), ("<http://e/a> <http://e/p>", RdfFormat::NTriples)]).unwrap_err();
        assert!(err.to_string().starts_with("text 2 does not read as N-Triples"), "{err}");
    }
}
