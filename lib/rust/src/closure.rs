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

/// [`check`] of the N-Triples files at `paths`, read a line at a time: the same answer, holding a number for each node
/// in place of its text. Nodes are told apart by a 128-bit hash of their text, so two texts would be read as one node
/// only if they shared one; an island's example is read back in a second pass.
pub fn check_files(paths: &[&std::path::Path]) -> std::io::Result<Closure> {
    use std::collections::HashSet;
    use std::hash::{Hash, Hasher};
    use std::io::BufRead;
    let vocabulary = [&CO, &CODE, &CX, &DOAP, &OC, &OWL, &RDF, &RDFS, &XSD];
    let is_vocabulary = |iri: &str| vocabulary.iter().any(|ns| iri.starts_with(ns.prefix()));
    let rdf_type = RDF.iri("type");
    let rdf_type = rdf_type.as_str();
    let project_class = DOAP.iri("Project");
    let project_class = project_class.as_str();
    let hash = |term: &str| -> u128 {
        let half = |seed: u8| {
            let mut h = std::hash::DefaultHasher::new();
            seed.hash(&mut h);
            term.hash(&mut h);
            h.finish() as u128
        };
        half(0) << 64 | half(1)
    };

    fn find(parent: &mut [u32], mut x: u32) -> u32 {
        while parent[x as usize] != x {
            parent[x as usize] = parent[parent[x as usize] as usize];
            x = parent[x as usize];
        }
        x
    }
    let mut ids: HashMap<u128, u32> = HashMap::new();
    let mut parent: Vec<u32> = Vec::new();
    let mut classes: Vec<String> = Vec::new();
    let mut class_ids: HashMap<String, u32> = HashMap::new();
    let mut types: Vec<(u32, u32)> = Vec::new();
    let mut projects: Vec<u32> = Vec::new();
    let mut node = |term: &str, parent: &mut Vec<u32>| -> u32 {
        *ids.entry(hash(term)).or_insert_with(|| {
            parent.push(parent.len() as u32);
            parent.len() as u32 - 1
        })
    };
    // The subject, the predicate and the object of a line, as `check` reads them; None for no triple.
    fn split(line: &str) -> Option<(&str, &str, &str)> {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let line = line.strip_suffix('.').unwrap_or(line).trim_end();
        let (s, rest) = line.split_once(' ')?;
        let (p, o) = rest.split_once(' ')?;
        Some((s.trim_matches(['<', '>']), p.trim_matches(['<', '>']), o.trim()))
    }
    let object_of = |o: &'_ str| -> Option<String> {
        if let Some(iri) = o.strip_prefix('<').and_then(|o| o.strip_suffix('>')) {
            (!is_vocabulary(iri)).then(|| iri.to_string())
        } else if o.starts_with("_:") {
            Some(o.to_string())
        } else {
            None
        }
    };
    let mut line = String::new();
    for path in paths {
        let mut r = std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(path)?);
        loop {
            line.clear();
            if r.read_line(&mut line)? == 0 {
                break;
            }
            let Some((s, p, o)) = split(&line) else { continue };
            let si = node(s, &mut parent);
            if p == rdf_type {
                let class = o.trim_matches(['<', '>']);
                if class == project_class {
                    projects.push(si);
                }
                let next = class_ids.len() as u32;
                let c = *class_ids.entry(class.to_string()).or_insert_with(|| {
                    classes.push(class.to_string());
                    next
                });
                types.push((si, c));
                continue;
            }
            let Some(object) = object_of(o) else { continue };
            let oi = node(&object, &mut parent);
            let (a, b) = (find(&mut parent, si), find(&mut parent, oi));
            if a != b {
                parent[a.max(b) as usize] = a.min(b);
            }
        }
    }
    let n = parent.len();
    let roots: Vec<u32> = (0..n as u32).map(|i| find(&mut parent, i)).collect();
    let mut components = roots.clone();
    components.sort_unstable();
    components.dedup();
    let project_roots: Vec<u32> = projects.iter().map(|&p| roots[p as usize]).collect();
    types.sort_unstable();
    let mut keys: HashMap<u32, String> = HashMap::new();
    for group in types.chunk_by(|a, b| a.0 == b.0) {
        let mut t: Vec<&str> = group.iter().map(|&(_, c)| classes[c as usize].as_str()).collect();
        t.sort_unstable();
        t.dedup();
        keys.insert(group[0].0, t.join(","));
    }
    let mut closure = Closure { nodes: n, components: components.len(), ..Closure::default() };
    let mut example_of: BTreeMap<String, u32> = BTreeMap::new();
    for (i, root) in roots.iter().enumerate() {
        if project_roots.contains(root) {
            closure.with_project += 1;
            continue;
        }
        let key = keys.get(&(i as u32)).cloned().unwrap_or_else(|| "(untyped)".to_string());
        let entry = closure.islands.entry(key.clone()).or_insert((0, String::new()));
        entry.0 += 1;
        example_of.entry(key).or_insert(i as u32);
    }
    // The examples: the first node of each island kind, as `check` names them.
    let wanted: HashSet<u32> = example_of.values().copied().collect();
    let mut found: HashMap<u32, String> = HashMap::new();
    if !wanted.is_empty() {
        'files: for path in paths {
            let mut r = std::io::BufReader::with_capacity(1 << 20, std::fs::File::open(path)?);
            loop {
                line.clear();
                if r.read_line(&mut line)? == 0 {
                    break;
                }
                let Some((s, p, o)) = split(&line) else { continue };
                let object = if p == rdf_type { None } else { object_of(o) };
                for term in std::iter::once(s).chain(object.as_deref()) {
                    let id = ids[&hash(term)];
                    if wanted.contains(&id) {
                        found.entry(id).or_insert_with(|| term.to_string());
                    }
                }
                if found.len() == wanted.len() {
                    break 'files;
                }
            }
        }
    }
    for (key, id) in example_of {
        if let Some(entry) = closure.islands.get_mut(&key) {
            entry.1 = found.remove(&id).unwrap_or_default();
        }
    }
    Ok(closure)
}

