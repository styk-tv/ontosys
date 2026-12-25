//! Node expressions: each function of the library, custom functions, the
//! three outcomes of an evaluation, and each place validation evaluates one.

use super::*;

const PREFIXES: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> .
@prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
@prefix sparql: <http://www.w3.org/ns/sparql#> .
@prefix : <http://e/> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
";

fn read(shapes: &str, data: &str) -> (Shapes, Data) {
    (Shapes::read_turtle(&[&format!("{PREFIXES}{shapes}")]).unwrap(), Data::read_turtle(&[&format!("{PREFIXES}{data}")]).unwrap())
}

/// `_:e` of the shapes text, evaluated on the data.
fn ev(shapes: &str, data: &str, focus: Option<&str>, scope: &[(&str, &str)]) -> Evaluation {
    let (s, d) = read(shapes, data);
    evaluate(&s, &d, "_:e", focus, scope).unwrap()
}

/// A term as the tests write it: an IRI of `http://e/` by its local name,
/// an integer, a decimal or a boolean by its text.
fn short(t: &str) -> String {
    if let Some(local) = t.strip_prefix("<http://e/").and_then(|x| x.strip_suffix('>')) {
        return local.to_string();
    }
    for dt in ["integer", "decimal", "boolean"] {
        if let Some(text) = t.strip_prefix('"').and_then(|x| x.strip_suffix(&format!("\"^^<http://www.w3.org/2001/XMLSchema#{dt}>"))) {
            return text.to_string();
        }
    }
    t.to_string()
}

fn nodes(e: Evaluation) -> Vec<String> {
    let Evaluation::Nodes(n) = &e else { panic!("{e:?}") };
    n.iter().map(|t| short(t)).collect()
}

fn failure(e: Evaluation) -> String {
    let Evaluation::Failure(why) = e else { panic!("{e:?}") };
    why
}

fn unevaluated(e: Evaluation) -> String {
    let Evaluation::Unevaluated(why) = e else { panic!("{e:?}") };
    why
}

const NONE: [&str; 0] = [];

fn check(shapes: &str, data: &str) -> Report {
    let (s, d) = read(shapes, data);
    validate(&s, &d)
}

fn found(r: &Report) -> Vec<String> {
    r.results().iter().map(|f| format!("{} {} {}", short(&f.focus), f.component.trim_start_matches(SH).trim_end_matches("ConstraintComponent"), short(f.value.as_deref().unwrap_or("-")))).collect()
}

fn unread(r: &Report) -> Vec<String> {
    r.unevaluated().iter().map(|u| format!("{} {}", short(u.focus.as_deref().unwrap_or("-")), u.reason)).collect()
}

