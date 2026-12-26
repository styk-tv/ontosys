//! # Rust members: what a struct field's type names
//!
//! A pass over the built graph. Each Rust field gets the wrappers its type
//! carries, outer to inner (`typeShape`: `optional` for `Option<T>`; `list`
//! for `Vec`, `VecDeque`, the sets, arrays and slices; `map` for `HashMap`,
//! `BTreeMap`, `IndexMap`; `pointer` for `&T`, `*const T`, `Box`, `Rc`, `Arc`,
//! `Weak`) and the path inside them (`baseType`, as written: `Addr`,
//! `crate::common::Address`; `dyn Trait` names its trait).
//!
//! A struct, enum, trait or type alias of the repository is linked
//! (`typeRef`) by the call resolver's own module and `use` resolution, read
//! in the module the field's struct is declared in (an inline `mod` included);
//! a path written through a `use` also links to that use (`typeVia`). A type
//! parameter of the struct is never a link.

use crate::complexity::rs_calls::{RsFiles, RsResolver};
use crate::ontology::*;
use std::collections::{BTreeSet, HashMap};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
const CODE_NS: &str = "http://example.org/code/";
const CO_NS: &str = "http://codeontology.org/ontology/";

fn split_top(t: &str, sep: char) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0, Vec::new());
    for (i, c) in t.char_indices() {
        match c {
            '<' | '[' | '(' => depth += 1,
            '>' | ']' | ')' => depth -= 1,
            c if c == sep && depth == 0 => {
                out.push(t[start..i].trim());
                start = i + c.len_utf8();
            }
            _ => {}
        }
    }
    out.push(t[start..].trim());
    out
}

/// A Rust type as its wrappers, outer to inner, and the path inside them.
/// `None` when the innermost part is not one path (a tuple, a fn type).
pub fn rs_shape(text: &str) -> (Vec<&'static str>, Option<String>) {
    let mut t = text.trim().to_string();
    let mut shape = Vec::new();
    for _ in 0..10 {
        let s = t.trim().to_string();
        // references and raw pointers, with their lifetimes and mutability
        if let Some(rest) = s.strip_prefix('&').or_else(|| s.strip_prefix("*const ")).or_else(|| s.strip_prefix("*mut ")) {
            let mut r = rest.trim_start();
            if r.starts_with('\'') {
                r = r.split_once(' ').map_or("", |x| x.1).trim_start();
            }
            r = r.strip_prefix("mut ").unwrap_or(r);
            shape.push("pointer");
            t = r.to_string();
            continue;
        }
        if let Some(rest) = s.strip_prefix("dyn ").or_else(|| s.strip_prefix("impl ")) {
            // `dyn Trait + Send`: the trait first named
            t = split_top(rest, '+')[0].to_string();
            continue;
        }
        if s.starts_with('[') && s.ends_with(']') {
            let inner = &s[1..s.len() - 1];
            shape.push("list");
            t = split_top(inner, ';')[0].to_string();
            continue;
        }
        if s.ends_with('>') {
            if let Some(open) = s.find('<') {
                let head = s[..open].trim();
                let args: Vec<&str> = split_top(&s[open + 1..s.len() - 1], ',').into_iter().filter(|a| !a.starts_with('\'') && !a.is_empty()).collect();
                let last = head.rsplit("::").next().unwrap_or(head);
                let next = match last {
                    "Option" => {
                        shape.push("optional");
                        args.first().copied()
                    }
                    "Vec" | "VecDeque" | "LinkedList" | "BinaryHeap" | "HashSet" | "BTreeSet" | "IndexSet" => {
                        shape.push("list");
                        args.first().copied()
                    }
                    "HashMap" | "BTreeMap" | "IndexMap" => {
                        shape.push("map");
                        args.get(1).copied()
                    }
                    "Box" | "Rc" | "Arc" | "Weak" => {
                        shape.push("pointer");
                        args.first().copied()
                    }
                    _ => {
                        t = head.to_string();
                        break;
                    }
                };
                let Some(n) = next else { return (shape, None) };
                t = n.to_string();
                continue;
            }
        }
        break;
    }
    let t = t.trim();
    let is_path = !t.is_empty()
        && t.split("::").all(|p| !p.is_empty() && !p.starts_with(|c: char| c.is_ascii_digit()) && p.chars().all(|c| c.is_alphanumeric() || c == '_'));
    (shape, is_path.then(|| t.to_string()))
}

