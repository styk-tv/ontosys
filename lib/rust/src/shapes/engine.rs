//! The checker, as rudof's native engine walks: each shape on its focus nodes,
//! each component on the value nodes. Whether a node conforms to a nested
//! shape has three answers, and an unevaluated one is never a pass.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use fastwsp::know::infer::{horn_check, horn_closure, HornRules};
use oxigraph::model::{Literal, NamedNode, Term};

use super::eval::Scope;
use super::expr::Expr;
use super::graph::Graph;
use super::ir::{Allowed, Bound, Component, Deactivated, NodeKind, Pair, Path, Shape, Target, Walk};
use super::number::{self, Compared};
use super::{regex, RDF, RDFS, SH};

/// Whether a node conforms to a shape.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tri {
    Yes,
    No,
    Unknown,
}

/// A validation result.
#[derive(Debug, Clone)]
pub struct Found {
    pub focus: Term,
    pub shape: usize,
    pub value: Option<Term>,
    pub component: String,
    /// The result's own path, where it is not the shape's: the predicate of
    /// the triple `sh:closed` does not allow.
    pub path: Option<NamedNode>,
}

/// A check not made, with why.
#[derive(Debug, Clone)]
pub struct Unread {
    pub focus: Option<Term>,
    pub shape: usize,
    pub component: Option<String>,
    pub reason: String,
}

#[derive(Debug, Default)]
pub struct Sink {
    pub found: Vec<Found>,
    pub unread: Vec<Unread>,
}

/// The target nodes of a shape, and how many of them have each set of values
/// for some properties: what `sh:uniqueValuesFor` compares a value node with.
struct Keys {
    targets: BTreeSet<u32>,
    counts: HashMap<Vec<Vec<u32>>, usize>,
}

/// The most shape checks and node expressions one inside another: a shape
/// that reaches itself along a chain of nodes, or a custom function that calls
/// itself, nests a level for each step. Each level takes up to about 20 KB of
/// stack in a debug build, so 64 of them stay inside a 2 MB thread; past them
/// the check is not made.
pub(super) const MAX_NESTING: usize = 64;

pub struct Engine<'a> {
    pub(super) shapes: &'a [Shape],
    /// The body of each custom node expression function.
    pub(super) functions: &'a [Rc<Expr>],
    pub(super) g: &'a Graph,
    /// Terms a shape names that the data does not hold, numbered after it.
    extra: Vec<Term>,
    extra_ids: HashMap<Term, u32>,
    rdf_type: Option<u32>,
    /// Each class of an `rdfs:subClassOf` triple, by its atom.
    classes: Vec<u32>,
    atoms: HashMap<u32, u32>,
    /// `A ⊑ B` as the Horn rule `A → B`.
    rules: Vec<(Vec<u32>, u32)>,
    supers: HashMap<u32, Result<BTreeSet<u32>, String>>,
    stack: Vec<(usize, u32)>,
    /// The severities whose results break conformance.
    disallowed: &'a BTreeSet<String>,
    /// `sh:uniqueValuesFor`'s keys, by shape and properties, computed once.
    keys: HashMap<(usize, Vec<NamedNode>), Rc<Result<Keys, String>>>,
    /// Each shape whose node is an IRI, by it.
    pub(super) named: HashMap<Term, usize>,
    /// The predicates of property shapes that derive values by `sh:values`
    /// or `sh:defaultValue`.
    pub(super) derived: HashSet<NamedNode>,
    /// Node expressions being evaluated, one inside another.
    pub(super) depth: usize,
    /// The most atom occurrences the class rules may hold: fastwsp's own
    /// limit for Horn rules, checked here first so the reason is plain.
    limit: usize,
    /// Focus nodes checked against the shapes that target them.
    pub checks: usize,
    /// Class closures fastwsp computed and its separate check passed.
    pub closures: usize,
}