#[test]
fn constants_lists_variables_and_path_values() {
    let data = ":a :p :b , :c ; :q :a . :b :p :d . :c :p :d .";
    let on_a = |sh: &str| ev(sh, data, Some("<http://e/a>"), &[]);
    assert_eq!(nodes(on_a("_:e shnex:var \"focusNode\" .")), ["a"]);
    assert_eq!(nodes(ev("_:e shnex:var \"x\" .", data, None, &[("x", "<http://e/b>")])), ["b"]);
    assert_eq!(nodes(on_a("_:e shnex:var \"x\" .")), NONE, "a variable the scope does not hold");
    assert!(failure(ev("_:e shnex:var \"focusNode\" .", data, None, &[])).contains("needs a focus node"));
    // a blank node of no triples, held or not
    assert_eq!(nodes(on_a(":s :p _:e .")), NONE);
    assert_eq!(nodes(on_a(":s :p :o .")), NONE);
    // a constant, held or not
    let (s, d) = read(":s :p :o .", data);
    assert_eq!(nodes(evaluate(&s, &d, "<http://e/o>", None, &[]).unwrap()), ["o"]);
    assert_eq!(nodes(evaluate(&s, &d, "\"x\"", None, &[]).unwrap()), ["\"x\""]);
    // a list expression, of constants only
    assert_eq!(nodes(on_a("_:e rdf:first 1 ; rdf:rest _:r . _:r rdf:first :z ; rdf:rest rdf:nil .")), ["1", "z"]);
    assert!(failure(on_a("_:e rdf:first [ shnex:var \"x\" ] ; rdf:rest rdf:nil .")).contains("has a member that is not an IRI or a literal"));
    assert!(failure(on_a("_:e rdf:first 1 , 2 ; rdf:rest rdf:nil .")).contains("is not a well-formed list"));
    // path values, from the focus node or shnex:focusNode's one node
    assert_eq!(nodes(on_a("_:e shnex:pathValues :p .")), ["b", "c"]);
    assert_eq!(nodes(on_a("_:e shnex:pathValues [ sh:inversePath :q ] .")), ["a"]);
    assert_eq!(nodes(on_a("_:e shnex:pathValues ( :p :p ) .")), ["d"], "a sequence, each node once");
    assert_eq!(nodes(ev("_:e shnex:pathValues :p ; shnex:focusNode :b .", data, None, &[])), ["d"]);
    assert_eq!(nodes(ev("_:e shnex:pathValues :p ; shnex:focusNode [] .", data, None, &[])), NONE, "no focus node, no values");
    assert!(failure(ev("_:e shnex:pathValues :p ; shnex:focusNode ( :b :c ) .", data, None, &[])).contains("shnex:focusNode gave 2 nodes, not one"));
    assert!(failure(ev("_:e shnex:pathValues :p .", data, None, &[])).contains("shnex:pathValues without shnex:focusNode needs a focus node"));
    assert!(failure(on_a("_:e shnex:pathValues \"p\" .")).contains("is not a SHACL path"));
    // a predicate whose values a property shape derives is not walked alone
    let derived = unevaluated(on_a(":S sh:property [ sh:path :p ; sh:values 1 ] . _:e shnex:pathValues :p ."));
    assert!(derived.contains("<http://e/p> may be derived by a property shape's sh:values or sh:defaultValue"), "{derived}");
    assert_eq!(nodes(on_a(":S sh:property [ sh:path :p ; sh:values 1 ] . _:e shnex:pathValues [ sh:inversePath :p ] .")), NONE, "an inverse is no IRI");
    assert_eq!(nodes(on_a(":S sh:property [ sh:path [ sh:inversePath :p ] ; sh:values 1 ] . _:e shnex:pathValues :p .")), ["b", "c"], "a shape deriving along an inverse is not evaluated, and derives nothing");
    let many: Vec<String> = (0..300).map(|i| format!(":p{i}")).collect();
    assert!(unevaluated(on_a(&format!("_:e shnex:pathValues [ sh:alternativePath ( {} ) ] .", many.join(" ")))).contains("fastwsp refused the automaton"));
}