fn lit(t: TermRef<'_>) -> Option<&str> {
    match t {
        TermRef::String(s) => Some(s),
        TermRef::Typed { value, .. } => Some(value),
        _ => None,
    }
}

pub fn member_triples(files: &RsFiles, triples: &mut TripleSet) {
    let out = member_triples_of(files, triples.iter().map(Triple::borrowed));
    triples.extend(out);
}

/// The links this step adds, from a graph read in place (in the order it was built: later facts win).
pub fn member_triples_of<'a>(files: &RsFiles, graph: impl IntoIterator<Item = TripleRef<'a>>) -> Vec<Triple> {
    if files.scopes.is_empty() {
        return Vec::new();
    }
    let resolver = RsResolver::new(&[], files);
    let mut types: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    let mut label: HashMap<&str, &str> = HashMap::new();
    let mut path: HashMap<&str, &str> = HashMap::new();
    let mut annotation: HashMap<&str, &str> = HashMap::new();
    let mut start: HashMap<&str, usize> = HashMap::new();
    let mut end: HashMap<&str, usize> = HashMap::new();
    let mut owner_of: HashMap<&str, &str> = HashMap::new();
    let mut type_params: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut imports_of: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut alias: HashMap<&str, &str> = HashMap::new();
    let mut imported: HashMap<&str, &str> = HashMap::new();
    let (has_field, has_tp, has_import) = (format!("{CO_NS}hasField"), format!("{CODE_NS}hasTypeParameter"), format!("{CODE_NS}hasImport"));
    let imported_name = OC.iri("importedName");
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
        } else if p == has_tp {
            if let Some(o) = o_iri {
                type_params.entry(s).or_default().push(o);
            }
        } else if p == has_import {
            if let Some(o) = o_iri {
                imports_of.entry(s).or_default().push(o);
            }
        } else if p == imported_name.as_str() {
            if let Some(v) = lit(t.object) {
                imported.insert(s, v);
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
                "importAlias" => {
                    alias.insert(s, v);
                }
                "startLine" => {
                    if let Ok(n) = v.parse() {
                        start.insert(s, n);
                    }
                }
                "endLine" => {
                    if let Ok(n) = v.parse() {
                        end.insert(s, n);
                    }
                }
                _ => {}
            }
        }
    }
    let has = |s: &str, ns: &str, local: &str| types.get(s).is_some_and(|t| t.contains(format!("{ns}{local}").as_str()));
    let is_rs = |p: &str| p.ends_with(".rs");
    // inline modules of each file, with their spans
    let mut modules: HashMap<&str, Vec<(usize, usize, &str)>> = HashMap::new();
    let mut file_iri: HashMap<&str, &str> = HashMap::new();
    let mut declared: HashMap<(&str, &str), Vec<&str>> = HashMap::new();
    for (s, p) in &path {
        if !is_rs(p) {
            continue;
        }
        if has(s, CO_NS, "Module") {
            if let (Some(a), Some(b), Some(l)) = (start.get(s), end.get(s), label.get(s)) {
                if b > a {
                    modules.entry(p).or_default().push((*a, *b, l));
                }
            }
        } else if has(s, CO_NS, "File") {
            file_iri.insert(p, s);
        } else if ["Struct", "Enum", "Trait", "TypeAlias"].iter().any(|k| has(s, CODE_NS, k)) {
            if let Some(l) = label.get(s) {
                declared.entry((*p, *l)).or_default().push(s);
            }
        }
    }
    // the inline module path a line of a file sits in, outermost first
    let mod_path_at = |file: &str, line: usize| -> Vec<String> {
        let mut m: Vec<&(usize, usize, &str)> =
            modules.get(file).into_iter().flatten().filter(|(a, b, _)| *a < line && line <= *b).collect();
        m.sort_by_key(|(a, _, _)| *a);
        m.into_iter().map(|(_, _, n)| n.to_string()).collect()
    };
    let mut out: Vec<Triple> = Vec::new();
    for (field, owner) in &owner_of {
        let Some(file) = path.get(owner).filter(|p| is_rs(p)) else { continue };
        let Some(text) = annotation.get(field) else { continue };
        let (shape, base) = rs_shape(text);
        let Some(base) = base else { continue };
        let iri = Iri::new(*field);
        if !shape.is_empty() {
            out.push(Triple::new(iri.clone(), OC.iri("typeShape"), Literal::string(shape.join(" "))));
        }
        out.push(Triple::new(iri.clone(), OC.iri("baseType"), Literal::string(&base)));
        let is_param = type_params.get(owner).into_iter().flatten().any(|tp| label.get(tp) == Some(&base.as_str()));
        if is_param || base == "Self" {
            continue;
        }
        let mp = start.get(owner).map(|l| mod_path_at(file, *l)).unwrap_or_default();
        if let Some((tf, tmp, name)) = resolver.type_named(file, &mp, &base) {
            let cands: Vec<&str> = declared
                .get(&(tf.as_str(), name.as_str()))
                .into_iter()
                .flatten()
                .copied()
                .filter(|c| start.get(c).map(|l| mod_path_at(&tf, *l)).unwrap_or_default() == tmp)
                .collect();
            if let [one] = cands.as_slice() {
                out.push(Triple::new(iri.clone(), OC.iri("typeRef"), Iri::new(*one)));
            }
        }
        let first = base.split("::").next().unwrap_or(&base);
        if matches!(first, "crate" | "self" | "super" | "Self") {
            continue;
        }
        let bound: Vec<&str> = file_iri
            .get(file)
            .and_then(|f| imports_of.get(f))
            .into_iter()
            .flatten()
            .copied()
            .filter(|i| match alias.get(i) {
                Some(a) => *a == first,
                None => imported.get(i) == Some(&first),
            })
            .collect();
        if let [one] = bound.as_slice() {
            out.push(Triple::new(iri, OC.iri("typeVia"), Iri::new(*one)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::rs_shape;

    #[test]
    fn a_rust_type_is_its_wrappers_and_the_path_inside() {
        let s = |t: &str| {
            let (shape, base) = rs_shape(t);
            (shape.join(" "), base)
        };
        assert_eq!(s("String"), ("".into(), Some("String".into())));
        assert_eq!(s("Option<u32>"), ("optional".into(), Some("u32".into())));
        assert_eq!(s("Vec<crate::common::Address>"), ("list".into(), Some("crate::common::Address".into())));
        assert_eq!(s("HashMap<String, Vec<Inner>>"), ("map list".into(), Some("Inner".into())));
        assert_eq!(s("std::collections::BTreeMap<K, V>"), ("map".into(), Some("V".into())));
        assert_eq!(s("Option<Box<Inner>>"), ("optional pointer".into(), Some("Inner".into())));
        assert_eq!(s("&'a mut Inner"), ("pointer".into(), Some("Inner".into())));
        assert_eq!(s("[u8; 32]"), ("list".into(), Some("u8".into())));
        assert_eq!(s("&[Inner]"), ("pointer list".into(), Some("Inner".into())));
        assert_eq!(s("Box<dyn Error + Send>"), ("pointer".into(), Some("Error".into())));
        assert_eq!(s("Cow<'a, str>"), ("".into(), Some("Cow".into())));
        assert_eq!(s("(u8, u16)"), ("".into(), None));
        assert_eq!(s("fn(u8) -> u8"), ("".into(), None));
    }
}
