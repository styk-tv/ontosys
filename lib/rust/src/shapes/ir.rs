//! Shapes read into a closed form, as rudof's `ir` holds them: each shape with
//! its path, targets and a closed list of components. What is not read here
//! becomes an [`Component::Unevaluated`] that says why, so that no constraint
//! of a shapes graph is ever skipped without a word. A term that is not one
//! more constraint, and could change any result (`sh:condition`, or an `sh:`
//! term not known here), leaves the whole shape unevaluated instead
//! ([`Shape::unknown`]): it is never read as a constraint, and never skipped.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::rc::Rc;

use fastwsp::ground::pattern::{Automaton, Pattern, MAX_STATES};
use oxigraph::model::{Literal, NamedNode, Term};

use super::expr::{self, Expr, Functions};
use super::graph::Graph;
use super::{number, regex, RDF, RDFS, SH};

/// The values a property shape follows from its focus node: a SHACL path.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Path {
    /// The objects of the focus node by the predicate.
    Predicate(NamedNode),
    /// The path walked backwards (`sh:inversePath`).
    Inverse(Box<Path>),
    /// Each path after the one before (an RDF list).
    Sequence(Vec<Path>),
    /// Any of the paths (`sh:alternativePath`).
    Alternative(Vec<Path>),
    /// The path any number of times, none included (`sh:zeroOrMorePath`).
    ZeroOrMore(Box<Path>),
    /// The path once or more (`sh:oneOrMorePath`).
    OneOrMore(Box<Path>),
    /// The path once or not at all (`sh:zeroOrOnePath`).
    ZeroOrOne(Box<Path>),
}

impl Path {
    /// The path in SPARQL's property-path syntax, every part that is not one
    /// predicate in brackets: `<p>`, `^<p>`, `<p>/(^<q>)`, `(<p>|<q>)*`.
    pub fn text(&self) -> String {
        let part = |p: &Path| match p {
            Path::Predicate(_) => p.text(),
            _ => format!("({})", p.text()),
        };
        let parts = |ps: &[Path], by: &str| ps.iter().map(part).collect::<Vec<_>>().join(by);
        match self {
            Path::Predicate(p) => format!("<{}>", p.as_str()),
            Path::Inverse(p) => format!("^{}", part(p)),
            Path::Sequence(ps) => parts(ps, "/"),
            Path::Alternative(ps) => parts(ps, "|"),
            Path::ZeroOrMore(p) => format!("{}*", part(p)),
            Path::OneOrMore(p) => format!("{}+", part(p)),
            Path::ZeroOrOne(p) => format!("{}?", part(p)),
        }
    }

    /// The single predicate a path follows forward or backward in one step, if
    /// it is that simple.
    pub fn step(&self) -> Option<(&NamedNode, bool)> {
        match self {
            Path::Predicate(p) => Some((p, false)),
            Path::Inverse(p) => match p.as_ref() {
                Path::Predicate(p) => Some((p, true)),
                _ => None,
            },
            _ => None,
        }
    }
}

/// A path of more than one step, as fastwsp's automaton (PATTERN-DERIVATIVE)
/// over the steps it may take: letter `2i` follows its `i`-th predicate
/// forward, `2i + 1` backward. The transitions are tabulated once.
#[derive(Debug, Clone)]
pub struct Walk {
    /// The predicates, in the order the letters number them.
    pub predicates: Vec<NamedNode>,
    /// `next[state * letters + letter]`, or `u32::MAX` where the walk dies.
    pub next: Vec<u32>,
    pub accepts: Vec<bool>,
}

impl Walk {
    /// The automaton of `path`, starting in state 0, or why fastwsp refused it.
    pub fn of(path: &Path) -> Result<Walk, String> {
        let mut predicates = Vec::new();
        let refused = |e: fastwsp::Error| format!("fastwsp refused the automaton of the path {}: {e}", path.text());
        let pattern = steps(path, false, &mut predicates).map_err(refused)?;
        let automaton = Automaton::compile(&pattern, MAX_STATES).map_err(refused)?;
        let letters = 2 * predicates.len();
        let states = automaton.states() as usize;
        let mut next = vec![u32::MAX; states * letters];
        let mut accepts = vec![false; states];
        for s in 0..states {
            accepts[s] = automaton.accepts(s as u32).map_err(refused)?;
            for l in 0..letters {
                let t = automaton.next(s as u32, automaton.letter(l as u32)).map_err(refused)?;
                if automaton.alive(t).map_err(refused)? {
                    next[s * letters + l] = t;
                }
            }
        }
        Ok(Walk { predicates, next, accepts })
    }
}

/// The pattern of the steps `path` takes, backwards when `inverse`: an
/// inverse turns a sequence round and each step over.
fn steps(path: &Path, inverse: bool, predicates: &mut Vec<NamedNode>) -> Result<Pattern, fastwsp::Error> {
    let each = |ps: &[Path], predicates: &mut Vec<NamedNode>| ps.iter().map(|p| steps(p, inverse, predicates)).collect::<Result<Vec<_>, _>>();
    match path {
        Path::Predicate(p) => {
            let i = match predicates.iter().position(|q| q == p) {
                Some(i) => i,
                None => {
                    predicates.push(p.clone());
                    predicates.len() - 1
                }
            };
            let letter = (2 * i + usize::from(inverse)) as u32;
            Pattern::symbols(&[(letter, letter)])
        }
        Path::Inverse(p) => steps(p, !inverse, predicates),
        Path::Sequence(ps) => {
            let mut parts = each(ps, predicates)?;
            if inverse {
                parts.reverse();
            }
            Pattern::seq(&parts)
        }
        Path::Alternative(ps) => Pattern::alt(&each(ps, predicates)?),
        Path::ZeroOrMore(p) => steps(p, inverse, predicates)?.star(),
        Path::OneOrMore(p) => {
            let once = steps(p, inverse, predicates)?;
            let more = once.star()?;
            Pattern::seq(&[once, more])
        }
        Path::ZeroOrOne(p) => Pattern::alt(&[Pattern::empty(), steps(p, inverse, predicates)?]),
    }
}

