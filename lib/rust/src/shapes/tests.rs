//! Each component passing and failing, each target, the three answers of
//! nested shapes, every refusal, and the report's forms.

use super::*;

const PREFIXES: &str = "@prefix sh: <http://www.w3.org/ns/shacl#> .
@prefix : <http://e/> .
@prefix xsd: <http://www.w3.org/2001/XMLSchema#> .
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
";

fn check(shapes: &str, data: &str) -> Report {
    let s = Shapes::read_turtle(&[&format!("{PREFIXES}{shapes}")]).unwrap();
    let d = Data::read_turtle(&[&format!("{PREFIXES}{data}")]).unwrap();
    validate(&s, &d)
}

fn short(s: &str) -> String {
    s.replace("http://e/", "").replace(SH, "sh:").replace("ConstraintComponent", "")
}

/// Each result as `focus component value`.
fn found(r: &Report) -> Vec<String> {
    r.results().iter().map(|f| short(&format!("{} {} {}", f.focus, f.component, f.value.as_deref().unwrap_or("-")))).collect()
}

/// Each check not made as `focus component: reason`.
fn unread(r: &Report) -> Vec<String> {
    r.unevaluated()
        .iter()
        .map(|u| short(&format!("{} {}: {}", u.focus.as_deref().unwrap_or("-"), u.component.as_deref().unwrap_or("-"), u.reason)))
        .collect()
}

#[test]
fn targets_find_their_nodes_through_subclasses_by_fastwsp() {
    let shapes = ":S sh:targetClass :Animal ; sh:property [ sh:path :name ; sh:minCount 1 ] .";
    let data = ":Dog rdfs:subClassOf :Mammal . :Mammal rdfs:subClassOf :Animal . :rex a :Dog . :tom a :Mammal ; :name \"Tom\" . :rock a :Stone .";
    let r = check(shapes, data);
    assert_eq!(found(&r), ["<rex> sh:MinCount -"]);
    assert_eq!((r.checks, r.verdict()), (2, Verdict::Violated));
    assert!(r.closures >= 2, "the closures of :Dog and :Mammal, each checked by fastwsp: {}", r.closures);

    let r = check(":S sh:targetNode :absent ; sh:property [ sh:path :p ; sh:minCount 1 ] .", ":a :p :b .");
    assert_eq!(found(&r), ["<absent> sh:MinCount -"], "a target node the data does not hold is still checked");

    let r = check(":S sh:targetSubjectsOf :p ; sh:nodeKind sh:BlankNode .", ":a :p :b . :c :q :d .");
    assert_eq!(found(&r), ["<a> sh:NodeKind <a>"]);
    let r = check(":S sh:targetObjectsOf :p ; sh:nodeKind sh:Literal .", ":a :p :b , \"x\" . :c :q :d .");
    assert_eq!(found(&r), ["<b> sh:NodeKind <b>"]);

    let r = check(":Person a rdfs:Class, sh:NodeShape ; sh:property [ sh:path :name ; sh:minCount 1 ] .", ":ann a :Person .");
    assert_eq!(found(&r), ["<ann> sh:MinCount -"], "a shape that is also a class targets its instances");

    let r = check(":S sh:targetClass :Nothing ; sh:targetSubjectsOf :none ; sh:targetObjectsOf :none ; sh:nodeKind sh:IRI .", ":a :p :b .");
    assert_eq!((r.checks, r.verdict()), (0, Verdict::Conforms));
}

