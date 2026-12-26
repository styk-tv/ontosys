//! # TypeScript and JavaScript members: what a member's type names
//!
//! A pass over the built graph. Each member with a declared type (a
//! TypeScript annotation, a JSDoc `@type`/`@property` type) gets the wrappers
//! the type carries, outer to inner (`typeShape`: `optional` for
//! `T | undefined`, `T | null` and JSDoc `?T`; `list` for `T[]`, `Array<T>`,
//! `ReadonlyArray<T>`, `Set<T>`, JSDoc `Array.<T>`; `map` for
//! `Record<K, V>`, `Map<K, V>`, `{ [k: string]: V }`, JSDoc `Object.<K, V>`),
//! and the type name inside them (`baseType`, as written: `Owner`,
//! `ns.Thing`). A member written `name?:` is optional by its syntax
//! (`isOptional`), not by its type.
//!
//! A class, interface, type alias or enum of the repository is linked
//! (`typeRef`): the member's own file's, or one its imports bring in
//! (aliases, re-exports and `export *` followed by the call resolver's own
//! lookup). A name written through an import also links to that import
//! (`typeVia`). A type parameter of the owner is never a link.

use crate::complexity::js_calls::{JsFiles, JsResolver};
use crate::ontology::*;
use std::collections::{BTreeSet, HashMap};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
const CODE_NS: &str = "http://example.org/code/";
const CO_NS: &str = "http://codeontology.org/ontology/";
const JS_EXTENSIONS: &[&str] = &[".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs"];

