//! Node expressions (SHACL 1.2 Node Expressions), read from the shapes graph
//! into a closed form as shapes are ([`super::ir`]), and evaluated by the
//! engine ([`super::eval`]). An expression this checker does not know (a
//! SPARQL function, or another specification's) is [`Expr::Unevaluated`],
//! with why; one that breaks its function's syntax rules is
//! [`Expr::IllFormed`], whose evaluation is SHACL's evaluation failure.

use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use oxigraph::model::Term;

use super::graph::Graph;
use super::ir::{self, Compiler, Path, Walk};
use super::{RDF, RDFS, SH};

/// The node expression namespace.
pub const SHNEX: &str = "http://www.w3.org/ns/shacl-node-expr#";

/// SPARQL's functions, as node expressions name them.
pub const SPARQL: &str = "http://www.w3.org/ns/sparql#";

/// How deep expressions are read: past it one may hold itself, and is not
/// evaluated. The engine's own nesting bound stops an evaluation first; this
/// one keeps the reading finite.
const MAX_EXPR_DEPTH: usize = 64;

/// A node expression, read.
#[derive(Debug, Clone)]
pub enum Expr {
    /// An IRI or a literal: the node itself.
    Constant(Term),
    /// `[]`: no nodes.
    Empty,
    /// `shnex:var`: the focus node for `focusNode`, else the scope's node.
    Var(String),
    /// A list expression's members, each an IRI or a literal.
    List(Vec<Term>),
    /// `shnex:pathValues`, from `shnex:focusNode`'s one node or the focus.
    PathValues { path: Path, walk: Option<Walk>, focus: Option<Box<Expr>> },
    Exists(Box<Expr>),
    If { condition: Box<Expr>, then: Option<Box<Expr>>, otherwise: Option<Box<Expr>> },
    Distinct(Box<Expr>),
    Intersection(Vec<Expr>),
    Concat(Vec<Expr>),
    Remove { remove: Box<Expr>, nodes: Box<Expr> },
    FilterShape { shape: usize, nodes: Box<Expr> },
    Limit { limit: u64, nodes: Box<Expr> },
    Offset { offset: u64, nodes: Box<Expr> },
    OrderBy { by: Box<Expr>, nodes: Box<Expr>, descending: bool },
    /// `shnex:flatMap` over `shnex:nodes`, or over the focus node.
    FlatMap { map: Box<Expr>, nodes: Option<Box<Expr>> },
    FindFirst { shape: usize, nodes: Option<Box<Expr>> },
    MatchAll { shape: usize, nodes: Option<Box<Expr>> },
    Count(Box<Expr>),
    Min(Box<Expr>),
    Max(Box<Expr>),
    Sum(Box<Expr>),
    InstancesOf(Box<Expr>),
    NodesMatching(usize),
    /// `shnex:conformsToShape`'s two arguments: the node, then the shape.
    ConformsToShape(Vec<Expr>),
    /// `shnex:arg`: a custom function's argument, by its key.
    Arg(Term),
    /// A custom named parameter function called: each argument by its
    /// parameter's path, as an expression `shnex:arg` evaluates.
    Named { function: usize, args: Vec<(Term, Rc<Expr>)> },
    /// A custom list parameter function called with its arguments.
    Listed { function: usize, args: Vec<Expr> },
    /// An expression that breaks its function's syntax rules: why.
    IllFormed(String),
    /// An expression not evaluated here: why.
    Unevaluated(String),
}

/// The named parameter functions of the library, each by its key parameter,
/// with its other parameters: those that are required first, then
/// optional ones after `|`.
const NAMED: [(&str, &str); 22] = [
    ("var", ""),
    ("pathValues", "|focusNode"),
    ("exists", ""),
    ("if", "|then else"),
    ("distinct", ""),
    ("intersection", ""),
    ("concat", ""),
    ("remove", "nodes"),
    ("filterShape", "nodes"),
    ("limit", "nodes"),
    ("offset", "nodes"),
    ("orderBy", "nodes|desc"),
    ("flatMap", "|nodes"),
    ("findFirst", "|nodes"),
    ("matchAll", "|nodes"),
    ("count", ""),
    ("min", ""),
    ("max", ""),
    ("sum", ""),
    ("instancesOf", ""),
    ("nodesMatching", ""),
    ("arg", ""),
];