#[test]
fn the_librarys_functions_on_lists_and_numbers() {
    let data = ":a :p :b , :c . :b :n 3 . :c :n 1 .";
    let at = |sh: &str| ev(sh, data, Some("<http://e/a>"), &[]);
    assert_eq!(nodes(at("_:e shnex:exists [ shnex:pathValues :p ] .")), ["true"]);
    assert_eq!(nodes(at("_:e shnex:exists [ shnex:pathValues :none ] .")), ["false"]);
    assert_eq!(nodes(at("_:e shnex:if true ; shnex:then 1 ; shnex:else 2 .")), ["1"]);
    assert_eq!(nodes(at("_:e shnex:if ( true true ) ; shnex:then 1 ; shnex:else 2 .")), ["2"], "only true alone selects shnex:then");
    assert_eq!(nodes(at("_:e shnex:if false ; shnex:then 1 .")), NONE, "no branch, no nodes");
    assert_eq!(nodes(at("_:e shnex:if false ; shnex:else 2 .")), ["2"]);
    assert!(failure(at("_:e shnex:if [ shnex:instancesOf 1 ] ; shnex:then 1 .")).contains("is not an IRI"), "a failing condition fails");
    assert_eq!(nodes(at("_:e shnex:distinct ( 1 2 1 \"1\" ) .")), ["1", "2", "\"1\""], "by term, the first of each kept");
    assert_eq!(nodes(at("_:e shnex:intersection ( ( 1 2 3 2 ) ( 3 2 ) ) .")), ["2", "3"]);
    assert_eq!(nodes(at("_:e shnex:intersection () .")), NONE);
    assert_eq!(nodes(at("_:e shnex:concat ( ( 1 2 ) 2 [ shnex:pathValues :p ] ) .")), ["1", "2", "2", "b", "c"]);
    assert_eq!(nodes(at("_:e shnex:concat () .")), NONE);
    assert_eq!(nodes(at("_:e shnex:remove ( 1 ) ; shnex:nodes ( 1 1 2 2 ) .")), ["2", "2"], "every occurrence removed");
    assert_eq!(nodes(at("_:e shnex:limit 2 ; shnex:nodes ( 1 2 3 ) .")), ["1", "2"]);
    assert_eq!(nodes(at("_:e shnex:limit 99999999999999999999999 ; shnex:nodes ( 1 2 ) .")), ["1", "2"], "past 2^64, past every list");
    assert_eq!(nodes(at("_:e shnex:offset 2 ; shnex:nodes ( 1 2 3 ) .")), ["3"]);
    assert_eq!(nodes(at("_:e shnex:offset +99999999999999999999999 ; shnex:nodes ( 1 2 3 ) .")), NONE);
    assert_eq!(nodes(at("_:e shnex:orderBy [ shnex:pathValues :n ] ; shnex:nodes ( :b :c :d ) .")), ["d", "c", "b"], "no value first, then by value");
    assert_eq!(nodes(at("_:e shnex:orderBy [ shnex:pathValues :n ] ; shnex:nodes ( :b :c :d ) ; shnex:desc true .")), ["b", "c", "d"]);
    assert_eq!(nodes(at("_:e shnex:orderBy [ shnex:var \"focusNode\" ] ; shnex:nodes ( 2.5 1 3 ) ; shnex:desc false .")), ["1", "2.5", "3"]);
    let midpoint = "\"1.000000059604644775390625\"^^xsd:decimal \"1\"^^xsd:float";
    assert!(unevaluated(at(&format!("_:e shnex:orderBy [ shnex:var \"focusNode\" ] ; shnex:nodes ( {midpoint} ) ."))).contains("halfway"));
    assert_eq!(nodes(at("_:e shnex:flatMap [ shnex:pathValues :n ] ; shnex:nodes [ shnex:pathValues :p ] .")), ["3", "1"]);
    assert_eq!(nodes(at("_:e shnex:flatMap [ shnex:pathValues :p ] .")), ["b", "c"], "over the focus node");
    assert!(failure(ev("_:e shnex:flatMap [ shnex:pathValues :p ] .", data, None, &[])).contains("shnex:flatMap without shnex:nodes needs a focus node"));
    assert_eq!(nodes(at("_:e shnex:count ( 1 1 1 ) .")), ["3"]);
    assert_eq!(nodes(at("_:e shnex:count [] .")), ["0"]);
    assert_eq!(nodes(at("_:e shnex:min ( 3 1.5 2 ) .")), ["1.5"]);
    assert_eq!(nodes(at("_:e shnex:max ( 3 1.5 3.0 ) .")), ["3"], "the first of equals");
    assert_eq!(nodes(at("_:e shnex:max ( \"b\" :x \"a\" ) .")), ["\"b\""], "literals after IRIs");
    assert_eq!(nodes(at("_:e shnex:min [] .")), NONE);
    assert!(unevaluated(at(&format!("_:e shnex:min ( {midpoint} ) ."))).contains("halfway"));
    assert_eq!(nodes(at("_:e shnex:sum ( 4 5.1 3 ) .")), ["12.1"]);
    assert_eq!(nodes(at("_:e shnex:sum [ shnex:flatMap [ shnex:pathValues :n ] ; shnex:nodes [ shnex:pathValues :p ] ] .")), ["4"]);
    assert!(failure(at("_:e shnex:sum ( 1 \"x\" ) .")).starts_with("SPARQL's SUM: \"x\" is not a number"));
    assert!(unevaluated(at("_:e shnex:sum ( 1.5e0 ) .")).contains("a double or a float"));
}

