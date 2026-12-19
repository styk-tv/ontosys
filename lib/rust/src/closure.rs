//! # Closure
//!
//! Whether a build's graph is one connected whole. Every instance node should
//! be connected, in either direction, to the project node; a node that is not
//! is an island, and a query that starts anywhere near it cannot reach it.
//!
//! Connected means joined by a triple whose object is another instance node.
//! `rdf:type` and links to vocabulary terms (a growth class, a reason kind) do
//! not count: every function shares them, so they would join everything to
//! everything and hide the islands.

use crate::ontology::{CO, CODE, CX, DOAP, OC, OWL, RDF, RDFS, XSD};
use std::collections::{BTreeMap, HashMap};

/// What [`check`] found.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Closure {
    /// Instance nodes (IRIs and blank nodes) seen as a subject or an object.
    pub nodes: usize,
    /// Connected components among them.
    pub components: usize,
    /// Nodes in the component that holds the project node.
    pub with_project: usize,
    /// Nodes outside it, grouped by their type (`(untyped)` when they have none):
    /// how many, and one IRI as an example.
    pub islands: BTreeMap<String, (usize, String)>,
}

impl Closure {
    /// How many nodes are not connected to the project.
    pub fn island_nodes(&self) -> usize {
        self.islands.values().map(|(n, _)| n).sum()
    }
}

