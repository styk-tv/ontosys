//! Shapes read into a closed form, as rudof's `ir` holds them: each shape with
//! its path, targets and a closed list of components. What is not read here
//! becomes an [`Component::Unevaluated`] that says why, so that no constraint
//! of a shapes graph is ever skipped without a word.

use std::collections::HashMap;

use fastwsp::ground::pattern::Automaton;
use oxigraph::model::{NamedNode, Term};

use super::graph::Graph;
use super::{number, regex, RDF, SH};

/// The values a property shape follows from its focus node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Path {
    /// The objects of the focus node by the predicate.
    Predicate(NamedNode),
    /// The subjects that have the focus node by the predicate.
    Inverse(NamedNode),
}

/// Which nodes a shape is checked on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// Every instance of the class, its subclasses included.
    Class(Term),
    /// The node itself.
    Node(Term),
    /// Every subject of the predicate.
    SubjectsOf(NamedNode),
    /// Every object of the predicate.
    ObjectsOf(NamedNode),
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
    Class(Term),
    Datatype(NamedNode),
    NodeKind(NodeKind),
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
    /// A constraint not evaluated here: its component, and why.
    Unevaluated { component: String, reason: String },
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
    pub targets: Vec<Target>,
    /// Targets not evaluated here, each with why.
    pub unread_targets: Vec<String>,
    pub components: Vec<Component>,
    pub severity: NamedNode,
    pub messages: Vec<Term>,
    pub deactivated: bool,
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