#[test]
fn expressions_that_check_nodes_against_shapes() {
    let data = ":Dog rdfs:subClassOf :Animal . :rex a :Dog ; :name \"Rex\" . :tom a :Animal . :rock a :Stone ; :name \"R\" .";
    let shapes = ":Named sh:property [ sh:path :name ; sh:minCount 1 ] .
        :Unsure sh:sparql [ ] .
        :Mixed sh:property [ sh:path :name ; sh:minCount 1 ] ; sh:sparql [ ] .";
    let on = |focus: &str, sh: &str| ev(&format!("{shapes} {sh}"), data, Some(&format!("<http://e/{focus}>")), &[]);
    let at = |sh: &str| on("rex", sh);
    assert_eq!(nodes(at("_:e shnex:instancesOf :Animal .")), ["rex", "tom"], "subclasses included");
    assert_eq!(nodes(at("_:e shnex:instancesOf ( :Dog :Stone ) .")), ["rex", "rock"]);
    assert_eq!(nodes(at("_:e shnex:instancesOf () .")), NONE);
    assert!(failure(at("_:e shnex:instancesOf ( :Dog 42 ) .")).starts_with("shnex:instancesOf takes classes, and \"42\""));
    assert_eq!(nodes(at("_:e shnex:filterShape :Named ; shnex:nodes ( :rex :tom :rock ) .")), ["rex", "rock"]);
    assert_eq!(nodes(at("_:e shnex:findFirst :Named ; shnex:nodes ( :tom :rock :rex ) .")), ["rock"]);
    assert_eq!(nodes(at("_:e shnex:findFirst :Named ; shnex:nodes ( :tom ) .")), NONE);
    assert_eq!(nodes(at("_:e shnex:findFirst :Named .")), ["rex"], "the focus node");
    assert_eq!(nodes(at("_:e shnex:matchAll :Named ; shnex:nodes ( :rex :rock ) .")), ["true"]);
    assert_eq!(nodes(at("_:e shnex:matchAll :Named ; shnex:nodes ( :rex :tom ) .")), ["false"]);
    assert_eq!(nodes(on("tom", "_:e shnex:matchAll :Named .")), ["false"]);
    assert_eq!(nodes(at("_:e shnex:nodesMatching :Named .")), ["rex", "rock"]);
    assert_eq!(nodes(at("_:e shnex:nodesMatching [ sh:hasValue :tom ] .")), ["tom"], "each node of the data graph");
    let conforms = "_:e shnex:conformsToShape ( [ shnex:var \"focusNode\" ] :Named ) .";
    assert_eq!(nodes(at(conforms)), ["true"]);
    assert_eq!(nodes(on("tom", conforms)), ["false"]);
    assert_eq!(nodes(at("_:e shnex:conformsToShape ( [] :Named ) .")), NONE, "an argument with no node");
    assert!(failure(at("_:e shnex:conformsToShape ( :rex :Nothing ) .")).contains("<http://e/Nothing> is not the IRI of a shape"));
    assert!(failure(at("_:e shnex:conformsToShape ( ( :rex :tom ) :Named ) .")).contains("an argument gave 2 nodes"));
    assert!(failure(at("_:e shnex:conformsToShape ( [ shnex:instancesOf 1 ] [ sparql:abs 1 ] ) .")).contains("is not an IRI"), "a failure wins over the rest");
    assert!(unevaluated(at("_:e shnex:conformsToShape ( [ sparql:abs 1 ] [] ) .")).contains("sparql:abs"), "one not evaluated wins over one with none");
    assert!(failure(at("_:e shnex:conformsToShape ( :rex ) .")).contains("takes two arguments, not 1"));
    assert!(failure(at("_:e shnex:conformsToShape :rex .")).contains("takes two arguments, not 1"), "one argument alone");
    assert!(failure(at("_:e shnex:conformsToShape _:l . _:l rdf:first :rex .")).contains("is not a well-formed list"));
    // a node the checker cannot answer for is not guessed
    let why = |sh: &str| unevaluated(at(sh));
    assert!(why("_:e shnex:filterShape :Unsure ; shnex:nodes ( :rex ) .").contains("could not be checked against the shape of shnex:filterShape"));
    assert!(why("_:e shnex:findFirst :Unsure .").contains("shnex:findFirst"));
    assert!(why("_:e shnex:matchAll :Mixed ; shnex:nodes ( :rex :rex ) .").contains("shnex:matchAll"));
    assert_eq!(nodes(at("_:e shnex:matchAll :Mixed ; shnex:nodes ( :rex :tom ) .")), ["false"], "a node that does not conform answers, whatever comes before it");
    assert!(why("_:e shnex:nodesMatching :Unsure .").contains("nodes could not be checked against the shnex:nodesMatching shape"));
    assert!(why("_:e shnex:conformsToShape ( :rex :Unsure ) .").contains("shnex:conformsToShape"));
}

