//! # Call model
//!
//! Every analysed function, every definition of it (C `#ifdef` alternatives
//! share one IRI until the identity rule lands), and what each call site
//! resolves to. Tiers B and C read this; nothing here is emitted directly.

use super::engine::{CallKind, TierA};
use super::scan::FunctionFacts;
use super::store::{At, Reader, Span, Store, Writer};
use super::Grammar;
use crate::ontology::Iri;
use std::borrow::Cow;
use std::collections::HashMap;

/// What a call site resolves to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A function in the model.
    Repo(usize),
    /// C: no function of that name, but macro definitions (their IRIs).
    Macro(Vec<Iri>),
    /// Nothing in the repository carries that name.
    External(String),
    /// Several repository functions carry that name.
    Ambiguous(Vec<usize>),
    /// A call through a pointer, callback or computed callee.
    Indirect,
    /// A name the scan saw defined but could not attach to a declaration:
    /// its cost is not known, and a catalog entry of the same name is not it.
    Unattached(String),
}

#[derive(Debug, Clone)]
pub struct DefRec {
    pub tier_a: TierA,
    /// Parallel to `tier_a.loops`.
    pub loops: Vec<super::loops::LoopFact>,
    /// Syntax the findings need.
    pub evidence: super::findings::Evidence,
    pub definition_sha256: Option<String>,
    /// Parallel to `tier_a.calls`.
    pub targets: Vec<Target>,
    /// An abstract method or stub body: no cost of its own.
    pub stub: bool,
}

#[derive(Debug, Clone)]
pub struct FnRec {
    pub iri: Iri,
    pub name: String,
    pub file: String,
    pub grammar: Grammar,
    /// The definitions, when the model holds them: read them with [`Model::defs`].
    defs: Vec<DefRec>,
}

#[derive(Debug, Default)]
pub struct Model {
    pub fns: Vec<FnRec>,
    by_iri: HashMap<String, usize>,
    /// C: the resolution the model's C targets come from, for calls the
    /// estimates find inside macro bodies.
    pub c_calls: Option<std::sync::Arc<crate::lang_c::rdf::CCalls>>,
    /// The definitions of the functions from `from` on, on disk (a build in a
    /// memory budget).
    disk: Option<Store>,
}

impl Model {
    pub fn index_of(&self, iri: &str) -> Option<usize> {
        self.by_iri.get(iri).copied()
    }

    /// The definitions of the `i`th function: held, or read from disk.
    pub fn defs(&self, i: usize) -> Cow<'_, [DefRec]> {
        match &self.disk {
            Some(s) if i >= s.from => Cow::Owned(s.get(i - s.from)),
            _ => Cow::Borrowed(&self.fns[i].defs),
        }
    }

    /// How many definitions the `i`th function has.
    pub fn def_count(&self, i: usize) -> usize {
        match &self.disk {
            Some(s) if i >= s.from => s.at[i - s.from].defs,
            _ => self.fns[i].defs.len(),
        }
    }

    /// Every definition of the `i`th function is a stub.
    pub fn all_stub(&self, i: usize) -> bool {
        match &self.disk {
            Some(s) if i >= s.from => s.at[i - s.from].stub,
            _ => self.fns[i].defs.iter().all(|d| d.stub),
        }
    }

    /// Some definition of the `i`th function is deferred (a generator or an
    /// async function).
    pub fn any_deferred(&self, i: usize) -> bool {
        match &self.disk {
            Some(s) if i >= s.from => s.at[i - s.from].deferred,
            _ => self.fns[i].defs.iter().any(|d| d.tier_a.deferred),
        }
    }

    /// Whether every definition read from disk was read: one that was not was
    /// given as none, so what was made from it is not the build's.
    pub(crate) fn disk_error(&self) -> anyhow::Result<()> {
        match self.disk.as_ref().and_then(Store::error) {
            Some(e) => Err(anyhow::anyhow!("the definitions on disk: {e}")),
            None => Ok(()),
        }
    }

    /// Add a function without its definitions, or find the one of that IRI.
    fn add_head(&mut self, iri: Iri, name: String, file: String, grammar: Grammar) -> usize {
        if let Some(&i) = self.by_iri.get(iri.as_str()) {
            return i;
        }
        let i = self.fns.len();
        self.by_iri.insert(iri.as_str().to_string(), i);
        self.fns.push(FnRec { iri, name, file, grammar, defs: Vec::new() });
        i
    }

    /// Add a definition, merging into an existing function of the same IRI.
    pub fn add_def(
        &mut self,
        iri: Iri,
        name: &str,
        file: &str,
        grammar: Grammar,
        def: DefRec,
    ) -> usize {
        if let Some(&i) = self.by_iri.get(iri.as_str()) {
            self.fns[i].defs.push(def);
            return i;
        }
        let i = self.fns.len();
        self.by_iri.insert(iri.as_str().to_string(), i);
        self.fns.push(FnRec {
            iri,
            name: name.to_string(),
            file: file.to_string(),
            grammar,
            defs: vec![def],
        });
        i
    }
}

