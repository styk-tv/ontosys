//! # Go members: what a struct field's type names
//!
//! A pass over the built graph. Each Go struct field gets its declared type
//! split into the wrappers it carries, outer to inner (`typeShape`: `pointer`,
//! `list`, `map`), and the type name inside them (`baseType`, as written:
//! `Address`, `common.Thing`). When that name is a type the scanned tree
//! declares, the field links to the declaration (`typeRef`); a name written
//! through an import also links to the import (`typeVia`).
//!
//! Names resolve by Go's rules, read from the files: the package of the
//! field's file, its imports (the alias, else the imported package's own
//! name, else the last element of its path), dot imports, and the go.mod that
//! owns an import path, nested modules included. A type parameter of the
//! struct is never a package's type. A name two declarations answer to (one
//! per build constraint) links to neither. Every Go file names the go.mod
//! that governs it (`inModule`), which states its module path.

use crate::complexity::go_calls::{default_binding, GoModules};
use crate::complexity::profiles::go::PREDECLARED_TYPES;
use crate::ontology::*;
use std::collections::{BTreeSet, HashMap};

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const LABEL: &str = "http://www.w3.org/2000/01/rdf-schema#label";
const CODE_NS: &str = "http://example.org/code/";
const CO_NS: &str = "http://codeontology.org/ontology/";

/// What the graph says of one node, borrowed from the graph.
#[derive(Default)]
struct Facts<'a> {
    types: BTreeSet<&'a str>,
    label: Option<&'a str>,
    path: Option<&'a str>,
    import_path: Option<&'a str>,
    alias: Option<&'a str>,
    annotation: Option<&'a str>,
}

fn iri_of(t: TermRef<'_>) -> Option<&str> {
    match t {
        TermRef::Iri(i) => Some(i),
        _ => None,
    }
}

fn text_of(t: TermRef<'_>) -> Option<&str> {
    match t {
        TermRef::String(s) => Some(s),
        TermRef::Typed { value, .. } | TermRef::LangString { value, .. } => Some(value),
        _ => None,
    }
}

fn dir_of(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// A Go type as written: its wrappers, outer to inner, and the (possibly
/// qualified) name inside them without type arguments. `None` when the
/// innermost part is not a name (a func, struct, interface or chan type).
pub fn go_shape(text: &str) -> (Vec<&'static str>, Option<String>) {
    let mut t = text.trim();
    let mut shape = Vec::new();
    loop {
        if let Some(r) = t.strip_prefix('*') {
            shape.push("pointer");
            t = r.trim_start();
        } else if let Some(r) = t.strip_prefix("map[") {
            let mut depth = 1;
            let mut end = None;
            for (i, c) in r.char_indices() {
                match c {
                    '[' => depth += 1,
                    ']' => {
                        depth -= 1;
                        if depth == 0 {
                            end = Some(i);
                            break;
                        }
                    }
                    _ => {}
                }
            }
            let Some(e) = end else { return (shape, None) };
            shape.push("map");
            t = r[e + 1..].trim_start();
        } else if t.starts_with('[') {
            // `[]T`, `[N]T`, `[...]T`
            let Some(close) = t.find(']') else { return (shape, None) };
            shape.push("list");
            t = t[close + 1..].trim_start();
        } else {
            break;
        }
    }
    let name = t.split('[').next().unwrap_or(t).trim();
    let is_name = !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit() || c == '.')
        && name.chars().all(|c| c.is_alphanumeric() || c == '_' || c == '.')
        && !matches!(name, "func" | "struct" | "interface" | "chan");
    (shape, is_name.then(|| name.to_string()))
}

struct Import<'a> {
    iri: &'a str,
    path: &'a str,
    alias: Option<&'a str>,
}

pub fn member_triples(project_id: &str, modules: &GoModules, triples: &mut TripleSet) {
    let out = member_triples_of(project_id, modules, triples.iter().map(Triple::borrowed));
    triples.extend(out);
}

