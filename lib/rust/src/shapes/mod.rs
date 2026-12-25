//! # Shapes
//!
//! SHACL shapes checked inside ontosys: a build's graph against the shapes
//! ontosys ships ([`SHIPPED`]), or any data against any shapes.
//!
//! The checker is laid out as rudof's is inside: the shapes graph read into a
//! closed form (a shape, its path, its targets and a closed list of
//! components), then an engine that walks each shape on the nodes it targets,
//! then a report. The exact work is fastwsp's: `sh:pattern` by its
//! derivative automata (PATTERN-DERIVATIVE), the range components by its
//! exact integers and fractions (WIDE-INTEGER, WIDE-RATIONAL), the classes
//! behind `sh:class` and `sh:targetClass` by its Horn closure, each closure
//! held to its separate check (INFER-HORN), and the report's digest by its
//! SHA-256 (LEDGER).
//!
//! **Three answers, never folded.** SHACL reads the data as closed: a checker
//! that skipped what it cannot read would pass what it never checked. So a
//! constraint, path, target, flag or datatype not evaluated here is listed as
//! **unevaluated**, with why, and the report [conforms](Verdict::Conforms)
//! only with no result and nothing unevaluated. Its W3C form says
//! `sh:conforms false` whenever anything is unevaluated. A term that is not
//! one more constraint and could change any result (an `sh:` term not known
//! here) leaves its whole shape unevaluated, and an
//! `sh:entailment` not supported leaves every shape so.
//!
//! **Node expressions** (SHACL 1.2 Node Expressions) are read with the
//! shapes and evaluated on the data: at `sh:values`, `sh:defaultValue`,
//! `sh:targetNode`, `sh:deactivated`, `sh:expression` and
//! `sh:nodeByExpression`, and alone by [`evaluate`]. The library's functions
//! and custom ones are evaluated; SPARQL's (`sparql:`) are not, and are
//! unevaluated. An evaluation has three outcomes, never folded: its output
//! nodes, SHACL's evaluation failure, or not evaluated here.
//!
//! ```
//! use ontosys::shapes::{validate, Data, Shapes, Verdict};
//! let shapes = Shapes::read_turtle(&["@prefix sh: <http://www.w3.org/ns/shacl#> .
//!     <http://e/S> sh:targetNode <http://e/a> ; sh:property [ sh:path <http://e/p> ; sh:minCount 1 ] ."]).unwrap();
//! let data = Data::read_ntriples(&["<http://e/a> <http://e/q> <http://e/b> .\n"]).unwrap();
//! let report = validate(&shapes, &data);
//! assert_eq!(report.verdict(), Verdict::Violated);
//! assert_eq!(report.results()[0].component, "http://www.w3.org/ns/shacl#MinCountConstraintComponent");
//! ```

mod engine;
mod eval;
mod expr;
mod graph;
mod ir;
mod number;
mod regex;
mod time;
mod unicode;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_expr;

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::str::FromStr;

use oxigraph::io::RdfFormat;
use oxigraph::model::{Literal, Term};

use eval::{Scope, Stop};
use expr::Expr;
use graph::Graph;
use ir::Path;

/// The SHACL namespace.
pub const SH: &str = "http://www.w3.org/ns/shacl#";
pub(crate) const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
pub(crate) const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";

/// The shapes ontosys ships, in `ontology/code.ttl` with the vocabulary they
/// check: a build's `graph.nt` and `complexity.nt` conform to them.
pub const SHIPPED: &str = include_str!("../../ontology/code.ttl");

/// The fastwsp capabilities the checker rests on, by their codes in fastwsp's
/// registry.
pub const FASTWSP_CAPABILITIES: [&str; 5] = ["PATTERN-DERIVATIVE", "WIDE-INTEGER", "WIDE-RATIONAL", "INFER-HORN", "LEDGER-HASH-CHAIN"];

/// The most atom occurrences fastwsp's Horn rules may hold (INFER-HORN refuses
/// past it): each `rdfs:subClassOf` triple of the data is a rule of two.
pub const MAX_RULE_OCCURRENCES: usize = 1 << 24;

/// A shapes graph, read.
#[derive(Debug)]
pub struct Shapes {
    /// Its shapes, why none is evaluated where the graph forbids it, and its
    /// custom node expression functions.
    compiled: ir::Compiled,
    /// The shapes graph, for the shapes the data names by `sh:shape` and the
    /// node expressions [`evaluate`] reads.
    graph: Graph,
}

