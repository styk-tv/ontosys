//! Node expressions evaluated, as SHACL 1.2 Node Expressions defines
//! `evalExpr(expr, focusGraph, focusNode, scope)`: on the data graph as the
//! focus graph, with a focus node or none, and a scope. Three outcomes, never
//! folded: the output nodes, SHACL's evaluation failure, or not evaluated
//! here.

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::rc::Rc;

use oxigraph::model::{Literal, Term};

use super::engine::{Engine, Tri};
use super::expr::Expr;
use super::number::{self, Sum};

/// Why an evaluation gave no output nodes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stop {
    /// SHACL's evaluation failure: why.
    Failure(String),
    /// Not evaluated here: why.
    Unread(String),
}

impl Stop {
    /// Why `what` was not evaluated, as a report says it.
    pub fn reason(&self, what: &str) -> String {
        match self {
            Stop::Failure(why) => format!("{what}: evaluation failure: {why}"),
            Stop::Unread(why) => format!("{what}: {why}"),
        }
    }
}

/// What a scope binds a key to.
#[derive(Debug, Clone)]
pub enum Bound {
    Node(u32),
    /// A custom named function's argument: an expression `shnex:arg`
    /// evaluates with an empty scope.
    Expr(Rc<Expr>),
}

/// A scope: nodes by name for `shnex:var`, and a custom function's
/// arguments by key for `shnex:arg`.
#[derive(Debug, Clone, Default)]
pub struct Scope {
    pub vars: Vec<(String, u32)>,
    pub args: Vec<(Term, Bound)>,
}


type Out = Result<Vec<u32>, Stop>;

/// A stable merge sort whose comparison may stop it. An order that is not
/// total sorts somehow, and never panics.
fn sort<T: Clone>(items: Vec<T>, cmp: &mut impl FnMut(&T, &T) -> Result<Ordering, String>) -> Result<Vec<T>, String> {
    if items.len() < 2 {
        return Ok(items);
    }
    let right = items[items.len() / 2..].to_vec();
    let left = sort(items[..items.len() / 2].to_vec(), cmp)?;
    let right = sort(right, cmp)?;
    let mut out = Vec::with_capacity(left.len() + right.len());
    let (mut i, mut j) = (0, 0);
    while i < left.len() && j < right.len() {
        if cmp(&right[j], &left[i])? == Ordering::Less {
            out.push(right[j].clone());
            j += 1;
        } else {
            out.push(left[i].clone());
            i += 1;
        }
    }
    out.extend_from_slice(&left[i..]);
    out.extend_from_slice(&right[j..]);
    Ok(out)
}