#[test]
fn counts_datatypes_and_node_kinds() {
    let shapes = ":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:minCount 2 ; sh:maxCount 1 ; sh:datatype xsd:integer ] .";
    let r = check(shapes, ":a :p \"1x\"^^xsd:integer .");
    assert_eq!(found(&r), ["<a> sh:MinCount -", "<a> sh:Datatype \"1x\"^^<http://www.w3.org/2001/XMLSchema#integer>"], "ill-formed is a result");
    let r = check(shapes, ":a :p 1 , 2 .");
    assert_eq!(found(&r), ["<a> sh:MaxCount -"]);
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:datatype xsd:string ] .", ":a :p \"x\" , \"y\"@en , :b , 3 .");
    assert_eq!(found(&r).len(), 3, "a language string, an IRI and an integer are not xsd:string: {:?}", found(&r));
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:datatype rdf:langString ] .", ":a :p \"y\"@en .");
    assert_eq!(r.verdict(), Verdict::Conforms);
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:datatype xsd:date ] .", ":a :p \"2026-12-25\"^^xsd:date .");
    assert_eq!(unread(&r), ["<a> sh:Datatype: the text of a <http://www.w3.org/2001/XMLSchema#date> literal is not checked"]);
    assert_eq!(r.verdict(), Verdict::Unevaluated);

    let data = ":a :p :b , _:x , \"l\" .";
    let kinds = [("IRI", 2), ("BlankNode", 2), ("Literal", 2), ("BlankNodeOrIRI", 1), ("BlankNodeOrLiteral", 1), ("IRIOrLiteral", 1)];
    for (kind, wrong) in kinds {
        let r = check(&format!(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:nodeKind sh:{kind} ] ."), data);
        assert_eq!(r.results().len(), wrong, "sh:{kind}");
    }
}

#[test]
fn classes_lists_values_and_lengths() {
    let data = ":Cat rdfs:subClassOf :Animal . :a :p :tom , :rock , \"str\" , _:b . :tom a :Cat . :rock a :Stone .";
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:class :Animal ] .", data);
    assert_eq!(found(&r).len(), 3, "the stone, the literal and the blank node: {:?}", found(&r));
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:class :Unknown ] .", data);
    assert_eq!(found(&r).len(), 4);
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:in ( :tom :rock \"str\" ) ] .", data);
    assert_eq!(found(&r).len(), 1, "only the blank node is not in the list");
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:hasValue :tom ] .", data);
    assert_eq!(r.verdict(), Verdict::Conforms);
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:hasValue :none ] .", data);
    assert_eq!(found(&r), ["<a> sh:HasValue -"]);
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:minLength 4 ; sh:maxLength 12 ] .", ":a :p \"héllo\" , \"no\" , :averyveryverylongname , _:b .");
    let lengths = found(&r);
    assert_eq!(lengths.len(), 4, "{lengths:?}");
    assert!(lengths.contains(&"<a> sh:MaxLength <averyveryverylongname>".to_string()) && lengths.contains(&"<a> sh:MinLength \"no\"".to_string()));
    assert_eq!(lengths.iter().filter(|f| f.contains(" _:")).count(), 2, "a blank node has no length: both fail");
}

#[test]
fn patterns_match_by_fastwsp_and_what_is_not_read_is_unevaluated() {
    let shapes = ":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:pattern \"^[0-9a-f]{4}$\" ] .";
    let r = check(shapes, ":a :p \"00ff\" , \"00FF\" , _:b , :c .");
    assert_eq!(found(&r).len(), 3, "upper case, a blank node and an IRI: {:?}", found(&r));
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:pattern \"^http://e/c$\" ] .", ":a :p :c .");
    assert_eq!(r.verdict(), Verdict::Conforms, "an IRI is matched by its text");
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:pattern \"\\\\d\" ] .", ":a :p \"1\" .");
    assert_eq!(unread(&r), ["<a> sh:Pattern: \\d is a Unicode category: not evaluated"]);
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:pattern \"x\" ; sh:flags \"i\" ] .", ":a :p \"X\" .");
    assert_eq!(unread(&r), ["<a> sh:Pattern: sh:flags \"i\" are not evaluated"]);
}

#[test]
fn ranges_compare_exactly_by_fastwsp_and_never_round() {
    let shapes = ":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:minInclusive 2 ; sh:maxExclusive 10.5 ] .";
    let r = check(shapes, ":a :p 2 , 10.4 , 10.5 , 1 , \"7\" .");
    let mut got = found(&r);
    got.sort();
    assert_eq!(got.len(), 4, "10.5 at the exclusive end, 1 below, and the string twice: {got:?}");
    assert!(got.iter().filter(|f| f.contains("\"7\"")).count() == 2, "a string compares with neither bound");
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:maxInclusive 3 ; sh:minExclusive 0 ] .", ":a :p 3 , 0 .");
    assert_eq!(found(&r), ["<a> sh:MinExclusive \"0\"^^<http://www.w3.org/2001/XMLSchema#integer>"]);
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:minInclusive 2 ] .", ":a :p 2.5e0 .");
    assert_eq!(unread(&r), ["<a> sh:MinInclusive: xsd:double values are rounded and are not compared"]);
}