impl Shapes {
    /// The shapes of one or more Turtle texts, read as one graph.
    pub fn read_turtle(texts: &[&str]) -> anyhow::Result<Shapes> {
        let texts: Vec<(&str, RdfFormat)> = texts.iter().map(|t| (*t, RdfFormat::Turtle)).collect();
        let graph = Graph::read(&texts)?;
        Ok(Shapes { compiled: ir::compile(&graph), graph })
    }

    /// The shapes ontosys ships ([`SHIPPED`]).
    pub fn shipped() -> Shapes {
        Shapes::read_turtle(&[SHIPPED]).expect("the shipped shapes read")
    }

    /// How many shapes, nested ones included.
    pub fn len(&self) -> usize {
        self.compiled.shapes.len()
    }

    /// Whether there are no shapes.
    pub fn is_empty(&self) -> bool {
        self.compiled.shapes.is_empty()
    }
}

/// A data graph, read.
#[derive(Debug)]
pub struct Data {
    graph: Graph,
}

impl Data {
    /// The triples of one or more N-Triples texts, as one graph.
    pub fn read_ntriples(texts: &[&str]) -> anyhow::Result<Data> {
        let texts: Vec<(&str, RdfFormat)> = texts.iter().map(|t| (*t, RdfFormat::NTriples)).collect();
        Ok(Data { graph: Graph::read(&texts)? })
    }

    /// The triples of one or more Turtle texts, as one graph.
    pub fn read_turtle(texts: &[&str]) -> anyhow::Result<Data> {
        let texts: Vec<(&str, RdfFormat)> = texts.iter().map(|t| (*t, RdfFormat::Turtle)).collect();
        Ok(Data { graph: Graph::read(&texts)? })
    }

    /// How many different triples.
    pub fn triples(&self) -> usize {
        self.graph.triples()
    }
}

/// The severities whose results break conformance: SHACL 1.2's default
/// conformance-disallow set. A result of another severity (`sh:Debug`,
/// `sh:Trace`, or a shapes graph's own) is reported, and does not.
pub const DISALLOWED: [&str; 3] = ["http://www.w3.org/ns/shacl#Violation", "http://www.w3.org/ns/shacl#Warning", "http://www.w3.org/ns/shacl#Info"];

/// What a check found, as a whole.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// No result of a disallowed severity ([`DISALLOWED`], or the caller's
    /// set), and nothing unevaluated.
    Conforms,
    /// At least one result of a disallowed severity.
    Violated,
    /// No result of a disallowed severity, but something was not evaluated:
    /// not a pass.
    Unevaluated,
}

impl Verdict {
    /// `conforms`, `violated` or `unevaluated`.
    pub fn name(self) -> &'static str {
        match self {
            Verdict::Conforms => "conforms",
            Verdict::Violated => "violated",
            Verdict::Unevaluated => "unevaluated",
        }
    }
}

/// One validation result (`sh:ValidationResult`). Terms are written as
/// N-Triples writes them.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Finding {
    pub focus: String,
    /// The shape's path in SPARQL's property-path syntax: `<p>`, `^<p>` for
    /// the inverse of `p`, `<p>/<q>`, `(<p>|<q>)*`, every part that is not one
    /// predicate in brackets.
    pub path: Option<String>,
    pub value: Option<String>,
    /// The constraint component's IRI.
    pub component: String,
    /// The source shape's name: its IRI, or where a blank one hangs.
    pub shape: String,
    /// The severity's IRI.
    pub severity: String,
    /// The shape's `sh:message` texts.
    pub messages: Vec<String>,
    /// The source shape as a report names it.
    source: String,
    /// The messages as literals.
    message_terms: Vec<String>,
    /// The path, for the report's `sh:resultPath`.
    path_rdf: Option<Path>,
}

/// A check not made, and why.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Unevaluated {
    /// The focus node, unless the shape's targets were what went unread.
    pub focus: Option<String>,
    pub shape: String,
    /// The component left unevaluated, when one was.
    pub component: Option<String>,
    pub reason: String,
    source: String,
}