/// The custom node expression functions a shapes graph declares.
#[derive(Debug, Default)]
pub struct Functions {
    /// Each key parameter of a custom named parameter function, with the
    /// function.
    pub named: HashMap<u32, usize>,
    /// Each custom list parameter function by its IRI, its list parameter
    /// property.
    pub listed: HashMap<u32, usize>,
    /// The paths of each function's parameters.
    pub parameters: Vec<Vec<u32>>,
    /// Each function's `sh:bodyExpression`.
    pub bodies: Vec<u32>,
}

/// Whether `c` reaches `class` by one or more `rdfs:subClassOf` steps.
fn subclass_of(g: &Graph, c: u32, class: &str) -> bool {
    let (Some(sub), Some(class)) = (g.iri(&format!("{RDFS}subClassOf")), g.iri(class)) else { return false };
    let mut seen = BTreeSet::new();
    let mut todo: Vec<u32> = g.objects(c, sub).collect();
    while let Some(x) = todo.pop() {
        if x == class {
            return true;
        }
        if seen.insert(x) {
            todo.extend(g.objects(x, sub));
        }
    }
    false
}

/// The custom functions of `g`: each IRI that is a SHACL instance of
/// `sh:NamedParameterExpressionFunction` (or the list kind), a SHACL
/// subclass of `sh:NamedParameterExpression` (or the list kind), with one
/// `sh:bodyExpression`; a named one with parameters of one IRI path each, at
/// least one a key. A declaration short of that declares no function.
pub fn functions(g: &Graph) -> Functions {
    let mut out = Functions::default();
    let Some(ty) = g.iri(&format!("{RDF}type")) else { return out };
    let typed: BTreeSet<u32> = g.with_predicate(ty).iter().map(|r| r[2]).collect();
    let true_ = Term::Literal(oxigraph::model::Literal::from(true));
    for f in typed {
        if !matches!(g.term(f), Term::NamedNode(_)) {
            continue;
        }
        let body = g.all(f, &format!("{SH}bodyExpression"));
        let [body] = body.as_slice() else { continue };
        let of = |kind: &str| ir::instance_of(g, f, &[format!("{SH}{kind}ParameterExpressionFunction")]) && subclass_of(g, f, &format!("{SH}{kind}ParameterExpression"));
        if of("List") {
            out.listed.insert(f, out.bodies.len());
            out.parameters.push(Vec::new());
            out.bodies.push(*body);
        } else if of("Named") {
            let mut paths = Vec::new();
            let mut keys = Vec::new();
            for p in g.all(f, &format!("{SH}parameter")) {
                let path = g.all(p, &format!("{SH}path"));
                let [path] = path.as_slice() else { break };
                if !matches!(g.term(*path), Term::NamedNode(_)) {
                    break;
                }
                paths.push(*path);
                if g.one(p, &format!("{SH}keyParameter")).is_some_and(|k| g.term(k) == &true_) {
                    keys.push(*path);
                }
            }
            if keys.is_empty() || paths.len() < g.all(f, &format!("{SH}parameter")).len() {
                continue;
            }
            for k in keys {
                out.named.insert(k, out.bodies.len());
            }
            out.parameters.push(paths);
            out.bodies.push(*body);
        }
    }
    out
}

/// What identifies the function a blank node calls by name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Key {
    Library(&'static str),
    Custom(usize),
}

fn ill(why: String) -> Expr {
    Expr::IllFormed(why)
}

/// A non-negative integer: past 2^64, 2^64 − 1, which no list reaches.
fn natural(t: &Term) -> Option<u64> {
    let Term::Literal(l) = t else { return None };
    let digits = l.value().strip_prefix('+').unwrap_or(l.value());
    let integer = l.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#integer";
    match digits.parse::<u64>() {
        Ok(n) if integer => Some(n),
        Err(_) if integer && !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) => Some(u64::MAX),
        _ => None,
    }
}