/// The C functions of a build, with their calls resolved as `code:calls`
/// states them: certain, or the candidates (see [`crate::lang_c::rdf::CCalls`]).
pub fn model_from_c(
    project: &str,
    files: &[crate::lang_c::CFile],
    ix: &crate::lang_c::rdf::CIndex,
) -> Model {
    let calls = crate::lang_c::rdf::CCalls::new(project, files, ix);
    let (mut m, places) = c_heads(project, files);
    for (i, at) in places.iter().enumerate() {
        m.fns[i].defs = c_defs(&m, i, files, at, &calls);
    }
    m.c_calls = Some(std::sync::Arc::new(calls));
    m
}

/// As [`model_from_c`], each function's definitions written to `disk` as they
/// are resolved, in the model's order: the model holds none of them. `calls` is
/// the build's resolution, as [`crate::lang_c::rdf::oc_call_triples`] makes it.
pub(crate) fn model_from_c_on_disk(
    project: &str,
    files: &[crate::lang_c::CFile],
    calls: std::sync::Arc<crate::lang_c::rdf::CCalls>,
    disk: &mut OnDisk,
) -> Model {
    let (mut m, places) = c_heads(project, files);
    for (i, at) in places.iter().enumerate() {
        disk.keep(&c_defs(&m, i, files, at, &calls));
    }
    m.c_calls = Some(calls);
    m
}

/// The C functions of `files`, numbered as the model numbers them, without
/// their definitions; and where each definition of each is: its file, and its
/// place among that file's functions. `#ifdef` alternatives in one file are
/// one function.
fn c_heads(project: &str, files: &[crate::lang_c::CFile]) -> (Model, Vec<Vec<(usize, usize)>>) {
    let mut m = Model::default();
    let mut places: Vec<Vec<(usize, usize)>> = Vec::new();
    for (file, f) in files.iter().enumerate() {
        for (k, func) in f.functions.iter().enumerate() {
            let i = m.add_head(crate::lang_c::rdf::fn_iri(project, &f.path, &func.name), func.name.clone(), f.path.clone(), Grammar::C);
            if i == places.len() {
                places.push(Vec::new());
            }
            places[i].push((file, k));
        }
    }
    (m, places)
}

/// The definitions of the `i`th C function, found at `at` among `files`, each
/// call resolved by `calls`.
fn c_defs(m: &Model, i: usize, files: &[crate::lang_c::CFile], at: &[(usize, usize)], calls: &crate::lang_c::rdf::CCalls) -> Vec<DefRec> {
    let file = &m.fns[i].file;
    at.iter()
        .map(|&(f, k)| {
            let func = &files[f].functions[k];
            let own_params: Vec<String> = func.params.iter().map(|p| p.name.clone()).collect();
            let targets: Vec<Target> = func
                .tier_a
                .calls
                .iter()
                .map(|c| match c.kind {
                    // A call through one of the function's own parameters is a callback.
                    CallKind::Direct if own_params.contains(&c.callee) => Target::Indirect,
                    CallKind::Direct => c_target(m, calls.resolve(&c.callee, file), &c.callee),
                    _ => Target::Indirect,
                })
                .collect();
            DefRec {
                tier_a: func.tier_a.clone(),
                loops: func.loops.clone(),
                evidence: func.evidence.clone(),
                definition_sha256: func.definition_sha256.clone(),
                targets,
                stub: false,
            }
        })
        .collect()
}

/// A C call's target in the model.
pub fn c_target(m: &Model, call: crate::lang_c::rdf::CCall, callee: &str) -> Target {
    use crate::lang_c::rdf::CCall;
    match call {
        CCall::Fn(iri) => match m.index_of(iri.as_str()) {
            Some(j) => Target::Repo(j),
            None => Target::External(callee.to_string()),
        },
        CCall::Fns(v) => {
            let idx: Vec<usize> = v.iter().filter_map(|i| m.index_of(i.as_str())).collect();
            if idx.is_empty() {
                Target::External(callee.to_string())
            } else {
                let mut idx = idx;
                idx.sort_unstable();
                Target::Ambiguous(idx)
            }
        }
        CCall::Macro(v) => Target::Macro(v),
        CCall::Outside => Target::External(callee.to_string()),
    }
}

fn family(g: Grammar) -> u8 {
    match g {
        Grammar::C => 0,
        Grammar::Rust => 1,
        Grammar::Python => 2,
        Grammar::JavaScript | Grammar::TypeScript | Grammar::Tsx => 3,
        Grammar::Go => 4,
    }
}

/// Add the attached Rust, Python and JS/TS functions. A call resolves to a
/// repository function only when exactly one function of that name exists in
/// the same language family (JavaScript, TypeScript and TSX are one family).
#[cfg_attr(not(test), allow(dead_code))]
pub fn model_add_scanned(m: &mut Model, attached: Vec<(Iri, FunctionFacts)>) {
    model_add_scanned_with(m, attached, &std::collections::BTreeSet::new());
}

/// As [`model_add_scanned`]; `unattached` names `(grammar, name)` of
/// functions the scan saw but could not attach. A call to such a name is
/// [`Target::Unattached`]: an unseen definition may be the one it runs.
#[cfg_attr(not(test), allow(dead_code))]
pub fn model_add_scanned_with(
    m: &mut Model,
    attached: Vec<(Iri, FunctionFacts)>,
    unattached: &std::collections::BTreeSet<(Grammar, String)>,
) {
    model_add_scanned_in(m, attached, unattached, &super::go_calls::GoModules::default());
}