/// Split at top-level occurrences of `sep`.
fn split_top(t: &str, sep: char) -> Vec<&str> {
    let (mut depth, mut start, mut out) = (0i32, 0, Vec::new());
    for (i, c) in t.char_indices() {
        match c {
            '<' | '[' | '(' | '{' => depth += 1,
            '>' | ']' | ')' | '}' => depth -= 1,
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

/// `Name<args>` → (`Name`, args); also JSDoc's `Name.<args>`.
fn generic(t: &str) -> Option<(&str, Vec<&str>)> {
    let t = t.trim();
    if !t.ends_with('>') {
        return None;
    }
    let open = t.find('<')?;
    let head = t[..open].trim().trim_end_matches('.');
    Some((head, split_top(&t[open + 1..t.len() - 1], ',')))
}

/// A TypeScript or JSDoc type as its wrappers, outer to inner, and the name
/// inside them. `None` when the innermost part is not one name.
pub fn js_shape(text: &str) -> (Vec<&'static str>, Option<String>) {
    let mut t = text.trim().to_string();
    let mut shape = Vec::new();
    for _ in 0..8 {
        t = t.trim().trim_start_matches("readonly ").trim().to_string();
        // JSDoc: `?T` nullable, `T=` optional, `!T` non-null
        if let Some(rest) = t.strip_prefix('?') {
            shape.push("optional");
            t = rest.to_string();
            continue;
        }
        if let Some(rest) = t.strip_suffix('=') {
            shape.push("optional");
            t = rest.to_string();
            continue;
        }
        if let Some(rest) = t.strip_prefix('!') {
            t = rest.to_string();
            continue;
        }
        if t.starts_with('(') && t.ends_with(')') && split_top(&t[1..t.len() - 1], '|').len() >= 1 {
            let inner = t[1..t.len() - 1].to_string();
            if inner.matches('(').count() == inner.matches(')').count() {
                t = inner;
                continue;
            }
        }
        let alts = split_top(&t, '|');
        if alts.len() > 1 {
            let real: Vec<&str> = alts.iter().copied().filter(|a| !matches!(*a, "undefined" | "null")).collect();
            if real.len() == 1 && real.len() < alts.len() {
                shape.push("optional");
                t = real[0].to_string();
                continue;
            }
            return (shape, None);
        }
        if let Some(inner) = t.strip_suffix("[]") {
            shape.push("list");
            t = inner.to_string();
            continue;
        }
        // `{ [key: string]: V }`
        if t.starts_with('{') && t.ends_with('}') {
            let body = t[1..t.len() - 1].trim().trim_end_matches(';').trim();
            if body.starts_with('[') {
                if let Some(close) = body.find(']') {
                    if let Some(v) = body[close + 1..].trim().strip_prefix(':') {
                        if split_top(body, ';').len() == 1 {
                            shape.push("map");
                            t = v.trim().to_string();
                            continue;
                        }
                    }
                }
            }
            return (shape, None);
        }
        if let Some((head, args)) = generic(&t) {
            let next = match head {
                "Array" | "ReadonlyArray" | "Set" | "ReadonlySet" | "Iterable" | "AsyncIterable" => {
                    shape.push("list");
                    args.first().copied()
                }
                "Record" | "Map" | "ReadonlyMap" | "Object" => {
                    shape.push("map");
                    args.get(1).copied()
                }
                "Readonly" => args.first().copied(),
                _ => {
                    t = head.to_string();
                    break;
                }
            };
            let Some(n) = next else { return (shape, None) };
            t = n.to_string();
            continue;
        }
        break;
    }
    let is_name = !t.is_empty()
        && t.split('.').all(|p| !p.is_empty() && !p.starts_with(|c: char| c.is_ascii_digit()) && p.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '$'));
    (shape, is_name.then_some(t))
}

fn lit(t: TermRef<'_>) -> Option<&str> {
    match t {
        TermRef::String(s) => Some(s),
        _ => None,
    }
}

pub fn member_triples(files: &JsFiles, triples: &mut TripleSet) {
    let out = member_triples_of(files, triples.iter().map(Triple::borrowed));
    triples.extend(out);
}

/// The links this step adds, from a graph read in place (in the order it was built: later facts win).
pub fn member_triples_of<'a>(files: &JsFiles, graph: impl IntoIterator<Item = TripleRef<'a>>) -> Vec<Triple> {
    let resolver = JsResolver::new(&[], files);
    let mut import_path: HashMap<&str, &str> = HashMap::new();
    let mut imported: HashMap<&str, &str> = HashMap::new();
    let mut alias: HashMap<&str, &str> = HashMap::new();
    let mut imports_of: HashMap<&str, Vec<&str>> = HashMap::new();
    let has_import = format!("{CODE_NS}hasImport");
    let imported_name = format!("{}importedName", OC.iri("").as_str());
    let mut types: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    let mut label: HashMap<&str, &str> = HashMap::new();
    let mut path: HashMap<&str, &str> = HashMap::new();
    let mut annotation: HashMap<&str, &str> = HashMap::new();
    let mut owner_of: HashMap<&str, &str> = HashMap::new();
    let mut type_params: HashMap<&str, Vec<&str>> = HashMap::new();
    let has_field = format!("{CO_NS}hasField");
    let has_type_param = format!("{CODE_NS}hasTypeParameter");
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
        } else if p == has_type_param {
            if let Some(o) = o_iri {
                type_params.entry(s).or_default().push(o);
            }
        } else if p == has_import {
            if let Some(o) = o_iri {
                imports_of.entry(s).or_default().push(o);
            }
        } else if p == imported_name {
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
    let is_js = |p: &str| JS_EXTENSIONS.iter().any(|e| p.ends_with(e));
    let is_type = |s: &str| {
        types.get(s).is_some_and(|t| {
            ["Struct", "Trait", "TypeAlias", "Enum"].iter().any(|k| t.contains(format!("{CODE_NS}{k}").as_str()))
        })
    };
    // (file, name) → the types of that name the file declares; files by path
    let mut declared: HashMap<(&str, &str), Vec<&str>> = HashMap::new();
    let mut file_iri: HashMap<&str, &str> = HashMap::new();
    for (s, p) in &path {
        if !is_js(p) {
            continue;
        }
        if is_type(s) {
            if let Some(l) = label.get(s) {
                declared.entry((*p, *l)).or_default().push(s);
            }
        } else if types.get(s).is_some_and(|t| t.contains(format!("{CO_NS}File").as_str())) {
            file_iri.insert(p, s);
        }
    }
    let mut out: Vec<Triple> = Vec::new();
    for (field, owner) in &owner_of {
        let Some(file) = path.get(owner).filter(|p| is_js(p)) else { continue };
        let Some(text) = annotation.get(field) else { continue };
        let (shape, base) = js_shape(text);
        let Some(base) = base else { continue };
        let iri = Iri::new(*field);
        if !shape.is_empty() {
            out.push(Triple::new(iri.clone(), OC.iri("typeShape"), Literal::string(shape.join(" "))));
        }
        out.push(Triple::new(iri.clone(), OC.iri("baseType"), Literal::string(&base)));
        let is_param = type_params
            .get(owner)
            .into_iter()
            .flatten()
            .any(|tp| label.get(tp) == Some(&base.as_str()));
        if is_param {
            continue;
        }
        // the declaration: through the resolver, else the file's own of that name
        let target = resolver
            .type_named(file, &base)
            .and_then(|(tf, name)| match declared.get(&(tf.as_str(), name.as_str())).map(|v| v.as_slice()) {
                Some([one]) => Some(*one),
                _ => None,
            })
            .or_else(|| match declared.get(&(*file, base.as_str())).map(|v| v.as_slice()) {
                Some([one]) if !base.contains('.') => Some(*one),
                _ => None,
            });
        if let Some(t) = target {
            out.push(Triple::new(iri.clone(), OC.iri("typeRef"), Iri::new(t)));
        }
        // the import its first name is bound by
        let first = base.split('.').next().unwrap_or(&base);
        let bound: Vec<&str> = file_iri
            .get(file)
            .and_then(|f| imports_of.get(f))
            .into_iter()
            .flatten()
            .copied()
            .filter(|i| import_path.contains_key(i))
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
    use super::js_shape;

    #[test]
    fn a_typescript_or_jsdoc_type_is_its_wrappers_and_the_name_inside() {
        let s = |t: &str| {
            let (shape, base) = js_shape(t);
            (shape.join(" "), base)
        };
        assert_eq!(s("string"), ("".into(), Some("string".into())));
        assert_eq!(s("Owner | undefined"), ("optional".into(), Some("Owner".into())));
        assert_eq!(s("null | ns.Thing"), ("optional".into(), Some("ns.Thing".into())));
        assert_eq!(s("string[]"), ("list".into(), Some("string".into())));
        assert_eq!(s("(Owner | null)[]"), ("list optional".into(), Some("Owner".into())));
        assert_eq!(s("readonly Owner[]"), ("list".into(), Some("Owner".into())));
        assert_eq!(s("Array<Set<Owner>>"), ("list list".into(), Some("Owner".into())));
        assert_eq!(s("Record<string, Owner[]>"), ("map list".into(), Some("Owner".into())));
        assert_eq!(s("Map<string, Owner>"), ("map".into(), Some("Owner".into())));
        assert_eq!(s("{ [key: string]: Owner }"), ("map".into(), Some("Owner".into())));
        assert_eq!(s("Promise<Owner>"), ("".into(), Some("Promise".into())));
        assert_eq!(s("Array.<Owner>"), ("list".into(), Some("Owner".into())));
        assert_eq!(s("Object.<string, Owner>"), ("map".into(), Some("Owner".into())));
        assert_eq!(s("?Owner"), ("optional".into(), Some("Owner".into())));
        assert_eq!(s("\"a\" | \"b\""), ("".into(), None));
        assert_eq!(s("A | B"), ("".into(), None));
        assert_eq!(s("{ a: string }"), ("".into(), None));
        assert_eq!(s("(x: number) => void"), ("".into(), None));
    }
}