impl Engine<'_> {
    /// The output nodes of `e` on `focus` in `scope`.
    pub fn eval(&mut self, e: &Expr, focus: Option<u32>, scope: &Scope) -> Out {
        if let Some(why) = self.too_deep() {
            return Err(Stop::Unread(why));
        }
        self.depth += 1;
        let out = self.evaluate(e, focus, scope);
        self.depth -= 1;
        out
    }

    fn boolean(&mut self, b: bool) -> u32 {
        self.id(&Term::Literal(Literal::from(b)))
    }

    /// The nodes of `nodes`, or the focus node alone where there is none.
    fn input(&mut self, nodes: &Option<Box<Expr>>, focus: Option<u32>, scope: &Scope, what: &str) -> Out {
        match nodes {
            Some(n) => self.eval(n, focus, scope),
            None => Ok(vec![needs(focus, what)?]),
        }
    }

    /// The arguments of a list parameter function, each evaluated to one
    /// node; `None` where one gives none. A failing argument wins over any
    /// other, whatever their order; one not evaluated wins over the rest.
    fn arguments(&mut self, args: &[Expr], focus: Option<u32>, scope: &Scope) -> Result<Option<Vec<u32>>, Stop> {
        let (mut out, mut empty, mut unread) = (Vec::new(), false, None);
        for a in args {
            match self.eval(a, focus, scope) {
                Ok(v) if v.len() > 1 => return Err(Stop::Failure(format!("an argument gave {} nodes, where a list parameter function takes one", v.len()))),
                Ok(v) => match v.first() {
                    Some(&n) => out.push(n),
                    None => empty = true,
                },
                Err(Stop::Failure(why)) => return Err(Stop::Failure(why)),
                Err(Stop::Unread(why)) => unread = unread.or(Some(why)),
            }
        }
        match (unread, empty) {
            (Some(why), _) => Err(Stop::Unread(why)),
            (None, true) => Ok(None),
            (None, false) => Ok(Some(out)),
        }
    }

    /// The shape whose IRI is node `s`.
    fn shape_named(&self, s: u32) -> Result<usize, Stop> {
        let t = self.term(s);
        self.named.get(&t).copied().ok_or_else(|| Stop::Failure(format!("{t} is not the IRI of a shape")))
    }

    /// Whether `n` conforms to shape `si`, or why it is not known.
    fn conforms_to(&mut self, si: usize, n: u32, what: &str) -> Result<bool, Stop> {
        match self.conforms(si, n) {
            Tri::Yes => Ok(true),
            Tri::No => Ok(false),
            Tri::Unknown => Err(Stop::Unread(format!("{} could not be checked against the shape of {what}", self.term(n)))),
        }
    }

    /// The least (`least`) or greatest node of `nodes`, as `ORDER BY` sorts
    /// them, the first of equals.
    fn extreme(&self, nodes: &[u32], least: bool) -> Out {
        let mut best: Option<u32> = None;
        for &n in nodes {
            let better = match best {
                None => true,
                Some(b) => {
                    let o = number::sort_order(Some(&self.term(n)), Some(&self.term(b))).map_err(Stop::Unread)?;
                    if least { o == Ordering::Less } else { o == Ordering::Greater }
                }
            };
            if better {
                best = Some(n);
            }
        }
        Ok(best.into_iter().collect())
    }

    fn evaluate(&mut self, e: &Expr, focus: Option<u32>, scope: &Scope) -> Out {
        match e {
            Expr::Constant(t) => Ok(vec![self.id(t)]),
            Expr::Empty => Ok(Vec::new()),
            Expr::Var(name) if name == "focusNode" => Ok(vec![needs(focus, "shnex:var \"focusNode\"")?]),
            Expr::Var(name) => Ok(scope.vars.iter().filter(|(k, _)| k == name).map(|(_, v)| *v).take(1).collect()),
            Expr::List(ts) => Ok(ts.iter().map(|t| self.id(t)).collect()),
            Expr::PathValues { path, walk, focus: from } => {
                let from = match from {
                    Some(f) => self.eval(f, focus, scope)?,
                    None => vec![needs(focus, "shnex:pathValues without shnex:focusNode")?],
                };
                let n = match from.as_slice() {
                    [] => return Ok(Vec::new()),
                    [n] => *n,
                    more => return Err(Stop::Failure(format!("shnex:focusNode gave {} nodes, not one", more.len()))),
                };
                if let Some((p, false)) = path.step().filter(|(p, _)| self.derived.contains(*p)) {
                    return Err(Stop::Unread(format!("the values of <{}> may be derived by a property shape's sh:values or sh:defaultValue, which shnex:pathValues does not add here", p.as_str())));
                }
                Ok(self.values(n, path, walk.as_ref()))
            }
            Expr::Exists(x) => {
                let some = !self.eval(x, focus, scope)?.is_empty();
                Ok(vec![self.boolean(some)])
            }
            Expr::If { condition, then, otherwise } => {
                let yes = self.boolean(true);
                let branch = if self.eval(condition, focus, scope)? == [yes] { then } else { otherwise };
                match branch {
                    Some(b) => self.eval(b, focus, scope),
                    None => Ok(Vec::new()),
                }
            }
            Expr::Distinct(x) => {
                let mut seen = BTreeSet::new();
                Ok(self.eval(x, focus, scope)?.into_iter().filter(|n| seen.insert(*n)).collect())
            }
            Expr::Intersection(members) => {
                let mut lists = Vec::new();
                for m in members {
                    lists.push(self.eval(m, focus, scope)?);
                }
                let Some((first, rest)) = lists.split_first() else { return Ok(Vec::new()) };
                let mut seen = BTreeSet::new();
                Ok(first.iter().copied().filter(|n| rest.iter().all(|l| l.contains(n)) && seen.insert(*n)).collect())
            }
            Expr::Concat(members) => {
                let mut out = Vec::new();
                for m in members {
                    out.extend(self.eval(m, focus, scope)?);
                }
                Ok(out)
            }
            Expr::Remove { remove, nodes } => {
                let gone = self.eval(remove, focus, scope)?;
                Ok(self.eval(nodes, focus, scope)?.into_iter().filter(|n| !gone.contains(n)).collect())
            }
            Expr::FilterShape { shape, nodes } => {
                let mut out = Vec::new();
                for n in self.eval(nodes, focus, scope)? {
                    if self.conforms_to(*shape, n, "shnex:filterShape")? {
                        out.push(n);
                    }
                }
                Ok(out)
            }
            Expr::Limit { limit, nodes } => Ok(self.eval(nodes, focus, scope)?.into_iter().take(usize::try_from(*limit).unwrap_or(usize::MAX)).collect()),
            Expr::Offset { offset, nodes } => Ok(self.eval(nodes, focus, scope)?.into_iter().skip(usize::try_from(*offset).unwrap_or(usize::MAX)).collect()),
            Expr::OrderBy { by, nodes, descending } => {
                let mut keyed = Vec::new();
                for n in self.eval(nodes, focus, scope)? {
                    let key = self.eval(by, Some(n), scope)?.first().map(|&k| self.term(k));
                    keyed.push((n, key));
                }
                let mut sorted = sort(keyed, &mut |a, b| number::sort_order(a.1.as_ref(), b.1.as_ref())).map_err(Stop::Unread)?;
                if *descending {
                    sorted.reverse();
                }
                Ok(sorted.into_iter().map(|(n, _)| n).collect())
            }
            Expr::FlatMap { map, nodes } => {
                let mut out = Vec::new();
                for n in self.input(nodes, focus, scope, "shnex:flatMap without shnex:nodes")? {
                    out.extend(self.eval(map, Some(n), scope)?);
                }
                Ok(out)
            }
            Expr::FindFirst { shape, nodes } => {
                for n in self.input(nodes, focus, scope, "shnex:findFirst without shnex:nodes")? {
                    if self.conforms_to(*shape, n, "shnex:findFirst")? {
                        return Ok(vec![n]);
                    }
                }
                Ok(Vec::new())
            }
            Expr::MatchAll { shape, nodes } => {
                // a node that does not conform answers, whatever comes before it
                let mut unread = None;
                for n in self.input(nodes, focus, scope, "shnex:matchAll without shnex:nodes")? {
                    match self.conforms_to(*shape, n, "shnex:matchAll") {
                        Ok(true) => {}
                        Ok(false) => return Ok(vec![self.boolean(false)]),
                        Err(stop) => unread = unread.or(Some(stop)),
                    }
                }
                match unread {
                    Some(stop) => Err(stop),
                    None => Ok(vec![self.boolean(true)]),
                }
            }
            Expr::Count(x) => {
                let n = self.eval(x, focus, scope)?.len();
                Ok(vec![self.id(&Term::Literal(Literal::from(n as i64)))])
            }
            Expr::Min(x) | Expr::Max(x) => {
                let nodes = self.eval(x, focus, scope)?;
                self.extreme(&nodes, matches!(e, Expr::Min(_)))
            }
            Expr::Sum(x) => {
                let terms: Vec<Term> = self.eval(x, focus, scope)?.into_iter().map(|n| self.term(n)).collect();
                match number::sum(&terms) {
                    Sum::Value(l) => Ok(vec![self.id(&Term::Literal(l))]),
                    Sum::Error(why) => Err(Stop::Failure(format!("SPARQL's SUM: {why}"))),
                    Sum::Unread(why) => Err(Stop::Unread(why)),
                }
            }
            Expr::InstancesOf(x) => {
                let classes: Vec<Term> = self.eval(x, focus, scope)?.into_iter().map(|n| self.term(n)).collect();
                if let Some(t) = classes.iter().find(|t| !matches!(t, Term::NamedNode(_))) {
                    return Err(Stop::Failure(format!("shnex:instancesOf takes classes, and {t} is not an IRI")));
                }
                let (mut out, mut why) = (BTreeSet::new(), Vec::new());
                for c in &classes {
                    self.instances(c, &mut out, &mut why);
                }
                match why.into_iter().next() {
                    Some(w) => Err(Stop::Unread(w)),
                    None => Ok(out.into_iter().collect()),
                }
            }
            Expr::NodesMatching(shape) => match self.conforming(*shape) {
                (yes, 0) => Ok(yes),
                (_, unknown) => Err(Stop::Unread(format!("{unknown} nodes could not be checked against the shnex:nodesMatching shape"))),
            },
            Expr::ConformsToShape(args) => {
                let Some(nodes) = self.arguments(args, focus, scope)? else { return Ok(Vec::new()) };
                let shape = self.shape_named(nodes[1])?;
                let yes = self.conforms_to(shape, nodes[0], "shnex:conformsToShape")?;
                Ok(vec![self.boolean(yes)])
            }
            Expr::Arg(key) => match scope.args.iter().find(|(k, _)| k == key).map(|(_, b)| b.clone()) {
                Some(Bound::Node(n)) => Ok(vec![n]),
                Some(Bound::Expr(x)) => self.eval(&x, focus, &Scope::default()),
                None => Ok(Vec::new()),
            },
            Expr::Named { function, args } => {
                let body = self.functions[*function].clone();
                let inner = Scope { vars: Vec::new(), args: args.iter().map(|(k, x)| (k.clone(), Bound::Expr(x.clone()))).collect() };
                self.eval(&body, focus, &inner)
            }
            Expr::Listed { function, args } => {
                let Some(values) = self.arguments(args, focus, scope)? else { return Ok(Vec::new()) };
                let args = values.into_iter().enumerate().map(|(i, v)| (Term::Literal(Literal::from(i as i64)), Bound::Node(v))).collect();
                let body = self.functions[*function].clone();
                let out = self.eval(&body, focus, &Scope { vars: Vec::new(), args })?;
                if out.len() > 1 {
                    return Err(Stop::Failure(format!("a custom list parameter function gave {} nodes, not at most one", out.len())));
                }
                Ok(out)
            }
            Expr::IllFormed(why) => Err(Stop::Failure(why.clone())),
            Expr::Unevaluated(why) => Err(Stop::Unread(why.clone())),
        }
    }
}

/// The focus node, which `what` needs: without one it is a failure.
fn needs(focus: Option<u32>, what: &str) -> Result<u32, Stop> {
    focus.ok_or_else(|| Stop::Failure(format!("{what} needs a focus node, and the evaluation has none")))
}