#[test]
fn custom_functions_by_their_declarations() {
    let decls = ":Double a sh:NamedParameterExpressionFunction ; rdfs:subClassOf sh:NamedParameterExpression ;
            sh:parameter [ sh:path :double ; sh:keyParameter true ] , [ sh:path :plus ; sh:optional true ] ;
            sh:bodyExpression [ shnex:concat ( [ shnex:arg :double ] [ shnex:arg :double ] [ shnex:arg :plus ] ) ] .
        :second a sh:ListParameterExpressionFunction ; rdfs:subClassOf :Lists ; sh:bodyExpression [ shnex:arg 1 ] .
        :Lists rdfs:subClassOf sh:ListParameterExpression .
        :both a sh:ListParameterExpressionFunction ; rdfs:subClassOf sh:ListParameterExpression ; sh:bodyExpression [ shnex:concat ( [ shnex:arg 0 ] [ shnex:arg 0 ] ) ] .
        :Loop a sh:NamedParameterExpressionFunction ; rdfs:subClassOf sh:NamedParameterExpression ;
            sh:parameter [ sh:path :loop ; sh:keyParameter true ] ; sh:bodyExpression [ :loop 1 ] .
        :NoKey a sh:NamedParameterExpressionFunction ; rdfs:subClassOf sh:NamedParameterExpression ; sh:parameter [ sh:path :nokey ] ; sh:bodyExpression 1 .
        :TwoPaths a sh:NamedParameterExpressionFunction ; rdfs:subClassOf sh:NamedParameterExpression ;
            sh:parameter [ sh:path :two , :paths ; sh:keyParameter true ] ; sh:bodyExpression 1 .
        :BlankPath a sh:NamedParameterExpressionFunction ; rdfs:subClassOf sh:NamedParameterExpression ;
            sh:parameter [ sh:path [ sh:inversePath :p ] ; sh:keyParameter true ] ; sh:bodyExpression 1 .
        :TwoBodies a sh:ListParameterExpressionFunction ; rdfs:subClassOf sh:ListParameterExpression ; sh:bodyExpression 1 , 2 .
        [ a sh:ListParameterExpressionFunction ; rdfs:subClassOf sh:ListParameterExpression ; sh:bodyExpression 1 ] .
        :Circle a sh:ListParameterExpressionFunction ; rdfs:subClassOf :Round ; sh:bodyExpression 1 . :Round rdfs:subClassOf :Circle .";
    let at = |sh: &str, scope: &[(&str, &str)]| ev(&format!("{decls} {sh}"), ":a :p 1 .", Some("<http://e/a>"), scope);
    assert_eq!(nodes(at("_:e :double 21 .", &[])), ["21", "21"]);
    assert_eq!(nodes(at("_:e :double 21 ; :plus 1 .", &[])), ["21", "21", "1"]);
    assert_eq!(nodes(at("_:e :double [ shnex:var \"focusNode\" ] .", &[])), ["a", "a"], "an argument on the caller's focus node");
    assert_eq!(nodes(at("_:e :double [ shnex:var \"x\" ] .", &[("x", "1")])), NONE, "and with an empty scope");
    assert!(failure(at("_:e :double 1 , 2 .", &[])).contains("<http://e/double> has more than one value"));
    assert_eq!(nodes(at("_:e :second ( 1 2 ) .", &[])), ["2"]);
    assert_eq!(nodes(at("_:e :second ( 1 [ shnex:var \"x\" ] ) .", &[("x", "5")])), ["5"], "list arguments in the caller's scope");
    assert_eq!(nodes(at("_:e :second ( 1 [] ) .", &[])), NONE, "an argument with no node");
    assert!(failure(at("_:e :second _:l . _:l rdf:first 1 .", &[])).contains("is not a well-formed list"));
    assert!(failure(at("_:e :both 1 .", &[])).contains("gave 2 nodes, not at most one"));
    assert_eq!(nodes(at("_:e shnex:arg 0 .", &[])), NONE, "an argument the scope does not hold");
    assert!(failure(at("_:e shnex:arg \"x\" .", &[])).contains("shnex:arg is not an IRI or an xsd:integer"));
    assert!(unevaluated(at("_:e :loop 1 .", &[])).contains("shape checks and node expressions nest past 64 levels"));
    // and through shape checks, on a thread of the default stack
    let chain: Vec<String> = (0..200).map(|i| format!(":n{i} :next :n{} .", i + 1)).collect();
    let r = check(":R sh:targetNode :n0 ; sh:property [ sh:path :next ; sh:expression [ shnex:conformsToShape ( [ shnex:var \"value\" ] :R ) ] ] .", &chain.join(" "));
    assert_eq!(unread(&r), ["n0 sh:expression: <http://e/n1> could not be checked against the shape of shnex:conformsToShape"]);
    // declarations short of a function declare none
    for (call, why) in [
        ("_:e :nokey 1 .", "no key parameter"),
        ("_:e :two 1 .", "a parameter of two paths"),
        ("_:e :p 1 .", "a parameter path that is not an IRI"),
        ("_:e :TwoBodies 1 .", "two bodies"),
        ("_:e :Circle 1 .", "a subclass of itself only"),
    ] {
        assert!(unevaluated(at(call, &[])).contains("is not a node expression known here"), "{why}");
    }
    let lone = ev(":F a sh:ListParameterExpressionFunction ; sh:bodyExpression 1 . _:e :F 1 .", "", None, &[]);
    assert!(unevaluated(lone).contains("is not a node expression known here"), "no rdfs:subClassOf at all");
    // a graph declaring functions is checked as before
    let r = check(&format!("{decls} :S sh:targetNode :a ; sh:property [ sh:path :p ; sh:minCount 1 ] ."), ":a :p 1 .");
    assert_eq!((r.verdict(), unread(&r)), (Verdict::Conforms, vec![]));
}