impl<'a> Engine<'a> {
    pub fn new(shapes: &'a [Shape], functions: &'a [Rc<Expr>], g: &'a Graph, limit: usize, disallowed: &'a BTreeSet<String>) -> Engine<'a> {
        let named = shapes.iter().enumerate().filter(|(_, s)| matches!(s.node, Term::NamedNode(_))).map(|(i, s)| (s.node.clone(), i)).collect();
        let derived = shapes
            .iter()
            .filter(|s| s.values.is_some() || s.default_value.is_some())
            // `sh:values` and `sh:defaultValue` are read only on a predicate path; on any other the shape is unknown
            .filter_map(|s| if let Some(Ok(Path::Predicate(p))) = &s.path { Some(p.clone()) } else { None })
            .collect();
        let mut e = Engine {
            shapes,
            functions,
            g,
            extra: Vec::new(),
            extra_ids: HashMap::new(),
            rdf_type: g.iri(&format!("{RDF}type")),
            classes: Vec::new(),
            atoms: HashMap::new(),
            rules: Vec::new(),
            supers: HashMap::new(),
            stack: Vec::new(),
            disallowed,
            keys: HashMap::new(),
            named,
            derived,
            depth: 0,
            limit,
            checks: 0,
            closures: 0,
        };
        if let Some(sub) = g.iri(&format!("{RDFS}subClassOf")) {
            for &[_, sup, sub_class] in g.with_predicate(sub) {
                let a = e.atom(sub_class);
                let b = e.atom(sup);
                e.rules.push((vec![a], b));
            }
        }
        e
    }

    fn atom(&mut self, class: u32) -> u32 {
        if let Some(&a) = self.atoms.get(&class) {
            return a;
        }
        let a = self.classes.len() as u32;
        self.classes.push(class);
        self.atoms.insert(class, a);
        a
    }

    pub(super) fn id(&mut self, t: &Term) -> u32 {
        if let Some(id) = self.g.id(t) {
            return id;
        }
        if let Some(&id) = self.extra_ids.get(t) {
            return id;
        }
        let id = (self.g.terms() + self.extra.len()) as u32;
        self.extra.push(t.clone());
        self.extra_ids.insert(t.clone(), id);
        id
    }

    pub(super) fn term(&self, id: u32) -> Term {
        match (id as usize).checked_sub(self.g.terms()) {
            None => self.g.term(id).clone(),
            Some(i) => self.extra[i].clone(),
        }
    }

    fn in_data(&self, id: u32) -> bool {
        (id as usize) < self.g.terms()
    }

    /// The members of `v` where it is a SHACL list in the data: `rdf:nil`
    /// with no `rdf:first` or `rdf:rest`, or an IRI or blank node with
    /// exactly one of each whose `rdf:rest` is a SHACL list, never reaching
    /// itself. `None` where it is not one.
    fn members(&self, v: u32) -> Option<Vec<u32>> {
        let g = self.g;
        let (first, rest, nil) = (g.iri(&format!("{RDF}first")), g.iri(&format!("{RDF}rest")), format!("{RDF}nil"));
        let of = |at: u32, p: Option<u32>| -> Vec<u32> { p.filter(|_| self.in_data(at)).map(|p| g.objects(at, p).collect()).unwrap_or_default() };
        let (mut out, mut seen, mut at) = (Vec::new(), HashSet::new(), v);
        loop {
            let (firsts, rests) = (of(at, first), of(at, rest));
            match self.term(at) {
                Term::NamedNode(n) if n.as_str() == nil => return (firsts.is_empty() && rests.is_empty()).then_some(out),
                Term::NamedNode(_) | Term::BlankNode(_) if firsts.len() == 1 && rests.len() == 1 && seen.insert(at) => {
                    out.push(firsts[0]);
                    at = rests[0];
                }
                _ => return None,
            }
        }
    }

    /// The value nodes of `path` from `focus`: one step looked up, a longer
    /// path walked over (node, state) pairs by its automaton, each pair once.
    pub(super) fn values(&self, focus: u32, path: &Path, walk: Option<&Walk>) -> Vec<u32> {
        let g = self.g;
        if let Some((p, inverse)) = path.step() {
            return match (self.in_data(focus), g.iri(p.as_str())) {
                (true, Some(p)) if inverse => g.subjects(p, focus).collect(),
                (true, Some(p)) => g.objects(focus, p).collect(),
                _ => Vec::new(),
            };
        }
        let Some(walk) = walk else { return Vec::new() };
        let ids: Vec<Option<u32>> = walk.predicates.iter().map(|p| g.iri(p.as_str())).collect();
        let letters = 2 * ids.len();
        let mut out = BTreeSet::new();
        let mut seen = HashSet::from([(focus, 0u32)]);
        let mut todo = vec![(focus, 0u32)];
        while let Some((n, state)) = todo.pop() {
            if walk.accepts[state as usize] {
                out.insert(n);
            }
            if !self.in_data(n) {
                continue;
            }
            for (letter, id) in (0..letters).map(|l| (l, ids[l / 2])) {
                let (next, Some(p)) = (walk.next[state as usize * letters + letter], id) else { continue };
                if next == u32::MAX {
                    continue;
                }
                let step: Vec<u32> = if letter % 2 == 0 { g.objects(n, p).collect() } else { g.subjects(p, n).collect() };
                for m in step {
                    if seen.insert((m, next)) {
                        todo.push((m, next));
                    }
                }
            }
        }
        out.into_iter().collect()
    }

    /// The classes `t` is a subclass of, itself included: the least model of
    /// the data's `rdfs:subClassOf` rules with `t` as a fact, computed by
    /// fastwsp's INFER-HORN and held to its separate check before use.
    fn supers(&mut self, t: u32) -> Result<BTreeSet<u32>, String> {
        if let Some(s) = self.supers.get(&t) {
            return s.clone();
        }
        let out = match self.atoms.get(&t) {
            None => Ok(BTreeSet::from([t])),
            Some(_) if 2 * self.rules.len() + 1 > self.limit => Err(format!(
                "{} rdfs:subClassOf rules are past fastwsp's {} atom occurrences: the classes are not closed",
                self.rules.len(),
                self.limit
            )),
            Some(&a) => {
                let mut rules = self.rules.clone();
                rules.push((vec![], a));
                HornRules::new(self.classes.len() as u32, &rules)
                    .map_err(|e| format!("fastwsp refused the class rules: {e}"))
                    .and_then(|rules| {
                        let closure = horn_closure(&rules);
                        horn_check(&rules, &closure).map_err(|e| format!("fastwsp's check refused the class closure: {e}"))?;
                        self.closures += 1;
                        Ok(closure.derived().into_iter().map(|x| self.classes[x as usize]).chain([t]).collect())
                    })
            }
        };
        self.supers.insert(t, out.clone());
        out
    }

    fn instance_of(&mut self, v: u32, class: &Term) -> Result<bool, String> {
        let (Some(c), Some(ty)) = (self.g.id(class), self.rdf_type) else { return Ok(false) };
        if !self.in_data(v) {
            return Ok(false);
        }
        let types: Vec<u32> = self.g.objects(v, ty).collect();
        for t in types {
            if self.supers(t)?.contains(&c) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// The SHACL instances of `class` in the data, into `out`, and why some
    /// types were not closed.
    pub(super) fn instances(&mut self, class: &Term, out: &mut BTreeSet<u32>, why: &mut Vec<String>) {
        let g = self.g;
        let (Some(c), Some(ty)) = (g.id(class), self.rdf_type) else { return };
        let rows = g.with_predicate(ty);
        let mut i = 0;
        while i < rows.len() {
            let t = rows[i][1];
            let n = rows[i..].iter().take_while(|r| r[1] == t).count();
            match self.supers(t) {
                Ok(s) if s.contains(&c) => out.extend(rows[i..i + n].iter().map(|r| r[2])),
                Ok(_) => {}
                Err(e) => why.push(e),
            }
            i += n;
        }
    }

    /// The nodes of the data that conform to shape `si`, and how many could
    /// not be checked against it.
    pub(super) fn conforming(&mut self, si: usize) -> (Vec<u32>, usize) {
        let (mut yes, mut unknown) = (Vec::new(), 0);
        for n in self.g.nodes() {
            match self.conforms(si, n) {
                Tri::Yes => yes.push(n),
                Tri::Unknown => unknown += 1,
                Tri::No => {}
            }
        }
        (yes, unknown)
    }

    fn focus_nodes(&mut self, si: usize) -> (BTreeSet<u32>, Vec<String>) {
        let (g, shapes) = (self.g, self.shapes);
        let mut out = BTreeSet::new();
        let mut why = Vec::new();
        for target in &shapes[si].targets {
            match target {
                Target::Class(c) => self.instances(c, &mut out, &mut why),
                Target::Node(t) => {
                    out.insert(self.id(t));
                }
                Target::Expr(e) => {
                    let s = self.id(&shapes[si].node);
                    match self.eval(e, Some(s), &Scope::default()) {
                        Ok(nodes) => out.extend(nodes),
                        Err(stop) => why.push(stop.reason("sh:targetNode")),
                    }
                }
                Target::SubjectsOf(p) => {
                    if let Some(p) = g.iri(p.as_str()) {
                        out.extend(g.with_predicate(p).iter().map(|r| r[2]));
                    }
                }
                Target::ObjectsOf(p) => {
                    if let Some(p) = g.iri(p.as_str()) {
                        out.extend(g.with_predicate(p).iter().map(|r| r[1]));
                    }
                }
                Target::Where(w) => {
                    let (yes, unknown) = self.conforming(*w);
                    out.extend(yes);
                    if unknown > 0 {
                        why.push(format!("{unknown} nodes could not be checked against the sh:targetWhere shape, so its targets are not known"));
                    }
                }
            }
        }
        // the data names a node's shape by `sh:shape`
        if let (Term::NamedNode(_), Some(p)) = (&shapes[si].node, g.iri(&format!("{SH}shape"))) {
            if let Some(s) = g.id(&shapes[si].node) {
                out.extend(g.subjects(p, s));
            }
        }
        (out, why)
    }

    /// The values of `n` for each property, or `None` where it has none for
    /// any of them.
    fn key(&self, n: u32, properties: &[Option<u32>]) -> Option<Vec<Vec<u32>>> {
        if !self.in_data(n) {
            return None;
        }
        let key: Vec<Vec<u32>> = properties.iter().map(|p| p.map(|p| self.g.objects(n, p).collect()).unwrap_or_default()).collect();
        key.iter().any(|v| !v.is_empty()).then_some(key)
    }

    /// The target nodes of shape `si` and their keys for the properties, or
    /// why they are not known: a target not evaluated, or targets that
    /// depend on the shape itself.
    fn keys(&mut self, si: usize, properties: &[NamedNode]) -> Rc<Result<Keys, String>> {
        let at = (si, properties.to_vec());
        if let Some(k) = self.keys.get(&at) {
            return k.clone();
        }
        self.keys.insert(at.clone(), Rc::new(Err("the target nodes of the shape depend on the shape itself".to_string())));
        let (targets, mut why) = self.focus_nodes(si);
        why.extend(self.shapes[si].unread_targets.iter().cloned());
        let ids: Vec<Option<u32>> = properties.iter().map(|p| self.g.iri(p.as_str())).collect();
        let out = if why.is_empty() {
            let mut counts = HashMap::new();
            for &t in &targets {
                if let Some(key) = self.key(t, &ids) {
                    *counts.entry(key).or_insert(0) += 1;
                }
            }
            Ok(Keys { targets, counts })
        } else {
            Err(format!("the target nodes of the shape are not known, so no value node is compared with them: {}", why.join("; ")))
        };
        let out = Rc::new(out);
        self.keys.insert(at, out.clone());
        out
    }

    /// Every shape on every node it targets.
    pub fn run(&mut self, sink: &mut Sink) {
        let shapes = self.shapes;
        for (si, shape) in shapes.iter().enumerate() {
            if matches!(shape.deactivated, Deactivated::Yes) {
                continue;
            }
            if !shape.unknown.is_empty() {
                for why in &shape.unknown {
                    sink.unread.push(Unread { focus: None, shape: si, component: None, reason: why.clone() });
                }
                continue;
            }
            for why in &shape.unread_targets {
                sink.unread.push(Unread { focus: None, shape: si, component: None, reason: why.clone() });
            }
            let (foci, why) = self.focus_nodes(si);
            for reason in why {
                sink.unread.push(Unread { focus: None, shape: si, component: None, reason });
            }
            for f in foci {
                self.checks += 1;
                self.validate(si, f, sink);
            }
        }
    }

    /// The results of shape `si` on `focus`, into `sink`.
    /// Why a check or an evaluation one level deeper is not made, if it is not.
    pub(super) fn too_deep(&self) -> Option<String> {
        (self.stack.len() + self.depth >= MAX_NESTING).then(|| format!("shape checks and node expressions nest past {MAX_NESTING} levels"))
    }

    fn validate(&mut self, si: usize, focus: u32, sink: &mut Sink) {
        let shapes = self.shapes;
        let shape = &shapes[si];
        match &shape.deactivated {
            Deactivated::No => {}
            Deactivated::Yes => return,
            Deactivated::Expr(e) => {
                let (yes, no) = (self.id(&Term::Literal(Literal::from(true))), self.id(&Term::Literal(Literal::from(false))));
                match self.eval(e, Some(focus), &Scope::default()) {
                    Ok(out) if out == [yes] => return,
                    Ok(out) if out == [no] => {}
                    Ok(out) => {
                        let gave: Vec<String> = out.iter().map(|&n| self.term(n).to_string()).collect();
                        let reason = format!("sh:deactivated: evaluation failure: its node expression gave ({}), not true or false alone", gave.join(" "));
                        sink.unread.push(Unread { focus: Some(self.term(focus)), shape: si, component: None, reason });
                        return;
                    }
                    Err(stop) => {
                        sink.unread.push(Unread { focus: Some(self.term(focus)), shape: si, component: None, reason: stop.reason("sh:deactivated") });
                        return;
                    }
                }
            }
        }
        if !shape.unknown.is_empty() {
            sink.unread.push(Unread { focus: Some(self.term(focus)), shape: si, component: None, reason: shape.unknown.join("; ") });
            return;
        }
        if let Some(reason) = self.too_deep() {
            sink.unread.push(Unread { focus: Some(self.term(focus)), shape: si, component: None, reason });
            return;
        }
        if self.stack.contains(&(si, focus)) {
            sink.unread.push(Unread {
                focus: Some(self.term(focus)),
                shape: si,
                component: None,
                reason: "a shape that reaches itself on the same node is not evaluated".to_string(),
            });
            return;
        }
        let values = match &shape.path {
            None => vec![focus],
            Some(Ok(p)) => {
                let mut values = self.values(focus, p, shape.walk.as_ref());
                // the output nodes of sh:values, then where there are no value nodes those of sh:defaultValue
                for (what, e) in [("sh:values", &shape.values), ("sh:defaultValue", &shape.default_value)] {
                    let Some(e) = e.as_ref().filter(|_| what == "sh:values" || values.is_empty()) else { continue };
                    match self.eval(e, Some(focus), &Scope::default()) {
                        Ok(out) => {
                            for x in out {
                                if !values.contains(&x) {
                                    values.push(x);
                                }
                            }
                        }
                        Err(stop) => {
                            sink.unread.push(Unread { focus: Some(self.term(focus)), shape: si, component: None, reason: stop.reason(what) });
                            return;
                        }
                    }
                }
                values
            }
            Some(Err(why)) => {
                sink.unread.push(Unread { focus: Some(self.term(focus)), shape: si, component: None, reason: why.clone() });
                return;
            }
        };
        self.stack.push((si, focus));
        if self.meets(si, focus, sink) {
            for c in &shape.components {
                self.component(si, focus, &values, c, sink);
            }
        }
        self.stack.pop();
    }

    /// Whether `focus` meets the conditions of shape `si`, conforming to
    /// each; where it does not, the shape does not apply to it. A condition
    /// it may or may not conform to, and none it does not, leaves the shape
    /// unevaluated on it.
    fn meets(&mut self, si: usize, focus: u32, sink: &mut Sink) -> bool {
        let answers: Vec<Tri> = self.shapes[si].conditions.iter().map(|&c| self.conforms(c, focus)).collect();
        if answers.contains(&Tri::No) {
            return false;
        }
        if answers.contains(&Tri::Unknown) {
            sink.unread.push(Unread {
                focus: Some(self.term(focus)),
                shape: si,
                component: None,
                reason: "a condition of the shape could not be evaluated on the focus node".to_string(),
            });
            return false;
        }
        true
    }

    /// Whether `v` conforms to shape `si`: no result of a disallowed
    /// severity, the report's set, and nothing unevaluated.
    pub(super) fn conforms(&mut self, si: usize, v: u32) -> Tri {
        let mut inner = Sink::default();
        self.validate(si, v, &mut inner);
        if inner.found.iter().any(|f| self.disallowed.contains(self.shapes[f.shape].severity.as_str())) {
            Tri::No
        } else if !inner.unread.is_empty() {
            Tri::Unknown
        } else {
            Tri::Yes
        }
    }

    fn component(&mut self, si: usize, focus: u32, values: &[u32], c: &Component, sink: &mut Sink) {
        let focus_term = self.term(focus);
        let found = |sink: &mut Sink, value: Option<Term>| sink.found.push(Found { focus: focus_term.clone(), shape: si, value, component: c.iri(), path: None });
        let unread = |sink: &mut Sink, reason: String| sink.unread.push(Unread { focus: Some(focus_term.clone()), shape: si, component: Some(c.iri()), reason });
        match c {
            Component::Class(classes) => {
                for &v in values {
                    // an instance of any of the classes will do
                    let mut answer = Ok(false);
                    for class in classes {
                        match self.instance_of(v, class) {
                            Ok(true) => {
                                answer = Ok(true);
                                break;
                            }
                            Ok(false) => {}
                            Err(why) => answer = Err(why),
                        }
                    }
                    match answer {
                        Ok(true) => {}
                        Ok(false) => found(sink, Some(self.term(v))),
                        Err(why) => unread(sink, why),
                    }
                }
            }
            Component::Datatype(datatypes) => {
                for &v in values {
                    let t = self.term(v);
                    match &t {
                        Term::Literal(l) if datatypes.iter().any(|d| l.datatype() == d.as_ref()) => match number::well_formed(l) {
                            Ok(true) => {}
                            Ok(false) => found(sink, Some(t)),
                            Err(why) => unread(sink, why),
                        },
                        _ => found(sink, Some(t)),
                    }
                }
            }
            Component::NodeKind(kinds) => {
                for &v in values {
                    let t = self.term(v);
                    let (iri, blank, literal) = (matches!(t, Term::NamedNode(_)), matches!(t, Term::BlankNode(_)), matches!(t, Term::Literal(_)));
                    let ok = kinds.iter().any(|k| match k {
                        NodeKind::Iri => iri,
                        NodeKind::BlankNode => blank,
                        NodeKind::Literal => literal,
                        NodeKind::BlankNodeOrIri => blank || iri,
                        NodeKind::BlankNodeOrLiteral => blank || literal,
                        NodeKind::IriOrLiteral => iri || literal,
                        NodeKind::TripleTerm => false,
                    });
                    if !ok {
                        found(sink, Some(t));
                    }
                }
            }
            Component::MinCount(n) => {
                if (values.len() as u64) < *n {
                    found(sink, None);
                }
            }
            Component::MaxCount(n) => {
                if (values.len() as u64) > *n {
                    found(sink, None);
                }
            }
            Component::Range(b, bound) => {
                for &v in values {
                    let t = self.term(v);
                    match number::compare(&t, bound) {
                        Compared::Ordered(o) => {
                            let ok = match b {
                                Bound::MinInclusive => o.is_ge(),
                                Bound::MaxInclusive => o.is_le(),
                                Bound::MinExclusive => o.is_gt(),
                                Bound::MaxExclusive => o.is_lt(),
                            };
                            if !ok {
                                found(sink, Some(t));
                            }
                        }
                        Compared::Incomparable => found(sink, Some(t)),
                        Compared::Unread(why) => unread(sink, why),
                    }
                }
            }
            Component::MinLength(n) | Component::MaxLength(n) => {
                for &v in values {
                    let t = self.term(v);
                    let ok = text(&t).map(|s| {
                        let len = s.chars().count() as u64;
                        if matches!(c, Component::MinLength(_)) { len >= *n } else { len <= *n }
                    });
                    if ok != Some(true) {
                        found(sink, Some(t));
                    }
                }
            }
            Component::Pattern(Err(why)) => unread(sink, why.clone()),
            Component::Pattern(Ok(a)) => {
                for &v in values {
                    let t = self.term(v);
                    if !text(&t).is_some_and(|s| regex::matches(a, s)) {
                        found(sink, Some(t));
                    }
                }
            }
            Component::In(list) => {
                for &v in values {
                    let t = self.term(v);
                    if !list.contains(&t) {
                        found(sink, Some(t));
                    }
                }
            }
            Component::HasValue(want) => {
                if !values.iter().any(|&v| &self.term(v) == want) {
                    found(sink, None);
                }
            }
            Component::Property(p) => {
                for &v in values {
                    self.validate(*p, v, sink);
                }
            }
            Component::Node(s) | Component::Not(s) => {
                for &v in values {
                    let mut answer = self.conforms(*s, v);
                    if matches!(c, Component::Not(_)) {
                        answer = match answer {
                            Tri::Yes => Tri::No,
                            Tri::No => Tri::Yes,
                            Tri::Unknown => Tri::Unknown,
                        };
                    }
                    self.answer(answer, si, focus, v, c, sink);
                }
            }
            Component::And(list) | Component::Or(list) | Component::Xone(list) => {
                for &v in values {
                    let answers: Vec<Tri> = list.iter().map(|&s| self.conforms(s, v)).collect();
                    let count = |x: Tri| answers.iter().filter(|&&a| a == x).count();
                    let answer = match c {
                        Component::And(_) if count(Tri::No) > 0 => Tri::No,
                        Component::Or(_) if count(Tri::Yes) > 0 => Tri::Yes,
                        Component::Xone(_) if count(Tri::Yes) > 1 => Tri::No,
                        _ if count(Tri::Unknown) > 0 => Tri::Unknown,
                        Component::And(_) => Tri::Yes,
                        Component::Or(_) => Tri::No,
                        _ if count(Tri::Yes) == 1 => Tri::Yes,
                        _ => Tri::No,
                    };
                    self.answer(answer, si, focus, v, c, sink);
                }
            }
            Component::Pair(pair, other) => {
                let others = self.values(focus, &other.path, other.walk.as_ref());
                match pair {
                    Pair::Equals => {
                        for &v in values.iter().filter(|v| !others.contains(v)) {
                            found(sink, Some(self.term(v)));
                        }
                        for &o in others.iter().filter(|o| !values.contains(o)) {
                            found(sink, Some(self.term(o)));
                        }
                    }
                    Pair::Disjoint => {
                        for &v in values.iter().filter(|v| others.contains(v)) {
                            found(sink, Some(self.term(v)));
                        }
                    }
                    Pair::SubsetOf => {
                        for &v in values.iter().filter(|v| !others.contains(v)) {
                            found(sink, Some(self.term(v)));
                        }
                    }
                    Pair::LessThan | Pair::LessThanOrEquals => {
                        // one result for each pair, as SHACL counts them
                        for &v in values {
                            let t = self.term(v);
                            for &o in &others {
                                match number::order(&t, &self.term(o)) {
                                    Compared::Ordered(ord) if (*pair == Pair::LessThan && ord.is_lt()) || (*pair == Pair::LessThanOrEquals && ord.is_le()) => {}
                                    Compared::Ordered(_) | Compared::Incomparable => found(sink, Some(t.clone())),
                                    Compared::Unread(why) => unread(sink, why),
                                }
                            }
                        }
                    }
                }
            }
            Component::LanguageIn(ranges) => {
                for &v in values {
                    let t = self.term(v);
                    let tag = match &t {
                        Term::Literal(l) => l.language(),
                        _ => None,
                    };
                    if !tag.is_some_and(|tag| ranges.iter().any(|r| lang_matches(tag, r))) {
                        found(sink, Some(t.clone()));
                    }
                }
            }
            Component::UniqueLang => {
                let mut tags: BTreeMap<String, usize> = BTreeMap::new();
                for &v in values {
                    if let Term::Literal(l) = self.term(v) {
                        if let Some(tag) = l.language().filter(|t| !t.is_empty()) {
                            *tags.entry(tag.to_ascii_lowercase()).or_default() += 1;
                        }
                    }
                }
                for _ in tags.values().filter(|&&n| n > 1) {
                    found(sink, None);
                }
            }
            Component::Closed { allowed, ignored } => {
                let g = self.g;
                let rdf_type = format!("{RDF}type");
                for &v in values.iter().filter(|&&v| self.in_data(v)) {
                    let mut ok: BTreeSet<&str> = ignored.iter().map(String::as_str).collect();
                    match allowed {
                        Allowed::Listed(ps) => ok.extend(ps.iter().map(String::as_str)),
                        Allowed::ByTypes(by) => {
                            ok.insert(&rdf_type);
                            for t in self.rdf_type.into_iter().flat_map(|p| g.objects(v, p)) {
                                ok.extend(by.get(g.term(t)).into_iter().flatten().map(String::as_str));
                            }
                        }
                    }
                    for &[_, p, o] in g.about(v) {
                        let Term::NamedNode(p) = g.term(p) else { continue };
                        if !ok.contains(p.as_str()) {
                            sink.found.push(Found { focus: focus_term.clone(), shape: si, value: Some(g.term(o).clone()), component: c.iri(), path: Some(p.clone()) });
                        }
                    }
                }
            }
            Component::QualifiedMin { shape, siblings, count } | Component::QualifiedMax { shape, siblings, count } => {
                // value nodes that conform to the shape and to none of its siblings
                let (mut yes, mut unknown) = (0u64, 0u64);
                for &v in values {
                    let mut answer = self.conforms(*shape, v);
                    for &s in siblings {
                        if answer == Tri::No {
                            break;
                        }
                        match self.conforms(s, v) {
                            Tri::Yes => answer = Tri::No,
                            Tri::Unknown => answer = Tri::Unknown,
                            Tri::No => {}
                        }
                    }
                    match answer {
                        Tri::Yes => yes += 1,
                        Tri::Unknown => unknown += 1,
                        Tri::No => {}
                    }
                }
                let (fails, holds) = match c {
                    Component::QualifiedMin { .. } => (yes + unknown < *count, yes >= *count),
                    _ => (yes > *count, yes + unknown <= *count),
                };
                if fails {
                    found(sink, None);
                } else if !holds {
                    unread(sink, format!("{unknown} value nodes could not be checked against the qualified shape, so the count is not known"));
                }
            }
            Component::SingleLine => {
                for &v in values {
                    let t = self.term(v);
                    if matches!(&t, Term::Literal(l) if l.value().contains(['\n', '\u{0B}', '\u{0C}', '\r'])) {
                        found(sink, Some(t));
                    }
                }
            }
            Component::MemberShape(s) => {
                for &v in values {
                    let Some(members) = self.members(v) else {
                        found(sink, Some(self.term(v)));
                        continue;
                    };
                    let answers: Vec<Tri> = members.iter().map(|&m| self.conforms(*s, m)).collect();
                    let answer = if answers.contains(&Tri::No) {
                        Tri::No
                    } else if answers.contains(&Tri::Unknown) {
                        Tri::Unknown
                    } else {
                        Tri::Yes
                    };
                    self.answer(answer, si, focus, v, c, sink);
                }
            }
            Component::MinListLength(_) | Component::MaxListLength(_) | Component::UniqueMembers => {
                for &v in values {
                    let ok = self.members(v).is_some_and(|m| match c {
                        Component::MinListLength(n) => m.len() as u64 >= *n,
                        Component::MaxListLength(n) => m.len() as u64 <= *n,
                        _ => m.iter().collect::<HashSet<_>>().len() == m.len(),
                    });
                    if !ok {
                        found(sink, Some(self.term(v)));
                    }
                }
            }
            Component::SomeValue(s) => {
                let answers: Vec<Tri> = values.iter().map(|&v| self.conforms(*s, v)).collect();
                let unknown = answers.iter().filter(|&&a| a == Tri::Unknown).count();
                if !answers.contains(&Tri::Yes) {
                    if unknown > 0 {
                        unread(sink, format!("{unknown} value nodes could not be checked against the shape, and no other conforms"));
                    } else {
                        found(sink, None);
                    }
                }
            }
            Component::RootClass(classes) => {
                for &v in values {
                    let t = self.term(v);
                    // the class itself, or a subclass of it in the data
                    let answer = match &t {
                        Term::NamedNode(_) if classes.contains(&t) => Ok(true),
                        Term::NamedNode(_) if self.in_data(v) => self.supers(v).map(|s| classes.iter().any(|k| self.g.id(k).is_some_and(|k| s.contains(&k)))),
                        _ => Ok(false),
                    };
                    match answer {
                        Ok(true) => {}
                        Ok(false) => found(sink, Some(t)),
                        Err(why) => unread(sink, why),
                    }
                }
            }
            Component::UniqueValuesFor(properties) => match self.keys(si, properties).as_ref() {
                Err(why) => unread(sink, why.clone()),
                Ok(keys) => {
                    let ids: Vec<Option<u32>> = properties.iter().map(|p| self.g.iri(p.as_str())).collect();
                    for &v in values {
                        // another target node with the same values for every property
                        let same = self.key(v, &ids).map_or(0, |key| keys.counts.get(&key).copied().unwrap_or(0) - usize::from(keys.targets.contains(&v)));
                        if same > 0 {
                            found(sink, None);
                        }
                    }
                }
            },
            Component::Expression(e) => {
                let yes = self.id(&Term::Literal(Literal::from(true)));
                for &v in values {
                    let scope = Scope { vars: vec![("value".to_string(), v)], args: Vec::new() };
                    match self.eval(e, Some(focus), &scope) {
                        Ok(out) if out == [yes] => {}
                        Ok(_) => found(sink, Some(self.term(v))),
                        Err(stop) => unread(sink, stop.reason("sh:expression")),
                    }
                }
            }
            Component::NodeByExpression(e) => {
                for &v in values {
                    match self.eval(e, Some(v), &Scope::default()) {
                        Ok(out) => {
                            for s in out {
                                match self.named.get(&self.term(s)).copied() {
                                    Some(t) => {
                                        let answer = self.conforms(t, v);
                                        self.answer(answer, si, focus, v, c, sink);
                                    }
                                    None => unread(sink, format!("sh:nodeByExpression: evaluation failure: {} is not the IRI of a shape", self.term(s))),
                                }
                            }
                        }
                        Err(stop) => unread(sink, stop.reason("sh:nodeByExpression")),
                    }
                }
            }
            Component::Unevaluated { reason, .. } => unread(sink, reason.clone()),
        }
    }

    /// A nested shape's answer on value `v`, as a result, nothing, or a check
    /// not made.
    fn answer(&self, answer: Tri, si: usize, focus: u32, v: u32, c: &Component, sink: &mut Sink) {
        let focus = self.term(focus);
        match answer {
            Tri::Yes => {}
            Tri::No => sink.found.push(Found { focus, shape: si, value: Some(self.term(v)), component: c.iri(), path: None }),
            Tri::Unknown => sink.unread.push(Unread {
                focus: Some(focus),
                shape: si,
                component: Some(c.iri()),
                reason: format!("a nested shape could not be evaluated on {}", self.term(v)),
            }),
        }
    }
}

/// The text `sh:pattern` and the length components read: a literal's lexical
/// form or an IRI; a blank node has none.
fn text(t: &Term) -> Option<&str> {
    match t {
        Term::NamedNode(n) => Some(n.as_str()),
        Term::Literal(l) => Some(l.value()),
        _ => None,
    }
}

/// SPARQL's `langMatches` with a basic language range (RFC 4647 §3.3.1): the
/// tag, or the tag up to a hyphen, equals the range, ignoring case; `*` takes
/// any tag.
fn lang_matches(tag: &str, range: &str) -> bool {
    let tag = tag.to_ascii_lowercase();
    match range {
        "*" => !tag.is_empty(),
        r => tag == r || tag.strip_prefix(r).is_some_and(|rest| rest.starts_with('-')),
    }
}