#[cfg(test)]
mod tests {
    use super::*;

    const P: &str = "<http://example.org/data/project/p>";
    const TYPE: &str = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";

    fn project() -> String {
        format!("{P} {TYPE} <http://usefulinc.com/ns/doap#Project> .\n")
    }

    /// Read from files a line at a time, the check gives the answer it gives over the texts: the same counts, the
    /// same islands and the same example of each.
    #[test]
    fn the_check_of_files_is_the_check_of_their_texts() {
        let graph = project()
            + &format!("{P} <http://example.org/code/hasFile> <http://example.org/data/project/p/file/a.py> .\n")
            + "# a comment, and a blank line\n\n"
            + "<http://e/i1> <http://e/link> <http://e/i2> .\n"
            + &format!("<http://e/i2> {TYPE} <http://e/Kind> .\n<http://e/i2> {TYPE} <http://e/Other> .\n<http://e/i2> {TYPE} <http://e/Kind> .\n")
            + &format!("<http://e/i3> {TYPE} <http://e/Kind> .\n<http://e/i4> {TYPE} <http://e/Other> .\n<http://e/i4> {TYPE} <http://e/Kind> .\n<http://e/i5> {TYPE} <http://e/Kind> .\n")
            + "<http://e/lone> <http://e/says> \"a literal\" .\n"
            + "_:b1 <http://e/link> _:b2 .\n"
            + "<http://e/v> <http://e/kind> <http://codeontology.org/ontology/Function> .\n"
            + "not a triple\n";
        // an island whose example is only in the second file: the first is read to its end
        let complexity = format!("<http://example.org/data/project/p/file/a.py> <http://e/link> <http://e/i3> .\n<http://e/j1> {TYPE} <http://e/OnlyHere> .\n");
        let dir = tempfile::tempdir().unwrap();
        let (g, c, e) = (dir.path().join("g.nt"), dir.path().join("c.nt"), dir.path().join("e.nt"));
        std::fs::write(&g, &graph).unwrap();
        std::fs::write(&c, &complexity).unwrap();
        std::fs::write(&e, "").unwrap();
        let from_texts = check(&[&graph, &complexity, ""]);
        assert!(from_texts.islands.len() >= 3, "{from_texts:?}");
        assert_eq!(check_files(&[&g, &c, &e]).unwrap(), from_texts);
        assert_eq!(check_files(&[&e]).unwrap(), check(&[""]));
        assert!(check_files(&[&dir.path().join("missing.nt")]).is_err());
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