/// Which nodes a shape is checked on.
#[derive(Debug, Clone)]
pub enum Target {
    /// Every instance of the class, its subclasses included.
    Class(Term),
    /// The node itself.
    Node(Term),
    /// The output nodes of an `sh:targetNode` node expression, evaluated with
    /// the shape as its focus node.
    Expr(Expr),
    /// Every subject of the predicate.
    SubjectsOf(NamedNode),
    /// Every object of the predicate.
    ObjectsOf(NamedNode),
    /// Every node of the data that conforms to the shape (`sh:targetWhere`).
    Where(usize),
}

/// `sh:nodeKind`'s values.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeKind {
    Iri,
    BlankNode,
    Literal,
    BlankNodeOrIri,
    BlankNodeOrLiteral,
    IriOrLiteral,
    /// SHACL 1.2's: no term read here is one, as RDF 1.2's syntax is not read.
    TripleTerm,
}

/// The four range components.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    MinInclusive,
    MaxInclusive,
    MinExclusive,
    MaxExclusive,
}

/// One constraint of a shape.
#[derive(Debug, Clone)]
pub enum Component {
    /// The classes of `sh:class`: one, or the members of a list, any of which
    /// will do.
    Class(Vec<Term>),
    /// The datatypes of `sh:datatype`: one, or the members of a list.
    Datatype(Vec<NamedNode>),
    /// The node kinds of `sh:nodeKind`: one, or the members of a list, any
    /// of which will do.
    NodeKind(Vec<NodeKind>),
    MinCount(u64),
    MaxCount(u64),
    Range(Bound, Term),
    MinLength(u64),
    MaxLength(u64),
    /// The automaton, or why the pattern was not read.
    Pattern(Result<Box<Automaton>, String>),
    In(Vec<Term>),
    HasValue(Term),
    Node(usize),
    Property(usize),
    And(Vec<usize>),
    Or(Vec<usize>),
    Xone(Vec<usize>),
    Not(usize),
    /// The value nodes against the nodes another path reaches from the focus.
    Pair(Pair, Other),
    /// The basic language ranges a value node's tag must match one of,
    /// lowercased.
    LanguageIn(Vec<String>),
    /// No two value nodes with the same language tag.
    UniqueLang,
    /// The only predicates a value node may be the subject of.
    Closed { allowed: Allowed, ignored: BTreeSet<String> },
    /// At least so many value nodes conform to the shape and to none of its
    /// siblings.
    QualifiedMin { shape: usize, siblings: Vec<usize>, count: u64 },
    /// At most so many.
    QualifiedMax { shape: usize, siblings: Vec<usize>, count: u64 },
    /// No value node's text holds a line break (U+000A to U+000D).
    SingleLine,
    /// Each value node is a SHACL list whose members all conform to the
    /// shape.
    MemberShape(usize),
    /// Each value node is a SHACL list of at least so many members.
    MinListLength(u64),
    /// At most so many.
    MaxListLength(u64),
    /// Each value node is a SHACL list with no member twice.
    UniqueMembers,
    /// At least one value node conforms to the shape.
    SomeValue(usize),
    /// Each value node is one of the classes, or a subclass of one in the
    /// data.
    RootClass(Vec<Term>),
    /// No other target node of the shape has the same values as a value node
    /// for all of the properties.
    UniqueValuesFor(Vec<NamedNode>),
    /// The node expression gives exactly `true` for each value node, bound
    /// to the scope's `value`.
    Expression(Expr),
    /// Each value node conforms to each shape the node expression gives,
    /// evaluated with the value node as its focus node.
    NodeByExpression(Expr),
    /// A constraint not evaluated here: its component, and why.
    Unevaluated { component: String, reason: String },
}

/// What a property pair asks of the value nodes and the other nodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Pair {
    Equals,
    Disjoint,
    /// Each value node is one of the other nodes.
    SubsetOf,
    LessThan,
    LessThanOrEquals,
}

/// The other path of a property pair, and its automaton when it is longer
/// than one step.
#[derive(Debug, Clone)]
pub struct Other {
    pub path: Path,
    pub walk: Option<Walk>,
}

impl Other {
    fn of(path: Path) -> Result<Other, String> {
        let walk = match path.step() {
            Some(_) => None,
            None => Some(Walk::of(&path)?),
        };
        Ok(Other { path, walk })
    }
}

/// The predicates `sh:closed` allows.
#[derive(Debug, Clone)]
pub enum Allowed {
    /// `true`: the IRI paths of the shape's property shapes.
    Listed(BTreeSet<String>),
    /// `sh:ByTypes`: by each type of the value node in the data, the
    /// predicates its shapes allow (types with none left out), and `rdf:type`.
    ByTypes(HashMap<Term, BTreeSet<String>>),
}