impl Compiler<'_> {
    /// The node expression at `n`, `depth` expressions down.
    pub(super) fn expr(&mut self, n: u32, depth: usize) -> Expr {
        let g = self.g;
        let term = g.term(n).clone();
        if !matches!(term, Term::BlankNode(_)) {
            return Expr::Constant(term);
        }
        if depth > MAX_EXPR_DEPTH {
            return Expr::Unevaluated(format!("the node expression {term} nests past {MAX_EXPR_DEPTH} levels, or holds itself"));
        }
        let about = g.about(n);
        if about.is_empty() {
            return Expr::Empty;
        }
        let rdf = |l: &str| g.iri(&format!("{RDF}{l}"));
        let (first, rest) = (rdf("first"), rdf("rest"));
        if about.iter().any(|t| Some(t[1]) == first || Some(t[1]) == rest) {
            return match ir::list(g, n) {
                Ok(members) => members
                    .iter()
                    .map(|&m| match g.term(m) {
                        t @ (Term::NamedNode(_) | Term::Literal(_)) => Some(t.clone()),
                        _ => None,
                    })
                    .collect::<Option<Vec<_>>>()
                    .map(Expr::List)
                    .unwrap_or_else(|| ill(format!("the list expression {term} has a member that is not an IRI or a literal"))),
                Err(why) => ill(why),
            };
        }
        // a predicate is an IRI
        let local = |p: u32, ns: &str| if let Term::NamedNode(x) = g.term(p) { x.as_str().strip_prefix(ns).map(str::to_string) } else { None };
        // a list parameter function: one triple
        if let [[_, p, o]] = about {
            let (p, o) = (*p, *o);
            if local(p, SHNEX).as_deref() == Some("conformsToShape") {
                return match self.arguments(o, depth) {
                    Ok(args) if args.len() == 2 => Expr::ConformsToShape(args),
                    Ok(args) => ill(format!("shnex:conformsToShape takes two arguments, not {}", args.len())),
                    Err(why) => ill(why),
                };
            }
            if let Some(&function) = self.functions.listed.get(&p) {
                return match self.arguments(o, depth) {
                    Ok(args) => Expr::Listed { function, args },
                    Err(why) => ill(why),
                };
            }
        }
        if let Some(name) = about.iter().find_map(|t| local(t[1], SPARQL)) {
            return Expr::Unevaluated(format!("sparql:{name} is not evaluated here"));
        }
        let keys: BTreeSet<Key> = about
            .iter()
            .filter_map(|t| match (local(t[1], SHNEX), self.functions.named.get(&t[1])) {
                (Some(l), _) => NAMED.iter().find(|(k, _)| *k == l).map(|(k, _)| Key::Library(k)),
                (None, Some(&f)) => Some(Key::Custom(f)),
                _ => None,
            })
            .collect();
        let key = match keys.iter().collect::<Vec<_>>().as_slice() {
            [k] => **k,
            [] if about.iter().any(|t| local(t[1], SHNEX).is_some() || self.functions.listed.contains_key(&t[1])) => {
                return ill(format!("the node expression {term} has no key parameter, or more than the one triple of a list parameter function"));
            }
            [] => return Expr::Unevaluated(format!("{term} is not a node expression known here: none of its predicates is the key parameter of a function")),
            _ => return ill(format!("the node expression {term} has the key parameters of more than one function")),
        };
        match key {
            Key::Library(k) => self.library(n, k, depth),
            Key::Custom(function) => {
                let mut args = Vec::new();
                for &path in &self.functions.parameters[function].clone() {
                    match g.objects(n, path).collect::<Vec<_>>().as_slice() {
                        [] => {}
                        [o] => {
                            let arg = self.expr(*o, depth + 1);
                            args.push((g.term(path).clone(), Rc::new(arg)));
                        }
                        _ => return ill(format!("{} has more than one value in the node expression {term}", g.term(path))),
                    }
                }
                Expr::Named { function, args }
            }
        }
    }

    /// The arguments of a list parameter function: none for `rdf:nil`, the
    /// members of a SHACL list, or the one node expression given alone.
    fn arguments(&mut self, o: u32, depth: usize) -> Result<Vec<Expr>, String> {
        let g = self.g;
        let nil = g.iri(&format!("{RDF}nil"));
        let listed = matches!(g.term(o), Term::BlankNode(_)) && g.one(o, &format!("{RDF}first")).is_some();
        if Some(o) == nil || listed {
            return Ok(ir::list(g, o)?.into_iter().map(|m| self.expr(m, depth + 1)).collect());
        }
        Ok(vec![self.expr(o, depth + 1)])
    }

    /// A function of the library, called at `n` by its key parameter `key`.
    fn library(&mut self, n: u32, key: &'static str, depth: usize) -> Expr {
        let g = self.g;
        let term = g.term(n).clone();
        let (_, params) = NAMED.iter().find(|(k, _)| *k == key).expect("a key of the library");
        let (required, optional) = params.split_once('|').unwrap_or((params, ""));
        let allowed: Vec<&str> = [key].into_iter().chain(required.split_whitespace()).chain(optional.split_whitespace()).collect();
        let mut values: HashMap<&str, u32> = HashMap::new();
        for &[_, p, o] in g.about(n) {
            let Term::NamedNode(p) = g.term(p) else { continue };
            let Some(l) = p.as_str().strip_prefix(SHNEX) else { continue };
            let Some(&l) = allowed.iter().find(|a| **a == l) else {
                return ill(format!("shnex:{l} is not a parameter of shnex:{key}, in the node expression {term}"));
            };
            if values.insert(l, o).is_some() {
                return ill(format!("shnex:{l} has more than one value in the node expression {term}"));
            }
        }
        if let Some(missing) = required.split_whitespace().find(|r| !values.contains_key(r)) {
            return ill(format!("the node expression {term} lacks shnex:{missing}"));
        }
        let o = values[key];
        let object = g.term(o).clone();
        let sub = |c: &mut Compiler, p: &str| values.get(p).map(|&v| Box::new(c.expr(v, depth + 1)));
        let one = |c: &mut Compiler| Box::new(c.expr(o, depth + 1));
        let shape_name = format!("{term} shnex:{key}");
        match key {
            "var" => match &object {
                Term::Literal(l) if l.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#string" && !l.value().is_empty() => Expr::Var(l.value().to_string()),
                _ => ill(format!("shnex:var is not a non-empty string: {object}")),
            },
            "pathValues" => match self.path(o, 0) {
                Ok(path) => {
                    let walk = match path.step() {
                        Some(_) => Ok(None),
                        None => Walk::of(&path).map(Some),
                    };
                    match walk {
                        Ok(walk) => Expr::PathValues { path, walk, focus: sub(self, "focusNode") },
                        Err(why) => Expr::Unevaluated(why),
                    }
                }
                Err(why) => ill(why),
            },
            "exists" => Expr::Exists(one(self)),
            "if" => {
                let (then, otherwise) = (sub(self, "then"), sub(self, "else"));
                if then.is_none() && otherwise.is_none() {
                    return ill(format!("the if expression {term} has neither shnex:then nor shnex:else"));
                }
                Expr::If { condition: one(self), then, otherwise }
            }
            "distinct" => Expr::Distinct(one(self)),
            "count" => Expr::Count(one(self)),
            "min" => Expr::Min(one(self)),
            "max" => Expr::Max(one(self)),
            "sum" => Expr::Sum(one(self)),
            "instancesOf" => Expr::InstancesOf(one(self)),
            "intersection" | "concat" => match ir::list(g, o) {
                Ok(members) => {
                    let members: Vec<Expr> = members.into_iter().map(|m| self.expr(m, depth + 1)).collect();
                    if key == "concat" { Expr::Concat(members) } else { Expr::Intersection(members) }
                }
                Err(_) => ill(format!("shnex:{key} is not a SHACL list: {object}")),
            },
            "remove" => Expr::Remove { remove: one(self), nodes: sub(self, "nodes").expect("required") },
            "filterShape" => Expr::FilterShape { shape: self.shape(o, shape_name), nodes: sub(self, "nodes").expect("required") },
            "findFirst" => Expr::FindFirst { shape: self.shape(o, shape_name), nodes: sub(self, "nodes") },
            "matchAll" => Expr::MatchAll { shape: self.shape(o, shape_name), nodes: sub(self, "nodes") },
            "nodesMatching" => Expr::NodesMatching(self.shape(o, shape_name)),
            "limit" | "offset" => match natural(&object) {
                Some(k) if key == "limit" => Expr::Limit { limit: k, nodes: sub(self, "nodes").expect("required") },
                Some(k) => Expr::Offset { offset: k, nodes: sub(self, "nodes").expect("required") },
                None => ill(format!("shnex:{key} is not a non-negative xsd:integer: {object}")),
            },
            "orderBy" => {
                let descending = match values.get("desc").map(|&d| ir::boolean(g.term(d))) {
                    None => false,
                    Some(Some(d)) => d,
                    Some(None) => return ill(format!("shnex:desc is not a boolean in the node expression {term}")),
                };
                Expr::OrderBy { by: one(self), nodes: sub(self, "nodes").expect("required"), descending }
            }
            "flatMap" => Expr::FlatMap { map: one(self), nodes: sub(self, "nodes") },
            _ => match &object {
                Term::NamedNode(_) => Expr::Arg(object),
                Term::Literal(l) if l.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#integer" => Expr::Arg(object),
                _ => ill(format!("shnex:arg is not an IRI or an xsd:integer: {object}")),
            },
        }
    }
}
