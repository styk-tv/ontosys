//! # C model → RDF
//!
//! Emits the language-level graph (files, functions, types, macros, calls) and
//! builds the symbol index that grounding layers use to attach meaning.
//!
//! IRIs are `instance_iri(project, kind, "<repo path>/<name>")`, so the same
//! definition in two checkouts of the project gets the same IRI.

use super::{CFile, CFunction};
use crate::ontology::*;
use std::collections::{BTreeMap, BTreeSet};

/// Where a definition lives, for resolution.
#[derive(Debug, Clone)]
pub struct Def {
    pub iri: Iri,
    pub path: String,
    pub is_static: bool,
    pub is_header: bool,
    /// Defined under `#if`: one of the build's choices.
    pub conditional: bool,
}

/// Symbol tables over all parsed files.
#[derive(Debug, Default)]
pub struct CIndex {
    pub functions: BTreeMap<String, Vec<Def>>,
    pub structs: BTreeMap<String, Vec<Def>>,
    pub enums: BTreeMap<String, Vec<Def>>,
    pub globals: BTreeMap<String, Vec<Def>>,
    pub files: BTreeMap<String, Iri>,
}

impl CIndex {
    /// Resolve a function name as seen from `from_path`.
    ///
    /// Order: any definition in the same file → static inline in a header →
    /// the single non-static definition whose directory shares the most
    /// leading path segments with the caller's → the single one anywhere.
    /// Ambiguity yields None. Only paths are used, so any project layout (or
    /// a carved-out part of one) resolves the same way.
    pub fn resolve_fn(&self, name: &str, from_path: &str) -> Option<&Def> {
        let defs = self.functions.get(name)?;
        if let Some(d) = defs.iter().find(|d| d.path == from_path) {
            return Some(d);
        }
        let header_inline: Vec<&Def> = defs.iter().filter(|d| d.is_static && d.is_header).collect();
        if header_inline.len() == 1 {
            return Some(header_inline[0]);
        }
        let globals: Vec<&Def> = defs.iter().filter(|d| !d.is_static).collect();
        let nearest = nearest(&globals, from_path);
        if nearest.len() == 1 {
            return Some(nearest[0]);
        }
        if globals.len() == 1 {
            return Some(globals[0]);
        }
        None
    }

    /// Non-static definitions of `name` nearest to `from_path` (most shared
    /// leading directories); all of them when none shares a directory.
    pub fn global_defs(&self, name: &str, from_path: &str) -> Vec<&Def> {
        let Some(defs) = self.functions.get(name) else { return vec![] };
        let globals: Vec<&Def> = defs.iter().filter(|d| !d.is_static).collect();
        let near = nearest(&globals, from_path);
        if near.is_empty() { globals } else { near }
    }

    /// A struct by name, preferring a header definition.
    pub fn struct_def(&self, name: &str) -> Option<&Def> {
        let defs = self.structs.get(name)?;
        defs.iter().find(|d| d.is_header).or_else(|| if defs.len() == 1 { defs.first() } else { None })
    }
}

/// Leading directory segments two repository paths share.
fn shared_dirs(a: &str, b: &str) -> usize {
    let dirs = |p: &str| -> Vec<String> {
        let mut segs: Vec<String> = p.split('/').map(str::to_string).collect();
        segs.pop();
        segs
    };
    dirs(a).iter().zip(dirs(b).iter()).take_while(|(x, y)| x == y).count()
}

/// The definitions sharing the most leading directories with `from_path`;
/// empty when the best share is none at all.
fn nearest<'a>(defs: &[&'a Def], from_path: &str) -> Vec<&'a Def> {
    let best = defs.iter().map(|d| shared_dirs(&d.path, from_path)).max().unwrap_or(0);
    if best == 0 {
        return Vec::new();
    }
    defs.iter().copied().filter(|d| shared_dirs(&d.path, from_path) == best).collect()
}

fn cx(local: &str) -> Iri {
    CX.iri(local)
}

fn lit(s: impl Into<String>) -> Term {
    Term::Literal(Literal::string(s))
}

fn int(n: usize) -> Term {
    Term::Literal(Literal::integer(n as i64))
}

fn boolean(b: bool) -> Term {
    Term::Literal(Literal::boolean(b))
}

pub fn file_iri(project: &str, path: &str) -> Iri {
    instance_iri(project, "file", path)
}

pub fn fn_iri(project: &str, path: &str, name: &str) -> Iri {
    instance_iri(project, "fn", &format!("{}/{}", path, name))
}

/// Build the symbol index over all files.
pub fn index(project: &str, files: &[CFile]) -> CIndex {
    let mut ix = CIndex::default();
    for f in files {
        ix.files.insert(f.path.clone(), file_iri(project, &f.path));
        let def = |iri: Iri, is_static: bool| Def {
            iri,
            path: f.path.clone(),
            is_static,
            is_header: f.is_header,
            conditional: false,
        };
        for func in &f.functions {
            let mut d = def(fn_iri(project, &f.path, &func.name), func.is_static);
            d.conditional = func.conditional;
            ix.functions.entry(func.name.clone()).or_default().push(d);
        }
        for s in &f.structs {
            ix.structs.entry(s.name.clone()).or_default().push(def(instance_iri(project, "struct", &format!("{}/{}", f.path, s.name)), false));
        }
        for e in &f.enums {
            ix.enums.entry(e.name.clone()).or_default().push(def(instance_iri(project, "enum", &format!("{}/{}", f.path, e.name)), false));
        }
        for g in &f.globals {
            ix.globals.entry(g.name.clone()).or_default().push(def(instance_iri(project, "var", &format!("{}/{}", f.path, g.name)), g.is_static));
        }
    }
    for defs in ix.functions.values_mut() {
        defs.sort_by(|a, b| a.iri.as_str().cmp(b.iri.as_str()));
        // `#ifdef A f() #else f() #endif` in one file is one IRI; it is a choice only
        // if every alternative is one
        defs.dedup_by(|a, b| {
            let same = a.iri == b.iri;
            if same {
                b.conditional &= a.conditional;
            }
            same
        });
    }
    ix
}