#[test]
fn nested_shapes_answer_in_three_values() {
    let base = ":Num sh:datatype xsd:integer . :Str sh:datatype xsd:string . :Odd sh:closed true .";
    let on = |c: &str, data: &str| check(&format!("{base} :S sh:targetNode :a ; sh:property [ sh:path :p ; {c} ] ."), data);
    assert_eq!(found(&on("sh:node :Num", ":a :p 1 , \"x\" .")), ["<a> sh:Node \"x\""]);
    assert_eq!(found(&on("sh:not :Num", ":a :p 1 , \"x\" .")), ["<a> sh:Not \"1\"^^<http://www.w3.org/2001/XMLSchema#integer>"]);
    assert_eq!(found(&on("sh:or ( :Num :Str )", ":a :p 1 , \"x\" , :c .")), ["<a> sh:Or <c>"]);
    assert_eq!(found(&on("sh:and ( :Num :Str )", ":a :p 1 .")).len(), 1);
    assert_eq!(on("sh:and ( :Num :Num )", ":a :p 1 .").verdict(), Verdict::Conforms);
    assert_eq!(found(&on("sh:xone ( :Num :Num )", ":a :p 1 .")).len(), 1, "two at once is not exactly one");
    assert_eq!(found(&on("sh:xone ( :Num :Str )", ":a :p :c .")).len(), 1, "none is not exactly one");
    assert_eq!(on("sh:xone ( :Num :Str )", ":a :p 1 .").verdict(), Verdict::Conforms);
    // an unevaluated nested shape makes the answer unknown, never a pass
    for c in ["sh:node :Odd", "sh:not :Odd", "sh:or ( :Odd :Str )", "sh:and ( :Odd :Num )", "sh:xone ( :Odd :Str )"] {
        let r = on(c, ":a :p 1 .");
        assert_eq!(r.verdict(), Verdict::Unevaluated, "{c}");
        assert!(unread(&r)[0].contains("a nested shape could not be evaluated on"), "{c}: {:?}", unread(&r));
    }
    // but a known answer decides where the unknown one cannot change it
    assert_eq!(found(&on("sh:and ( :Odd :Str )", ":a :p 1 .")).len(), 1, "one known false part is enough");
    assert_eq!(on("sh:or ( :Odd :Num )", ":a :p 1 .").verdict(), Verdict::Conforms, "one known true part is enough");
    assert_eq!(found(&on("sh:xone ( :Odd :Num :Num )", ":a :p 1 .")).len(), 1, "two known true parts are too many");
    // a shape that reaches itself on the same node
    let r = check(":S sh:targetNode :a ; sh:node :S .", ":a :p 1 .");
    assert_eq!(unread(&r), ["<a> sh:Node: a nested shape could not be evaluated on <a>"]);
}

#[test]
fn property_shapes_nest_and_paths_turn_round() {
    let shapes = ":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:property [ sh:path :q ; sh:minCount 1 ] ] .";
    let r = check(shapes, ":a :p :b , :c . :b :q 1 .");
    assert_eq!(found(&r), ["<c> sh:MinCount -"], "a nested property shape takes each value as its focus");
    let r = check(":S sh:targetNode :b ; sh:property [ sh:path [ sh:inversePath :p ] ; sh:maxCount 1 ] .", ":a :p :b . :c :p :b .");
    assert_eq!(found(&r), ["<b> sh:MaxCount -"]);
    assert_eq!(r.results()[0].path.as_deref(), Some("^<http://e/p>"));
    assert!(r.turtle().contains("<http://www.w3.org/ns/shacl#inversePath> <http://e/p> ."));
}