/// What [`validate`] found.
#[derive(Debug, Clone)]
pub struct Report {
    /// Shapes read, nested ones included.
    pub shapes: usize,
    /// Triples in the data.
    pub triples: usize,
    /// Focus nodes checked against the shapes that target them.
    pub checks: usize,
    /// Class closures fastwsp computed and held to its separate check.
    pub closures: usize,
    results: Vec<Finding>,
    unevaluated: Vec<Unevaluated>,
    /// The severities whose results break conformance.
    disallowed: BTreeSet<String>,
}

/// Every shape on every node it targets.
pub fn validate(shapes: &Shapes, data: &Data) -> Report {
    validate_within(shapes, data, MAX_RULE_OCCURRENCES, &DISALLOWED)
}

/// [`validate`], with the caller's conformance-disallow set in place of
/// SHACL 1.2's default: the severities (IRIs) whose results break
/// conformance, in the report and in every nested check (`sh:node`,
/// `sh:not`, conditions and the rest). The report names the set by
/// `sh:conformanceDisallows` when it is not the default. An empty set is
/// refused: a report that names none means the default.
pub fn validate_disallowing(shapes: &Shapes, data: &Data, disallowed: &[&str]) -> anyhow::Result<Report> {
    if disallowed.is_empty() {
        anyhow::bail!("a conformance-disallow set needs at least one severity: a report that names none means the default set");
    }
    Ok(validate_within(shapes, data, MAX_RULE_OCCURRENCES, disallowed))
}

/// [`validate`], with the class rules held to `limit` atom occurrences and
/// the severities `disallowed` breaking conformance.
pub(crate) fn validate_within(shapes: &Shapes, data: &Data, limit: usize, disallowed: &[&str]) -> Report {
    let disallowed: BTreeSet<String> = disallowed.iter().map(|d| d.to_string()).collect();
    let (compiled, shapes_graph) = (&shapes.compiled, &shapes.graph);
    if !compiled.refusals.is_empty() {
        let unevaluated = compiled
            .refusals
            .iter()
            .map(|reason| Unevaluated { focus: None, shape: "(the shapes graph)".to_string(), component: None, reason: reason.clone(), source: String::new() })
            .collect();
        return Report { shapes: shapes.len(), triples: data.triples(), checks: 0, closures: 0, results: Vec::new(), unevaluated, disallowed };
    }
    let mut engine = engine::Engine::new(&compiled.shapes, &compiled.functions, &data.graph, limit, &disallowed);
    let mut sink = engine::Sink::default();
    engine.run(&mut sink);
    let source = |si: usize| match &compiled.shapes[si].node {
        Term::NamedNode(n) => format!("<{}>", n.as_str()),
        _ => format!("_:shShape{si}"),
    };
    let mut results: Vec<Finding> = sink
        .found
        .into_iter()
        .map(|f| {
            let s = &compiled.shapes[f.shape];
            let path = match f.path {
                Some(p) => Some(Path::Predicate(p)),
                None => s.path.as_ref().and_then(|p| p.as_ref().ok()).cloned(),
            };
            Finding {
                focus: f.focus.to_string(),
                path: path.as_ref().map(Path::text),
                path_rdf: path,
                value: f.value.map(|v| v.to_string()),
                component: f.component,
                shape: s.name.clone(),
                severity: s.severity.as_str().to_string(),
                messages: s.messages.iter().map(|m| if let Term::Literal(l) = m { l.value().to_string() } else { m.to_string() }).collect(),
                source: source(f.shape),
                message_terms: s.messages.iter().map(|m| m.to_string()).collect(),
            }
        })
        .collect();
    // one result for each constraint and each route to it, as SHACL counts
    results.sort();
    let mut unevaluated: Vec<Unevaluated> = sink
        .unread
        .into_iter()
        .map(|u| Unevaluated {
            focus: u.focus.map(|f| f.to_string()),
            shape: compiled.shapes[u.shape].name.clone(),
            component: u.component,
            reason: u.reason,
            source: source(u.shape),
        })
        .collect();
    unevaluated.extend(unread_shape_names(compiled, shapes_graph, data));
    unevaluated.sort();
    unevaluated.dedup();
    let (checks, closures) = (engine.checks, engine.closures);
    Report { shapes: shapes.len(), triples: data.triples(), checks, closures, results, unevaluated, disallowed }
}