/// Resolve `#include "x/y.h"` to a repository header path.
fn resolve_include(inc: &str, from: &str, headers: &BTreeSet<&str>) -> Option<String> {
    let dir = from.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let candidates = [format!("src/include/{}", inc), format!("{}/{}", dir, inc), inc.to_string()];
    for c in &candidates {
        if headers.contains(c.as_str()) {
            return Some(c.clone());
        }
    }
    let suffix = format!("/{}", inc);
    let hits: Vec<&&str> = headers.iter().filter(|h| h.ends_with(&suffix)).collect();
    if hits.len() == 1 {
        return Some(hits[0].to_string());
    }
    None
}

/// The headers among a build's files: what an `#include` may name.
pub(crate) fn headers(files: &[CFile]) -> BTreeSet<&str> {
    files.iter().filter(|f| f.is_header).map(|f| f.path.as_str()).collect()
}

/// Emit the language-level graph for all files.
pub fn to_triples(project: &str, files: &[CFile], ix: &CIndex, out: &mut TripleSet) {
    let headers = headers(files);
    for f in files {
        file_triples(project, f, &headers, ix, out);
    }
}

/// [`to_triples`] of one file of a build, whose headers are `headers`: the
/// triples it adds for that file, in the same order.
pub(crate) fn file_triples(project: &str, f: &CFile, headers: &BTreeSet<&str>, ix: &CIndex, out: &mut TripleSet) {
    // C's files hang on the project node, as every other language's do.
    let project_iri = Project::new(project, project).iri;
    {
        let fi = file_iri(project, &f.path);
        out.add(Triple::new(project_iri.clone(), containment::has_file(), fi.clone()));
        out.add(Triple::type_of(fi.clone(), cx(if f.is_header { "HeaderFile" } else { "SourceFile" })));
        out.add(Triple::label(fi.clone(), &f.path));
        out.add(Triple::new(fi.clone(), cx("path"), lit(&f.path)));
        out.add(Triple::new(fi.clone(), cx("parseErrors"), int(f.parse_errors)));
        for inc in &f.includes {
            let target = match resolve_include(inc, &f.path, headers) {
                Some(p) => file_iri(project, &p),
                None => {
                    let sys = instance_iri(project, "sysheader", inc);
                    out.add(Triple::type_of(sys.clone(), cx("SystemHeader")));
                    out.add(Triple::label(sys.clone(), inc));
                    sys
                }
            };
            out.add(Triple::new(fi.clone(), cx("includes"), target));
        }

        for func in &f.functions {
            function_triples(project, f, func, ix, out);
        }

        for p in &f.prototypes {
            let pi = instance_iri(project, "decl", &format!("{}/{}", f.path, p.name));
            out.add(Triple::type_of(pi.clone(), cx("Prototype")));
            out.add(Triple::label(pi.clone(), &p.name));
            out.add(Triple::new(pi.clone(), cx("declaredIn"), fi.clone()));
            out.add(Triple::new(pi.clone(), containment::in_file(), fi.clone()));
            out.add(Triple::new(pi.clone(), cx("signature"), lit(&p.signature)));
            out.add(Triple::new(pi.clone(), cx("line"), int(p.line)));
            out.add(Triple::new(pi.clone(), cx("endLine"), int(p.end_line)));
            if let Some(c) = &p.comment {
                out.add(Triple::new(pi.clone(), rdfs::comment(), lit(c)));
            }
            for d in ix.global_defs(&p.name, &f.path).into_iter().take(32) {
                out.add(Triple::new(pi.clone(), cx("declares"), d.iri.clone()));
            }
        }

        for s in &f.structs {
            let si = instance_iri(project, "struct", &format!("{}/{}", f.path, s.name));
            out.add(Triple::type_of(si.clone(), cx(if s.is_union { "Union" } else { "Struct" })));
            out.add(Triple::label(si.clone(), &s.name));
            out.add(Triple::new(si.clone(), cx("definedIn"), fi.clone()));
            out.add(Triple::new(si.clone(), containment::in_file(), fi.clone()));
            out.add(Triple::new(si.clone(), cx("line"), int(s.line)));
            out.add(Triple::new(si.clone(), cx("endLine"), int(s.end_line)));
            if let Some(c) = &s.comment {
                out.add(Triple::new(si.clone(), rdfs::comment(), lit(c)));
            }
            for (i, fld) in s.fields.iter().enumerate() {
                let fli = Iri::new(format!("{}/field/{}", si.as_str(), iri_segment(&fld.name)));
                out.add(Triple::new(si.clone(), cx("hasField"), fli.clone()));
                out.add(Triple::type_of(fli.clone(), cx("Field")));
                out.add(Triple::new(fli.clone(), containment::in_file(), fi.clone()));
                out.add(Triple::label(fli.clone(), &fld.name));
                out.add(Triple::new(fli.clone(), cx("index"), int(i)));
                out.add(Triple::new(fli.clone(), cx("typeText"), lit(&fld.type_text)));
                out.add(Triple::new(fli.clone(), cx("line"), int(fld.line)));
                out.add(Triple::new(fli.clone(), cx("endLine"), int(fld.end_line)));
                if let Some(c) = &fld.comment {
                    out.add(Triple::new(fli.clone(), rdfs::comment(), lit(c)));
                }
                if let Some(target) = base_type(&fld.type_text).and_then(|t| ix.struct_def(&t)) {
                    out.add(Triple::new(fli.clone(), cx("fieldType"), target.iri.clone()));
                }
            }
        }

        for e in &f.enums {
            let ei = instance_iri(project, "enum", &format!("{}/{}", f.path, e.name));
            out.add(Triple::type_of(ei.clone(), cx("Enum")));
            out.add(Triple::label(ei.clone(), &e.name));
            out.add(Triple::new(ei.clone(), cx("definedIn"), fi.clone()));
            out.add(Triple::new(ei.clone(), containment::in_file(), fi.clone()));
            out.add(Triple::new(ei.clone(), cx("line"), int(e.line)));
            out.add(Triple::new(ei.clone(), cx("endLine"), int(e.end_line)));
            if let Some(c) = &e.comment {
                out.add(Triple::new(ei.clone(), rdfs::comment(), lit(c)));
            }
            for (i, m) in e.members.iter().enumerate() {
                let mi = Iri::new(format!("{}/member/{}", ei.as_str(), iri_segment(&m.name)));
                out.add(Triple::new(ei.clone(), cx("hasMember"), mi.clone()));
                out.add(Triple::type_of(mi.clone(), cx("EnumMember")));
                out.add(Triple::new(mi.clone(), containment::in_file(), fi.clone()));
                out.add(Triple::label(mi.clone(), &m.name));
                out.add(Triple::new(mi.clone(), cx("index"), int(i)));
                out.add(Triple::new(mi.clone(), cx("line"), int(m.line)));
                out.add(Triple::new(mi.clone(), cx("endLine"), int(m.end_line)));
                if !m.value.is_empty() {
                    out.add(Triple::new(mi.clone(), cx("value"), lit(&m.value)));
                }
                if let Some(c) = &m.comment {
                    out.add(Triple::new(mi.clone(), rdfs::comment(), lit(c)));
                }
            }
        }

        for t in &f.typedefs {
            let ti = instance_iri(project, "typedef", &format!("{}/{}", f.path, t.name));
            out.add(Triple::type_of(ti.clone(), cx("Typedef")));
            out.add(Triple::label(ti.clone(), &t.name));
            out.add(Triple::new(ti.clone(), cx("definedIn"), fi.clone()));
            out.add(Triple::new(ti.clone(), containment::in_file(), fi.clone()));
            out.add(Triple::new(ti.clone(), cx("text"), lit(&t.text)));
            out.add(Triple::new(ti.clone(), cx("line"), int(t.line)));
            out.add(Triple::new(ti.clone(), cx("endLine"), int(t.end_line)));
            if let Some(c) = &t.comment {
                out.add(Triple::new(ti.clone(), rdfs::comment(), lit(c)));
            }
        }

        for m in &f.macros {
            let mi = instance_iri(project, "macro", &format!("{}/{}", f.path, m.name));
            out.add(Triple::type_of(mi.clone(), cx("Macro")));
            out.add(Triple::label(mi.clone(), &m.name));
            out.add(Triple::new(mi.clone(), cx("definedIn"), fi.clone()));
            out.add(Triple::new(mi.clone(), containment::in_file(), fi.clone()));
            out.add(Triple::new(mi.clone(), cx("value"), lit(&m.value)));
            out.add(Triple::new(mi.clone(), cx("line"), int(m.line)));
            out.add(Triple::new(mi.clone(), cx("endLine"), int(m.end_line)));
            if let Some(p) = &m.params {
                out.add(Triple::new(mi.clone(), cx("macroParameters"), lit(p)));
            }
            if let Some(c) = &m.comment {
                out.add(Triple::new(mi.clone(), rdfs::comment(), lit(c)));
            }
        }

        for g in &f.globals {
            let gi = instance_iri(project, "var", &format!("{}/{}", f.path, g.name));
            out.add(Triple::type_of(gi.clone(), cx("GlobalVariable")));
            out.add(Triple::label(gi.clone(), &g.name));
            out.add(Triple::new(gi.clone(), cx("definedIn"), fi.clone()));
            out.add(Triple::new(gi.clone(), containment::in_file(), fi.clone()));
            out.add(Triple::new(gi.clone(), cx("typeText"), lit(&g.type_text)));
            out.add(Triple::new(gi.clone(), cx("isStatic"), boolean(g.is_static)));
            out.add(Triple::new(gi.clone(), cx("line"), int(g.line)));
            out.add(Triple::new(gi.clone(), cx("endLine"), int(g.end_line)));
            if let Some(c) = &g.comment {
                out.add(Triple::new(gi.clone(), rdfs::comment(), lit(c)));
            }
        }
    }
}