#[test]
fn what_is_not_read_is_listed_with_why() {
    let cases = [
        (":S sh:targetNode :a ; sh:closed true .", "<a> sh:Closed: sh:closed is not evaluated"),
        (":S sh:targetNode :a ; sh:sparql [ ] .", "<a> sh:SPARQL: sh:sparql is not evaluated"),
        (":S sh:targetNode :a ; sh:qualifiedValueShape :T ; sh:qualifiedMinCount 1 .", "<a> sh:QualifiedMinCount: sh:qualifiedValueShape is not evaluated"),
        (":S sh:targetNode :a ; sh:minCount 1 .", "<a> sh:MinCount: sh:minCount is on a shape with no sh:path: \"1\"^^<http://www.w3.org/2001/XMLSchema#integer>"),
        (":S sh:targetNode :a ; sh:nodeKind :Odd .", "<a> sh:NodeKind: sh:nodeKind is not a node kind: <Odd>"),
        (":S sh:targetNode :a ; sh:datatype \"x\" .", "<a> sh:Datatype: sh:datatype is not an IRI: \"x\""),
        (":S sh:targetNode :a ; sh:pattern :x .", "<a> sh:Pattern: sh:pattern is not a literal: <x>"),
        (":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:minCount -1 ] .", "<a> sh:MinCount: sh:minCount is not a non-negative integer: \"-1\"^^<http://www.w3.org/2001/XMLSchema#integer>"),
        (":S sh:targetNode :a ; sh:in :notalist .", "<a> sh:In: sh:in <notalist> is not a well-formed list: <notalist>"),
        (":S sh:targetNode :a ; sh:or :notalist .", "<a> sh:Or: sh:or <notalist> is not a well-formed list: <notalist>"),
        (":S sh:targetNode :a ; sh:property [ sh:path ( :p :q ) ; sh:minCount 1 ] .", "<a> -: the path"),
        (":S sh:targetNode :a ; sh:property [ sh:path [ sh:zeroOrMorePath :p ] ] .", "(zeroOrMorePath) is not evaluated"),
        (":S sh:targetNode :a ; sh:property [ sh:path :p , :q ] .", "<a> -: a shape with more than one sh:path"),
        (":S sh:target [ ] ; sh:nodeKind sh:IRI .", "- -: sh:target (a SPARQL-based target) is not evaluated"),
        (":S sh:targetSubjectsOf \"p\" ; sh:nodeKind sh:IRI .", "- -: sh:targetSubjectsOf \"p\" is not an IRI"),
    ];
    for (shapes, want) in cases {
        let r = check(shapes, ":a :p :b . :b :q :c .");
        let got = unread(&r);
        assert!(got.len() == 1 && got[0].contains(want), "{shapes}\n  wanted {want}\n  got {got:?}");
        assert_eq!(r.verdict(), Verdict::Unevaluated, "{shapes}");
        assert!(r.turtle().contains("<http://www.w3.org/ns/shacl#conforms> \"false\""), "never a pass: {shapes}");
    }
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path ( :p :q ) ] .", ":a :p :b .");
    assert!(unread(&r)[0].contains("(sequence) is not evaluated"), "{:?}", unread(&r));
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path [ :x :y ] ] .", ":a :p :b .");
    assert!(unread(&r)[0].ends_with(" is not evaluated") && !unread(&r)[0].contains('('), "{:?}", unread(&r));
}

#[test]
fn deactivated_severity_and_messages() {
    let r = check(":S sh:targetNode :a ; sh:deactivated true ; sh:closed true .", "");
    assert_eq!((r.checks, r.verdict()), (0, Verdict::Conforms));
    let r = check(":S sh:targetNode :a ; sh:property :P . :P sh:path :p ; sh:deactivated true ; sh:minCount 1 .", "");
    assert_eq!(r.verdict(), Verdict::Conforms, "a deactivated nested shape is not checked");
    let shapes = ":S sh:targetNode :a ; sh:severity sh:Warning ; sh:message \"needs a p\" , \"il faut p\"@fr ; sh:property :P . :P sh:path :p ; sh:minCount 1 ; sh:severity sh:Info ; sh:message \"p missing\" .";
    let r = check(shapes, ":a :q 1 .");
    let f = &r.results()[0];
    assert_eq!((f.severity.as_str(), f.messages.clone(), f.shape.as_str()), ("http://www.w3.org/ns/shacl#Info", vec!["p missing".to_string()], "<http://e/P>"));
    assert_eq!(r.verdict(), Verdict::Violated, "any result, of any severity, does not conform");
    assert!(r.text(10).contains(", sh:Info)"), "{}", r.text(10));
    assert!(r.turtle().contains("<http://www.w3.org/ns/shacl#resultMessage> \"p missing\" ."));
}