/// The nodes the data names by `sh:shape` a shape that was not read: the
/// value is not an IRI, or names a node the shapes graph says something about
/// in SHACL's terms without it being read as a shape. A value the shapes
/// graph says nothing about is no shape, and so no target.
fn unread_shape_names(compiled: &ir::Compiled, sg: &Graph, data: &Data) -> Vec<Unevaluated> {
    let g = &data.graph;
    let Some(p) = g.iri(&format!("{SH}shape")) else { return Vec::new() };
    let read: std::collections::HashSet<&Term> = compiled.shapes.iter().map(|s| &s.node).collect();
    let mut out = Vec::new();
    for &[_, o, n] in g.with_predicate(p) {
        let (named, focus) = (g.term(o), g.term(n).to_string());
        let reason = match named {
            Term::NamedNode(_) if read.contains(named) => continue,
            Term::NamedNode(_) => {
                let says = sg.id(named).is_some_and(|s| sg.about(s).iter().any(|t| matches!(sg.term(t[1]), Term::NamedNode(x) if x.as_str().starts_with(SH))));
                if !says {
                    continue;
                }
                format!("sh:shape names {named}, which was not read as a shape")
            }
            _ => format!("a sh:shape value is not an IRI: {named}"),
        };
        out.push(Unevaluated { focus: Some(focus), shape: named.to_string(), component: None, reason, source: String::new() });
    }
    out
}

/// What a node expression evaluated to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Evaluation {
    /// Its output nodes, in order, as N-Triples writes them.
    Nodes(Vec<String>),
    /// SHACL's evaluation failure, with why.
    Failure(String),
    /// Not evaluated here, with why.
    Unevaluated(String),
}

/// The output nodes of the node expression `expression` of the shapes graph,
/// with `data` as the focus graph, as SHACL 1.2 Node Expressions' `evalExpr`
/// gives them: on `focus`, or on no focus node, with `scope`'s nodes for
/// `shnex:var`. Terms are given as N-Triples writes them, a blank node by the
/// label the shapes text gives it (so a text in N-Triples keeps its labels).
/// A term that does not read is an error.
///
/// ```
/// use ontosys::shapes::{evaluate, Data, Evaluation, Shapes};
/// let shapes = Shapes::read_turtle(&["_:e <http://www.w3.org/ns/shacl-node-expr#count> _:l .
///     _:l <http://www.w3.org/1999/02/22-rdf-syntax-ns#first> <http://e/a> .
///     _:l <http://www.w3.org/1999/02/22-rdf-syntax-ns#rest> <http://www.w3.org/1999/02/22-rdf-syntax-ns#nil> ."]).unwrap();
/// let data = Data::read_ntriples(&[]).unwrap();
/// let count = evaluate(&shapes, &data, "_:e", None, &[]).unwrap();
/// assert_eq!(count, Evaluation::Nodes(vec!["\"1\"^^<http://www.w3.org/2001/XMLSchema#integer>".to_string()]));
/// ```
pub fn evaluate(shapes: &Shapes, data: &Data, expression: &str, focus: Option<&str>, scope: &[(&str, &str)]) -> anyhow::Result<Evaluation> {
    let term = |t: &str| Term::from_str(t).map_err(|e| anyhow::anyhow!("{t} is not a term as N-Triples writes one: {e}"));
    let at = term(expression)?;
    let focus = focus.map(term).transpose()?;
    let scope: Vec<(&str, Term)> = scope.iter().map(|(k, v)| term(v).map(|v| (*k, v))).collect::<anyhow::Result<_>>()?;
    if !shapes.compiled.refusals.is_empty() {
        return Ok(Evaluation::Unevaluated(shapes.compiled.refusals.join("; ")));
    }
    let mut compiled = shapes.compiled.clone();
    let e = match (shapes.graph.id(&at), &at) {
        (Some(n), _) => ir::compile_expression(&shapes.graph, &mut compiled, n),
        // a blank node the shapes graph says nothing of is the empty expression
        (None, Term::BlankNode(_)) => Expr::Empty,
        (None, _) => Expr::Constant(at),
    };
    let disallowed: BTreeSet<String> = DISALLOWED.iter().map(|d| d.to_string()).collect();
    let mut engine = engine::Engine::new(&compiled.shapes, &compiled.functions, &data.graph, MAX_RULE_OCCURRENCES, &disallowed);
    let focus = focus.map(|f| engine.id(&f));
    let vars = scope.iter().map(|(k, v)| (k.to_string(), engine.id(v))).collect();
    Ok(match engine.eval(&e, focus, &Scope { vars, args: Vec::new() }) {
        Ok(nodes) => Evaluation::Nodes(nodes.into_iter().map(|n| engine.term(n).to_string()).collect()),
        Err(Stop::Failure(why)) => Evaluation::Failure(why),
        Err(Stop::Unread(why)) => Evaluation::Unevaluated(why),
    })
}