fn function_triples(project: &str, f: &CFile, func: &CFunction, ix: &CIndex, out: &mut TripleSet) {
    let fi = fn_iri(project, &f.path, &func.name);
    out.add(Triple::type_of(fi.clone(), cx("Function")));
    out.add(Triple::label(fi.clone(), &func.name));
    let file = file_iri(project, &f.path);
    out.add(Triple::new(fi.clone(), cx("definedIn"), file.clone()));
    out.add(Triple::new(fi.clone(), containment::in_file(), file));
    out.add(Triple::new(fi.clone(), cx("signature"), lit(&func.signature)));
    out.add(Triple::new(fi.clone(), cx("returnType"), lit(&func.return_type)));
    out.add(Triple::new(
        fi.clone(),
        cx("parameters"),
        lit(func.params.iter().map(|p| if p.name.is_empty() { p.type_text.clone() } else { format!("{} {}", p.type_text, p.name) }).collect::<Vec<_>>().join(", ")),
    ));
    out.add(Triple::new(fi.clone(), cx("arity"), int(func.params.len())));
    out.add(Triple::new(fi.clone(), cx("isStatic"), boolean(func.is_static)));
    if func.is_inline {
        out.add(Triple::new(fi.clone(), cx("isInline"), boolean(true)));
    }
    out.add(Triple::new(fi.clone(), cx("startLine"), int(func.start_line)));
    out.add(Triple::new(fi.clone(), cx("endLine"), int(func.end_line)));
    out.add(Triple::new(fi.clone(), cx("bodyHash"), lit(&func.body_hash)));
    out.add(Triple::new(fi.clone(), cx("statementCount"), int(func.statements)));
    out.add(Triple::new(fi.clone(), cx("complexity"), int(func.complexity)));
    crate::complexity::rdf::tier_a_triples(&fi, &func.tier_a, func.definition_sha256.as_deref(), out);
    if let Some(c) = &func.comment {
        out.add(Triple::new(fi.clone(), rdfs::comment(), lit(c)));
    }
    for callee in &func.calls {
        let target = match ix.resolve_fn(callee, &f.path) {
            Some(d) => d.iri.clone(),
            None => {
                let sym = instance_iri(project, "sym", callee);
                out.add(Triple::type_of(sym.clone(), cx("ExternalSymbol")));
                out.add(Triple::label(sym.clone(), callee));
                sym
            }
        };
        out.add(Triple::new(fi.clone(), cx("calls"), target));
    }
    let mut used: BTreeSet<&str> = BTreeSet::new();
    for t in func.type_refs.iter().map(|s| s.as_str()).chain(func.params.iter().filter_map(|p| base_type_ref(&p.type_text))) {
        used.insert(t);
    }
    if let Some(t) = base_type_ref(&func.return_type) {
        used.insert(t);
    }
    for t in used {
        if let Some(d) = ix.struct_def(t) {
            out.add(Triple::new(fi.clone(), cx("usesType"), d.iri.clone()));
        }
    }
}

