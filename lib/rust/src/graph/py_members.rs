//! # Python members: what a class attribute's annotation names
//!
//! A pass over the built graph, after the Python resolver has read every
//! file's scope. Each class attribute with an annotation gets the wrappers
//! the annotation carries, outer to inner (`typeShape`: `optional` for
//! `Optional[T]` and `T | None`, `list` for `List`, `Sequence`, `Set`, …,
//! `map` for `Dict`, `Mapping`, …), and the class name inside them
//! (`baseType`, as written: `Addr`, `models.User`). `Annotated`, `ClassVar`,
//! `Final`, `Required` and `NotRequired` wrap nothing a value is. A union of
//! classes, a `Literal`, a `Callable` name no one class.
//!
//! When the name is a class of the repository the field links to it
//! (`typeRef`), following imports, aliases and re-exports the way the call
//! resolver does; a name written through an import links to the import
//! (`typeVia`).

use crate::complexity::py_calls::{PyFiles, PyResolver};
use crate::ontology::*;
use std::collections::{BTreeSet, HashMap};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
const CODE_NS: &str = "http://example.org/code/";
const CO_NS: &str = "http://codeontology.org/ontology/";

/// The arguments of `Name[...]`, split at top-level commas.
fn args(inner: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0, Vec::new());
    for (i, c) in inner.char_indices() {
        match c {
            '[' | '(' | '{' => depth += 1,
            ']' | ')' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(inner[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(inner[start..].trim());
    out.retain(|a| !a.is_empty());
    out
}

/// `Name[inner]` → `("Name", inner)`.
fn subscript(t: &str) -> Option<(&str, &str)> {
    let t = t.trim();
    let open = t.find('[')?;
    t.ends_with(']').then(|| (t[..open].trim(), &t[open + 1..t.len() - 1]))
}

/// The top-level `|` alternatives of a type.
fn alternatives(t: &str) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0, Vec::new());
    for (i, c) in t.char_indices() {
        match c {
            '[' | '(' => depth += 1,
            ']' | ')' => depth -= 1,
            '|' if depth == 0 => {
                out.push(t[start..i].trim());
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(t[start..].trim());
    out
}

/// A Python annotation as its wrappers, outer to inner, and the dotted class
/// name inside them. `None` when the innermost part is not one name.
pub fn py_shape(text: &str) -> (Vec<&'static str>, Option<String>) {
    let mut t = text.trim().trim_matches(|c| c == '"' || c == '\'').trim().to_string();
    let mut shape = Vec::new();
    for _ in 0..8 {
        let alts = alternatives(&t);
        if alts.len() > 1 {
            let real: Vec<&str> = alts.iter().copied().filter(|a| *a != "None").collect();
            if real.len() == 1 && real.len() < alts.len() {
                shape.push("optional");
                t = real[0].trim_matches(|c| c == '"' || c == '\'').to_string();
                continue;
            }
            return (shape, None);
        }
        let Some((head, inner)) = subscript(&t) else { break };
        let last = head.rsplit('.').next().unwrap_or(head);
        let a = args(inner);
        let next = match last {
            "Optional" => {
                shape.push("optional");
                a.first().copied()
            }
            "Union" => {
                let real: Vec<&str> = a.iter().copied().filter(|x| *x != "None").collect();
                if real.len() == 1 && real.len() < a.len() {
                    shape.push("optional");
                    Some(real[0])
                } else {
                    return (shape, None);
                }
            }
            "List" | "list" | "Sequence" | "MutableSequence" | "Set" | "set" | "FrozenSet" | "frozenset" | "AbstractSet"
            | "MutableSet" | "Iterable" | "Iterator" | "Collection" | "Deque" | "deque" => {
                shape.push("list");
                a.first().copied()
            }
            // `tuple[X, ...]` is a sequence of X; any other tuple is a record
            "Tuple" | "tuple" if a.len() == 2 && a[1] == "..." => {
                shape.push("list");
                a.first().copied()
            }
            "Dict" | "dict" | "Mapping" | "MutableMapping" | "DefaultDict" | "defaultdict" | "OrderedDict" => {
                shape.push("map");
                a.get(1).copied()
            }
            "Annotated" | "ClassVar" | "Final" | "Required" | "NotRequired" | "ReadOnly" => a.first().copied(),
            "Literal" | "Callable" | "Tuple" | "tuple" | "Type" | "type" => return (shape, None),
            // `Box[int]` is the class Box
            _ => {
                t = head.to_string();
                break;
            }
        };
        let Some(n) = next else { return (shape, None) };
        t = n.trim().trim_matches(|c| c == '"' || c == '\'').trim().to_string();
    }
    let is_name = !t.is_empty()
        && t.split('.').all(|p| !p.is_empty() && !p.starts_with(|c: char| c.is_ascii_digit()) && p.chars().all(|c| c.is_alphanumeric() || c == '_'))
        && t != "None";
    (shape, is_name.then_some(t))
}

fn lit(t: TermRef<'_>) -> Option<&str> {
    match t {
        TermRef::String(s) => Some(s),
        _ => None,
    }
}

pub fn member_triples(files: &PyFiles, triples: &mut TripleSet) {
    let out = member_triples_of(files, triples.iter().map(Triple::borrowed));
    triples.extend(out);
}

/// The links this step adds, from a graph read in place (in the order it was built: later facts win).
pub fn member_triples_of<'a>(files: &PyFiles, graph: impl IntoIterator<Item = TripleRef<'a>>) -> Vec<Triple> {
    if files.0.is_empty() {
        return Vec::new();
    }
    let resolver = PyResolver::new(&[], files);
    // What the graph says: fields and their owners, classes by file, imports by file.
    let mut types: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    let mut label: HashMap<&str, &str> = HashMap::new();
    let mut path: HashMap<&str, &str> = HashMap::new();
    let mut annotation: HashMap<&str, &str> = HashMap::new();
    let mut import_path: HashMap<&str, &str> = HashMap::new();
    let mut alias: HashMap<&str, &str> = HashMap::new();
    let mut owner_of: HashMap<&str, &str> = HashMap::new();
    let mut imports_of: HashMap<&str, Vec<&str>> = HashMap::new();
    let has_field = format!("{CO_NS}hasField");
    let has_import = format!("{CODE_NS}hasImport");
    for t in graph {
        let TermRef::Iri(s) = t.subject else { continue };
        let p = t.predicate;
        let o_iri = match t.object {
            TermRef::Iri(i) => Some(i),
            _ => None,
        };
        if p == RDF_TYPE {
            if let Some(o) = o_iri {
                types.entry(s).or_default().insert(o);
            }
        } else if p == LABEL {
            if let Some(v) = lit(t.object) {
                label.insert(s, v);
            }
        } else if p == has_field {
            if let Some(o) = o_iri {
                owner_of.insert(o, s);
            }
        } else if p == has_import {
            if let Some(o) = o_iri {
                imports_of.entry(s).or_default().push(o);
            }
        } else if let Some(local) = p.strip_prefix(CODE_NS) {
            let Some(v) = lit(t.object) else { continue };
            match local {
                "filePath" => {
                    path.insert(s, v);
                }
                "typeAnnotation" => {
                    annotation.insert(s, v);
                }
                "importPath" => {
                    import_path.insert(s, v);
                }
                "importAlias" => {
                    alias.insert(s, v);
                }
                _ => {}
            }
        }
    }
    let is = |s: &str, ns: &str, local: &str| types.get(s).is_some_and(|t| t.contains(format!("{ns}{local}").as_str()));
    // (file, class name) → the class nodes of that name in that file
    let mut classes: HashMap<(&str, &str), Vec<&str>> = HashMap::new();
    let mut file_iri: HashMap<&str, &str> = HashMap::new();
    for (s, p) in &path {
        if !p.ends_with(".py") {
            continue;
        }
        if is(s, CODE_NS, "Struct") {
            if let Some(l) = label.get(s) {
                classes.entry((*p, *l)).or_default().push(s);
            }
        } else if is(s, CO_NS, "File") {
            file_iri.insert(p, s);
        }
    }

    let mut out: Vec<Triple> = Vec::new();
    for (field, owner) in &owner_of {
        let Some(file) = path.get(owner).filter(|p| p.ends_with(".py")) else { continue };
        let Some(text) = annotation.get(field) else { continue };
        let (shape, base) = py_shape(text);
        let Some(base) = base else { continue };
        let iri = Iri::new(*field);
        if !shape.is_empty() {
            out.push(Triple::new(iri.clone(), OC.iri("typeShape"), Literal::string(shape.join(" "))));
        }
        out.push(Triple::new(iri.clone(), OC.iri("baseType"), Literal::string(&base)));
        // the class it names
        if let Some((cf, cq)) = resolver.class_named(file, &base) {
            let name = cq.rsplit('.').next().unwrap_or(&cq);
            if let Some([one]) = classes.get(&(cf.as_str(), name)).map(|v| v.as_slice()) {
                out.push(Triple::new(iri.clone(), OC.iri("typeRef"), Iri::new(*one)));
            }
        }
        // the import its first name is bound by
        let first = base.split('.').next().unwrap_or(&base);
        if let Some((module, member)) = resolver.import_binding(file, first) {
            let written = match &member {
                Some(m) => format!("{module}.{m}"),
                None => module.clone(),
            };
            let candidates: Vec<&str> = file_iri
                .get(file)
                .and_then(|f| imports_of.get(f))
                .into_iter()
                .flatten()
                .copied()
                .filter(|i| import_path.get(i) == Some(&written.as_str()))
                .filter(|i| alias.get(i).map_or(true, |a| *a == first))
                .collect();
            if let [one] = candidates.as_slice() {
                out.push(Triple::new(iri, OC.iri("typeVia"), Iri::new(*one)));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::py_shape;

    #[test]
    fn a_python_annotation_is_its_wrappers_and_the_class_inside() {
        let s = |t: &str| {
            let (shape, base) = py_shape(t);
            (shape.join(" "), base)
        };
        assert_eq!(s("str"), ("".into(), Some("str".into())));
        assert_eq!(s("Optional[int]"), ("optional".into(), Some("int".into())));
        assert_eq!(s("typing.Optional[List[str]]"), ("optional list".into(), Some("str".into())));
        assert_eq!(s("list[Addr] | None"), ("optional list".into(), Some("Addr".into())));
        assert_eq!(s("None | models.User"), ("optional".into(), Some("models.User".into())));
        assert_eq!(s("Dict[str, Address]"), ("map".into(), Some("Address".into())));
        assert_eq!(s("tuple[int, ...]"), ("list".into(), Some("int".into())));
        assert_eq!(s("Annotated[int, Field(gt=0)]"), ("".into(), Some("int".into())));
        assert_eq!(s("ClassVar[dict[str, int]]"), ("map".into(), Some("int".into())));
        assert_eq!(s("\"Address\""), ("".into(), Some("Address".into())));
        assert_eq!(s("Box[int]"), ("".into(), Some("Box".into())));
        assert_eq!(s("Literal[\"a\", \"b\"]"), ("".into(), None));
        assert_eq!(s("Union[int, str]"), ("".into(), None));
        assert_eq!(s("int | str"), ("".into(), None));
        assert_eq!(s("Callable[[int], str]"), ("".into(), None));
        assert_eq!(s("tuple[int, str]"), ("".into(), None));
    }
}