/// A path as RDF, in SHACL's own syntax: a predicate as itself, anything else
/// as blank nodes named `_:shPath<result>_<n>`, their triples into `out`.
fn path_rdf(p: &Path, result: usize, out: &mut Vec<[String; 3]>) -> String {
    let node = |out: &Vec<[String; 3]>| format!("_:shPath{result}_{}", out.len() + 1);
    let one = |key: &str, inner: &Path, out: &mut Vec<[String; 3]>| {
        let at = node(out);
        out.push([at.clone(), format!("<{SH}{key}>"), String::new()]);
        let slot = out.len() - 1;
        out[slot][2] = path_rdf(inner, result, out);
        at
    };
    let list = |ps: &[Path], out: &mut Vec<[String; 3]>| {
        let mut head = format!("<{RDF}nil>");
        for p in ps.iter().rev() {
            let at = node(out);
            out.push([at.clone(), format!("<{RDF}rest>"), head]);
            out.push([at.clone(), format!("<{RDF}first>"), String::new()]);
            let slot = out.len() - 1;
            out[slot][2] = path_rdf(p, result, out);
            head = at;
        }
        head
    };
    match p {
        Path::Predicate(x) => format!("<{}>", x.as_str()),
        Path::Inverse(x) => one("inversePath", x, out),
        Path::ZeroOrMore(x) => one("zeroOrMorePath", x, out),
        Path::OneOrMore(x) => one("oneOrMorePath", x, out),
        Path::ZeroOrOne(x) => one("zeroOrOnePath", x, out),
        Path::Sequence(ps) => list(ps, out),
        Path::Alternative(ps) => {
            let at = node(out);
            out.push([at.clone(), format!("<{SH}alternativePath>"), String::new()]);
            let slot = out.len() - 1;
            out[slot][2] = list(ps, out);
            at
        }
    }
}

impl Report {
    /// Conforms, violated or unevaluated: never folded.
    pub fn verdict(&self) -> Verdict {
        if self.results.iter().any(|r| self.disallowed.contains(&r.severity)) {
            Verdict::Violated
        } else if !self.unevaluated.is_empty() {
            Verdict::Unevaluated
        } else {
            Verdict::Conforms
        }
    }

    /// The severities whose results break conformance, sorted.
    pub fn disallowed(&self) -> Vec<&str> {
        self.disallowed.iter().map(String::as_str).collect()
    }

    /// Whether the conformance-disallow set is SHACL 1.2's default.
    fn default_set(&self) -> bool {
        self.disallowed.len() == DISALLOWED.len() && DISALLOWED.iter().all(|d| self.disallowed.contains(*d))
    }

    /// The results, sorted.
    pub fn results(&self) -> &[Finding] {
        &self.results
    }

    /// The checks not made, sorted.
    pub fn unevaluated(&self) -> &[Unevaluated] {
        &self.unevaluated
    }