/// `const struct Foo *` → `Foo`
pub fn base_type(type_text: &str) -> Option<String> {
    base_type_ref(type_text).map(|s| s.to_string())
}

fn base_type_ref(type_text: &str) -> Option<&str> {
    type_text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|w| !w.is_empty())
        .find(|w| !matches!(*w, "const" | "volatile" | "struct" | "union" | "enum" | "unsigned" | "signed" | "static" | "extern" | "inline" | "restrict"))
}

/// What a call names, for `code:calls`: what C's linking makes certain.
#[derive(Debug, PartialEq)]
enum Named<'a> {
    One(&'a Iri),
    Several(Vec<&'a Iri>),
    Outside,
}

/// The definitions a call of `name` from `from_path` may run: one in the file
/// itself (its translation unit), else what any translation unit sees: a
/// header's `static inline`, or a function with external linkage. One is
/// certain; several (two programs, two `#ifdef` builds) are what the build
/// picks between, which the source does not say.
fn named<'a>(functions: &'a BTreeMap<String, Vec<Def>>, name: &str, from_path: &str, unit: &Unit) -> Named<'a> {
    let Some(defs) = functions.get(name) else { return Named::Outside };
    let several = |v: Vec<&'a Iri>| -> Option<Named<'a>> {
        match v.len() {
            0 => None,
            1 => Some(Named::One(v[0])),
            _ => Some(Named::Several(v)),
        }
    };
    let globals: Vec<&Def> = defs.iter().filter(|d| !d.is_static && d.path != from_path).collect();
    // What the unit defines itself, in the order C sees it: the file, a `.c` file
    // it includes, a header's static inline it includes. Unconditional, that is
    // the one; under `#if`, the build may define it or link to a global instead.
    let local_tiers: [Vec<&Def>; 3] = [
        defs.iter().filter(|d| d.path == from_path).collect(),
        defs.iter().filter(|d| unit.sources.contains(&d.path)).collect(),
        defs.iter().filter(|d| d.is_static && d.is_header && unit.headers.contains(&d.path)).collect(),
    ];
    for local in local_tiers {
        if local.is_empty() {
            continue;
        }
        if local.len() == 1 && (!local[0].conditional || globals.is_empty()) {
            return Named::One(&local[0].iri);
        }
        let mut all: Vec<&Iri> = local.iter().map(|d| &d.iri).collect();
        if local.iter().any(|d| d.conditional) {
            all.extend(globals.iter().map(|d| &d.iri));
        }
        return several(all).unwrap_or(Named::Outside);
    }
    // a header the include paths did not resolve may still be the one
    let unseen_statics: Vec<&Iri> = defs.iter().filter(|d| d.is_static && d.is_header && !unit.headers.contains(&d.path)).map(|d| &d.iri).collect();
    let visible: Vec<&Iri> = if globals.is_empty() { unseen_statics } else { globals.iter().map(|d| &d.iri).chain(unseen_statics).collect() };
    several(visible).unwrap_or(Named::Outside)
}

/// What a file's translation unit holds besides itself: the `.c` files and the
/// headers it includes, transitively.
#[derive(Debug, Default)]
struct Unit {
    sources: BTreeSet<String>,
    headers: BTreeSet<String>,
}

fn units(files: &[CFile], ix: &CIndex) -> BTreeMap<String, Unit> {
    let headers: BTreeSet<&str> = files.iter().filter(|f| f.is_header).map(|f| f.path.as_str()).collect();
    let direct: BTreeMap<&str, Vec<String>> = files
        .iter()
        .map(|f| {
            let dir = f.path.rsplit_once('/').map_or("", |(d, _)| d);
            // `#include NAME` where the file defines `NAME` as a quoted path
            let through_macro = |i: &str| -> Option<String> {
                let m = f.macros.iter().find(|m| m.name == i && m.params.is_none())?;
                let v = m.value.trim();
                (v.len() > 2 && (v.starts_with('"') && v.ends_with('"') || v.starts_with('<') && v.ends_with('>'))).then(|| v[1..v.len() - 1].to_string())
            };
            let v: Vec<String> = f
                .includes
                .iter()
                .map(|i| through_macro(i).unwrap_or_else(|| i.clone()))
                .filter_map(|i| {
                    let i = &i;
                    if i.ends_with(".c") {
                        let p = if dir.is_empty() { i.clone() } else { format!("{dir}/{i}") };
                        ix.files.contains_key(&p).then_some(p)
                    } else {
                        resolve_include(i, &f.path, &headers)
                    }
                })
                .collect();
            (f.path.as_str(), v)
        })
        .collect();
    let mut out = BTreeMap::new();
    for f in files {
        let mut unit = Unit::default();
        let mut stack: Vec<String> = direct.get(f.path.as_str()).cloned().unwrap_or_default();
        let mut seen: BTreeSet<String> = BTreeSet::new();
        while let Some(p) = stack.pop() {
            if !seen.insert(p.clone()) || seen.len() > 4000 {
                continue;
            }
            stack.extend(direct.get(p.as_str()).cloned().unwrap_or_default());
            if p.ends_with(".c") {
                unit.sources.insert(p);
            } else {
                unit.headers.insert(p);
            }
        }
        out.insert(f.path.clone(), unit);
    }
    out
}

/// What a C call names, as `code:calls` states it and the complexity model reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CCall {
    /// The one definition: certain.
    Fn(Iri),
    /// The definitions the build picks between.
    Fns(Vec<Iri>),
    /// A macro the file sees (its own, or one of a header it includes): its definitions.
    Macro(Vec<Iri>),
    Outside,
}