impl Component {
    /// The IRI of the constraint component, as a report names it.
    pub fn iri(&self) -> String {
        let local = match self {
            Component::Class(_) => "Class",
            Component::Datatype(_) => "Datatype",
            Component::NodeKind(_) => "NodeKind",
            Component::MinCount(_) => "MinCount",
            Component::MaxCount(_) => "MaxCount",
            Component::Range(Bound::MinInclusive, _) => "MinInclusive",
            Component::Range(Bound::MaxInclusive, _) => "MaxInclusive",
            Component::Range(Bound::MinExclusive, _) => "MinExclusive",
            Component::Range(Bound::MaxExclusive, _) => "MaxExclusive",
            Component::MinLength(_) => "MinLength",
            Component::MaxLength(_) => "MaxLength",
            Component::Pattern(_) => "Pattern",
            Component::In(_) => "In",
            Component::HasValue(_) => "HasValue",
            Component::Node(_) => "Node",
            Component::Property(_) => "Property",
            Component::And(_) => "And",
            Component::Or(_) => "Or",
            Component::Xone(_) => "Xone",
            Component::Not(_) => "Not",
            Component::Pair(Pair::Equals, _) => "Equals",
            Component::Pair(Pair::Disjoint, _) => "Disjoint",
            Component::Pair(Pair::SubsetOf, _) => "SubsetOf",
            Component::Pair(Pair::LessThan, _) => "LessThan",
            Component::Pair(Pair::LessThanOrEquals, _) => "LessThanOrEquals",
            Component::LanguageIn(_) => "LanguageIn",
            Component::UniqueLang => "UniqueLang",
            Component::Closed { .. } => "Closed",
            Component::QualifiedMin { .. } => "QualifiedMinCount",
            Component::QualifiedMax { .. } => "QualifiedMaxCount",
            Component::SingleLine => "SingleLine",
            Component::MemberShape(_) => "MemberShape",
            Component::MinListLength(_) => "MinListLength",
            Component::MaxListLength(_) => "MaxListLength",
            Component::UniqueMembers => "UniqueMembers",
            Component::SomeValue(_) => "SomeValue",
            Component::RootClass(_) => "RootClass",
            Component::UniqueValuesFor(_) => "UniqueValuesFor",
            Component::Expression(_) => "Expression",
            Component::NodeByExpression(_) => "NodeByExpression",
            Component::Unevaluated { component, .. } => return component.clone(),
        };
        format!("{SH}{local}ConstraintComponent")
    }
}

/// One shape, node or property.
#[derive(Debug, Clone)]
pub struct Shape {
    /// The shape's node in the shapes graph.
    pub node: Term,
    /// The shape's name: its IRI, or for a blank node where it hangs.
    pub name: String,
    /// A property shape's path, or why it is not read; none for a node shape.
    pub path: Option<Result<Path, String>>,
    /// The automaton of a path of more than one step.
    pub walk: Option<Walk>,
    pub targets: Vec<Target>,
    /// Targets not evaluated here, each with why.
    pub unread_targets: Vec<String>,
    pub components: Vec<Component>,
    pub severity: NamedNode,
    pub messages: Vec<Term>,
    pub deactivated: Deactivated,
    /// Why the whole shape is not evaluated: a term that could change any of
    /// its results, such as an `sh:` term this checker does not know. Such a
    /// term is never read as one more constraint, and never skipped.
    pub unknown: Vec<String>,
    /// The node expression whose output nodes `sh:values` adds to the value
    /// nodes.
    pub values: Option<Expr>,
    /// The node expression whose output nodes `sh:defaultValue` gives when
    /// there are no value nodes.
    pub default_value: Option<Expr>,
    /// The shapes a focus node must conform to for this one to apply to it:
    /// its `sh:condition`s, and for one that is both a node shape and a
    /// class, its superclasses that are both too.
    pub conditions: Vec<usize>,
}

/// Whether a shape is deactivated (`sh:deactivated`).
#[derive(Debug, Clone)]
pub enum Deactivated {
    No,
    Yes,
    /// By a node expression's output on each focus node: `true` deactivates
    /// it there, `false` does not, anything else is a failure.
    Expr(Expr),
}

/// The local name of a SHACL IRI.
fn sh_local(iri: &str) -> Option<&str> {
    iri.strip_prefix(SH)
}

/// The component IRI of a SHACL parameter, by SHACL's own naming.
fn component_of(parameter: &str) -> String {
    match parameter {
        "sparql" => format!("{SH}SPARQLConstraintComponent"),
        "qualifiedValueShape" => format!("{SH}QualifiedMinCountConstraintComponent"),
        p => {
            let mut c = p.chars();
            let first = c.next().map(|f| f.to_ascii_uppercase().to_string()).unwrap_or_default();
            format!("{SH}{first}{}ConstraintComponent", c.as_str())
        }
    }
}

/// A non-negative integer literal.
fn count(t: &Term) -> Option<u64> {
    let Term::Literal(l) = t else { return None };
    match number::literal(l) {
        number::Number::Exact(_) => l.value().strip_prefix('+').unwrap_or(l.value()).parse::<u64>().ok(),
        _ => None,
    }
}

/// How deep paths may nest: past it a path is taken to hold itself.
const MAX_PATH_DEPTH: usize = 64;

/// The members of the RDF list at `head`.
pub(super) fn list(g: &Graph, head: u32) -> Result<Vec<u32>, String> {
    let nil = Term::NamedNode(NamedNode::new_unchecked(format!("{RDF}nil")));
    let mut out = Vec::new();
    let mut at = head;
    while g.term(at) != &nil {
        let (Some(first), Some(rest)) = (g.one(at, &format!("{RDF}first")), g.one(at, &format!("{RDF}rest"))) else {
            return Err(format!("{} is not a well-formed list", g.term(head)));
        };
        out.push(first);
        if out.len() > g.triples() {
            return Err(format!("{} is a list with no end", g.term(head)));
        }
        at = rest;
    }
    Ok(out)
}

/// The parameters of the constraint components evaluated here.
const EVALUATED: [&str; 39] = [
    "class", "datatype", "nodeKind", "minCount", "maxCount", "minInclusive", "maxInclusive", "minExclusive", "maxExclusive", "minLength", "maxLength", "pattern", "in",
    "hasValue", "node", "property", "not", "and", "or", "xone", "equals", "disjoint", "lessThan", "lessThanOrEquals", "languageIn", "uniqueLang", "closed",
    "qualifiedValueShape", "singleLine", "memberShape", "minListLength", "maxListLength", "uniqueMembers", "subsetOf", "someValue", "rootClass",
    "uniqueValuesFor", "expression", "nodeByExpression",
];