#[test]
fn the_report_is_one_text_whose_digest_fastwsp_gives() {
    let shapes = ":S sh:targetClass :T ; sh:property [ sh:path :p ; sh:minCount 1 ] , [ sh:path :q ; sh:closed true ] .";
    let data = ":a a :T . :b a :T ; :p 1 .";
    let (r1, r2) = (check(shapes, data), check(shapes, data));
    assert_eq!(r1.turtle(), r2.turtle(), "blank shapes are named by where they hang, never by the parser's labels");
    assert_eq!(r1.digest(), r2.digest());
    // the digest, recomputed apart by sha2
    use sha2::{Digest, Sha256};
    let apart: String = Sha256::digest(r1.turtle().as_bytes()).iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(r1.digest(), apart);
    // the W3C form reads back as RDF, one result and two checks not made
    let back = Data::read_ntriples(&[&r1.turtle()]).unwrap();
    assert!(back.triples() > 10);
    let t = r1.turtle();
    assert_eq!(t.matches("<http://www.w3.org/ns/shacl#result> ").count(), 1);
    assert_eq!(t.matches("<https://ontosys.io/ns/code#unevaluated> ").count(), 2);
    assert!(t.contains("_:shShape"), "a blank source shape gets a report's own name");
    assert_eq!(r1.verdict(), Verdict::Violated);
    let text = r1.text(1);
    assert!(text.starts_with("violated: 3 shapes on 3 triples, 2 focus nodes checked, 1 results, 2 unevaluated\n"), "{text}");
    assert!(text.contains("… 1 more unevaluated") && text.contains("path <http://e/p>") && text.contains("sh:property <http://e/p>"), "{text}");
    let j = r1.json();
    assert_eq!((j["verdict"].as_str(), j["results"].as_array().unwrap().len(), j["unevaluated"].as_array().unwrap().len()), (Some("violated"), 1, 2));
    assert_eq!(j["digest"].as_str(), Some(r1.digest().as_str()));
    let many = check(":S sh:targetClass :T ; sh:property [ sh:path :p ; sh:minCount 1 ] .", ":a a :T . :b a :T . :c a :T .");
    assert!(many.text(2).contains("… 1 more results"));
    let none = Shapes::read_turtle(&[PREFIXES]).unwrap();
    assert!(none.is_empty() && none.len() == 0);
    assert_eq!(validate(&none, &Data::read_ntriples(&["<http://e/a> <http://e/p> <http://e/b> .\n"]).unwrap()).verdict(), Verdict::Conforms, "no shapes: nothing to check");
}

#[test]
fn shapes_that_do_not_read_are_an_error() {
    assert!(Shapes::read_turtle(&["<a> <b>"]).is_err());
    assert!(Data::read_ntriples(&["<a> <b>"]).is_err());
    assert!(Data::read_turtle(&["<a> <b>"]).is_err());
}

#[test]
fn the_shipped_shapes_read_whole_and_check_a_build_fragment() {
    let s = Shapes::shipped();
    assert!(s.len() > 17, "17 node shapes and their property shapes: {}", s.len());
    let unread_parts: Vec<&ir::Component> = s.shapes.iter().flat_map(|x| &x.components).filter(|c| matches!(c, ir::Component::Unevaluated { .. } | ir::Component::Pattern(Err(_)))).collect();
    assert!(unread_parts.is_empty(), "every shipped constraint is evaluated here: {unread_parts:?}");
    let oc = crate::ontology::OC.prefix();
    let est = |basis: &str, upper: &str| {
        format!(
            "<http://e/g> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{oc}GrowthEstimate> .
<http://e/g> <{oc}estimates> <http://e/f> .
<http://e/f> <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{oc}AnalysedFunction> .
<http://e/f> <{oc}fanIn> \"1\"^^<http://www.w3.org/2001/XMLSchema#integer> .
<http://e/f> <{oc}fanOut> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .
<http://e/f> <{oc}externalCallCount> \"0\"^^<http://www.w3.org/2001/XMLSchema#integer> .
<http://e/g> <{oc}basis> \"{basis}\" .
<http://e/g> <{oc}lowerClass> <{oc}ON> .
{upper}<http://e/g> <{oc}catalogVersion> \"1\" .
"
        )
    };
    let r = validate(&s, &Data::read_ntriples(&[&est("exact-shape", &format!("<http://e/g> <{oc}upperClass> <{oc}ON> .\n"))]).unwrap());
    assert_eq!(r.verdict(), Verdict::Conforms, "{}", r.text(10));
    let r = validate(&s, &Data::read_ntriples(&[&est("exact-shape", "")]).unwrap());
    assert_eq!(found(&r), ["<g> sh:Or <g>"], "an exact shape with no upper class: {}", r.text(10));
    let r = validate(&s, &Data::read_ntriples(&[&est("partial", "")]).unwrap());
    assert_eq!(r.verdict(), Verdict::Conforms, "{}", r.text(10));
}