/// C call resolution over a build: every function definition, each file's
/// translation unit, every macro.
#[derive(Debug, Default)]
pub struct CCalls {
    functions: BTreeMap<String, Vec<Def>>,
    units: BTreeMap<String, Unit>,
    macros: BTreeMap<String, Vec<(String, Iri)>>,
}

impl CCalls {
    pub fn new(project: &str, files: &[CFile], ix: &CIndex) -> CCalls {
        let mut macros: BTreeMap<String, Vec<(String, Iri)>> = BTreeMap::new();
        for f in files {
            for m in &f.macros {
                macros.entry(m.name.clone()).or_default().push((f.path.clone(), instance_iri(project, "macro", &format!("{}/{}", f.path, m.name))));
            }
        }
        CCalls { functions: ix.functions.clone(), units: units(files, ix), macros }
    }

    /// What a call of `name` written in `from_path` runs (see [`named`]); with no
    /// function of that name, a macro the file sees: its own, else one of a header
    /// it includes (a function-like macro, or an object-like alias such as
    /// `#define hi_s_free hi_free`). A `.c` file does not see a macro of a header it
    /// does not include; a header sees the macros of the files that include it, so
    /// for a header every definition of the name counts.
    pub fn resolve(&self, name: &str, from_path: &str) -> CCall {
        let none = Unit::default();
        let unit = self.units.get(from_path).unwrap_or(&none);
        match named(&self.functions, name, from_path, unit) {
            Named::One(i) => return CCall::Fn(i.clone()),
            Named::Several(v) => return CCall::Fns(v.into_iter().cloned().collect()),
            Named::Outside => {}
        }
        let Some(ms) = self.macros.get(name) else { return CCall::Outside };
        if let Some((_, i)) = ms.iter().find(|(p, _)| p == from_path) {
            return CCall::Macro(vec![i.clone()]);
        }
        let seen: Vec<Iri> = ms.iter().filter(|(p, _)| unit.headers.contains(p)).map(|(_, i)| i.clone()).collect();
        if !seen.is_empty() {
            return CCall::Macro(seen);
        }
        // a header sees what the files that include it have defined before it
        if from_path.ends_with(".h") {
            return CCall::Macro(ms.iter().map(|(_, i)| i.clone()).collect());
        }
        CCall::Outside
    }
}

/// `code:calls` for C, beside `cx:calls`: a call links to a definition only
/// when it is certain (see [`named`]); otherwise it points at a
/// `code:ExternalSymbol`, which lists the definitions it may be as
/// `code:candidates`. A call through a parameter (a callback) is no edge. A
/// function-like macro is a definition like a function.
pub fn oc_call_triples(project: &str, files: &[CFile], ix: &CIndex, out: &mut TripleSet) {
    let calls = CCalls::new(project, files, ix);
    for f in files {
        file_call_triples(project, f, &calls, out);
    }
}