#[test]
fn expressions_that_break_the_syntax_rules_fail_and_unknown_ones_are_unevaluated() {
    let f = |sh: &str| failure(ev(sh, "", Some("<http://e/a>"), &[]));
    let u = |sh: &str| unevaluated(ev(sh, "", Some("<http://e/a>"), &[]));
    assert!(f("_:e shnex:count 1 ; shnex:nodes 2 .").contains("shnex:nodes is not a parameter of shnex:count"));
    assert!(f("_:e shnex:count 1 , 2 .").contains("shnex:count has more than one value"));
    assert!(f("_:e shnex:remove 1 .").contains("lacks shnex:nodes"));
    assert!(f("_:e shnex:count 1 ; shnex:sum 2 .").contains("the key parameters of more than one function"));
    assert!(f("_:e shnex:nodes 1 .").contains("has no key parameter"));
    assert!(f("_:e shnex:conformsToShape ( 1 2 ) ; :x 1 .").contains("has no key parameter"), "a list parameter function of two triples");
    assert!(u("_:e :x 1 .").contains("is not a node expression known here"));
    assert!(u("_:e sparql:abs -1 .").contains("sparql:abs is not evaluated here"));
    assert!(u("_:e shnex:count [ sparql:abs -1 ] .").contains("sparql:abs"), "nested, it is unevaluated too");
    for bad in ["1", "\"\""] {
        assert!(f(&format!("_:e shnex:var {bad} .")).contains("shnex:var is not a non-empty string"), "{bad}");
    }
    assert!(f("_:e shnex:concat 1 .").contains("shnex:concat is not a SHACL list"));
    assert!(f("_:e shnex:intersection _:x . _:x rdf:first 1 .").contains("shnex:intersection is not a SHACL list"));
    for bad in ["-1", "\"2\"", ":x", "2.0"] {
        assert!(f(&format!("_:e shnex:limit {bad} ; shnex:nodes () .")).contains("shnex:limit is not a non-negative xsd:integer"), "{bad}");
    }
    assert!(f("_:e shnex:orderBy 1 ; shnex:nodes () ; shnex:desc \"yes\" .").contains("shnex:desc is not a boolean"));
    assert!(f("_:e shnex:if true .").contains("has neither shnex:then nor shnex:else"));
    let deep = (0..70).fold("1".to_string(), |inner, _| format!("[ shnex:count {inner} ]"));
    assert_eq!(u(&format!("_:e shnex:count {deep} .")), "shape checks and node expressions nest past 64 levels");
    assert_eq!(u("_:e shnex:count _:e ."), "shape checks and node expressions nest past 64 levels", "one that holds itself");
    // the call refuses a term it cannot read; a graph that refuses every check evaluates nothing
    let (s, d) = read("_:e shnex:count () .", "");
    assert!(evaluate(&s, &d, "not a term", None, &[]).unwrap_err().to_string().contains("is not a term as N-Triples writes one"));
    let (s, d) = read("_:e shnex:count () . :S sh:entailment :Regime .", "");
    assert!(matches!(evaluate(&s, &d, "_:e", None, &[]).unwrap(), Evaluation::Unevaluated(w) if w.contains("sh:entailment")));
}