#[test]
fn the_fastwsp_capabilities_named_are_in_its_registry() {
    for code in FASTWSP_CAPABILITIES {
        let c = fastwsp::CAPABILITIES.iter().find(|c| c.code == code);
        assert!(c.is_some(), "{code} is not in fastwsp's registry");
    }
}

#[test]
fn a_node_the_data_does_not_hold_is_one_node_however_often_named() {
    let r = check(":S sh:targetNode :ghost ; sh:class :Animal . :T sh:targetNode :ghost ; sh:hasValue :x .", ":rex a :Animal .");
    assert_eq!(found(&r), ["<ghost> sh:HasValue -", "<ghost> sh:Class <ghost>"], "a node with no triples is in no class");
    assert_eq!(r.checks, 2);
}

#[test]
fn class_rules_past_fastwsps_limit_leave_the_classes_unevaluated() {
    let shapes = format!("{PREFIXES}:S sh:targetClass :Animal ; sh:nodeKind sh:IRI . :T sh:targetNode :a ; sh:property [ sh:path :p ; sh:class :Animal ] .");
    let data = format!("{PREFIXES}:Dog rdfs:subClassOf :Animal . :rex a :Dog . :a :p :rex .");
    let (s, d) = (Shapes::read_turtle(&[&shapes]).unwrap(), Data::read_turtle(&[&data]).unwrap());
    assert_eq!(validate(&s, &d).verdict(), Verdict::Conforms, "within the limit");
    let r = super::validate_within(&s, &d, 2);
    let why = "1 rdfs:subClassOf rules are past fastwsp's 2 atom occurrences: the classes are not closed";
    assert_eq!(unread(&r), [format!("- -: {why}"), format!("<a> sh:Class: {why}")]);
    assert_eq!(r.verdict(), Verdict::Unevaluated);
}

#[test]
fn the_last_ranges_lengths_lists_flags_and_paths() {
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:maxInclusive 3 ] .", ":a :p 4 .");
    assert_eq!(found(&r), ["<a> sh:MaxInclusive \"4\"^^<http://www.w3.org/2001/XMLSchema#integer>"]);
    assert_eq!(ir::Component::Property(0).iri(), format!("{SH}PropertyConstraintComponent"));
    let cases = [
        (":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:minCount \"two\" ] .", "sh:minCount is not a non-negative integer: \"two\""),
        (":S sh:targetNode :a ; sh:in :l . :l rdf:first :b ; rdf:rest :l .", "<l> is a list with no end"),
        (":S sh:targetNode :a ; sh:pattern \"x\" ; sh:flags :i .", "sh:flags \"<i>\" are not evaluated"),
        (":S sh:targetNode :a ; sh:property [ sh:path [ sh:inversePath [ sh:zeroOrMorePath :p ] ] ] .", "(inversePath) is not evaluated"),
    ];
    for (shapes, want) in cases {
        let got = unread(&check(shapes, ":a :p :b ."));
        assert!(got.len() == 1 && got[0].contains(want), "{shapes}\n  wanted {want}\n  got {got:?}");
    }
}

#[test]
fn a_node_shape_result_names_its_value_and_no_path() {
    let r = check(":S sh:targetNode :a ; sh:nodeKind sh:Literal .", ":a :p :b .");
    let t = r.turtle();
    assert!(t.contains("<http://www.w3.org/ns/shacl#value> <http://e/a> .") && !t.contains("resultPath"), "{t}");
    assert!(r.text(5).contains("result <http://e/a> sh:NodeKindConstraintComponent value <http://e/a> (shape <http://e/S>)"), "{}", r.text(5));
}