/// [`oc_call_triples`] of one file of a build, whose calls `calls` resolves:
/// the triples it adds for that file, in the same order.
pub(crate) fn file_call_triples(project: &str, f: &CFile, calls: &CCalls, out: &mut TripleSet) {
    use crate::complexity::engine::CallKind;
    let symbol = |key: &str, label: &str, out: &mut TripleSet| -> Iri {
        let sym = instance_iri(project, "xsym", key);
        out.add(Triple::type_of(sym.clone(), OC.iri("ExternalSymbol")));
        out.add(Triple::label(sym.clone(), label));
        sym
    };
    {
        for func in &f.functions {
            let caller = fn_iri(project, &f.path, &func.name);
            let params: Vec<&str> = func.params.iter().map(|p| p.name.as_str()).collect();
            for c in &func.tier_a.calls {
                if c.kind != CallKind::Direct || params.contains(&c.callee.as_str()) {
                    continue;
                }
                let name = c.callee.as_str();
                let cands = match calls.resolve(name, &f.path) {
                    CCall::Fn(i) => {
                        out.add(Triple::new(caller.clone(), OC.iri("calls"), i));
                        continue;
                    }
                    CCall::Macro(v) if v.len() == 1 => {
                        out.add(Triple::new(caller.clone(), OC.iri("calls"), v[0].clone()));
                        continue;
                    }
                    CCall::Outside => {
                        let sym = symbol(name, name, out);
                        out.add(Triple::new(caller.clone(), OC.iri("calls"), sym));
                        continue;
                    }
                    CCall::Fns(v) | CCall::Macro(v) => v,
                };
                use sha2::{Digest, Sha256};
                let mut keys: Vec<&str> = cands.iter().map(|i| i.as_str()).collect();
                keys.sort_unstable();
                let digest = Sha256::digest(keys.join("\n").as_bytes());
                let tag: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
                let sym = symbol(&format!("{name}~{tag}"), name, out);
                for k in &cands {
                    out.add(Triple::new(sym.clone(), OC.iri("candidates"), k.clone()));
                }
                out.add(Triple::new(caller.clone(), OC.iri("calls"), sym));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn def(path: &str, is_static: bool) -> Def {
        Def { iri: Iri::new(format!("urn:t:{path}")), path: path.to_string(), is_static, is_header: path.ends_with(".h"), conditional: false }
    }

    #[test]
    fn resolution_prefers_same_file_then_nearest_directory() {
        let mut ix = CIndex::default();
        ix.functions.insert("f".into(), vec![def("a/x.c", false), def("a/b/y.c", false), def("c/z.c", false)]);
        let at = |from: &str| ix.resolve_fn("f", from).map(|d| d.path.clone());
        assert_eq!(at("a/b/w.c").as_deref(), Some("a/b/y.c"));
        assert_eq!(at("c/q.c").as_deref(), Some("c/z.c"));
        assert_eq!(at("a/x.c").as_deref(), Some("a/x.c"), "the caller's own file wins");
        assert_eq!(at("d/e.c"), None, "three equally distant definitions are ambiguous");

        let mut one = CIndex::default();
        one.functions.insert("g".into(), vec![def("deep/down/g.c", false)]);
        assert_eq!(one.resolve_fn("g", "elsewhere/h.c").map(|d| d.path.as_str()), Some("deep/down/g.c"));
    }

    #[test]
    fn statics_stay_in_their_file() {
        let mut ix = CIndex::default();
        ix.functions.insert("s".into(), vec![def("a/one.c", true), def("a/two.c", true)]);
        assert_eq!(ix.resolve_fn("s", "a/two.c").map(|d| d.path.as_str()), Some("a/two.c"));
        assert!(ix.resolve_fn("s", "a/three.c").is_none());
    }

    #[test]
    fn prototypes_link_to_the_nearest_definitions() {
        let mut ix = CIndex::default();
        ix.functions.insert("p".into(), vec![def("lib/a/p.c", false), def("tools/p.c", false)]);
        let near: Vec<&str> = ix.global_defs("p", "lib/a/p.h").iter().map(|d| d.path.as_str()).collect();
        assert_eq!(near, vec!["lib/a/p.c"]);
        let all: Vec<&str> = ix.global_defs("p", "include/p.h").iter().map(|d| d.path.as_str()).collect();
        assert_eq!(all, vec!["lib/a/p.c", "tools/p.c"], "no shared directory: every definition");
    }

    #[test]
    fn c_functions_carry_tier_a_triples() {
        let src = "int fact(int n) { return n <= 1 ? 1 : n * fact(n - 1); }\n";
        let file = crate::lang_c::extract(&mut crate::lang_c::new_parser(), "m.c", src, None);
        let files = vec![file];
        let ix = index("p", &files);
        let mut out = TripleSet::new();
        to_triples("p", &files, &ix, &mut out);
        let nt = out.to_ntriples();
        let f = fn_iri("p", "m.c", "fact");
        let has = |local: &str, obj: &str| nt.contains(&format!("<{}> <https://ontosys.io/ns/code#{}> {}", f.as_str(), local, obj));
        assert!(has("cyclomatic", "\"2\"^^<http://www.w3.org/2001/XMLSchema#integer>"), "{nt}");
        assert!(has("cognitive", "\"2\"^^<http://www.w3.org/2001/XMLSchema#integer>"));
        assert!(has("selfCalls", "\"1\"^^<http://www.w3.org/2001/XMLSchema#integer>"));
        assert!(nt.contains(&format!("<{}> <https://ontosys.io/ns/code#definitionSha256> \"", f.as_str())));
        assert!(nt.contains(&format!("<{}> <https://ontosys.io/ns/c#complexity> \"2\"", f.as_str())), "cx:complexity stays");
    }

    fn c_graph_with(src: &str, lists: Option<&crate::lang_c::prepass::MacroLists>) -> String {
        let files = vec![crate::lang_c::extract(&mut crate::lang_c::new_parser(), "t.c", src, lists)];
        let ix = index("p", &files);
        let mut out = TripleSet::new();
        to_triples("p", &files, &ix, &mut out);
        out.to_ntriples()
    }

    fn c_graph(src: &str) -> String {
        c_graph_with(src, None)
    }

    #[test]
    fn every_c_entity_has_an_end_line_and_fields_and_members_have_lines() {
        let nt = c_graph("struct s {\n  int a;\n  int b;\n};\nenum e {\n  X,\n  Y\n};\n#define M(a) \\\n  (a)\n");
        for (tail, line, end) in [("struct/t.c/s>", 1, 4), ("struct/t.c/s/field/b>", 3, 3), ("enum/t.c/e/member/Y>", 7, 7), ("macro/t.c/M>", 9, 10)] {
            assert!(nt.contains(&format!("{tail} <https://ontosys.io/ns/c#line> \"{line}\"")), "{tail} line\n{nt}");
            assert!(nt.contains(&format!("{tail} <https://ontosys.io/ns/c#endLine> \"{end}\"")), "{tail} endLine\n{nt}");
        }
    }

    /// Lines are the file's own: the prepass erases an attribute call (one
    /// spanning two lines too) to spaces and keeps every newline, and a
    /// macro's continuation lines are its own.
    #[test]
    fn lines_are_the_files_own_lines_through_the_prepass() {
        let src = "#define NOINLINE __attribute__((noinline))\n\
                   #define NO_SANITIZE(s) __attribute__((no_sanitize(s)))\n\
                   #define TWICE(x) \\\n  ((x) + \\\n   (x))\n\
                   NOINLINE\nstatic int f(int v)\n{\n  return TWICE(v);\n}\n\
                   NO_SANITIZE(\n  \"thread\")\nstruct s {\n  int a;\n  int b;\n};\n\
                   enum e {\n  X = TWICE(1),\n  Y\n};\n";
        let lists = crate::lang_c::prepass::derive_macros(&[("t.c".to_string(), src.to_string())]);
        assert!(lists.erased.contains("NOINLINE") && lists.erased.contains("NO_SANITIZE"), "{lists:?}");
        let nt = c_graph_with(src, Some(&lists));
        let at = |tail: &str, local: &str, n: usize| {
            assert!(nt.contains(&format!("{tail} <https://ontosys.io/ns/c#{local}> \"{n}\"")), "{tail} {local} {n}\n{nt}");
        };
        at("fn/t.c/f>", "startLine", 7);
        at("fn/t.c/f>", "endLine", 10);
        at("macro/t.c/TWICE>", "line", 3);
        at("macro/t.c/TWICE>", "endLine", 5);
        at("struct/t.c/s>", "line", 13);
        at("struct/t.c/s>", "endLine", 16);
        at("struct/t.c/s/field/b>", "line", 15);
        at("struct/t.c/s/field/b>", "endLine", 15);
        at("enum/t.c/e>", "line", 17);
        at("enum/t.c/e>", "endLine", 20);
        at("enum/t.c/e/member/X>", "line", 18);
        at("enum/t.c/e/member/Y>", "endLine", 19);
    }

    #[test]
    fn base_types() {
        assert_eq!(base_type("const struct Foo *"), Some("Foo".into()));
        assert_eq!(base_type("PlannerInfo *"), Some("PlannerInfo".into()));
    }

    /// `code:calls` states what C's linking makes certain: a definition in the
    /// file, the only definition anywhere; two definitions a program picks
    /// between are candidates, not the nearest one (that stays `cx:calls`).
    #[test]
    fn c_calls_state_code_calls_only_where_the_definition_is_certain() {
        let x = |path: &str, src: &str| crate::lang_c::extract(&mut crate::lang_c::new_parser(), path, src, None);
        let files = vec![
            x("a/x.c", "#include \"m.h\"\nstatic int helper(void) { return 1; }\nint run(int (*cb)(void)) {\n  helper();\n  shared();\n  twice();\n  cb();\n  MAX(1, 2);\n  printf(\"x\");\n  return 0;\n}\n"),
            x("a/y.c", "int shared(void) { return 0; }\n"),
            x("a/z.c", "int twice(void) { return 1; }\n"),
            x("b/z.c", "int twice(void) { return 2; }\n"),
            x("a/m.h", "#define MAX(a, b) ((a) > (b) ? (a) : (b))\n"),
        ];
        let ix = index("p", &files);
        let mut out = TripleSet::new();
        to_triples("p", &files, &ix, &mut out);
        let before = out.to_ntriples();
        oc_call_triples("p", &files, &ix, &mut out);
        let nt = out.to_ntriples();
        let run = fn_iri("p", "a/x.c", "run");
        let calls = "<https://ontosys.io/ns/code#calls>";
        let to: Vec<&str> = nt
            .lines()
            .filter(|l| l.starts_with(&format!("<{}> {calls} ", run.as_str())))
            .map(|l| l.split(calls).nth(1).unwrap().trim().trim_end_matches(" ."))
            .collect();
        let has = |t: &str| to.iter().any(|x| *x == t);
        assert!(has(&format!("<{}>", fn_iri("p", "a/x.c", "helper").as_str())), "same file: {to:?}");
        assert!(has(&format!("<{}>", fn_iri("p", "a/y.c", "shared").as_str())), "the only definition: {to:?}");
        assert!(!to.iter().any(|t| t.contains("/fn/") && t.contains("/twice")), "two definitions are no link: {to:?}");
        let cand = "<https://ontosys.io/ns/code#candidates>";
        let twice_syms: Vec<&str> = nt.lines().filter(|l| l.contains(cand) && l.contains("twice")).collect();
        assert_eq!(twice_syms.len(), 2, "both definitions are candidates: {twice_syms:?}");
        assert!(to.iter().any(|t| t.contains("/macro/") && t.contains("MAX")), "a function-like macro: {to:?}");
        assert!(to.iter().any(|t| t.contains("/xsym/printf")), "outside the repository: {to:?}");
        assert_eq!(to.len(), 5, "the callback is a call through a value: {to:?}");
        // cx:calls is what it was
        assert!(nt.lines().filter(|l| l.contains("ns/c#calls")).eq(before.lines().filter(|l| l.contains("ns/c#calls"))));
    }

    /// `#include "dict.c"` makes that file's functions, static ones too, part of
    /// the including file's translation unit: they come before a global elsewhere.
    #[test]
    fn an_included_c_file_is_part_of_the_translation_unit() {
        let x = |path: &str, src: &str| crate::lang_c::extract(&mut crate::lang_c::new_parser(), path, src, None);
        let files = vec![
            x("deps/h/async.c", "#include \"dict.c\"\nint run(void) { return dictFind(); }\n"),
            x("deps/h/dict.c", "static int dictFind(void) { return 1; }\n"),
            x("src/dict.c", "int dictFind(void) { return 2; }\n"),
        ];
        let ix = index("p", &files);
        let mut out = TripleSet::new();
        oc_call_triples("p", &files, &ix, &mut out);
        let nt = out.to_ntriples();
        let run = fn_iri("p", "deps/h/async.c", "run");
        let want = fn_iri("p", "deps/h/dict.c", "dictFind");
        assert!(nt.contains(&format!("<{}> <https://ontosys.io/ns/code#calls> <{}>", run.as_str(), want.as_str())), "{nt}");
    }

    /// A header's `static inline` is visible where the header is included: of two
    /// headers that define one, the one the file includes (through another
    /// header too) is the one it calls.
    #[test]
    fn a_header_static_inline_is_the_one_the_file_includes() {
        let x = |path: &str, src: &str| crate::lang_c::extract(&mut crate::lang_c::new_parser(), path, src, None);
        let files = vec![
            x("a/use.c", "#include \"wrap.h\"\nint run(void) { return fast(); }\n"),
            x("a/wrap.h", "#include \"one.h\"\n"),
            x("a/one.h", "static inline int fast(void) { return 1; }\n"),
            x("b/two.h", "static inline int fast(void) { return 2; }\n"),
        ];
        let ix = index("p", &files);
        let mut out = TripleSet::new();
        oc_call_triples("p", &files, &ix, &mut out);
        let nt = out.to_ntriples();
        let run = fn_iri("p", "a/use.c", "run");
        let want = fn_iri("p", "a/one.h", "fast");
        assert!(nt.contains(&format!("<{}> <https://ontosys.io/ns/code#calls> <{}>", run.as_str(), want.as_str())), "{nt}");
    }

    /// A definition under `#ifdef` is one of the build's choices: with another
    /// definition the unit may link to instead, both are candidates. An include
    /// guard is no choice.
    #[test]
    fn a_definition_under_ifdef_is_a_choice_not_a_certainty() {
        let x = |path: &str, src: &str| crate::lang_c::extract(&mut crate::lang_c::new_parser(), path, src, None);
        let files = vec![
            x("use.c", "#include \"fp.h\"\nint run(void) { init(); guarded(); return 0; }\n"),
            x("fp.h", "#ifndef FP_H\n#define FP_H\nstatic inline int guarded(void) { return 1; }\n#ifdef INTERNAL\nstatic inline void init(void) {}\n#else\nextern void init(void);\n#endif\n#endif\n"),
            x("fp.c", "void init(void) {}\nint guarded(void) { return 2; }\n"),
        ];
        assert!(files[1].functions.iter().find(|f| f.name == "init").unwrap().conditional);
        assert!(!files[1].functions.iter().find(|f| f.name == "guarded").unwrap().conditional, "an include guard is no choice");
        let ix = index("p", &files);
        let mut out = TripleSet::new();
        oc_call_triples("p", &files, &ix, &mut out);
        let nt = out.to_ntriples();
        let run = fn_iri("p", "use.c", "run");
        let calls = |t: &Iri| nt.contains(&format!("<{}> <https://ontosys.io/ns/code#calls> <{}>", run.as_str(), t.as_str()));
        assert!(calls(&fn_iri("p", "fp.h", "guarded")), "the unit's static inline wins: {nt}");
        assert!(!calls(&fn_iri("p", "fp.h", "init")) && !calls(&fn_iri("p", "fp.c", "init")), "init is a choice: {nt}");
        assert_eq!(nt.lines().filter(|l| l.contains("code#candidates") && l.contains("/init")).count(), 2);
    }

    /// A macro is what a call names where the file sees it (the file, a header it
    /// includes), object-like aliases too (`#define hi_s_free hi_free`); a macro of
    /// a header the file does not include is not (`#define snprintf c99_snprintf`).
    #[test]
    fn a_macro_is_the_call_where_the_file_includes_it() {
        let x = |path: &str, src: &str| crate::lang_c::extract(&mut crate::lang_c::new_parser(), path, src, None);
        let files = vec![
            x("sds.c", "#include \"alloc.h\"\nvoid run(void *p) { hi_s_free(p); snprintf(0, 0, \"x\"); }\n"),
            x("alloc.h", "#define hi_s_free hi_free\n"),
            x("win32.h", "#define snprintf c99_snprintf\n"),
        ];
        let ix = index("p", &files);
        let calls = CCalls::new("p", &files, &ix);
        assert_eq!(calls.resolve("hi_s_free", "sds.c"), CCall::Macro(vec![instance_iri("p", "macro", "alloc.h/hi_s_free")]));
        assert_eq!(calls.resolve("snprintf", "sds.c"), CCall::Outside, "win32.h is not included");
    }

    /// `#define HDR_MALLOC_INCLUDE "hdr_redis_malloc.h"` then `#include HDR_MALLOC_INCLUDE`:
    /// the include is the header the macro names.
    #[test]
    fn an_include_through_a_macro_is_the_header_it_names() {
        let x = |path: &str, src: &str| crate::lang_c::extract(&mut crate::lang_c::new_parser(), path, src, None);
        let files = vec![
            x("h/hist.c", "#define HDR_MALLOC_INCLUDE \"hdr_malloc.h\"\n#include HDR_MALLOC_INCLUDE\nvoid close(void *p) { hdr_free(p); }\n"),
            x("h/hdr_malloc.h", "#define hdr_free zfree\n"),
        ];
        let ix = index("p", &files);
        let calls = CCalls::new("p", &files, &ix);
        assert_eq!(calls.resolve("hdr_free", "h/hist.c"), CCall::Macro(vec![instance_iri("p", "macro", "h/hdr_malloc.h/hdr_free")]));
    }

    /// A header sees the macros of the files that include it: a function in a
    /// header that uses `ZU(x)` from a header it does not include itself still
    /// calls it; a `.c` file sees only what it includes.
    #[test]
    fn a_header_sees_the_macros_its_includers_see() {
        let x = |path: &str, src: &str| crate::lang_c::extract(&mut crate::lang_c::new_parser(), path, src, None);
        let files = vec![
            x("inc/macros.h", "#define ZU(z) ((size_t)z)\n"),
            x("inc/hash.h", "static inline size_t h(size_t x) { return ZU(x); }\n"),
            x("src/a.c", "#include \"inc/macros.h\"\n#include \"inc/hash.h\"\n"),
            x("src/b.c", "size_t f(void) { return ZU(1); }\n"),
        ];
        let ix = index("p", &files);
        let calls = CCalls::new("p", &files, &ix);
        assert_eq!(calls.resolve("ZU", "inc/hash.h"), CCall::Macro(vec![instance_iri("p", "macro", "inc/macros.h/ZU")]));
        assert_eq!(calls.resolve("ZU", "src/b.c"), CCall::Outside, "b.c includes nothing that defines it");
    }

    #[test]
    fn field_enum_and_member_comments_are_rdfs_comments() {
        let nt = c_graph("struct s {\n  int a; /* the a */\n};\n/* An enum. */\nenum e {\n  /* the first */\n  X\n};\n");
        let comment = "<http://www.w3.org/2000/01/rdf-schema#comment>";
        for (tail, text) in [("struct/t.c/s/field/a>", "the a"), ("enum/t.c/e>", "An enum."), ("enum/t.c/e/member/X>", "the first")] {
            assert!(nt.contains(&format!("{tail} {comment} \"{text}\"")), "{tail}\n{nt}");
        }
    }

    /// Macros, prototypes, globals and typedefs take their doc by the rule
    /// functions do; an include guard's `#define` takes none, so the comment
    /// above the guard stays the file's.
    #[test]
    fn macros_prototypes_globals_and_typedefs_take_their_doc() {
        let x = |path: &str, src: &str| crate::lang_c::extract(&mut crate::lang_c::new_parser(), path, src, None);
        let files = vec![
            x("t.h", "/* The header. */\n#ifndef T_H\n#define T_H\n/* A macro. */\n#define M(a) (a)\n/* A prototype. */\nint p(void);\n/* A typedef. */\ntypedef int T;\n#endif\n"),
            x("g.c", "/* A global. */\nint g = 1;\n"),
        ];
        let ix = index("p", &files);
        let mut out = TripleSet::new();
        to_triples("p", &files, &ix, &mut out);
        let nt = out.to_ntriples();
        let comment = "<http://www.w3.org/2000/01/rdf-schema#comment>";
        for (tail, text) in [("macro/t.h/M>", "A macro."), ("decl/t.h/p>", "A prototype."), ("typedef/t.h/T>", "A typedef."), ("var/g.c/g>", "A global.")] {
            assert!(nt.contains(&format!("{tail} {comment} \"{text}\"")), "{tail}\n{nt}");
        }
        assert!(!nt.contains(&format!("macro/t.h/T_H> {comment}")), "an include guard's define documents nothing\n{nt}");
    }
}