/// As [`model_add_scanned_with`]; Go calls resolve by Go's own scoping rules
/// (see [`super::go_calls`]), which need the repository's Go modules.
pub fn model_add_scanned_in(
    m: &mut Model,
    attached: Vec<(Iri, FunctionFacts)>,
    unattached: &std::collections::BTreeSet<(Grammar, String)>,
    modules: &super::go_calls::GoModules,
) {
    model_add_scanned_py(m, attached, unattached, modules, &super::py_calls::PyFiles::default());
}

/// As [`model_add_scanned_in`]; Python calls resolve by Python's scoping and
/// what the source writes (see [`super::py_calls`]), which need every Python
/// file's scope.
pub fn model_add_scanned_py(
    m: &mut Model,
    attached: Vec<(Iri, FunctionFacts)>,
    unattached: &std::collections::BTreeSet<(Grammar, String)>,
    modules: &super::go_calls::GoModules,
    py_files: &super::py_calls::PyFiles,
) {
    model_add_scanned_all(m, attached, unattached, modules, py_files, &super::js_calls::JsFiles::default(), &super::rs_calls::RsFiles::default());
}

/// Where a Go function stands, for resolving its calls by Go's rules: its
/// file's scope, its receiver, its locals and its results.
type GoAt = (std::sync::Arc<super::scan::FileScope>, Option<super::scan::Owner>, Vec<super::scan::Local>, Vec<String>);

/// What a function's resolver reads of where it stands: the part its own
/// grammar has.
enum Stands {
    Nowhere,
    Go(Box<GoAt>),
    Py(Box<super::py_scan::PyFnInfo>),
    Js(Box<super::js_scan::JsFnInfo>),
    Rs(Box<super::rs_scan::RsFnInfo>),
}

/// A function the scan attached, as the model takes it: its name and place,
/// where it stands, and its definition.
pub(crate) struct Attached {
    iri: Iri,
    name: String,
    file: String,
    grammar: Grammar,
    stands: Stands,
    def: Def,
}

/// A definition held, or written to disk with the one thing read of it before
/// its calls are resolved: how many it makes.
enum Def {
    Held(DefRec),
    Written { span: Span, calls: usize },
}

impl Attached {
    fn split(iri: Iri, f: FunctionFacts) -> (Attached, DefRec) {
        let stands = match f.grammar {
            Grammar::Go => f.scope.map(|s| Stands::Go(Box::new((s, f.owner, f.locals, f.results)))),
            Grammar::Python => f.py.map(|p| Stands::Py(Box::new(p))),
            Grammar::JavaScript | Grammar::TypeScript | Grammar::Tsx => f.js.map(|j| Stands::Js(Box::new(j))),
            Grammar::Rust => f.rs.map(|r| Stands::Rs(Box::new(r))),
            Grammar::C => None,
        };
        let def = DefRec {
            tier_a: f.tier_a,
            loops: f.loops,
            evidence: f.evidence,
            definition_sha256: f.definition_sha256,
            targets: Vec::new(),
            stub: f.stub,
        };
        let calls = def.tier_a.calls.len();
        let a = Attached {
            iri,
            name: f.name,
            file: f.file,
            grammar: f.grammar,
            stands: stands.unwrap_or(Stands::Nowhere),
            def: Def::Written { span: Span { offset: 0, len: 0 }, calls },
        };
        (a, def)
    }

    /// The scan's facts of a function, its definition held.
    fn held(iri: Iri, f: FunctionFacts) -> Attached {
        let (a, def) = Attached::split(iri, f);
        Attached { def: Def::Held(def), ..a }
    }

    /// The scan's facts of a function, its definition written to `facts`.
    pub(crate) fn written(iri: Iri, f: FunctionFacts, facts: &mut Writer) -> std::io::Result<Attached> {
        let (a, def) = Attached::split(iri, f);
        let span = facts.put(std::slice::from_ref(&def))?;
        Ok(Attached { def: Def::Written { span, calls: def.tier_a.calls.len() }, ..a })
    }

    pub(crate) fn iri(&self) -> &str {
        self.iri.as_str()
    }
}

/// The model's definitions as they are written to its records on disk, one
/// function after another in the model's order, from the first function whose
/// definitions are not held.
pub(crate) struct OnDisk {
    out: Writer,
    at: Vec<At>,
    /// The first read or write that failed.
    error: Option<anyhow::Error>,
}

impl OnDisk {
    pub(crate) fn create(path: std::path::PathBuf) -> std::io::Result<OnDisk> {
        Ok(OnDisk { out: Writer::create(path)?, at: Vec::new(), error: None })
    }

    /// Write the next function's definitions.
    fn keep(&mut self, defs: &[DefRec]) {
        let span = self.out.put(defs).unwrap_or_else(|e| {
            self.error.get_or_insert(e.into());
            Span { offset: 0, len: 0 }
        });
        self.at.push(At::of(span, defs));
    }
}

/// The definitions being resolved on disk: read from the scan's records, and
/// written resolved to the model's.
struct Resolving {
    facts: Reader,
    disk: OnDisk,
}

impl Resolving {
    fn read(&mut self, spans: &[Span]) -> Vec<DefRec> {
        let mut defs = Vec::new();
        for span in spans {
            match self.facts.get(*span) {
                Ok(d) => defs.extend(d),
                Err(e) => {
                    self.disk.error.get_or_insert(e);
                }
            }
        }
        defs
    }