/// The parameters of SHACL 1.2's other constraint components, not evaluated
/// here. Each is one more condition on the shape, so where another one fails
/// the shape still fails.
const KNOWN_UNEVALUATED: [&str; 2] = ["reifierShape", "sparql"];

/// Terms that are not constraints and change no result: targets, the
/// non-validating properties, parameters read with another, rules (run only
/// under `sh:entailment`, which is refused), data-graph terms, and the terms
/// of parameter declarations.
const NOT_CONSTRAINTS: [&str; 29] = [
    "path",
    "targetClass",
    "targetNode",
    "targetSubjectsOf",
    "targetObjectsOf",
    "severity",
    "message",
    "deactivated",
    "name",
    "description",
    "order",
    "group",
    "flags",
    "ignoredProperties",
    "qualifiedMinCount",
    "qualifiedMaxCount",
    "qualifiedValueShapesDisjoint",
    "reificationRequired",
    "agentInstruction",
    "codeIdentifier",
    "codeType",
    "intent",
    "unit",
    "rule",
    "incomplete",
    "incompleteURIStart",
    "shape",
    "optional",
    "keyParameter",
];

/// The classes `n` is a SHACL instance of in `g`: its types, and every class
/// above them by `rdfs:subClassOf`.
fn classes_of(g: &Graph, n: u32) -> BTreeSet<u32> {
    let mut seen = BTreeSet::new();
    let Some(ty) = g.iri(&format!("{RDF}type")) else { return seen };
    let sub = g.iri(&format!("{RDFS}subClassOf"));
    let mut todo: Vec<u32> = g.objects(n, ty).collect();
    while let Some(c) = todo.pop() {
        if seen.insert(c) {
            if let Some(sub) = sub {
                todo.extend(g.objects(c, sub));
            }
        }
    }
    seen
}

/// Whether `n` is a SHACL instance of any of the classes named.
pub(super) fn instance_of(g: &Graph, n: u32, classes: &[String]) -> bool {
    let of = classes_of(g, n);
    classes.iter().any(|c| g.iri(c).is_some_and(|c| of.contains(&c)))
}

/// `c`, and where it is a SHACL instance of both `sh:NodeShape` and
/// `rdfs:Class`, each of its superclasses in `g` that is both too, as SHACL
/// 1.2 reads a condition that is a class.
fn with_shape_superclasses(g: &Graph, c: u32) -> Vec<u32> {
    let both = |n: u32| instance_of(g, n, &[format!("{SH}NodeShape")]) && instance_of(g, n, &[format!("{RDFS}Class")]);
    let mut out = vec![c];
    if let (true, Some(sub)) = (both(c), g.iri(&format!("{RDFS}subClassOf"))) {
        let mut seen = BTreeSet::from([c]);
        let mut todo: Vec<u32> = g.objects(c, sub).collect();
        while let Some(x) = todo.pop() {
            if seen.insert(x) {
                if both(x) {
                    out.push(x);
                }
                todo.extend(g.objects(x, sub));
            }
        }
    }
    out
}

/// The members of the list at `o`, when it is a well-formed list of IRIs.
fn iri_list(g: &Graph, o: u32) -> Result<Vec<NamedNode>, String> {
    let members = list(g, o)?;
    let iris: Vec<NamedNode> = members
        .iter()
        .filter_map(|&m| match g.term(m) {
            Term::NamedNode(x) => Some(x.clone()),
            _ => None,
        })
        .collect();
    if iris.is_empty() || iris.len() < members.len() {
        return Err("is not a list of IRIs".to_string());
    }
    Ok(iris)
}