#[test]
fn validation_evaluates_node_expressions_where_shacl_takes_them() {
    let property = |c: &str| format!(":S sh:targetNode :a ; sh:property [ sh:path :p ; {c} ] .");
    // sh:expression: true alone, on each value node bound to `value`
    let r = check(&property("sh:expression [ shnex:exists [ shnex:pathValues :q ; shnex:focusNode [ shnex:var \"value\" ] ] ]"), ":a :p :b , :c . :b :q 1 .");
    assert_eq!(found(&r), ["a Expression c"]);
    let r = check(&property("sh:expression [ shnex:instancesOf 1 ]"), ":a :p :b .");
    assert!(found(&r).is_empty() && unread(&r)[0].contains("sh:expression: evaluation failure: shnex:instancesOf takes classes"), "{:?}", unread(&r));
    let r = check(&property("sh:expression [ sparql:abs 1 ]"), ":a :p :b .");
    assert!(unread(&r)[0].contains("sh:expression: sparql:abs is not evaluated here"), "{:?}", unread(&r));
    // sh:nodeByExpression: each shape it gives, on the value node
    let named = ":S sh:targetNode :a ; sh:nodeByExpression [ shnex:pathValues :shape ] .
        :Named sh:property [ sh:path :name ; sh:minCount 1 ] . :Unsure sh:sparql [ ] .";
    assert_eq!(found(&check(named, ":a :shape :Named .")), ["a NodeByExpression a"]);
    assert_eq!(check(named, ":a :shape :Named ; :name 1 .").verdict(), Verdict::Conforms);
    let r = check(named, ":a :shape :Nothing .");
    assert!(unread(&r)[0].contains("sh:nodeByExpression: evaluation failure: <http://e/Nothing> is not the IRI of a shape"), "{:?}", unread(&r));
    assert!(unread(&check(named, ":a :shape :Unsure ."))[0].contains("a nested shape could not be evaluated"));
    let r = check(":S sh:targetNode :a ; sh:nodeByExpression [ shnex:instancesOf 1 ] .", "");
    assert!(unread(&r)[0].contains("sh:nodeByExpression: evaluation failure"), "{:?}", unread(&r));
    // sh:values and sh:defaultValue as expressions
    assert_eq!(found(&check(&property("sh:values [ shnex:pathValues :q ] ; sh:maxCount 1"), ":a :p 1 ; :q 2 .")), ["a MaxCount -"]);
    let defaults = ":S sh:targetNode :a , :b ; sh:property [ sh:path :p ; sh:defaultValue [ shnex:count [ shnex:pathValues :q ] ] ; sh:hasValue 2 ] .";
    assert_eq!(found(&check(defaults, ":a :q 1 , 2 . :b :p 5 .")), ["b HasValue -"], "the default only where there are no values");
    let r = check(&property("sh:values [ shnex:instancesOf 1 ] ; sh:minCount 9"), ":a :p 1 .");
    assert!(found(&r).is_empty() && unread(&r)[0].contains("sh:values: evaluation failure"), "{:?}", unread(&r));
    // sh:targetNode: the output nodes of an expression on the shape itself
    let targets = |t: &str| format!(":S sh:targetNode {t} ; sh:property [ sh:path :p ; sh:minCount 1 ] .");
    assert_eq!(found(&check(&targets("[ shnex:instancesOf :T ]"), ":a a :T . :b a :T ; :p 1 .")), ["a MinCount -"]);
    assert_eq!(found(&check(&targets("[ shnex:var \"focusNode\" ]"), "")), ["S MinCount -"]);
    assert!(unread(&check(&targets("[ shnex:instancesOf 1 ]"), ""))[0].contains("sh:targetNode: evaluation failure"));
    // a class closure past the limit leaves an expression's instances unknown
    let (s, d) = read(&targets("[ shnex:instancesOf :T ]"), ":A rdfs:subClassOf :T . :B rdfs:subClassOf :A . :x a :B .");
    let r = super::validate_within(&s, &d, 2, &DISALLOWED);
    assert!(unread(&r)[0].contains("sh:targetNode: 2 rdfs:subClassOf rules are past"), "{:?}", unread(&r));
    // sh:deactivated as an expression, on each focus node
    let off = |d: &str| format!(":S sh:targetNode :a , :b ; sh:deactivated {d} ; sh:property [ sh:path :p ; sh:minCount 1 ] .");
    assert_eq!(found(&check(&off("[ shnex:exists [ shnex:pathValues :off ] ]"), ":a :off 1 .")), ["b MinCount -"]);
    assert_eq!(found(&check(&off("false"), "")), ["a MinCount -", "b MinCount -"]);
    let r = check(&off("[ shnex:count [] ]"), "");
    assert!(unread(&r)[0].contains("sh:deactivated: evaluation failure: its node expression gave (\"0\"^^<http://www.w3.org/2001/XMLSchema#integer>), not true or false alone"), "{:?}", unread(&r));
    assert!(unread(&check(&off("\"true\""), ""))[0].contains("gave (\"true\")"), "a string is no boolean");
    assert!(unread(&check(&off("[ shnex:instancesOf 1 ]"), ""))[0].contains("sh:deactivated: evaluation failure: shnex:instancesOf"));
    assert!(unread(&check(&off("true , false"), ""))[0].contains("sh:deactivated has more than one value"));
}