    fn keep(&mut self, mut defs: Vec<DefRec>, targets: Vec<Vec<Target>>) {
        for (d, t) in defs.iter_mut().zip(targets) {
            d.targets = t;
        }
        self.disk.keep(&defs);
    }
}

/// As [`model_add_scanned_py`]; JavaScript and TypeScript calls resolve by the
/// module system and what the source writes (see [`super::js_calls`]), which
/// need every file's scope and the repository's packages.
pub fn model_add_scanned_all(
    m: &mut Model,
    attached: Vec<(Iri, FunctionFacts)>,
    unattached: &std::collections::BTreeSet<(Grammar, String)>,
    modules: &super::go_calls::GoModules,
    py_files: &super::py_calls::PyFiles,
    js_files: &super::js_calls::JsFiles,
    rs_files: &super::rs_calls::RsFiles,
) {
    let attached = attached.into_iter().map(|(iri, f)| Attached::held(iri, f)).collect();
    add_scanned(m, attached, unattached, modules, py_files, js_files, rs_files, None);
}

/// As [`model_add_scanned_all`], each definition already written to `facts`
/// (by [`Attached::written`]). They are read back one function at a time,
/// resolved, and written to `disk` after what it holds already (C's, from
/// [`model_from_c_on_disk`]), where [`Model::defs`] reads them; `facts` is
/// removed.
#[allow(clippy::too_many_arguments)]
pub(crate) fn model_add_scanned_on_disk(
    m: &mut Model,
    attached: Vec<Attached>,
    facts: Reader,
    disk: OnDisk,
    unattached: &std::collections::BTreeSet<(Grammar, String)>,
    modules: &super::go_calls::GoModules,
    py_files: &super::py_calls::PyFiles,
    js_files: &super::js_calls::JsFiles,
    rs_files: &super::rs_calls::RsFiles,
) -> anyhow::Result<()> {
    // The functions written already are the last of the model's.
    let from = m.fns.len() - disk.at.len();
    let mut r = Resolving { facts, disk };
    add_scanned(m, attached, unattached, modules, py_files, js_files, rs_files, Some(&mut r));
    let Resolving { facts, disk: OnDisk { out, at, error } } = r;
    drop(facts);
    if let Some(e) = error {
        return Err(e.context("the definitions on disk"));
    }
    m.disk = Some(Store::new(out.finish()?, from, at));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
fn add_scanned(
    m: &mut Model,
    attached: Vec<Attached>,
    unattached: &std::collections::BTreeSet<(Grammar, String)>,
    modules: &super::go_calls::GoModules,
    py_files: &super::py_calls::PyFiles,
    js_files: &super::js_calls::JsFiles,
    rs_files: &super::rs_calls::RsFiles,
    mut disk: Option<&mut Resolving>,
) {
    crate::journal::begin("resolve calls");
    let unattached: std::collections::HashSet<(u8, &str)> = unattached
        .iter()
        .map(|(g, n)| (family(*g), n.as_str()))
        .collect();
    let first = m.fns.len();
    let mut go_at: HashMap<usize, GoAt> = HashMap::new();
    let mut py_at: HashMap<usize, super::py_scan::PyFnInfo> = HashMap::new();
    let mut js_at: HashMap<usize, super::js_scan::JsFnInfo> = HashMap::new();
    let mut rs_at: HashMap<usize, super::rs_scan::RsFnInfo> = HashMap::new();
    // Per function from `first`: the records of its definitions on disk, and the calls they make.
    let mut written: Vec<(Vec<Span>, usize)> = Vec::new();
    for a in attached {
        let Attached { iri, name, file, grammar, stands, def } = a;
        let at = m.add_head(iri, name, file, grammar);
        match def {
            Def::Held(d) => m.fns[at].defs.push(d),
            Def::Written { span, calls } => {
                if written.len() <= at - first {
                    written.resize_with(at - first + 1, Default::default);
                }
                written[at - first].0.push(span);
                written[at - first].1 += calls;
            }
        }
        match stands {
            Stands::Go(go) => {
                go_at.entry(at).or_insert(*go);
            }
            Stands::Py(py) => {
                py_at.entry(at).or_insert(*py);
            }
            Stands::Js(js) => {
                js_at.entry(at).or_insert(*js);
            }
            Stands::Rs(rs) => {
                rs_at.entry(at).or_insert(*rs);
            }
            Stands::Nowhere => {}
        }
    }
    let go_fns: Vec<super::go_calls::GoFn> = {
        let mut v: Vec<_> = go_at
            .into_iter()
            .map(|(idx, (scope, owner, locals, results))| super::go_calls::GoFn {
                idx,
                file: m.fns[idx].file.clone(),
                name: m.fns[idx].name.clone(),
                scope,
                owner,
                locals,
                results,
            })
            .collect();
        v.sort_by_key(|g| g.idx);
        v
    };
    let py_fns: Vec<super::py_calls::PyFn> = {
        let mut v: Vec<_> = py_at
            .into_iter()
            .map(|(idx, info)| super::py_calls::PyFn { idx, file: m.fns[idx].file.clone(), name: m.fns[idx].name.clone(), info })
            .collect();
        v.sort_by_key(|g| g.idx);
        v
    };
    let js_fns: Vec<super::js_calls::JsFn> = {
        let mut v: Vec<_> = js_at
            .into_iter()
            .map(|(idx, info)| super::js_calls::JsFn { idx, file: m.fns[idx].file.clone(), name: m.fns[idx].name.clone(), info })
            .collect();
        v.sort_by_key(|g| g.idx);
        v
    };
    let js_resolver = super::js_calls::JsResolver::new(&js_fns, js_files);
    let rs_fns: Vec<super::rs_calls::RsFn> = {
        let mut v: Vec<_> = rs_at
            .into_iter()
            .map(|(idx, info)| super::rs_calls::RsFn { idx, file: m.fns[idx].file.clone(), name: m.fns[idx].name.clone(), info })
            .collect();
        v.sort_by_key(|g| g.idx);
        v
    };
    let rs_resolver = super::rs_calls::RsResolver::new(&rs_fns, rs_files);
    let rs_by_idx: HashMap<usize, &super::rs_calls::RsFn> = rs_fns.iter().map(|g| (g.idx, g)).collect();
    let js_by_idx: HashMap<usize, &super::js_calls::JsFn> = js_fns.iter().map(|g| (g.idx, g)).collect();
    let py_resolver = super::py_calls::PyResolver::new(&py_fns, py_files);
    let py_by_idx: HashMap<usize, &super::py_calls::PyFn> = py_fns.iter().map(|g| (g.idx, g)).collect();
    let go_resolver = super::go_calls::Resolver::new(&go_fns, modules);
    let go_by_idx: HashMap<usize, &super::go_calls::GoFn> = go_fns.iter().map(|g| (g.idx, g)).collect();
    let mut by_name: HashMap<(u8, &str), Vec<usize>> = HashMap::new();
    for (i, f) in m.fns.iter().enumerate().skip(first) {
        by_name
            .entry((family(f.grammar), f.name.as_str()))
            .or_default()
            .push(i);
    }
    // What is about to be resolved, per language: the journal's first answer to
    // "why is this slow".
    let calls_of = |k: usize| m.fns[first + k].defs.iter().map(|d| d.tier_a.calls.len()).sum::<usize>() + written.get(k).map_or(0, |w| w.1);
    let mut per_language: std::collections::BTreeMap<&str, (usize, usize)> = std::collections::BTreeMap::new();
    for (k, f) in m.fns[first..].iter().enumerate() {
        let e = per_language.entry(f.grammar.name()).or_default();
        e.0 += 1;
        e.1 += calls_of(k);
    }
    let (all_fns, all_calls) = per_language.values().fold((0, 0), |(a, b), (f, c)| (a + f, b + c));
    crate::journal::line(&format!(
        "resolve calls: {}, {} ({})",
        crate::journal::count(all_fns, "function"),
        crate::journal::count(all_calls, "call"),
        per_language
            .iter()
            .map(|(l, (f, c))| format!("{l} {} {}", crate::journal::count(*f, "function"), crate::journal::count(*c, "call")))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    let mut progress = crate::journal::Progress::new(all_fns);
    let resolved: Vec<Vec<Vec<Target>>> = m.fns[first..]
        .iter()
        .enumerate()
        .map(|(k, f)| {
            progress.start(&f.file, &f.name, f.grammar.name(), calls_of(k));
            let started = crate::clock::Instant::now();
            let go_caller = go_by_idx.get(&(first + k)).copied();
            let py_caller = py_by_idx.get(&(first + k)).copied();
            let js_caller = js_by_idx.get(&(first + k)).copied();
            let rs_caller = rs_by_idx.get(&(first + k)).copied();
            // On disk, the function's definitions are read for its calls, and written with their targets.
            let on_disk = disk.as_deref_mut().zip(written.get(k));
            let defs: Cow<'_, [DefRec]> = match on_disk {
                Some((r, (spans, _))) => Cow::Owned(r.read(spans)),
                None => Cow::Borrowed(&f.defs),
            };
            let targets: Vec<Vec<Target>> = defs
                .iter()
                .map(|d| {
                    d.tier_a
                        .calls
                        .iter()
                        .map(|c| match c.kind {
                            _ if py_caller.is_some() => {
                                let t = py_resolver.resolve(py_caller.unwrap(), c);
                                match t {
                                    Target::External(_)
                                        if unattached.contains(&(family(f.grammar), c.callee.as_str())) =>
                                    {
                                        Target::Unattached(c.callee.clone())
                                    }
                                    t => t,
                                }
                            }
                            _ if rs_caller.is_some() => {
                                let t = rs_resolver.resolve(rs_caller.unwrap(), c);
                                match t {
                                    Target::External(_)
                                        if unattached.contains(&(family(f.grammar), c.callee.as_str())) =>
                                    {
                                        Target::Unattached(c.callee.clone())
                                    }
                                    t => t,
                                }
                            }
                            _ if js_caller.is_some() => {
                                let t = js_resolver.resolve(js_caller.unwrap(), c);
                                match t {
                                    Target::External(_)
                                        if unattached.contains(&(family(f.grammar), c.callee.as_str())) =>
                                    {
                                        Target::Unattached(c.callee.clone())
                                    }
                                    t => t,
                                }
                            }
                            _ if go_caller.is_some() => {
                                let t = go_resolver.resolve(go_caller.unwrap(), c);
                                // A name the scan saw defined but could not attach
                                // is not "nothing": its cost is unknown.
                                match t {
                                    Target::External(_)
                                        if unattached.contains(&(family(f.grammar), c.callee.as_str())) =>
                                    {
                                        Target::Unattached(c.callee.clone())
                                    }
                                    t => t,
                                }
                            }
                            // `x in y` dispatches to a repository `__contains__` as
                            // much as a method call does.
                            CallKind::Direct | CallKind::Method | CallKind::Operator => {
                                let key = (family(f.grammar), c.callee.as_str());
                                if unattached.contains(&key) {
                                    return Target::Unattached(c.callee.clone());
                                }
                                match by_name.get(&key) {
                                    Some(v) if v.len() == 1 => Target::Repo(v[0]),
                                    Some(v) => Target::Ambiguous(v.clone()),
                                    None => Target::External(c.callee.clone()),
                                }
                            }
                            CallKind::Macro => Target::External(c.callee.clone()),
                            CallKind::Indirect => Target::Indirect,
                        })
                        .collect()
                })
                .collect();
            progress.step(&f.file, &f.name, f.grammar.name(), calls_of(k), started.elapsed());
            match disk.as_deref_mut() {
                Some(r) if written.get(k).is_some() => {
                    r.keep(defs.into_owned(), targets);
                    Vec::new()
                }
                _ => targets,
            }
        })
        .collect();
    progress.finish();
    for (f, defs) in m.fns[first..].iter_mut().zip(resolved) {
        for (d, targets) in f.defs.iter_mut().zip(defs) {
            d.targets = targets;
        }
    }
    crate::journal::end("resolve calls");
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::complexity::scan::scan_file;

    /// The C model reads calls as `code:calls` does: certain or candidates,
    /// never the nearest of two definitions (`cx:calls`'s guess).
    #[test]
    fn c_model_resolves_like_code_calls() {
        use crate::lang_c::{extract, new_parser, rdf as crdf};
        let files = vec![
            extract(&mut new_parser(), "a/x.c", "int run(void) { return twice() + once(); }\n", None),
            extract(&mut new_parser(), "a/z.c", "int twice(void) { return 1; }\nint once(void) { return 1; }\n", None),
            extract(&mut new_parser(), "b/z.c", "int twice(void) { return 2; }\n", None),
        ];
        let ix = crdf::index("p", &files);
        let m = model_from_c("p", &files, &ix);
        let run = m.index_of(crdf::fn_iri("p", "a/x.c", "run").as_str()).unwrap();
        let near = m.index_of(crdf::fn_iri("p", "a/z.c", "twice").as_str()).unwrap();
        let far = m.index_of(crdf::fn_iri("p", "b/z.c", "twice").as_str()).unwrap();
        let once = m.index_of(crdf::fn_iri("p", "a/z.c", "once").as_str()).unwrap();
        let mut both = vec![near, far];
        both.sort();
        assert_eq!(m.fns[run].defs[0].targets, vec![Target::Ambiguous(both), Target::Repo(once)]);
    }

    #[test]
    fn c_model_merges_ifdef_alternatives() {
        use crate::lang_c::{extract, new_parser, rdf as crdf};
        let files = vec![
            extract(&mut new_parser(), "m.h", "#define M(x) (x)\n", None),
            extract(
                &mut new_parser(),
                "a.c",
                "#include \"m.h\"\n#ifdef A\nint f(int x) { return g(M(x)) + printf(\"\"); }\n#else\nint f(int x) { return 0; }\n#endif\nint g(int y) { void (*fp)(void) = 0; (*fp)(); return y; }\nint apply(int (*cmp)(int), int x) { return cmp(x); }\n",
                None,
            ),
        ];
        let ix = crdf::index("p", &files);
        let m = model_from_c("p", &files, &ix);
        let f = m.index_of(crdf::fn_iri("p", "a.c", "f").as_str()).unwrap();
        let g = m.index_of(crdf::fn_iri("p", "a.c", "g").as_str()).unwrap();
        assert_eq!(m.fns[f].defs.len(), 2, "two #ifdef alternatives, one IRI");
        let first = m.fns[f]
            .defs
            .iter()
            .find(|d| !d.targets.is_empty())
            .unwrap();
        let by_callee: HashMap<&str, &Target> = first
            .tier_a
            .calls
            .iter()
            .map(|c| c.callee.as_str())
            .zip(&first.targets)
            .collect();
        assert_eq!(by_callee["g"], &Target::Repo(g));
        assert!(matches!(by_callee["M"], Target::Macro(v) if v.len() == 1));
        assert_eq!(by_callee["printf"], &Target::External("printf".into()));
        assert_eq!(m.fns[g].defs[0].targets, vec![Target::Indirect]);
        let apply = m
            .index_of(crdf::fn_iri("p", "a.c", "apply").as_str())
            .unwrap();
        assert_eq!(
            m.fns[apply].defs[0].targets,
            vec![Target::Indirect],
            "a call through a parameter is indirect"
        );
    }

    #[test]
    fn scanned_model_resolves_by_unique_name_per_family() {
        // A function that comes without its language's scope (every scanned
        // language has a resolver now) resolves a call by the one function of
        // that name.
        let a = "fn a(xs: &mut Vec<i32>) -> i32 {\n    b();\n    c();\n    xs.append(1);\n    a(xs)\n}\n";
        let b = "fn b() -> i32 { 1 }\nfn c() -> i32 { 2 }\n";
        let b2 = "fn c() -> i32 { 3 }\n";
        let mut attached = Vec::new();
        for (file, src) in [("a.rs", a), ("b.rs", b), ("b2.rs", b2)] {
            for mut f in scan_file(file, src.as_bytes(), Grammar::Rust).0 {
                f.rs = None;
                attached.push((Iri::new(format!("urn:t:{file}/{}", f.name)), f));
            }
        }
        let mut m = Model::default();
        model_add_scanned(&mut m, attached);
        let a = m.index_of("urn:t:a.rs/a").unwrap();
        let b = m.index_of("urn:t:b.rs/b").unwrap();
        let d = &m.fns[a].defs[0];
        let by: HashMap<&str, &Target> = d
            .tier_a
            .calls
            .iter()
            .map(|c| c.callee.as_str())
            .zip(&d.targets)
            .collect();
        assert_eq!(by["b"], &Target::Repo(b));
        assert!(matches!(by["c"], Target::Ambiguous(v) if v.len() == 2));
        assert_eq!(by["append"], &Target::External("append".into()));
        assert_eq!(
            by["a"],
            &Target::Repo(a),
            "self-recursion resolves to itself"
        );
    }

    /// Python functions as the scan attaches them: two definitions under one IRI, a stub, a generator, calls
    /// between them.
    fn python_attached() -> Vec<(Iri, FunctionFacts)> {
        let a = "def stub():\n    ...\n\ndef gen():\n    yield helper([1])\n\ndef helper(xs):\n    for x in xs:\n        stub()\n    return gen()\n\ndef helper(xs):\n    return 0\n";
        let b = "from a import helper\n\ndef other():\n    return helper([2])\n";
        let mut attached = Vec::new();
        for (file, src) in [("a.py", a), ("b.py", b)] {
            for f in scan_file(file, src.as_bytes(), Grammar::Python).0 {
                attached.push((Iri::new(format!("urn:t:{file}/{}", f.name)), f));
            }
        }
        attached
    }

    fn on_disk(dir: &std::path::Path, attached: Vec<(Iri, FunctionFacts)>) -> (Vec<Attached>, Reader) {
        let mut w = Writer::create(dir.join("facts.records")).unwrap();
        let on: Vec<Attached> = attached.into_iter().map(|(iri, f)| Attached::written(iri, f, &mut w).unwrap()).collect();
        (on, w.finish().unwrap())
    }

    #[test]
    fn a_model_on_disk_is_the_model_in_memory() {
        let none = std::collections::BTreeSet::new();
        let (go, py, js, rs) = (super::super::go_calls::GoModules::default(), super::super::py_calls::PyFiles::default(), super::super::js_calls::JsFiles::default(), super::super::rs_calls::RsFiles::default());
        let mut held = Model::default();
        model_add_scanned_all(&mut held, python_attached(), &none, &go, &py, &js, &rs);
        let dir = tempfile::tempdir().unwrap();
        let mut disk = Model::default();
        let (on, facts) = on_disk(dir.path(), python_attached());
        let records = OnDisk::create(dir.path().join("model.records")).unwrap();
        model_add_scanned_on_disk(&mut disk, on, facts, records, &none, &go, &py, &js, &rs).unwrap();
        assert!(!dir.path().join("facts.records").exists(), "the scan's records are removed once resolved");
        assert_eq!(held.fns.len(), 4);
        let helper = held.index_of("urn:t:a.py/helper").unwrap();
        assert_eq!(held.def_count(helper), 2, "two definitions, one IRI");
        let stub = held.index_of("urn:t:a.py/stub").unwrap();
        let gen = held.index_of("urn:t:a.py/gen").unwrap();
        assert!(held.all_stub(stub) && !held.all_stub(helper));
        assert!(held.any_deferred(gen) && !held.any_deferred(stub));
        assert!(held.defs(helper)[0].targets.contains(&Target::Repo(stub)), "{:?}", held.defs(helper));
        for i in 0..held.fns.len() {
            assert_eq!(disk.fns[i].iri, held.fns[i].iri);
            assert!(disk.fns[i].defs.is_empty(), "nothing is held of a function on disk");
            assert_eq!(format!("{:?}", disk.defs(i)), format!("{:?}", held.defs(i)));
            assert_eq!(
                (disk.def_count(i), disk.all_stub(i), disk.any_deferred(i)),
                (held.def_count(i), held.all_stub(i), held.any_deferred(i))
            );
        }
        assert!(disk.disk_error().is_ok() && held.disk_error().is_ok());
        // C's functions come from C's own model: one handed here brings nothing for a resolver.
        let (iri, mut c) = python_attached().remove(0);
        c.grammar = Grammar::C;
        assert!(matches!(Attached::held(iri, c).stands, Stands::Nowhere));
        // A definition that cannot be read is given as none, and the model says so.
        disk.disk.as_mut().unwrap().at[gen].span.offset += 1 << 20;
        assert!(disk.defs(gen).is_empty());
        assert_eq!(disk.disk_error().unwrap_err().to_string(), "the definitions on disk: failed to fill whole buffer");
        drop(disk);
        assert!(!dir.path().join("model.records").exists(), "the model's records go with it");
    }

    #[test]
    fn a_definition_that_cannot_be_read_or_written_fails_the_build() {
        let none = std::collections::BTreeSet::new();
        let (go, py, js, rs) = (super::super::go_calls::GoModules::default(), super::super::py_calls::PyFiles::default(), super::super::js_calls::JsFiles::default(), super::super::rs_calls::RsFiles::default());
        let dir = tempfile::tempdir().unwrap();
        // Read from another file than the one written.
        let mut m = Model::default();
        let (on, _) = on_disk(dir.path(), python_attached());
        let empty = Writer::create(dir.path().join("empty.records")).unwrap().finish().unwrap();
        let records = OnDisk::create(dir.path().join("model.records")).unwrap();
        let e = model_add_scanned_on_disk(&mut m, on, empty, records, &none, &go, &py, &js, &rs).unwrap_err();
        assert_eq!(format!("{e:#}"), "the definitions on disk: failed to fill whole buffer");
        // Written where no write can go.
        let mut m = Model::default();
        let (on, facts) = on_disk(dir.path(), python_attached());
        let disk = OnDisk { out: Writer::failing(dir.path().join("read-only.records")).unwrap(), at: Vec::new(), error: None };
        let mut r = Resolving { facts, disk };
        add_scanned(&mut m, on, &none, &go, &py, &js, &rs, Some(&mut r));
        assert_eq!(r.disk.at.len(), 4, "each function keeps its place");
        assert!(r.disk.error.is_some());
    }

    /// C's functions on disk are C's model in memory: the same functions, in
    /// the same order, with the same definitions and targets; and the scanned
    /// functions written after them are numbered as in memory.
    #[test]
    fn a_c_model_on_disk_is_the_c_model_in_memory() {
        use crate::lang_c::{extract, new_parser, rdf as crdf};
        let x = "#ifdef A\nint run(int (*cb)(void)) { return twice() + cb(); }\n#else\nint run(int (*cb)(void)) { return once() + MAC(1); }\n#endif\n#define MAC(x) ((x) + 1)\nstatic int sum(int n) { int t = 0; for (int i = 0; i < n; i++) t += i; return t; }\n";
        let files = vec![
            extract(&mut new_parser(), "a/x.c", x, None),
            extract(&mut new_parser(), "a/z.c", "int twice(void) { return 1; }\nint once(void) { return sum(2); }\n", None),
            extract(&mut new_parser(), "b/z.c", "int twice(void) { return 2; }\n", None),
        ];
        let ix = crdf::index("p", &files);
        let none = std::collections::BTreeSet::new();
        let (go, py, js, rs) = (super::super::go_calls::GoModules::default(), super::super::py_calls::PyFiles::default(), super::super::js_calls::JsFiles::default(), super::super::rs_calls::RsFiles::default());
        let mut held = model_from_c("p", &files, &ix);
        model_add_scanned_all(&mut held, python_attached(), &none, &go, &py, &js, &rs);
        let dir = tempfile::tempdir().unwrap();
        let mut records = OnDisk::create(dir.path().join("model.records")).unwrap();
        let mut disk = model_from_c_on_disk("p", &files, std::sync::Arc::new(crdf::CCalls::new("p", &files, &ix)), &mut records);
        assert_eq!(records.at.len(), disk.fns.len(), "every C function is written");
        let (on, facts) = on_disk(dir.path(), python_attached());
        model_add_scanned_on_disk(&mut disk, on, facts, records, &none, &go, &py, &js, &rs).unwrap();
        assert_eq!(disk.disk.as_ref().unwrap().from, 0, "the store holds every function's definitions");
        let run = held.index_of(crdf::fn_iri("p", "a/x.c", "run").as_str()).unwrap();
        assert_eq!(held.def_count(run), 2, "two #ifdef alternatives, one function");
        let run_defs = held.defs(run);
        let targets: Vec<&Target> = run_defs.iter().flat_map(|d| d.targets.iter()).collect();
        assert!(targets.contains(&&Target::Indirect), "{targets:?}");
        assert!(targets.iter().any(|t| matches!(t, Target::Ambiguous(v) if v.len() == 2)), "{targets:?}");
        assert!(targets.iter().any(|t| matches!(t, Target::Macro(_))), "{targets:?}");
        assert_eq!(held.fns.len(), 9);
        for i in 0..held.fns.len() {
            let (a, b) = (&disk.fns[i], &held.fns[i]);
            assert_eq!((&a.iri, &a.name, &a.file, a.grammar), (&b.iri, &b.name, &b.file, b.grammar));
            assert!(a.defs.is_empty(), "nothing is held of a function on disk");
            assert_eq!(format!("{:?}", disk.defs(i)), format!("{:?}", held.defs(i)));
            assert_eq!(
                (disk.def_count(i), disk.all_stub(i), disk.any_deferred(i)),
                (held.def_count(i), held.all_stub(i), held.any_deferred(i))
            );
        }
        assert!(disk.c_calls.is_some() && disk.disk_error().is_ok());
    }
}