    /// The report as a W3C validation report, in N-Triples (and so Turtle):
    /// one text for one report, its blank nodes named in order.
    pub fn turtle(&self) -> String {
        let sh = |l: &str| format!("<{SH}{l}>");
        let oc = |l: &str| format!("<{}{l}>", crate::ontology::OC.prefix());
        let literal = |s: &str| Literal::new_simple_literal(s).to_string();
        let mut out = String::new();
        let mut line = |s: &str, p: &str, o: &str| {
            let _ = writeln!(out, "{s} {p} {o} .");
        };
        let report = "_:shReport";
        line(report, &format!("<{RDF}type>"), &sh("ValidationReport"));
        let conforms = self.verdict() == Verdict::Conforms;
        line(report, &sh("conforms"), &format!("\"{conforms}\"^^<http://www.w3.org/2001/XMLSchema#boolean>"));
        if !self.default_set() {
            for d in &self.disallowed {
                line(report, &sh("conformanceDisallows"), &format!("<{d}>"));
            }
        }
        for (i, r) in self.results.iter().enumerate() {
            let node = format!("_:shResult{}", i + 1);
            line(report, &sh("result"), &node);
            line(&node, &format!("<{RDF}type>"), &sh("ValidationResult"));
            line(&node, &sh("focusNode"), &r.focus);
            if let Some(p) = &r.path_rdf {
                let mut triples = Vec::new();
                let term = path_rdf(p, i + 1, &mut triples);
                line(&node, &sh("resultPath"), &term);
                for [s, p, o] in &triples {
                    line(s, p, o);
                }
            }
            if let Some(v) = &r.value {
                line(&node, &sh("value"), v);
            }
            line(&node, &sh("sourceShape"), &r.source);
            line(&node, &sh("sourceConstraintComponent"), &format!("<{}>", r.component));
            line(&node, &sh("resultSeverity"), &format!("<{}>", r.severity));
            for m in &r.message_terms {
                line(&node, &sh("resultMessage"), m);
            }
        }
        for (i, u) in self.unevaluated.iter().enumerate() {
            let node = format!("_:shUnevaluated{}", i + 1);
            line(report, &oc("unevaluated"), &node);
            line(&node, &format!("<{RDF}type>"), &oc("UnevaluatedCheck"));
            if let Some(f) = &u.focus {
                line(&node, &sh("focusNode"), f);
            }
            if !u.source.is_empty() {
                line(&node, &sh("sourceShape"), &u.source);
            }
            if let Some(c) = &u.component {
                line(&node, &sh("sourceConstraintComponent"), &format!("<{c}>"));
            }
            line(&node, &sh("resultMessage"), &literal(&u.reason));
        }
        out
    }

    /// The SHA-256 of [`Report::turtle`], by fastwsp, in hex.
    pub fn digest(&self) -> String {
        use fastwsp::measure::ledger::{hex, sha256};
        hex(&sha256(self.turtle().as_bytes()))
    }

    /// The report as text: a summary line, then each result and each check
    /// not made, at most `limit` of each.
    pub fn text(&self, limit: usize) -> String {
        let short = |iri: &str| iri.strip_prefix(SH).map(|l| format!("sh:{l}")).unwrap_or_else(|| iri.to_string());
        let mut out = format!(
            "{}: {} shapes on {} triples, {} focus nodes checked, {} results, {} unevaluated\n",
            self.verdict().name(),
            self.shapes,
            self.triples,
            self.checks,
            self.results.len(),
            self.unevaluated.len()
        );
        if !self.default_set() {
            let _ = writeln!(out, "  conformance is broken only by: {}", self.disallowed.iter().map(|d| short(d)).collect::<Vec<_>>().join(", "));
        }
        for r in self.results.iter().take(limit) {
            let _ = write!(out, "  result {} {}", r.focus, short(&r.component));
            if let Some(p) = &r.path {
                let _ = write!(out, " path {p}");
            }
            if let Some(v) = &r.value {
                let _ = write!(out, " value {v}");
            }
            let _ = writeln!(out, " (shape {}{})", r.shape, if r.severity == format!("{SH}Violation") { String::new() } else { format!(", {}", short(&r.severity)) });
        }
        if self.results.len() > limit {
            let _ = writeln!(out, "  … {} more results", self.results.len() - limit);
        }
        for u in self.unevaluated.iter().take(limit) {
            let _ = write!(out, "  unevaluated {}", u.focus.as_deref().unwrap_or("(targets)"));
            if let Some(c) = &u.component {
                let _ = write!(out, " {}", short(c));
            }
            let _ = writeln!(out, ": {} (shape {})", u.reason, u.shape);
        }
        if self.unevaluated.len() > limit {
            let _ = writeln!(out, "  … {} more unevaluated", self.unevaluated.len() - limit);
        }
        out
    }

    /// The report as JSON.
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!({
            "verdict": self.verdict().name(),
            "shapes": self.shapes,
            "triples": self.triples,
            "checks": self.checks,
            "closures": self.closures,
            "digest": self.digest(),
            "fastwsp": FASTWSP_CAPABILITIES,
            "conformanceDisallows": self.disallowed,
            "results": self.results.iter().map(|r| serde_json::json!({
                "focus": r.focus, "path": r.path, "value": r.value, "component": r.component,
                "shape": r.shape, "severity": r.severity, "messages": r.messages,
            })).collect::<Vec<_>>(),
            "unevaluated": self.unevaluated.iter().map(|u| serde_json::json!({
                "focus": u.focus, "shape": u.shape, "component": u.component, "reason": u.reason,
            })).collect::<Vec<_>>(),
        })
    }
}