/// The links this step adds, from a graph read in place (in the order it was built: later facts win).
pub fn member_triples_of<'a>(project_id: &str, modules: &GoModules, graph: impl IntoIterator<Item = TripleRef<'a>>) -> Vec<Triple> {
    let mut facts: HashMap<&str, Facts> = HashMap::new();
    let mut owner_of: HashMap<&str, &str> = HashMap::new();
    let mut type_params: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut imports_of: HashMap<&str, Vec<&str>> = HashMap::new();
    let has_field = format!("{CO_NS}hasField");
    let has_type_param = format!("{CODE_NS}hasTypeParameter");
    let has_import = format!("{CODE_NS}hasImport");
    for t in graph {
        let Some(s) = iri_of(t.subject) else { continue };
        let p = t.predicate;
        if p == RDF_TYPE {
            if let Some(o) = iri_of(t.object) {
                facts.entry(s).or_default().types.insert(o);
            }
        } else if p == has_field {
            if let Some(o) = iri_of(t.object) {
                owner_of.insert(o, s);
            }
        } else if p == has_type_param {
            if let Some(o) = iri_of(t.object) {
                type_params.entry(s).or_default().push(o);
            }
        } else if p == has_import {
            if let Some(o) = iri_of(t.object) {
                imports_of.entry(s).or_default().push(o);
            }
        } else if let Some(local) = p.strip_prefix(CODE_NS) {
            let Some(v) = text_of(t.object) else { continue };
            let f = facts.entry(s).or_default();
            match local {
                "filePath" => f.path = Some(v),
                "importPath" => f.import_path = Some(v),
                "importAlias" => f.alias = Some(v),
                "typeAnnotation" => f.annotation = Some(v),
                _ => {}
            }
        } else if p == LABEL {
            if let Some(v) = text_of(t.object) {
                facts.entry(s).or_default().label = Some(v);
            }
        }
    }
    let is_go = |f: &Facts| f.path.as_deref().is_some_and(|p| p.ends_with(".go"));
    let has_type = |f: &Facts, local: &str| f.types.contains(format!("{CODE_NS}{local}").as_str()) || f.types.contains(format!("{CO_NS}{local}").as_str());

    // Each Go file: its IRI, its package (the package clause), its imports.
    let mut file_iri: HashMap<&str, &str> = HashMap::new();
    let mut package_of: HashMap<&str, &str> = HashMap::new();
    for (s, f) in &facts {
        let (true, Some(path)) = (is_go(f), f.path.as_deref()) else { continue };
        if has_type(f, "File") {
            file_iri.insert(path, s);
        } else if has_type(f, "Module") && s.contains("/module/") {
            if let Some(l) = f.label.as_deref() {
                package_of.insert(path, l);
            }
        }
    }
    let mut packages: HashMap<&str, BTreeSet<&str>> = HashMap::new();
    for (path, pkg) in &package_of {
        packages.entry(dir_of(path)).or_default().insert(pkg);
    }
    // The non-test package a directory holds, when it holds exactly one.
    let package_in = |dir: &str| -> Option<&str> {
        let pkgs: Vec<&&str> = packages.get(dir)?.iter().filter(|p| !p.ends_with("_test")).collect();
        (pkgs.len() == 1).then(|| *pkgs[0])
    };
    // (directory, package, name) → the declarations answering to it
    let mut types: HashMap<(&str, &str, &str), Vec<&str>> = HashMap::new();
    for (s, f) in &facts {
        if !is_go(f) || !(has_type(f, "Struct") || has_type(f, "Trait") || has_type(f, "TypeAlias")) {
            continue;
        }
        let (Some(path), Some(name)) = (f.path.as_deref(), f.label.as_deref()) else { continue };
        let Some(pkg) = package_of.get(path) else { continue };
        types.entry((dir_of(path), pkg, name)).or_default().push(s);
    }
    let declared = |dir: &str, pkg: &str, name: &str| -> Option<&str> {
        match types.get(&(dir, pkg, name)).map(|v| v.as_slice()) {
            Some([one]) => Some(*one),
            _ => None,
        }
    };
    let imports_in = |path: &str| -> Vec<Import> {
        let Some(file) = file_iri.get(path) else { return Vec::new() };
        imports_of
            .get(file)
            .into_iter()
            .flatten()
            .filter_map(|i| {
                let f = facts.get(i)?;
                Some(Import { iri: i, path: f.import_path.as_deref()?, alias: f.alias.as_deref() })
            })
            .collect()
    };
    // The name an import is used by in its file.
    let binding = |imp: &Import| -> String {
        match imp.alias {
            Some(a) => a.to_string(),
            None => modules
                .dir_of(imp.path)
                .and_then(|d| package_in(&d).map(str::to_string))
                .unwrap_or_else(|| default_binding(imp.path)),
        }
    };

    let mut out: Vec<Triple> = Vec::new();
    for (field, f) in &facts {
        if !has_type(f, "Field") {
            continue;
        }
        let (Some(owner), Some(annotation)) = (owner_of.get(field), f.annotation.as_deref()) else { continue };
        let Some(path) = facts.get(owner).and_then(|o| o.path.as_deref()).filter(|p| p.ends_with(".go")) else { continue };
        let (shape, base) = go_shape(annotation);
        let Some(base) = base else { continue };
        let field_iri = Iri::new(*field);
        if !shape.is_empty() {
            out.push(Triple::new(field_iri.clone(), OC.iri("typeShape"), Literal::string(shape.join(" "))));
        }
        out.push(Triple::new(field_iri.clone(), OC.iri("baseType"), Literal::string(&base)));
        let dir = dir_of(path);
        let imports = imports_in(path);
        let mut link = |via: Option<&str>, to: Option<&str>| {
            if let Some(v) = via {
                out.push(Triple::new(field_iri.clone(), OC.iri("typeVia"), Iri::new(v)));
            }
            if let Some(t) = to {
                out.push(Triple::new(field_iri.clone(), OC.iri("typeRef"), Iri::new(t)));
            }
        };
        match base.split_once('.') {
            Some((qualifier, name)) => {
                let Some(imp) = imports.iter().find(|i| !matches!(i.alias, Some(".") | Some("_")) && binding(i) == qualifier) else {
                    continue;
                };
                let to = modules
                    .dir_of(imp.path)
                    .and_then(|d| package_in(&d).and_then(|p| declared(&d, p, name)));
                link(Some(imp.iri), to);
            }
            None => {
                let is_param = type_params
                    .get(owner)
                    .into_iter()
                    .flatten()
                    .any(|tp| facts.get(tp).and_then(|t| t.label.as_deref()) == Some(base.as_str()));
                if is_param || PREDECLARED_TYPES.contains(&base.as_str()) {
                    continue;
                }
                let own = package_of.get(path).and_then(|p| declared(dir, p, &base));
                if own.is_some() {
                    link(None, own);
                    continue;
                }
                for imp in imports.iter().filter(|i| i.alias == Some(".")) {
                    let to = modules
                        .dir_of(imp.path)
                        .and_then(|d| package_in(&d).and_then(|p| declared(&d, p, &base)));
                    if to.is_some() {
                        link(Some(imp.iri), to);
                        break;
                    }
                }
            }
        }
    }

    // The go.mod of each module, and the one each Go file is governed by.
    let project = Project::new(project_id, project_id).iri;
    let mod_iri = |dir: &str| {
        let rel = if dir.is_empty() { "go.mod".to_string() } else { format!("{dir}/go.mod") };
        (Iri::new(format!("{}/file/{}", project.as_str(), iri_segment(&rel))), rel)
    };
    for (dir, module_path) in modules.modules() {
        let (iri, rel) = mod_iri(dir);
        out.push(Triple::type_of(iri.clone(), OC.iri("GoModule")));
        out.push(Triple::new(iri.clone(), OC.iri("modulePath"), Literal::string(module_path)));
        out.push(Triple::new(iri, metadata::file_path(), Literal::string(rel)));
    }
    for (path, file) in &file_iri {
        let governing = modules
            .modules()
            .iter()
            .filter(|(d, _)| d.is_empty() || path.starts_with(&format!("{d}/")))
            .max_by_key(|(d, _)| d.len());
        if let Some((d, _)) = governing {
            out.push(Triple::new(Iri::new(*file), OC.iri("inModule"), mod_iri(d).0));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::go_shape;

    #[test]
    fn a_go_type_is_its_wrappers_and_the_name_inside() {
        let s = |t: &str| {
            let (shape, base) = go_shape(t);
            (shape.join(" "), base)
        };
        assert_eq!(s("*int32"), ("pointer".into(), Some("int32".into())));
        assert_eq!(s("[]*v2.Port"), ("list pointer".into(), Some("v2.Port".into())));
        assert_eq!(s("map[string][]*Port"), ("map list pointer".into(), Some("Port".into())));
        assert_eq!(s("map[Key[int]]Value"), ("map".into(), Some("Value".into())));
        assert_eq!(s("[4]byte"), ("list".into(), Some("byte".into())));
        assert_eq!(s("Box[T]"), ("".into(), Some("Box".into())));
        assert_eq!(s("func() error"), ("".into(), None));
        assert_eq!(s("struct{}"), ("".into(), None));
        assert_eq!(s("chan int"), ("".into(), None));
        assert_eq!(s("interface{}"), ("".into(), None));
    }
}