/// The members of the RDF list at `head`.
fn list(g: &Graph, head: u32) -> Result<Vec<u32>, String> {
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

/// Parameters that are not constraints, or that go with another.
const NOT_CONSTRAINTS: [&str; 17] = [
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
    "defaultValue",
    "flags",
    "ignoredProperties",
    "qualifiedMinCount",
    "qualifiedMaxCount",
];

/// Every shape of a shapes graph.
pub fn compile(g: &Graph) -> Vec<Shape> {
    let mut c = Compiler { g, index: HashMap::new(), shapes: Vec::new() };
    let sh = |l: &str| g.iri(&format!("{SH}{l}"));
    let mut roots: Vec<u32> = Vec::new();
    for class in ["NodeShape", "PropertyShape"] {
        if let (Some(t), Some(c)) = (g.iri(&format!("{RDF}type")), sh(class)) {
            roots.extend(g.subjects(t, c));
        }
    }
    for p in ["targetClass", "targetNode", "targetSubjectsOf", "targetObjectsOf", "target", "path"] {
        if let Some(p) = sh(p) {
            roots.extend(g.with_predicate(p).iter().map(|t| t[2]));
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
    c.shapes
}

struct Compiler<'a> {
    g: &'a Graph,
    index: HashMap<u32, usize>,
    shapes: Vec<Shape>,
}

impl Compiler<'_> {
    /// The index of the shape at `n`, compiled once.
    fn shape(&mut self, n: u32, name: String) -> usize {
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
            targets: Vec::new(),
            unread_targets: Vec::new(),
            components: Vec::new(),
            severity: violation,
            messages: Vec::new(),
            deactivated: false,
        });
        let paths = g.all(n, &format!("{SH}path"));
        let path = match paths.as_slice() {
            [] => None,
            [p] => Some(self.path(*p)),
            _ => Some(Err("a shape with more than one sh:path".to_string())),
        };
        let is_property = path.is_some();
        let flags = g.one(n, &format!("{SH}flags")).map(|f| match g.term(f) {
            Term::Literal(l) => l.value().to_string(),
            other => other.to_string(),
        });
        let mut s = self.shapes[i].clone();
        s.path = path;
        if let Some(sev) = g.one(n, &format!("{SH}severity")) {
            if let Term::NamedNode(sev) = g.term(sev) {
                s.severity = sev.clone();
            }
        }
        s.messages = g.all(n, &format!("{SH}message")).into_iter().map(|m| g.term(m).clone()).collect();
        s.messages.sort_by_key(|m| m.to_string());
        s.deactivated = g.one(n, &format!("{SH}deactivated")).is_some_and(|d| matches!(g.term(d), Term::Literal(l) if l.value() == "true"));
        let mut children = 0usize;
        for &[_, p, o] in g.about(n) {
            let Term::NamedNode(p) = g.term(p) else { continue };
            let Some(local) = sh_local(p.as_str()) else { continue };
            let object = g.term(o);
            let iri = || match object {
                Term::NamedNode(x) => Some(x.clone()),
                _ => None,
            };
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
                "class" => Component::Class(object.clone()),
                "datatype" => match iri() {
                    Some(d) => Component::Datatype(d),
                    None => malformed("is not an IRI"),
                },
                "nodeKind" => {
                    let kind = match iri().as_ref().and_then(|k| sh_local(k.as_str()).map(str::to_string)).as_deref() {
                        Some("IRI") => Some(NodeKind::Iri),
                        Some("BlankNode") => Some(NodeKind::BlankNode),
                        Some("Literal") => Some(NodeKind::Literal),
                        Some("BlankNodeOrIRI") => Some(NodeKind::BlankNodeOrIri),
                        Some("BlankNodeOrLiteral") => Some(NodeKind::BlankNodeOrLiteral),
                        Some("IRIOrLiteral") => Some(NodeKind::IriOrLiteral),
                        _ => None,
                    };
                    kind.map(Component::NodeKind).unwrap_or_else(|| malformed("is not a node kind"))
                }
                "minCount" | "maxCount" if !is_property => malformed("is on a shape with no sh:path"),
                "minCount" | "maxCount" | "minLength" | "maxLength" => match count(object) {
                    Some(n) => match local {
                        "minCount" => Component::MinCount(n),
                        "maxCount" => Component::MaxCount(n),
                        "minLength" => Component::MinLength(n),
                        _ => Component::MaxLength(n),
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
                "node" => Component::Node(child(self, o)),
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
                other => Component::Unevaluated { component: component_of(other), reason: format!("sh:{other} is not evaluated") },
            };
            s.components.push(component);
        }
        for &[_, p, o] in g.about(n) {
            let Term::NamedNode(p) = g.term(p) else { continue };
            let target = match (sh_local(p.as_str()), g.term(o)) {
                (Some("targetClass"), t) => Target::Class(t.clone()),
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
        // a shape that is also a class targets its instances
        if let (Some(t), Some(class)) = (g.iri(&format!("{RDF}type")), g.iri("http://www.w3.org/2000/01/rdf-schema#Class")) {
            if g.objects(n, t).any(|c| c == class) {
                s.targets.push(Target::Class(g.term(n).clone()));
            }
        }
        self.shapes[i] = s;
        i
    }

    fn path(&self, p: u32) -> Result<Path, String> {
        let g = self.g;
        match g.term(p) {
            Term::NamedNode(x) => Ok(Path::Predicate(x.clone())),
            other => {
                let about = g.about(p);
                // a predicate is always an IRI: its text is `<iri>`
                let predicate = |t: &[u32; 3]| g.term(t[1]).to_string().trim_start_matches('<').trim_end_matches('>').to_string();
                if let [t @ [_, _, o]] = about {
                    if let (true, Term::NamedNode(o)) = (predicate(t) == format!("{SH}inversePath"), g.term(*o)) {
                        return Ok(Path::Inverse(o.clone()));
                    }
                }
                let kind = about.iter().find_map(|t| {
                    let q = predicate(t);
                    sh_local(&q).map(str::to_string).or_else(|| (q == format!("{RDF}first")).then(|| "sequence".to_string()))
                });
                Err(match kind {
                    Some(k) => format!("the path {other} ({k}) is not evaluated"),
                    None => format!("the path {other} is not evaluated"),
                })
            }
        }
    }
}