/// Whether an `xsd:boolean` parameter turns its component on: only the term
/// `true` does, as the W3C tests read SHACL ("1"^^xsd:boolean turns
/// `sh:uniqueLang` on in no test, and conforms in `uniqueLang-002`); `None`
/// for a term that is not an `xsd:boolean`.
pub(super) fn boolean(t: &Term) -> Option<bool> {
    match t {
        Term::Literal(l) if l.datatype().as_str() == "http://www.w3.org/2001/XMLSchema#boolean" => match l.value() {
            "true" => Some(true),
            "false" | "0" | "1" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// The IRI paths of `n`'s property shapes: SHACL's `sh:property/sh:path`.
fn property_paths(g: &Graph, n: u32, out: &mut BTreeSet<String>) {
    for x in g.all(n, &format!("{SH}property")) {
        for p in g.all(x, &format!("{SH}path")) {
            if let Term::NamedNode(p) = g.term(p) {
                out.insert(p.as_str().to_string());
            }
        }
    }
}

/// SHACL 1.2's `collectProperties` for `sh:closed sh:ByTypes`, each node
/// visited once.
fn collect_properties(g: &Graph, s: u32, seen: &mut HashSet<u32>, out: &mut BTreeSet<String>) {
    if !seen.insert(s) {
        return;
    }
    property_paths(g, s, out);
    if instance_of(g, s, &[format!("{RDFS}Class")]) {
        for o in g.all(s, &format!("{RDFS}subClassOf")) {
            collect_properties(g, o, seen, out);
        }
        if let Some(p) = g.iri(&format!("{SH}targetClass")) {
            for t in g.subjects(p, s).collect::<Vec<_>>() {
                collect_properties(g, t, seen, out);
            }
        }
    }
    if instance_of(g, s, &[format!("{SH}NodeShape")]) {
        for o in g.all(s, &format!("{SH}node")) {
            collect_properties(g, o, seen, out);
        }
    }
}

/// The predicates `sh:ByTypes` allows for each type the shapes graph gives
/// any: a type it says nothing about allows none.
fn by_types(g: &Graph) -> HashMap<Term, BTreeSet<String>> {
    let mut out = HashMap::new();
    for t in 0..g.terms() as u32 {
        let mut allowed = BTreeSet::new();
        collect_properties(g, t, &mut HashSet::new(), &mut allowed);
        if !allowed.is_empty() {
            out.insert(g.term(t).clone(), allowed);
        }
    }
    out
}

/// A shapes graph read: every shape, and why nothing at all can be evaluated
/// when something in the graph forbids it.
#[derive(Debug, Clone)]
pub struct Compiled {
    pub shapes: Vec<Shape>,
    /// Why no shape is evaluated: an `sh:entailment` this checker does not
    /// support, where SHACL requires a failure.
    pub refusals: Vec<String>,
    /// The body of each custom node expression function.
    pub functions: Vec<Rc<Expr>>,
    /// Each shape by its node in the shapes graph.
    index: HashMap<u32, usize>,
}

/// The parameters of the constraint components `g` declares, each with the
/// components, and the nodes declaring them, which are not shapes.
fn declared(g: &Graph) -> (HashMap<u32, Vec<u32>>, HashSet<u32>) {
    let sh = |l: &str| g.iri(&format!("{SH}{l}"));
    let mut custom: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut declarations: HashSet<u32> = HashSet::new();
    if let (Some(parameter), Some(path)) = (sh("parameter"), sh("path")) {
        for &[_, d, component] in g.with_predicate(parameter) {
            declarations.insert(d);
            for p in g.objects(d, path) {
                if matches!(g.term(p), Term::NamedNode(x) if sh_local(x.as_str()).is_none()) {
                    custom.entry(p).or_default().push(component);
                }
            }
        }
    }
    (custom, declarations)
}

/// Every shape of a shapes graph.
pub fn compile(g: &Graph) -> Compiled {
    let sh = |l: &str| g.iri(&format!("{SH}{l}"));
    let mut refusals = Vec::new();
    if let Some(e) = sh("entailment") {
        for &[_, regime, _] in g.with_predicate(e) {
            refusals.push(format!("sh:entailment {} is not supported here, so no shape is evaluated", g.term(regime)));
        }
    }
    let (custom, declarations) = declared(g);
    let mut c = Compiler { g, index: HashMap::new(), shapes: Vec::new(), custom, functions: expr::functions(g) };
    let mut roots: Vec<u32> = Vec::new();
    let classes: Vec<String> = ["NodeShape", "PropertyShape", "ShapeClass"].iter().map(|l| format!("{SH}{l}")).collect();
    let typed: BTreeSet<u32> = g.iri(&format!("{RDF}type")).map(|t| g.with_predicate(t).iter().map(|r| r[2]).collect()).unwrap_or_default();
    roots.extend(typed.into_iter().filter(|&n| instance_of(g, n, &classes)));
    let parameters = EVALUATED.iter().chain(&KNOWN_UNEVALUATED);
    for p in ["targetClass", "targetNode", "targetSubjectsOf", "targetObjectsOf", "target", "targetWhere", "path"].iter().chain(parameters) {
        if let Some(p) = sh(p) {
            roots.extend(g.with_predicate(p).iter().map(|t| t[2]).filter(|n| !declarations.contains(n)));
        }
    }
    // named shapes by name, then blank ones in the order the text gives them
    roots.sort_by_key(|&n| match g.term(n) {
        Term::NamedNode(i) => (false, i.as_str().to_string(), n),
        _ => (true, String::new(), n),
    });
    roots.dedup();
    for n in roots {
        let name = g.term(n).to_string();
        c.shape(n, name);
    }
    let bodies = c.functions.bodies.clone();
    let functions = bodies.into_iter().map(|b| Rc::new(c.expr(b, 0))).collect();
    Compiled { shapes: c.shapes, refusals, functions, index: c.index }
}

/// The node expression at `n` in the shapes graph `g`, read once more, with
/// the shapes it names added to `compiled`.
pub fn compile_expression(g: &Graph, compiled: &mut Compiled, n: u32) -> Expr {
    let (index, shapes) = (std::mem::take(&mut compiled.index), std::mem::take(&mut compiled.shapes));
    let mut c = Compiler { g, index, shapes, custom: declared(g).0, functions: expr::functions(g) };
    let e = c.expr(n, 0);
    (compiled.index, compiled.shapes) = (c.index, c.shapes);
    e
}

pub(super) struct Compiler<'a> {
    pub(super) g: &'a Graph,
    index: HashMap<u32, usize>,
    shapes: Vec<Shape>,
    /// Each parameter of a declared constraint component, with the components.
    custom: HashMap<u32, Vec<u32>>,
    /// The custom node expression functions the graph declares.
    pub(super) functions: Functions,
}

impl Compiler<'_> {
    /// The index of the shape at `n`, compiled once.
    pub(super) fn shape(&mut self, n: u32, name: String) -> usize {
        if let Some(&i) = self.index.get(&n) {
            return i;
        }
        let g = self.g;
        let i = self.shapes.len();
        self.index.insert(n, i);
        let violation = NamedNode::new_unchecked(format!("{SH}Violation"));
        self.shapes.push(Shape {
            node: g.term(n).clone(),
            name: name.clone(),
            path: None,
            walk: None,
            targets: Vec::new(),
            unread_targets: Vec::new(),
            components: Vec::new(),
            severity: violation,
            messages: Vec::new(),
            deactivated: Deactivated::No,
            unknown: Vec::new(),
            values: None,
            default_value: None,
            conditions: Vec::new(),
        });
        let paths = g.all(n, &format!("{SH}path"));
        let mut walk = None;
        let path = match paths.as_slice() {
            [] => None,
            [p] => Some(self.path(*p, 0).and_then(|path| match path.step() {
                Some(_) => Ok(path),
                None => Walk::of(&path).map(|w| {
                    walk = Some(w);
                    path
                }),
            })),
            _ => Some(Err("a shape with more than one sh:path".to_string())),
        };
        let is_property = path.is_some();
        let flags = g.one(n, &format!("{SH}flags")).map(|f| match g.term(f) {
            Term::Literal(l) => l.value().to_string(),
            other => other.to_string(),
        });
        let mut s = self.shapes[i].clone();
        let on_predicate = matches!(path, Some(Ok(Path::Predicate(_))));
        s.path = path;
        s.walk = walk;
        if let Some(sev) = g.one(n, &format!("{SH}severity")) {
            if let Term::NamedNode(sev) = g.term(sev) {
                s.severity = sev.clone();
            }
        }
        s.messages = g.all(n, &format!("{SH}message")).into_iter().map(|m| g.term(m).clone()).collect();
        s.messages.sort_by_key(|m| m.to_string());
        s.deactivated = match g.all(n, &format!("{SH}deactivated")).as_slice() {
            [] => Deactivated::No,
            [d] => match self.expr(*d, 0) {
                Expr::Constant(Term::Literal(l)) if l == Literal::from(true) => Deactivated::Yes,
                Expr::Constant(Term::Literal(l)) if l == Literal::from(false) => Deactivated::No,
                e => Deactivated::Expr(e),
            },
            _ => {
                s.unknown.push("sh:deactivated has more than one value, so the shape is not evaluated".to_string());
                Deactivated::No
            }
        };
        let mut children = 0usize;
        for &[_, pid, o] in g.about(n) {
            let Term::NamedNode(p) = g.term(pid) else { continue };
            if let Some(components) = self.custom.get(&pid) {
                for &c in components {
                    match g.term(c) {
                        Term::NamedNode(x) => s.components.push(Component::Unevaluated {
                            component: x.as_str().to_string(),
                            reason: format!("{p} is a parameter of the constraint component {x}, which is not evaluated"),
                        }),
                        other => s.unknown.push(format!("{p} is a parameter of the constraint component {other}, which has no IRI and is not evaluated, so the shape is not evaluated")),
                    }
                }
                continue;
            }
            let Some(local) = sh_local(p.as_str()) else { continue };
            let object = g.term(o);
            let malformed = |why: &str| Component::Unevaluated { component: component_of(local), reason: format!("sh:{local} {why}: {object}") };
            let mut child = |c: &mut Compiler, node: u32| {
                children += 1;
                let child_name = match (g.term(node), g.one(node, &format!("{SH}path")).map(|p| g.term(p))) {
                    (Term::NamedNode(x), _) => format!("<{}>", x.as_str()),
                    (_, Some(Term::NamedNode(path))) => format!("{name} sh:{local} <{}>", path.as_str()),
                    _ => format!("{name} sh:{local} #{children}"),
                };
                c.shape(node, child_name)
            };
            let component = match local {
                l if NOT_CONSTRAINTS.contains(&l) => continue,
                "target" => {
                    s.unread_targets.push("sh:target (a SPARQL-based target) is not evaluated".to_string());
                    continue;
                }
                "targetWhere" => {
                    let w = child(self, o);
                    s.targets.push(Target::Where(w));
                    continue;
                }
                "values" | "defaultValue" => {
                    let slot = if local == "values" { &mut s.values } else { &mut s.default_value };
                    let why = if !on_predicate {
                        Some("is on a shape with no predicate path")
                    } else if slot.is_some() {
                        Some("has more than one value")
                    } else {
                        None
                    };
                    match why {
                        None => *slot = Some(self.expr(o, 0)),
                        Some(why) => s.unknown.push(format!("sh:{local} {why}: {object}, so the shape is not evaluated")),
                    }
                    continue;
                }
                "class" | "rootClass" => {
                    let classes = match object {
                        Term::NamedNode(_) => Ok(vec![object.clone()]),
                        Term::BlankNode(_) => iri_list(g, o).map(|classes| classes.into_iter().map(Term::NamedNode).collect()),
                        _ => Err("is not an IRI or a list of IRIs".to_string()),
                    };
                    match (classes, local) {
                        (Ok(classes), "class") => Component::Class(classes),
                        (Ok(classes), _) => Component::RootClass(classes),
                        (Err(why), _) => malformed(&why),
                    }
                }
                "datatype" => match object {
                    Term::NamedNode(d) => Component::Datatype(vec![d.clone()]),
                    Term::BlankNode(_) => match iri_list(g, o) {
                        Ok(datatypes) => Component::Datatype(datatypes),
                        Err(why) => malformed(&why),
                    },
                    _ => malformed("is not an IRI"),
                },
                "nodeKind" => {
                    // a list holds only the four plain kinds
                    let kind = |t: &Term, alone: bool| match (t, alone) {
                        (Term::NamedNode(k), _) => match (sh_local(k.as_str()), alone) {
                            (Some("IRI"), _) => Some(NodeKind::Iri),
                            (Some("BlankNode"), _) => Some(NodeKind::BlankNode),
                            (Some("Literal"), _) => Some(NodeKind::Literal),
                            (Some("TripleTerm"), _) => Some(NodeKind::TripleTerm),
                            (Some("BlankNodeOrIRI"), true) => Some(NodeKind::BlankNodeOrIri),
                            (Some("BlankNodeOrLiteral"), true) => Some(NodeKind::BlankNodeOrLiteral),
                            (Some("IRIOrLiteral"), true) => Some(NodeKind::IriOrLiteral),
                            _ => None,
                        },
                        _ => None,
                    };
                    match object {
                        Term::BlankNode(_) => match list(g, o) {
                            Ok(members) => members
                                .iter()
                                .map(|&m| kind(g.term(m), false))
                                .collect::<Option<Vec<_>>>()
                                .filter(|kinds| !kinds.is_empty())
                                .map(Component::NodeKind)
                                .unwrap_or_else(|| malformed("is not a list of sh:BlankNode, sh:IRI, sh:Literal or sh:TripleTerm")),
                            Err(why) => malformed(&why),
                        },
                        t => kind(t, true).map(|k| Component::NodeKind(vec![k])).unwrap_or_else(|| malformed("is not a node kind")),
                    }
                }
                "minCount" | "maxCount" if !is_property => malformed("is on a shape with no sh:path"),
                "minCount" | "maxCount" | "minLength" | "maxLength" | "minListLength" | "maxListLength" => match count(object) {
                    Some(n) => match local {
                        "minCount" => Component::MinCount(n),
                        "maxCount" => Component::MaxCount(n),
                        "minLength" => Component::MinLength(n),
                        "maxLength" => Component::MaxLength(n),
                        "minListLength" => Component::MinListLength(n),
                        _ => Component::MaxListLength(n),
                    },
                    None => malformed("is not a non-negative integer"),
                },
                "minInclusive" => Component::Range(Bound::MinInclusive, object.clone()),
                "maxInclusive" => Component::Range(Bound::MaxInclusive, object.clone()),
                "minExclusive" => Component::Range(Bound::MinExclusive, object.clone()),
                "maxExclusive" => Component::Range(Bound::MaxExclusive, object.clone()),
                "pattern" => match object {
                    Term::Literal(l) => Component::Pattern(regex::compile(l.value(), flags.as_deref().unwrap_or("")).map(Box::new)),
                    _ => malformed("is not a literal"),
                },
                "in" => match list(g, o) {
                    Ok(members) => Component::In(members.into_iter().map(|m| g.term(m).clone()).collect()),
                    Err(why) => malformed(&why),
                },
                "hasValue" => Component::HasValue(object.clone()),
                "lessThan" | "lessThanOrEquals" if !is_property => malformed("is on a shape with no sh:path"),
                "equals" | "disjoint" | "subsetOf" | "lessThan" | "lessThanOrEquals" => {
                    let pair = match local {
                        "equals" => Pair::Equals,
                        "disjoint" => Pair::Disjoint,
                        "subsetOf" => Pair::SubsetOf,
                        "lessThan" => Pair::LessThan,
                        _ => Pair::LessThanOrEquals,
                    };
                    match self.path(o, 0).and_then(Other::of) {
                        Ok(other) => Component::Pair(pair, other),
                        Err(why) => malformed(&why),
                    }
                }
                "languageIn" => match list(g, o) {
                    Ok(members) => {
                        let ranges: Option<Vec<String>> = members
                            .into_iter()
                            .map(|m| match g.term(m) {
                                Term::Literal(l) if l.language().is_none() => Some(l.value().to_ascii_lowercase()),
                                _ => None,
                            })
                            .collect();
                        ranges.map(Component::LanguageIn).unwrap_or_else(|| malformed("is not a list of strings"))
                    }
                    Err(why) => malformed(&why),
                },
                "uniqueLang" => match boolean(object) {
                    Some(false) => continue,
                    Some(true) if is_property => Component::UniqueLang,
                    Some(true) => malformed("is on a shape with no sh:path"),
                    None => malformed("is not a boolean"),
                },
                "singleLine" | "uniqueMembers" => match boolean(object) {
                    Some(false) => continue,
                    Some(true) if local == "singleLine" => Component::SingleLine,
                    Some(true) => Component::UniqueMembers,
                    None => malformed("is not a boolean"),
                },
                "closed" => {
                    let typed = matches!(object, Term::NamedNode(x) if x.as_str() == format!("{SH}ByTypes"));
                    let ignored = match g.one(n, &format!("{SH}ignoredProperties")) {
                        None => Ok(BTreeSet::new()),
                        Some(l) => iri_list(g, l).map(|ps| ps.iter().map(|p| p.as_str().to_string()).collect()),
                    };
                    match (boolean(object), typed, ignored) {
                        (_, _, Err(why)) => Component::Unevaluated { component: component_of(local), reason: format!("sh:ignoredProperties {why}") },
                        (Some(false), ..) => continue,
                        (Some(true), _, Ok(ignored)) => {
                            let mut allowed = BTreeSet::new();
                            property_paths(g, n, &mut allowed);
                            Component::Closed { allowed: Allowed::Listed(allowed), ignored }
                        }
                        (None, true, Ok(ignored)) => Component::Closed { allowed: Allowed::ByTypes(by_types(g)), ignored },
                        (None, false, _) => malformed("is not a boolean or sh:ByTypes"),
                    }
                }
                "qualifiedValueShape" if !is_property => malformed("is on a shape with no sh:path"),
                "qualifiedValueShape" => {
                    let bound = |k: &str| g.one(n, &format!("{SH}{k}")).map(|c| g.term(c));
                    let (min, max) = (bound("qualifiedMinCount"), bound("qualifiedMaxCount"));
                    let bad = [("qualifiedMinCount", min), ("qualifiedMaxCount", max)].into_iter().find(|(_, c)| c.is_some_and(|c| count(c).is_none()));
                    if let Some((key, Some(c))) = bad {
                        s.components.push(Component::Unevaluated { component: component_of(key), reason: format!("sh:{key} is not a non-negative integer: {c}") });
                        continue;
                    }
                    let (min, max) = (min.and_then(count), max.and_then(count));
                    if min.is_none() && max.is_none() {
                        // the component's mandatory count is missing: it does not apply
                        continue;
                    }
                    let shape = child(self, o);
                    let disjoint = g.one(n, &format!("{SH}qualifiedValueShapesDisjoint")).and_then(|d| boolean(g.term(d))) == Some(true);
                    let mut siblings = Vec::new();
                    if let (true, Some(property)) = (disjoint, g.iri(&format!("{SH}property"))) {
                        for parent in g.subjects(property, n).collect::<Vec<_>>() {
                            for x in g.all(parent, &format!("{SH}property")) {
                                for y in g.all(x, &format!("{SH}qualifiedValueShape")) {
                                    if y != o {
                                        let name = match g.term(y) {
                                            Term::NamedNode(y) => format!("<{}>", y.as_str()),
                                            y => format!("{name} sibling {y}"),
                                        };
                                        siblings.push(self.shape(y, name));
                                    }
                                }
                            }
                        }
                        siblings.sort_unstable();
                        siblings.dedup();
                    }
                    if let Some(c) = min {
                        s.components.push(Component::QualifiedMin { shape, siblings: siblings.clone(), count: c });
                    }
                    if let Some(c) = max {
                        s.components.push(Component::QualifiedMax { shape, siblings, count: c });
                    }
                    continue;
                }
                "condition" => {
                    for c in with_shape_superclasses(g, o) {
                        let c = child(self, c);
                        s.conditions.push(c);
                    }
                    continue;
                }
                "node" => Component::Node(child(self, o)),
                "memberShape" => Component::MemberShape(child(self, o)),
                "uniqueValuesFor" => match object {
                    Term::NamedNode(p) => Component::UniqueValuesFor(vec![p.clone()]),
                    Term::BlankNode(_) => iri_list(g, o).map(Component::UniqueValuesFor).unwrap_or_else(|why| malformed(&why)),
                    _ => malformed("is not an IRI or a list of IRIs"),
                },
                "someValue" => Component::SomeValue(child(self, o)),
                "expression" => Component::Expression(self.expr(o, 0)),
                "nodeByExpression" => Component::NodeByExpression(self.expr(o, 0)),
                "property" => Component::Property(child(self, o)),
                "not" => Component::Not(child(self, o)),
                "and" | "or" | "xone" => match list(g, o) {
                    Ok(members) => {
                        let shapes: Vec<usize> = members.into_iter().map(|m| child(self, m)).collect();
                        match local {
                            "and" => Component::And(shapes),
                            "or" => Component::Or(shapes),
                            _ => Component::Xone(shapes),
                        }
                    }
                    Err(why) => malformed(&why),
                },
                l if KNOWN_UNEVALUATED.contains(&l) => Component::Unevaluated { component: component_of(l), reason: format!("sh:{l} is not evaluated") },
                other => {
                    s.unknown.push(format!("sh:{other} is not evaluated here and could change any result, so the shape is not evaluated"));
                    continue;
                }
            };
            s.components.push(component);
        }
        for &[_, p, o] in g.about(n) {
            let Term::NamedNode(p) = g.term(p) else { continue };
            let target = match (sh_local(p.as_str()), g.term(o)) {
                (Some("targetClass"), t) => Target::Class(t.clone()),
                (Some("targetNode"), Term::BlankNode(_)) => Target::Expr(self.expr(o, 0)),
                (Some("targetNode"), t) => Target::Node(t.clone()),
                (Some("targetSubjectsOf"), Term::NamedNode(x)) => Target::SubjectsOf(x.clone()),
                (Some("targetObjectsOf"), Term::NamedNode(x)) => Target::ObjectsOf(x.clone()),
                (Some(t @ ("targetSubjectsOf" | "targetObjectsOf")), x) => {
                    s.unread_targets.push(format!("sh:{t} {x} is not an IRI"));
                    continue;
                }
                _ => continue,
            };
            s.targets.push(target);
        }
        // a shape that is also a class, or a sh:ShapeClass, targets its instances
        if instance_of(g, n, &[format!("{RDFS}Class"), format!("{SH}ShapeClass")]) {
            s.targets.push(Target::Class(g.term(n).clone()));
        }
        self.shapes[i] = s;
        i
    }

    /// The path at `p`, `depth` paths down, or why it is not read.
    pub(super) fn path(&self, p: u32, depth: usize) -> Result<Path, String> {
        let g = self.g;
        let term = g.term(p);
        if depth > MAX_PATH_DEPTH {
            return Err(format!("the path {term} nests past {MAX_PATH_DEPTH} levels, or holds itself"));
        }
        let inner = |o: u32| self.path(o, depth + 1).map(Box::new);
        let at_least_two = |o: u32, what: &str| match list(g, o) {
            Ok(members) if members.len() >= 2 => members.into_iter().map(|m| self.path(m, depth + 1)).collect::<Result<Vec<_>, _>>(),
            Ok(_) => Err(format!("the {what} path {term} has fewer than two members")),
            Err(why) => Err(why),
        };
        match term {
            Term::NamedNode(x) => Ok(Path::Predicate(x.clone())),
            Term::BlankNode(_) if g.one(p, &format!("{RDF}first")).is_some() => at_least_two(p, "sequence").map(Path::Sequence),
            Term::BlankNode(_) => {
                let about = g.about(p);
                let [[_, q, o]] = about else { return Err(format!("the path {term} is not a SHACL path")) };
                let (q, o) = (Some(*q), *o);
                let key = |k: &str| g.iri(&format!("{SH}{k}"));
                if q == key("inversePath") {
                    inner(o).map(Path::Inverse)
                } else if q == key("alternativePath") {
                    at_least_two(o, "alternative").map(Path::Alternative)
                } else if q == key("zeroOrMorePath") {
                    inner(o).map(Path::ZeroOrMore)
                } else if q == key("oneOrMorePath") {
                    inner(o).map(Path::OneOrMore)
                } else if q == key("zeroOrOnePath") {
                    inner(o).map(Path::ZeroOrOne)
                } else {
                    Err(format!("the path {term} is not a SHACL path"))
                }
            }
            _ => Err(format!("the path {term} is not a SHACL path")),
        }
    }
}