/// Checks the graph made of these N-Triples texts (a build's `graph.nt` and
/// `complexity.nt`, read as one graph).
pub fn check(texts: &[&str]) -> Closure {
    let vocabulary = [&CO, &CODE, &CX, &DOAP, &OC, &OWL, &RDF, &RDFS, &XSD];
    let is_vocabulary = |iri: &str| vocabulary.iter().any(|ns| iri.starts_with(ns.prefix()));
    let rdf_type = RDF.iri("type");
    let rdf_type = rdf_type.as_str();
    let project_class = DOAP.iri("Project");
    let project_class = project_class.as_str();

    let mut ids: HashMap<&str, usize> = HashMap::new();
    let mut names: Vec<&str> = Vec::new();
    let mut parent: Vec<usize> = Vec::new();
    let mut types: HashMap<usize, Vec<&str>> = HashMap::new();
    let mut projects: Vec<usize> = Vec::new();

    fn find(parent: &mut [usize], mut x: usize) -> usize {
        while parent[x] != x {
            parent[x] = parent[parent[x]];
            x = parent[x];
        }
        x
    }
    fn node<'a>(term: &'a str, ids: &mut HashMap<&'a str, usize>, names: &mut Vec<&'a str>, parent: &mut Vec<usize>) -> usize {
        *ids.entry(term).or_insert_with(|| {
            names.push(term);
            parent.push(parent.len());
            parent.len() - 1
        })
    }

    for &text in texts {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let line = line.strip_suffix('.').unwrap_or(line).trim_end();
            let Some((s, rest)) = line.split_once(' ') else { continue };
            let Some((p, o)) = rest.split_once(' ') else { continue };
            let (s, p, o) = (s.trim_matches(['<', '>']), p.trim_matches(['<', '>']), o.trim());
            let si = node(s, &mut ids, &mut names, &mut parent);
            if p == rdf_type {
                let class = o.trim_matches(['<', '>']);
                if class == project_class {
                    projects.push(si);
                }
                types.entry(si).or_default().push(class);
                continue;
            }
            let object = if let Some(iri) = o.strip_prefix('<').and_then(|o| o.strip_suffix('>')) {
                if is_vocabulary(iri) {
                    continue;
                }
                iri
            } else if o.starts_with("_:") {
                o
            } else {
                continue; // a literal
            };
            let oi = node(object, &mut ids, &mut names, &mut parent);
            let (a, b) = (find(&mut parent, si), find(&mut parent, oi));
            if a != b {
                parent[a.max(b)] = a.min(b);
            }
        }
    }

    let n = names.len();
    let roots: Vec<usize> = (0..n).map(|i| find(&mut parent, i)).collect();
    let mut components = roots.clone();
    components.sort_unstable();
    components.dedup();
    let project_roots: Vec<usize> = projects.iter().map(|&p| roots[p]).collect();
    let mut closure = Closure { nodes: n, components: components.len(), ..Closure::default() };
    for (i, root) in roots.iter().enumerate() {
        if project_roots.contains(root) {
            closure.with_project += 1;
            continue;
        }
        let key = match types.get(&i) {
            Some(t) => {
                let mut t = t.clone();
                t.sort_unstable();
                t.dedup();
                t.join(",")
            }
            None => "(untyped)".to_string(),
        };
        let entry = closure.islands.entry(key).or_insert((0, names[i].to_string()));
        entry.0 += 1;
    }
    closure
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "<http://example.org/data/project/p>";
    const TYPE: &str = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";

    fn project() -> String {
        format!("{P} {TYPE} <http://usefulinc.com/ns/doap#Project> .\n")
    }

    #[test]
    fn a_node_linked_to_the_project_is_not_an_island() {
        let nt = project()
            + &format!("{P} <http://example.org/code/hasFile> <http://example.org/data/project/p/file/a.py> .\n")
            + "<http://example.org/data/project/p/file/a.py> <http://codeontology.org/ontology/hasMethod> <http://example.org/data/project/p/file/a.py/fn/f> .\n";
        let c = check(&[&nt]);
        assert_eq!((c.nodes, c.components, c.with_project), (3, 1, 3));
        assert!(c.islands.is_empty());
    }

    #[test]
    fn a_node_with_no_instance_link_is_an_island_named_by_its_type() {
        let k = "<http://example.org/data/project/p/file/a.py/const/K>";
        let nt = project()
            + &format!("{k} {TYPE} <http://example.org/code/Constant> .\n")
            + &format!("{k} <http://example.org/code/filePath> \"a.py\" .\n");
        let c = check(&[&nt]);
        assert_eq!((c.nodes, c.components, c.with_project), (2, 2, 1));
        assert_eq!(c.islands.get("http://example.org/code/Constant"), Some(&(1, k.trim_matches(['<', '>']).to_string())));
        assert_eq!(c.island_nodes(), 1);
    }

    #[test]
    fn shared_types_and_vocabulary_terms_do_not_join_nodes() {
        let (a, b) = ("<http://example.org/data/project/p/x/estimate>", "<http://example.org/data/project/p/y/estimate>");
        let nt = project()
            + &format!("{a} {TYPE} <https://ontosys.io/ns/code#GrowthEstimate> .\n")
            + &format!("{b} {TYPE} <https://ontosys.io/ns/code#GrowthEstimate> .\n")
            + &format!("{a} <https://ontosys.io/ns/code#upperClass> <https://ontosys.io/ns/code#ON2> .\n")
            + &format!("{b} <https://ontosys.io/ns/code#upperClass> <https://ontosys.io/ns/code#ON2> .\n");
        let c = check(&[&nt]);
        assert_eq!(c.components, 3, "the project and two estimates, each alone");
        assert_eq!(c.islands.get("https://ontosys.io/ns/code#GrowthEstimate").map(|v| v.0), Some(2));
    }

    #[test]
    fn a_link_either_way_connects_and_two_texts_are_one_graph() {
        let f = "<http://example.org/data/project/p/file/a.py/fn/f>";
        let graph = project() + &format!("{P} <http://example.org/code/hasFile> {f} .\n");
        let complexity = format!("<http://example.org/data/project/p/file/a.py/fn/f/estimate> <https://ontosys.io/ns/code#estimates> {f} .\n");
        let c = check(&[&graph, &complexity]);
        assert_eq!((c.nodes, c.components), (3, 1), "the estimate points at its function: still connected");
    }

    #[test]
    fn blank_nodes_and_ontosys_ids_are_instances_literals_are_not() {
        let nt = project()
            + &format!("{P} <http://example.org/code/hasFile> _:b0 .\n")
            + "_:b0 <https://ontosys.io/ns/code#calls> <https://ontosys.io/id/p/xsym/len> .\n"
            + "_:b0 <http://www.w3.org/2000/01/rdf-schema#label> \"has <angle> and spaces\" .\n";
        let c = check(&[&nt]);
        assert_eq!((c.nodes, c.components, c.with_project), (3, 1, 3));
    }

    #[test]
    fn without_a_project_node_everything_is_an_island() {
        let nt = "<http://example.org/data/project/p/a> <http://example.org/code/hasFile> <http://example.org/data/project/p/b> .\n";
        let c = check(&[nt]);
        assert_eq!((c.with_project, c.island_nodes()), (0, 2));
    }
}
