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
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:datatype xsd:date ] .", ":a :p \"2026-12-25\"^^xsd:date , \"2026-02-29\"^^xsd:date .");
    assert_eq!(found(&r), ["<a> sh:Datatype \"2026-02-29\"^^<http://www.w3.org/2001/XMLSchema#date>"], "a day its month does not have");
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:datatype xsd:duration ] .", ":a :p \"P1D\"^^xsd:duration .");
    assert_eq!(unread(&r), ["<a> sh:Datatype: the text of a <http://www.w3.org/2001/XMLSchema#duration> literal is not checked"]);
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
    // \d is Unicode's Nd; i matches case variants
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:pattern \"^\\\\d+$\" ] .", ":a :p \"1\" , \"\u{661}\u{662}\" , \"x\" , \"\u{b2}\" .");
    assert_eq!(found(&r), ["<a> sh:Pattern \"x\"", "<a> sh:Pattern \"\u{b2}\""], "a superscript two is a number, not a decimal digit");
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:pattern \"^x$\" ; sh:flags \"i\" ] .", ":a :p \"X\" , \"x\" , \"y\" .");
    assert_eq!(found(&r), ["<a> sh:Pattern \"y\""]);
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:pattern \"\\\\w\" ] .", ":a :p \"1\" .");
    assert_eq!(unread(&r), ["<a> sh:Pattern: \\w is a Unicode category: not evaluated"]);
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:pattern \"^x\" ; sh:flags \"m\" ] .", ":a :p \"X\" .");
    assert_eq!(unread(&r), ["<a> sh:Pattern: an anchor under the flag m (multi-line) is not evaluated"]);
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
    // doubles and floats by XPath's promotion, NaN below nothing and above nothing
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:minInclusive 2 ] .", ":a :p 2.5e0 , 1.5e0 , \"NaN\"^^xsd:double , \"2\"^^xsd:float .");
    assert_eq!(found(&r), ["<a> sh:MinInclusive \"1.5e0\"^^<http://www.w3.org/2001/XMLSchema#double>", "<a> sh:MinInclusive \"NaN\"^^<http://www.w3.org/2001/XMLSchema#double>"]);
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:minInclusive 2 ] .", ":a :p \"1.000000059604644775390625\"^^xsd:float .");
    assert_eq!(r.verdict(), Verdict::Unevaluated, "a float the double cannot name");
    assert!(unread(&r)[0].contains("halfway between two floats"), "{:?}", unread(&r));
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:datatype xsd:double ] .", ":a :p 1.5e3 , \"1,5\"^^xsd:double , \"-INF\"^^xsd:double .");
    assert_eq!(found(&r), ["<a> sh:Datatype \"1,5\"^^<http://www.w3.org/2001/XMLSchema#double>"]);
    // a string bound orders strings by code point, and no number
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:minInclusive \"b\" ] .", ":a :p \"c\" , \"a\" , 3 .");
    assert_eq!(found(&r), ["<a> sh:MinInclusive \"3\"^^<http://www.w3.org/2001/XMLSchema#integer>", "<a> sh:MinInclusive \"a\""]);
    // W3C's minInclusive-002: no order within 14 hours where one has a timezone and the other none
    let r = check(
        ":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:minInclusive \"2002-10-10T12:00:00-05:00\"^^xsd:dateTime ] .",
        ":a :p \"2002-10-10T12:00:00-05:00\"^^xsd:dateTime , \"2002-10-10T12:00:01-05:00\"^^xsd:dateTime , \"2002-10-09T12:00:00-05:00\"^^xsd:dateTime , \"2002-10-10T12:00:00\"^^xsd:dateTime , :b .",
    );
    let mut got = found(&r);
    got.sort();
    assert_eq!(got.len(), 3, "a day before, the one without a timezone, and the IRI: {got:?}");
    assert!(got[0].contains("2002-10-09T12:00:00-05:00") && got[1].contains("2002-10-10T12:00:00\"") && got[2].ends_with("<b>"), "{got:?}");
}

#[test]
fn nested_shapes_answer_in_three_values() {
    let base = ":Num sh:datatype xsd:integer . :Str sh:datatype xsd:string . :Odd sh:sparql [ ] .";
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
    // and along a chain of nodes past the levels a stack holds, on a thread of the default stack
    let chain: Vec<String> = (0..500).map(|i| format!(":n{i} :next :n{} .", i + 1)).collect();
    let r = check(":S sh:targetNode :n0 ; sh:property [ sh:path :next ; sh:node :S ] .", &chain.join(" "));
    assert_eq!(unread(&r), ["<n0> sh:Node: a nested shape could not be evaluated on <n1>"]);
    assert_eq!(check(":S sh:targetNode :n480 ; sh:property [ sh:path :next ; sh:node :S ] .", &chain.join(" ")).verdict(), Verdict::Conforms, "a chain of 20 nodes is checked");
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
        (":S sh:targetNode :a ; sh:sparql [ ] .", "<a> sh:SPARQL: sh:sparql is not evaluated"),
        (":S sh:targetNode :a ; sh:closed \"yes\" .", "<a> sh:Closed: sh:closed is not a boolean or sh:ByTypes: \"yes\""),
        (":S sh:targetNode :a ; sh:closed true ; sh:ignoredProperties ( \"p\" ) .", "<a> sh:Closed: sh:ignoredProperties"),
        (":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:languageIn ( :en ) ] .", "<a> sh:LanguageIn: sh:languageIn is not a list of strings"),
        (":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:languageIn :x ] .", "<a> sh:LanguageIn: sh:languageIn <x> is not a well-formed list"),
        (":S sh:targetNode :a ; sh:uniqueLang true .", "<a> sh:UniqueLang: sh:uniqueLang is on a shape with no sh:path"),
        (":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:uniqueLang 1 ] .", "<a> sh:UniqueLang: sh:uniqueLang is not a boolean"),
        (":S sh:targetNode :a ; sh:lessThan :p .", "<a> sh:LessThan: sh:lessThan is on a shape with no sh:path"),
        (":S sh:targetNode :a ; sh:equals \"p\" .", "<a> sh:Equals: sh:equals the path \"p\" is not a SHACL path"),
        (":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:qualifiedValueShape :T ; sh:qualifiedMaxCount \"two\" ] .", "<a> sh:QualifiedMaxCount: sh:qualifiedMaxCount is not a non-negative integer: \"two\""),
        (":S sh:targetNode :a ; sh:sparql [ ] .", "<a> sh:SPARQL: sh:sparql is not evaluated"),
        (":S sh:targetNode :a ; sh:qualifiedValueShape :T ; sh:qualifiedMinCount 1 .", "<a> sh:QualifiedMinCount: sh:qualifiedValueShape is on a shape with no sh:path: <T>"),
        (":S sh:targetNode :a ; sh:minCount 1 .", "<a> sh:MinCount: sh:minCount is on a shape with no sh:path: \"1\"^^<http://www.w3.org/2001/XMLSchema#integer>"),
        (":S sh:targetNode :a ; sh:nodeKind :Odd .", "<a> sh:NodeKind: sh:nodeKind is not a node kind: <Odd>"),
        (":S sh:targetNode :a ; sh:datatype \"x\" .", "<a> sh:Datatype: sh:datatype is not an IRI: \"x\""),
        (":S sh:targetNode :a ; sh:pattern :x .", "<a> sh:Pattern: sh:pattern is not a literal: <x>"),
        (":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:minCount -1 ] .", "<a> sh:MinCount: sh:minCount is not a non-negative integer: \"-1\"^^<http://www.w3.org/2001/XMLSchema#integer>"),
        (":S sh:targetNode :a ; sh:in :notalist .", "<a> sh:In: sh:in <notalist> is not a well-formed list: <notalist>"),
        (":S sh:targetNode :a ; sh:or :notalist .", "<a> sh:Or: sh:or <notalist> is not a well-formed list: <notalist>"),
        (":S sh:targetNode :a ; sh:property [ sh:path ( :p ) ; sh:minCount 1 ] .", "<a> -: the sequence path"),
        (":S sh:targetNode :a ; sh:property [ sh:path [ sh:zeroOrMorePath :p ; sh:oneOrMorePath :q ] ] .", "is not a SHACL path"),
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
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path [ sh:alternativePath ( :p ) ] ] .", ":a :p :b .");
    assert!(unread(&r)[0].contains("has fewer than two members"), "{:?}", unread(&r));
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path [ :x :y ] ] .", ":a :p :b .");
    assert!(unread(&r)[0].ends_with(" is not a SHACL path"), "{:?}", unread(&r));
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
    let shapes = ":S sh:targetClass :T ; sh:property [ sh:path :p ; sh:minCount 1 ] , [ sh:path :q ; sh:sparql [ ] ] .";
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
    let unread_parts: Vec<&ir::Component> = s.compiled.shapes.iter().flat_map(|x| &x.components).filter(|c| matches!(c, ir::Component::Unevaluated { .. } | ir::Component::Pattern(Err(_)))).collect();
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
    let r = super::validate_within(&s, &d, 2, &DISALLOWED);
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
        (":S sh:targetNode :a ; sh:pattern \"x\" ; sh:flags :i .", "sh:flags \"<i>\" holds '<', which is not a flag"),
        (":S sh:targetNode :a ; sh:property [ sh:path [ sh:inversePath \"p\" ] ] .", "the path \"p\" is not a SHACL path"),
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

#[test]
fn a_term_that_could_change_any_result_leaves_the_whole_shape_unevaluated() {
    // an unknown term is never one more constraint: the known one failing must
    // not decide, and its negation must not pass
    let r = check(":S sh:targetNode :a ; sh:foo 1 ; sh:nodeKind sh:Literal .", ":a :p :b .");
    assert_eq!(found(&r), Vec::<String>::new(), "no result from a shape that is not evaluated");
    assert_eq!(unread(&r), ["- -: sh:foo is not evaluated here and could change any result, so the shape is not evaluated"]);
    assert_eq!(r.verdict(), Verdict::Unevaluated);
    let r = check(":T sh:targetNode :a ; sh:not :S . :S sh:bar :C ; sh:nodeKind sh:Literal . :C sh:nodeKind sh:IRI .", ":a :p :b .");
    assert_eq!(found(&r), Vec::<String>::new(), "sh:not of a guarded shape is no pass");
    assert!(unread(&r).iter().any(|u| u.starts_with("<a> sh:Not: a nested shape could not be evaluated")), "{:?}", unread(&r));
    assert!(unread(&r).iter().any(|u| u.contains("sh:bar is not evaluated here")), "{:?}", unread(&r));
    assert_eq!(r.verdict(), Verdict::Unevaluated);
    // a shape whose condition the node does not meet conforms, so sh:not of it fails (W3C's condition-008)
    let guarded = |c: &str| format!(":T sh:targetNode :a ; sh:not :S . :S sh:condition :C ; sh:nodeKind sh:Literal . :C sh:nodeKind {c} .");
    assert_eq!(check(&guarded("sh:IRI"), ":a :p :b .").verdict(), Verdict::Conforms);
    assert_eq!(found(&check(&guarded("sh:Literal"), ":a :p :b .")), ["<a> sh:Not <a>"]);
    // a target not read is reported whether or not anything else is targeted
    let r = check(":S sh:target [ ] ; sh:nodeKind sh:Literal .", ":a :p :b .");
    assert_eq!(unread(&r), ["- -: sh:target (a SPARQL-based target) is not evaluated"]);
    assert_eq!(r.verdict(), Verdict::Unevaluated);
    // a deactivated shape is not checked, whatever it holds
    assert_eq!(check(":S sh:targetNode :a ; sh:deactivated true ; sh:foo 1 .", ":a :p :b .").verdict(), Verdict::Conforms);
}

#[test]
fn other_components_stay_one_more_constraint_and_annotations_change_nothing() {
    let r = check(":S sh:targetNode :a ; sh:sparql [ ] ; sh:nodeKind sh:Literal .", ":a :p :b .");
    assert_eq!(found(&r), ["<a> sh:NodeKind <a>"], "a known constraint not evaluated leaves the others deciding");
    assert_eq!(unread(&r), ["<a> sh:SPARQL: sh:sparql is not evaluated"]);
    let annotations = "sh:name \"n\" ; sh:description \"d\" ; sh:order 1 ; sh:group :G ; sh:intent \"i\" ; sh:agentInstruction \"x\" ; sh:codeIdentifier \"C\" ; sh:unit \"m\" ; sh:rule :R ; sh:shape :Other ; sh:incomplete true ; sh:qualifiedMinCount 1";
    let r = check(&format!(":S sh:targetNode :a ; {annotations} ; sh:nodeKind sh:IRI ."), ":a :p :b .");
    assert_eq!(r.verdict(), Verdict::Conforms, "{}", r.text(5));
}

#[test]
fn the_data_names_a_nodes_shape_by_sh_shape() {
    let shapes = ":S a sh:NodeShape ; sh:property [ sh:path :p ; sh:minCount 1 ] .";
    let r = check(shapes, ":a sh:shape :S . :b sh:shape :S ; :p 1 . :c :p 2 .");
    assert_eq!(found(&r), ["<a> sh:MinCount -"]);
    assert_eq!(r.checks, 2);
    // a value the shapes graph says nothing about is no shape: nothing to check
    assert_eq!(check(shapes, ":a sh:shape :Nowhere .").verdict(), Verdict::Conforms);
    // one it speaks of in SHACL's terms, unread, and one that is not an IRI, are not passed
    let r = check(":Odd sh:conditionally :x .", ":a sh:shape :Odd . :b sh:shape \"S\" .");
    assert_eq!(unread(&r), ["<a> -: sh:shape names <Odd>, which was not read as a shape", "<b> -: a sh:shape value is not an IRI: \"S\""]);
    assert!(!r.turtle().contains("sourceShape"), "no source shape to name: {}", r.turtle());
}

#[test]
fn shape_classes_and_classes_by_subclass_target_their_instances() {
    let r = check(":Person a sh:ShapeClass ; sh:property [ sh:path :name ; sh:minCount 1 ] .", ":Kid rdfs:subClassOf :Person . :ann a :Kid . :bob a :Person ; :name \"Bob\" .");
    assert_eq!(found(&r), ["<ann> sh:MinCount -"], "a sh:ShapeClass is a shape and a class");
    let shapes = "owl:Class rdfs:subClassOf rdfs:Class . :MyShape rdfs:subClassOf sh:NodeShape . :Person a owl:Class , :MyShape ; sh:nodeKind sh:BlankNode .";
    let r = check(&format!("@prefix owl: <http://www.w3.org/2002/07/owl#> . {shapes}"), ":ann a :Person .");
    assert_eq!(found(&r), ["<ann> sh:NodeKind <ann>"], "instances of a class through the shapes graph's subclasses");
    let cycle = ":A rdfs:subClassOf :B . :B rdfs:subClassOf :A , rdfs:Class . :Person a :A , :B ; sh:targetNode :x ; sh:nodeKind sh:BlankNode .";
    let r = check(cycle, ":ann a :Person .");
    assert_eq!(found(&r), ["<ann> sh:NodeKind <ann>", "<x> sh:NodeKind <x>"], "a cycle of subclasses ends, each class once");
}

#[test]
fn class_and_datatype_lists_allow_any_of_their_members() {
    let data = ":a :p :cat , :rock , 3 , \"x\" , \"y\"@en . :cat a :Cat . :rock a :Stone .";
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:class ( :Cat :Stone ) ] .", data);
    assert_eq!(found(&r).len(), 3, "the three literals: {:?}", found(&r));
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:datatype ( xsd:integer xsd:string ) ] .", data);
    assert_eq!(found(&r).len(), 3, "the two IRIs and the language string: {:?}", found(&r));
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:class :Cat , :Animal ] .", ":a :p :cat . :cat a :Cat .");
    assert_eq!(found(&r), ["<a> sh:Class <cat>"], "two values of sh:class are both required");
    for (c, want) in [
        ("sh:class ( :Cat \"x\" )", "sh:class is not a list of IRIs"),
        ("sh:class \"Cat\"", "sh:class is not an IRI or a list of IRIs"),
        ("sh:class [ :x :y ]", "is not a well-formed list"),
        ("sh:datatype \"x\"", "sh:datatype is not an IRI"),
        ("sh:datatype [ :x :y ]", "is not a well-formed list"),
        ("sh:nodeKind \"IRI\"", "sh:nodeKind is not a node kind: \"IRI\""),
        ("sh:datatype ( 1 )", "sh:datatype is not a list of IRIs"),
    ] {
        let got = unread(&check(&format!(":S sh:targetNode :a ; sh:property [ sh:path :p ; {c} ] ."), data));
        assert!(got.len() == 1 && got[0].contains(want), "{c}\n  wanted {want}\n  got {got:?}");
    }
}

#[test]
fn values_and_default_values_add_their_constants_to_the_value_nodes() {
    let r = check(":S sh:targetNode :a , :b ; sh:property [ sh:path :p ; sh:defaultValue \"x\" ; sh:datatype xsd:integer ] .", ":b :p 1 .");
    assert_eq!(found(&r), ["<a> sh:Datatype \"x\""], "the default where there is no value, and only there");
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:values 2 ; sh:maxCount 1 ] .", ":a :p 1 .");
    assert_eq!(found(&r), ["<a> sh:MaxCount -"], "a value added to the data's");
    assert_eq!(check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:values 1 ; sh:maxCount 1 ] .", ":a :p 1 .").verdict(), Verdict::Conforms, "a set: once");
    for (c, want) in [
        ("sh:path :p ; sh:values [ :x :y ]", "sh:values: _:"),
        ("sh:path [ sh:inversePath :p ] ; sh:defaultValue 1", "sh:defaultValue is on a shape with no predicate path"),
        ("sh:path :p ; sh:defaultValue 1 , 2", "sh:defaultValue has more than one value"),
    ] {
        let r = check(&format!(":S sh:targetNode :a ; sh:property [ {c} ; sh:minCount 1 ] ."), ":b :p 1 .");
        assert!(found(&r).is_empty() && unread(&r).iter().any(|u| u.contains(want)), "{c}: {:?}", unread(&r));
    }
}

#[test]
fn each_constraint_and_each_route_gives_its_own_result() {
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:minCount 2 ] , [ sh:path :p ; sh:minCount 3 ] .", ":a :p 1 .");
    assert_eq!(found(&r), ["<a> sh:MinCount -", "<a> sh:MinCount -"], "two shapes, two results");
    let r = check(":A sh:targetNode :a ; sh:property :P . :B sh:targetNode :a ; sh:property :P . :P sh:path :p ; sh:minCount 1 .", ":a :q 1 .");
    assert_eq!(r.results().len(), 2, "one shared shape reached by two routes: {}", r.text(5));
    assert_eq!(r.turtle().matches("<http://www.w3.org/ns/shacl#result> ").count(), 2);
}

#[test]
fn an_entailment_not_supported_is_a_failure_of_the_whole_graph() {
    let r = check("<http://e/> sh:entailment <http://www.w3.org/ns/entailment/RDFS> . :S sh:targetNode :a ; sh:nodeKind sh:Literal .", ":a :p :b .");
    assert_eq!((r.checks, r.results().len()), (0, 0));
    assert_eq!(unread(&r), ["- -: sh:entailment <http://www.w3.org/ns/entailment/RDFS> is not supported here, so no shape is evaluated"]);
    assert_eq!(r.unevaluated()[0].shape, "(the shapes graph)");
    assert_eq!(r.verdict(), Verdict::Unevaluated);
}

#[test]
fn a_declared_constraint_component_is_unevaluated_never_ignored() {
    let declared = ":Max a sh:ConstraintComponent ; sh:parameter [ sh:path :maxSize ; sh:optional false ; sh:class sh:Shape ] .";
    let r = check(&format!("{declared} :S sh:targetNode :a ; :maxSize 3 ; sh:nodeKind sh:IRI ."), ":a :p :b .");
    assert_eq!(unread(&r), ["<a> Max: <maxSize> is a parameter of the constraint component <Max>, which is not evaluated"], "and the declaration is no shape");
    let r = check(&format!("{declared} :S sh:targetNode :a ; :maxSize 3 ; sh:nodeKind sh:Literal ."), ":a :p :b .");
    assert_eq!(found(&r), ["<a> sh:NodeKind <a>"], "one more constraint: the others still decide");
    let r = check("[ a sh:ConstraintComponent ; sh:parameter [ sh:path :size ] ] . :S sh:targetNode :a ; :size 1 ; sh:nodeKind sh:Literal .", ":a :p :b .");
    assert!(found(&r).is_empty() && unread(&r)[0].contains("which has no IRI and is not evaluated, so the shape is not evaluated"), "{:?}", unread(&r));
    // SHACL's own parameters, declared where the vocabulary is imported, stay its own
    let r = check("sh:ClassConstraintComponent sh:parameter [ sh:path sh:class ] . :S sh:targetNode :a ; sh:class :C .", ":a a :C .");
    assert_eq!(r.verdict(), Verdict::Conforms, "{}", r.text(5));
}

#[test]
fn results_of_severities_outside_the_disallowed_set_do_not_break_conformance() {
    let shapes = |sev: &str| format!(":S sh:targetNode :a ; sh:severity {sev} ; sh:nodeKind sh:Literal .");
    for sev in ["sh:Debug", "sh:Trace", ":Mine"] {
        let r = check(&shapes(sev), ":a :p :b .");
        assert_eq!((r.results().len(), r.verdict()), (1, Verdict::Conforms), "{sev}: reported, and conforms");
        assert!(r.turtle().contains("<http://www.w3.org/ns/shacl#conforms> \"true\""), "{sev}");
    }
    for sev in ["sh:Violation", "sh:Warning", "sh:Info"] {
        assert_eq!(check(&shapes(sev), ":a :p :b .").verdict(), Verdict::Violated, "{sev}");
    }
    let r = check(&format!("{} :T sh:targetNode :a ; sh:sparql [ ] .", shapes("sh:Debug")), ":a :p :b .");
    assert_eq!(r.verdict(), Verdict::Unevaluated, "a debug result is no pass for what went unevaluated");
}

#[test]
fn every_shacl_path_is_walked_by_fastwsps_automaton() {
    // a -p-> b -p-> c -q-> d, and e -p-> a
    let data = ":a :p :b . :b :p :c . :c :q :d . :e :p :a .";
    let values = |path: &str| {
        let r = check(&format!(":S sh:targetNode :a ; sh:property [ sh:path {path} ; sh:hasValue :none ] ."), data);
        let mut v: Vec<String> = Vec::new();
        let r2 = check(&format!(":S sh:targetNode :a ; sh:property [ sh:path {path} ; sh:in ( ) ] ."), data);
        for f in r2.results() {
            v.push(short(f.value.as_deref().unwrap_or("-")));
        }
        v.sort();
        (short(r.results()[0].path.as_deref().unwrap()), v)
    };
    let cases = [
        ("( :p :p )", "<p>/<p>", vec!["<c>"]),
        ("( :p :p :q )", "<p>/<p>/<q>", vec!["<d>"]),
        ("[ sh:alternativePath ( :p :q ) ]", "<p>|<q>", vec!["<b>"]),
        ("[ sh:zeroOrMorePath :p ]", "<p>*", vec!["<a>", "<b>", "<c>"]),
        ("[ sh:oneOrMorePath :p ]", "<p>+", vec!["<b>", "<c>"]),
        ("[ sh:zeroOrOnePath :p ]", "<p>?", vec!["<a>", "<b>"]),
        ("[ sh:inversePath ( :p :p ) ]", "^(<p>/<p>)", vec![]),
        ("[ sh:inversePath [ sh:oneOrMorePath :p ] ]", "^(<p>+)", vec!["<e>"]),
        ("( [ sh:inversePath :p ] [ sh:oneOrMorePath :p ] )", "(^<p>)/(<p>+)", vec!["<a>", "<b>", "<c>"]),
        ("[ sh:zeroOrMorePath [ sh:alternativePath ( :p [ sh:inversePath :p ] ) ] ]", "(<p>|(^<p>))*", vec!["<a>", "<b>", "<c>", "<e>"]),
        ("[ sh:inversePath [ sh:inversePath :p ] ]", "^(^<p>)", vec!["<b>"]),
    ];
    for (path, text, want) in cases {
        assert_eq!(values(path), (text.to_string(), want.iter().map(|w| w.to_string()).collect::<Vec<_>>()), "{path}");
    }
    // a focus the data does not hold reaches only itself, by a path that may take no step
    let r = check(":S sh:targetNode :ghost ; sh:property [ sh:path [ sh:zeroOrMorePath :p ] ; sh:minCount 2 ] .", data);
    assert_eq!(found(&r), ["<ghost> sh:MinCount -"]);
    // a predicate the data never uses is a step nowhere
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path ( :p :absent ) ; sh:minCount 1 ] .", data);
    assert_eq!(found(&r), ["<a> sh:MinCount -"]);
}

#[test]
fn a_path_is_reported_in_shacls_own_syntax() {
    let sh = |l: &str| format!("<{SH}{l}>");
    let cases = [
        ("[ sh:alternativePath ( ( :p :q ) [ sh:zeroOrOnePath [ sh:inversePath :p ] ] ) ]", "(<p>/<q>)|((^<p>)?)", 4),
        ("( [ sh:zeroOrMorePath :p ] [ sh:oneOrMorePath [ sh:inversePath :q ] ] )", "(<p>*)/((^<q>)+)", 2),
    ];
    for (path, text, firsts) in cases {
        let shapes = format!(":S sh:targetNode :a ; sh:property [ sh:path {path} ; sh:minCount 9 ] .");
        let r = check(&shapes, ":a :p :b .");
        assert_eq!(short(r.results()[0].path.as_deref().unwrap()), text);
        let t = r.turtle();
        for key in ["alternativePath", "zeroOrOnePath", "zeroOrMorePath", "oneOrMorePath", "inversePath"] {
            assert_eq!(t.matches(&sh(key)).count(), usize::from(path.contains(key)), "{key}: {t}");
        }
        assert_eq!(t.matches("<http://www.w3.org/1999/02/22-rdf-syntax-ns#first>").count(), firsts, "{t}");
        assert_eq!(t, check(&shapes, ":a :p :b .").turtle(), "blank path nodes are named in order, never by the parser");
        // the report's path, read back as the path of a shape, is the same path
        let line = t.lines().find(|l| l.contains(&sh("resultPath"))).unwrap();
        let node = line.split(' ').nth(2).unwrap();
        let again = format!("{t}<http://e/S2> <{SH}targetNode> <http://e/a> .\n<http://e/S2> <{SH}path> {node} .\n<http://e/S2> <{SH}minCount> 9 .\n");
        let shapes = Shapes::read_turtle(&[&again]).unwrap();
        let data = Data::read_turtle(&["<http://e/a> <http://e/p> <http://e/b> ."]).unwrap();
        let back = validate(&shapes, &data);
        assert_eq!(back.results().len(), 1, "{:?}", back.unevaluated());
        assert_eq!(back.results()[0].path, r.results()[0].path);
    }
}

#[test]
fn a_path_fastwsp_refuses_or_that_holds_itself_is_unevaluated() {
    // more than the 256 nodes a fastwsp pattern may hold
    let many: Vec<String> = (0..300).map(|i| format!(":p{i}")).collect();
    let r = check(&format!(":S sh:targetNode :a ; sh:property [ sh:path [ sh:alternativePath ( {} ) ] ; sh:minCount 1 ] .", many.join(" ")), ":a :p0 :b .");
    assert!(unread(&r)[0].contains("fastwsp refused the automaton of the path"), "{:?}", unread(&r));
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path _:loop ; sh:minCount 1 ] . _:loop sh:zeroOrMorePath _:loop .", ":a :p :b .");
    assert!(unread(&r)[0].contains("nests past 64 levels, or holds itself"), "{:?}", unread(&r));
    // a list that is not one, under a sequence or an alternative
    for path in ["_:l . _:l rdf:first :p ; rdf:rest :q", "[ sh:alternativePath :p ]"] {
        let r = check(&format!(":S sh:targetNode :a ; sh:property _:x . _:x sh:minCount 1 ; sh:path {path} ."), ":a :p :b .");
        assert_eq!(unread(&r).len(), 1, "{path}: {:?}", unread(&r));
        assert!(!unread(&r)[0].contains("fewer than two"), "{path}: {:?}", unread(&r));
    }
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path [ sh:inversePath :p ] ; sh:values 1 ] .", ":a :p :b .");
    assert!(unread(&r)[0].contains("no predicate path"), "an inverse is not a predicate path: {:?}", unread(&r));
}

#[test]
fn property_pairs_compare_the_value_nodes_with_another_path() {
    let p = |c: &str| format!(":S sh:targetNode :a ; sh:property [ sh:path :p ; {c} ] .");
    // equals: each side's extra nodes
    assert_eq!(found(&check(&p("sh:equals :q"), ":a :p :b , :c . :a :q :c , :d .")), ["<a> sh:Equals <b>", "<a> sh:Equals <d>"]);
    assert_eq!(check(&p("sh:equals :q"), ":a :p :b . :a :q :b .").verdict(), Verdict::Conforms);
    // on a node shape the value node is the focus; the other path may be any SHACL path
    assert_eq!(found(&check(":S sh:targetNode :a ; sh:equals [ sh:zeroOrOnePath :q ] .", ":a :q :b .")), ["<a> sh:Equals <b>"]);
    assert_eq!(check(":S sh:targetNode :a ; sh:disjoint ( :q :q ) .", ":a :q :b . :b :q :c .").verdict(), Verdict::Conforms);
    // disjoint
    assert_eq!(found(&check(&p("sh:disjoint :q"), ":a :p :b , :c . :a :q :c .")), ["<a> sh:Disjoint <c>"]);
    // lessThan: one result for each pair that is not less, or cannot be compared
    let r = check(&p("sh:lessThan :q"), ":a :p 1 , 2 . :a :q \"a\" , 2 .");
    assert_eq!(found(&r), ["<a> sh:LessThan \"1\"^^<http://www.w3.org/2001/XMLSchema#integer>", "<a> sh:LessThan \"2\"^^<http://www.w3.org/2001/XMLSchema#integer>", "<a> sh:LessThan \"2\"^^<http://www.w3.org/2001/XMLSchema#integer>"]);
    assert_eq!(check(&p("sh:lessThan :q"), ":a :p 1.5 , 1 . :a :q 2 .").verdict(), Verdict::Conforms, "exact numbers");
    assert_eq!(check(&p("sh:lessThan :q"), ":a :p \"ab\" . :a :q \"b\" .").verdict(), Verdict::Conforms, "strings by code point");
    assert_eq!(check(&p("sh:lessThan :q"), ":a :p false . :a :q true .").verdict(), Verdict::Conforms, "false before true");
    assert_eq!(found(&check(&p("sh:lessThan :q"), ":a :p :b . :a :q :c .")), ["<a> sh:LessThan <b>"], "IRIs have no order");
    assert_eq!(found(&check(&p("sh:lessThan :q"), ":a :p \"x\"^^xsd:integer . :a :q 2 .")).len(), 1, "an ill-formed number has none");
    assert_eq!(found(&check(&p("sh:lessThan :q"), ":a :p \"maybe\"^^xsd:boolean . :a :q true .")).len(), 1, "nor an ill-formed boolean");
    assert_eq!(check(&p("sh:lessThan :q"), ":a :p 2 . :a :q 1 .").verdict(), Verdict::Violated);
    assert_eq!(check(&p("sh:lessThanOrEquals :q"), ":a :p 2 . :a :q 2 .").verdict(), Verdict::Conforms);
    assert_eq!(check(&p("sh:lessThan :q"), ":a :p 2 . :a :q 2 .").verdict(), Verdict::Violated);
    assert_eq!(check(&p("sh:lessThanOrEquals :q"), ":a :p true . :a :q false .").verdict(), Verdict::Violated);
    assert_eq!(check(&p("sh:lessThan :q"), ":a :p \"2020-01-01\"^^xsd:date . :a :q \"2021-01-01\"^^xsd:date .").verdict(), Verdict::Conforms, "dates of one kind are ordered");
    // kinds not ordered here are unevaluated, never guessed
    for (v, o, why) in [
        ("\"P1D\"^^xsd:duration", "\"P2D\"^^xsd:duration", "values of <http://www.w3.org/2001/XMLSchema#duration> are not ordered here"),
        ("\"a\"@en", "\"b\"@en", "language-tagged strings are not ordered here"),
        ("\"1.000000059604644775390625\"^^xsd:float", "2", "halfway between two floats"),
    ] {
        let r = check(&p("sh:lessThan :q"), &format!(":a :p {v} . :a :q {o} ."));
        assert_eq!(r.verdict(), Verdict::Unevaluated, "{v} {o}");
        assert!(unread(&r)[0].contains(why), "{:?}", unread(&r));
    }
}

#[test]
fn language_ranges_and_unique_tags() {
    let p = |c: &str| format!(":S sh:targetNode :a ; sh:property [ sh:path :p ; {c} ] .");
    let r = check(&p("sh:languageIn ( \"en\" \"MI\" )"), ":a :p \"x\"@en-NZ , \"y\"@EN , \"z\"@mi , \"w\"@fr , \"v\" , :b , \"u\"@enx .");
    assert_eq!(found(&r), ["<a> sh:LanguageIn \"u\"@enx", "<a> sh:LanguageIn \"v\"", "<a> sh:LanguageIn \"w\"@fr", "<a> sh:LanguageIn <b>"]);
    assert_eq!(found(&check(&p("sh:languageIn ( \"*\" )"), ":a :p \"x\"@de , \"y\" .")), ["<a> sh:LanguageIn \"y\""]);
    // one result for each tag two or more value nodes use, case ignored
    let r = check(&p("sh:uniqueLang true"), ":a :p \"a\"@en , \"b\"@EN , \"c\"@fr , \"d\"@de , \"e\"@de , \"f\" , \"g\" , :h .");
    assert_eq!(found(&r), ["<a> sh:UniqueLang -", "<a> sh:UniqueLang -"]);
    // only the term true turns it on, as W3C's uniqueLang-002 reads it
    assert_eq!(check(&p("sh:uniqueLang \"1\"^^xsd:boolean"), ":a :p \"a\"@en , \"b\"@en .").verdict(), Verdict::Conforms);
    assert_eq!(check(&p("sh:uniqueLang \"true\"^^xsd:boolean"), ":a :p \"a\"@en , \"b\"@en .").verdict(), Verdict::Violated);
    assert!(unread(&check(&p("sh:uniqueLang \"yes\"^^xsd:boolean"), ":a :p \"a\"@en ."))[0].contains("is not a boolean"));
    assert_eq!(check(&p("sh:uniqueLang false"), ":a :p \"a\"@en , \"b\"@en .").verdict(), Verdict::Conforms);
}

#[test]
fn a_closed_shape_reports_each_triple_it_does_not_allow() {
    let r = check(
        ":S sh:targetNode :a ; sh:closed true ; sh:ignoredProperties ( rdf:type ) ; sh:property [ sh:path :p ] , [ sh:path ( :q :r ) ] .",
        ":a a :T ; :p 1 ; :q :b ; :s \"x\" .",
    );
    let got: Vec<String> = r.results().iter().map(|f| short(&format!("{} {} {}", f.path.as_deref().unwrap(), f.component, f.value.as_deref().unwrap()))).collect();
    assert_eq!(got, ["<q> sh:Closed <b>", "<s> sh:Closed \"x\""], "a complex path opens no predicate");
    assert!(r.turtle().contains("<http://www.w3.org/ns/shacl#resultPath> <http://e/s> ."));
    assert_eq!(check(":S sh:targetNode :a ; sh:closed false .", ":a :p 1 .").verdict(), Verdict::Conforms);
    // on a property shape, the value nodes are closed
    let r = check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:closed true ; sh:property [ sh:path :q ] ] .", ":a :p :b . :b :q 1 ; :r 2 . :a :r 3 .");
    assert_eq!(found(&r), ["<a> sh:Closed \"2\"^^<http://www.w3.org/2001/XMLSchema#integer>"]);
    // by types: what the shapes say of each type of the value node, by subclass, target and sh:node, and rdf:type
    let shapes = "
        :Animal a rdfs:Class ; sh:property [ sh:path :legs ] .
        :Dog a rdfs:Class ; rdfs:subClassOf :Animal ; sh:property [ sh:path :bark ] .
        :Named a sh:NodeShape ; sh:targetClass :Dog ; sh:node :Labelled ; sh:property [ sh:path :name ] .
        :Labelled a sh:NodeShape ; sh:property [ sh:path :label ] .
        :S sh:targetNode :rex , :cat ; sh:closed sh:ByTypes .";
    let r = check(shapes, ":rex a :Dog ; :legs 4 ; :bark 1 ; :name 2 ; :label 3 ; :colour 5 . :cat a :Cat ; :legs 4 .");
    assert_eq!(found(&r), ["<cat> sh:Closed \"4\"^^<http://www.w3.org/2001/XMLSchema#integer>", "<rex> sh:Closed \"5\"^^<http://www.w3.org/2001/XMLSchema#integer>"]);
    // a cycle among the classes is walked once; a graph with no sh:targetClass still reads its classes
    let shapes = ":A a rdfs:Class ; rdfs:subClassOf :B ; sh:property [ sh:path :a ] . :B a rdfs:Class ; rdfs:subClassOf :A ; sh:property [ sh:path :b ] . :S sh:targetNode :x ; sh:closed sh:ByTypes .";
    assert_eq!(found(&check(shapes, ":x a :A ; :a 1 ; :b 2 ; :c 3 .")), ["<x> sh:Closed \"3\"^^<http://www.w3.org/2001/XMLSchema#integer>"]);
}

#[test]
fn qualified_counts_count_value_nodes_that_conform_and_no_sibling_does() {
    let shapes = |disjoint: &str| {
        format!(
            ":S sh:targetNode :hand ; sh:property :Thumb , :Finger .
             :Thumb sh:path :digit ; sh:qualifiedValueShape [ sh:class :ThumbBone ] ; sh:qualifiedMinCount 1 ; sh:qualifiedMaxCount 1 {disjoint} .
             :Finger sh:path :digit ; sh:qualifiedValueShape [ sh:class :FingerBone ] ; sh:qualifiedMinCount 4 ; sh:qualifiedMaxCount 4 {disjoint} ."
        )
    };
    let hand = |extra: &str| format!(":hand :digit :d1 , :d2 , :d3 , :d4 , :d5 . :d1 a :ThumbBone . :d2 a :FingerBone . :d3 a :FingerBone . :d4 a :FingerBone . :d5 a :FingerBone {extra} .");
    assert_eq!(check(&shapes(""), &hand("")).verdict(), Verdict::Conforms);
    // a thumb that is also a finger counts for both, unless the counts are disjoint
    assert_eq!(found(&check(&shapes(""), &hand(", :ThumbBone"))), ["<hand> sh:QualifiedMaxCount -"]);
    let r = check(&shapes("; sh:qualifiedValueShapesDisjoint true"), &hand(", :ThumbBone"));
    assert_eq!(found(&r), ["<hand> sh:QualifiedMinCount -"], "d5 is neither, only d1 is a thumb, three fingers are left");
    assert_eq!(check(&shapes("; sh:qualifiedValueShapesDisjoint true"), &hand("")).verdict(), Verdict::Conforms);
    // a sibling named by IRI, and a sibling whose answer is unknown: the count is unknown, so is the result
    let named = ":S sh:targetNode :a ; sh:property :Q , :R .
        :Q sh:path :p ; sh:qualifiedValueShape [ sh:nodeKind sh:IRI ] ; sh:qualifiedMinCount 1 ; sh:qualifiedValueShapesDisjoint true .
        :R sh:path :p ; sh:qualifiedValueShape :Unread .
        :Unread sh:sparql [ ] .";
    let r = check(named, ":a :p :b .");
    assert_eq!(r.verdict(), Verdict::Unevaluated);
    assert!(unread(&r).iter().any(|u| u.contains("1 value nodes could not be checked against the qualified shape")), "{:?}", unread(&r));
    // no count: the component does not apply
    assert_eq!(check(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:qualifiedValueShape [ sh:nodeKind sh:Literal ] ] .", ":a :p :b .").verdict(), Verdict::Conforms);
    // an unknown answer decides nothing it could change
    let q = |c: &str| format!(":S sh:targetNode :a ; sh:property [ sh:path :p ; sh:qualifiedValueShape [ sh:sparql [ ] ] ; {c} ] .");
    assert_eq!(check(&q("sh:qualifiedMaxCount 5"), ":a :p :b , :c .").verdict(), Verdict::Conforms, "two can never be more than five");
    assert_eq!(check(&q("sh:qualifiedMinCount 0"), ":a :p :b , :c .").verdict(), Verdict::Conforms);
    let r = check(&q("sh:qualifiedMinCount 1"), ":a :p :b , :c .");
    assert_eq!(r.verdict(), Verdict::Unevaluated);
    assert!(unread(&r)[0].contains("2 value nodes could not be checked against the qualified shape"), "{:?}", unread(&r));
    assert_eq!(check(&q("sh:qualifiedMinCount 3"), ":a :p :b , :c .").verdict(), Verdict::Violated, "two can never be three");
    assert_eq!(check(&q("sh:qualifiedMaxCount 1"), ":a :p :b , :c .").verdict(), Verdict::Unevaluated);
}

#[test]
fn shacl_12s_list_components_walk_the_datas_shacl_lists() {
    // W3C's memberShape-001 in miniature: an empty list, a list of IRIs, and lists that are not SHACL lists
    let lists = ":l0 rdf:first :a ; rdf:rest ( :b ) . :l1 rdf:first :a ; rdf:rest rdf:nil . :l2 rdf:first :a ; rdf:rest ( \"b\" ) .
        :l4 rdf:first :a . :l9 rdf:first :a ; rdf:rest :l10 . :l10 rdf:first :b ; rdf:rest :l9 . :l11 rdf:first :a , :b ; rdf:rest rdf:nil .
        :bad rdf:first :a ; rdf:rest \"nil\" . :d rdf:first 1 ; rdf:rest ( 2 1 ) .";
    let on = |c: &str| {
        let r = check(&format!(":S sh:targetNode :l0 , rdf:nil , :l1 , :l2 , :l3 , :l4 , :l9 , :l11 , \"x\" , :bad , :d ; {c} ."), lists);
        let mut got = found(&r);
        got.sort();
        got
    };
    let not_lists = ["\"x\" {c} \"x\"", "<bad> {c} <bad>", "<l11> {c} <l11>", "<l3> {c} <l3>", "<l4> {c} <l4>", "<l9> {c} <l9>"];
    let with = |c: &str, more: &[&str]| {
        let mut want: Vec<String> = not_lists.iter().chain(more).map(|w| w.replace("{c}", c)).collect();
        want.sort();
        want
    };
    assert_eq!(on("sh:memberShape [ sh:nodeKind sh:IRI ]"), with("sh:MemberShape", &["<d> {c} <d>", "<l2> {c} <l2>"]));
    assert_eq!(on("sh:minListLength 2"), with("sh:MinListLength", &["<http://www.w3.org/1999/02/22-rdf-syntax-ns#nil> {c} <http://www.w3.org/1999/02/22-rdf-syntax-ns#nil>", "<l1> {c} <l1>"]));
    assert_eq!(on("sh:maxListLength 2"), with("sh:MaxListLength", &["<d> {c} <d>"]));
    assert_eq!(on("sh:uniqueMembers true"), with("sh:UniqueMembers", &["<d> {c} <d>"]));
    assert_eq!(check(":S sh:targetNode :l3 ; sh:uniqueMembers false .", lists).verdict(), Verdict::Conforms);
    // rdf:nil with a value of its own is no SHACL list
    let r = check(":S sh:targetNode rdf:nil ; sh:maxListLength 5 .", "rdf:nil rdf:first :a .");
    assert_eq!(r.verdict(), Verdict::Violated);
    // a member whose answer is unknown leaves its list unknown, unless another member fails
    let r = check(":S sh:targetNode :l0 , :l2 ; sh:memberShape [ sh:nodeKind sh:IRI ; sh:sparql [ ] ] .", lists);
    assert_eq!(found(&r), ["<l2> sh:MemberShape <l2>"]);
    assert_eq!(unread(&r), ["<l0> sh:MemberShape: a nested shape could not be evaluated on <l0>"]);
}

#[test]
fn single_lines_subsets_some_values_and_root_classes() {
    let p = |c: &str| format!(":S sh:targetNode :a ; sh:property [ sh:path :p ; {c} ] .");
    let r = check(&p("sh:singleLine true"), ":a :p \"one\" , \"t\\nwo\" , \"c\\rr\" , \"v\\u000Bt\" , \"f\\u000Cf\" , \"t\\tab\" , :b .");
    assert_eq!(found(&r).len(), 4, "LF, CR, VT and FF break a line, a tab does not, an IRI has no text: {:?}", found(&r));
    assert_eq!(check(&p("sh:singleLine false"), ":a :p \"t\\nwo\" .").verdict(), Verdict::Conforms);
    // subsetOf: each value node is reached by the other path too
    assert_eq!(found(&check(&p("sh:subsetOf :q"), ":a :p :b , :c . :a :q :c , :d .")), ["<a> sh:SubsetOf <b>"]);
    assert_eq!(check(&p("sh:subsetOf [ sh:inversePath :r ]"), ":a :p :b . :b :r :a .").verdict(), Verdict::Conforms);
    // someValue: one value node that conforms is enough; none is one result, with no value
    assert_eq!(check(&p("sh:someValue [ sh:class :Duck ]"), ":a :p :b , :c . :b a :Duck .").verdict(), Verdict::Conforms);
    assert_eq!(found(&check(&p("sh:someValue [ sh:class :Duck ]"), ":a :p :c .")), ["<a> sh:SomeValue -"]);
    assert_eq!(found(&check(&p("sh:someValue [ sh:class :Duck ]"), ":a :q :c .")), ["<a> sh:SomeValue -"], "no value nodes, none conforms");
    let r = check(&p("sh:someValue [ sh:sparql [ ] ]"), ":a :p :b , :c .");
    assert_eq!(unread(&r), ["<a> sh:SomeValue: 2 value nodes could not be checked against the shape, and no other conforms"]);
    // rootClass: W3C's rootClass-001
    let classes = ":Mammal rdfs:subClassOf :Animal . :Dog rdfs:subClassOf :Mammal . :Tree rdfs:subClassOf :Plant . :Car a rdfs:Class .";
    let r = check(":S sh:rootClass ( :Animal :Plant ) ; sh:targetNode :Animal , :Dog , :Tree , :Car , \"Dog\" , :Elsewhere .", classes);
    let mut got = found(&r);
    got.sort();
    assert_eq!(got, ["\"Dog\" sh:RootClass \"Dog\"", "<Car> sh:RootClass <Car>", "<Elsewhere> sh:RootClass <Elsewhere>"]);
    assert_eq!(check(":S sh:rootClass :Elsewhere ; sh:targetNode :Elsewhere .", classes).verdict(), Verdict::Conforms, "the class itself, though the data never names it");
    // past fastwsp's limit the subclasses are not known
    let many: String = (0..40).map(|i| format!(":C{i} rdfs:subClassOf :C{} . ", i + 1)).collect();
    let r = Shapes::read_turtle(&[&format!("{PREFIXES}:S sh:rootClass :Top ; sh:targetNode :C0 .")]).unwrap();
    let d = Data::read_turtle(&[&format!("{PREFIXES}{many}")]).unwrap();
    let report = validate_within(&r, &d, 8, &DISALLOWED);
    assert!(report.unevaluated().iter().any(|u| u.reason.contains("past fastwsp's 8 atom occurrences")), "{:?}", report.unevaluated());
}

#[test]
fn shacl_12s_new_parameters_that_do_not_read_are_unevaluated() {
    for (c, why) in [
        ("sh:singleLine \"maybe\"", "<a> sh:SingleLine: sh:singleLine is not a boolean: \"maybe\""),
        ("sh:uniqueMembers 1", "<a> sh:UniqueMembers: sh:uniqueMembers is not a boolean: \"1\"^^<http://www.w3.org/2001/XMLSchema#integer>"),
        ("sh:minListLength -1", "<a> sh:MinListLength: sh:minListLength is not a non-negative integer: \"-1\"^^<http://www.w3.org/2001/XMLSchema#integer>"),
        ("sh:maxListLength \"2\"", "<a> sh:MaxListLength: sh:maxListLength is not a non-negative integer: \"2\""),
        ("sh:rootClass \"C\"", "<a> sh:RootClass: sh:rootClass is not an IRI or a list of IRIs: \"C\""),
        ("sh:rootClass ( \"C\" )", "<a> sh:RootClass: sh:rootClass is not a list of IRIs"),
        ("sh:subsetOf \"p\"", "<a> sh:SubsetOf: sh:subsetOf"),
    ] {
        let r = check(&format!(":S sh:targetNode :a ; {c} ."), ":a :p :b .");
        assert_eq!(r.verdict(), Verdict::Unevaluated, "{c}");
        assert!(unread(&r)[0].starts_with(why), "{c}: {:?}", unread(&r));
    }
}

#[test]
fn a_shape_applies_only_to_the_focus_nodes_that_meet_its_conditions() {
    // W3C's condition-001: the postal code is required only for US addresses
    let us = "sh:condition [ sh:property [ sh:path :country ; sh:hasValue \"US\" ] ]";
    let data = ":us a :Address ; :country \"US\" ; :postalCode \"1\" . :bad a :Address ; :country \"US\" . :de a :Address ; :country \"DE\" . :none a :Address .";
    assert_eq!(found(&check(&format!(":S sh:targetClass :Address ; {us} ; sh:property [ sh:path :postalCode ; sh:minCount 1 ] ."), data)), ["<bad> sh:MinCount -"]);
    // at a property shape the condition is checked on the focus node (condition-010), and nested shapes have them too (003)
    assert_eq!(found(&check(&format!(":S sh:targetClass :Address ; sh:property [ {us} ; sh:path :postalCode ; sh:minCount 1 ] ."), data)), ["<bad> sh:MinCount -"]);
    let nested = format!(":B sh:targetClass :Business ; sh:property [ sh:path :address ; sh:node [ {us} ; sh:property [ sh:path :postalCode ; sh:minCount 1 ] ] ] .");
    let r = check(&nested, &format!("{data} :b1 a :Business ; :address :us . :b2 a :Business ; :address :bad . :b3 a :Business ; :address :de ."));
    assert_eq!(found(&r), ["<b2> sh:Node <bad>"]);
    // every condition must hold; a deactivated one always does
    let both = format!(":S sh:targetClass :Address ; {us} , [ sh:property [ sh:path :postalCode ; sh:minCount 1 ] ] ; sh:class :Never .");
    assert_eq!(found(&check(&both, data)), ["<us> sh:Class <us>"]);
    let off = ":S sh:targetNode :a , :b ; sh:condition [ sh:deactivated true ; sh:property [ sh:path :x ; sh:minCount 1 ] ] ; sh:class :Never .";
    assert_eq!(found(&check(off, ":a :p 1 .")).len(), 2);
    // a condition that is a node shape and a class brings its superclasses that are both (condition-007), through others
    let classes = ":T sh:targetNode :n1 , :n2 , :n3 ; sh:condition :Sub ; sh:property [ sh:path :c ; sh:minCount 1 ] .
        :Super a rdfs:Class , sh:NodeShape ; sh:property [ sh:path :a ; sh:minCount 1 ] .
        :Sub a rdfs:Class , sh:NodeShape ; rdfs:subClassOf :Super , :Mid ; sh:property [ sh:path :b ; sh:minCount 1 ] .
        :Mid rdfs:subClassOf :Top , :Super . :Top a rdfs:Class , sh:NodeShape ; sh:property [ sh:path :d ; sh:minCount 1 ] .";
    assert_eq!(found(&check(classes, ":n1 :a 1 ; :b 2 ; :d 3 . :n2 :b 2 ; :d 3 . :n3 :a 1 ; :b 2 .")), ["<n1> sh:MinCount -"]);
    let plain = ":T sh:targetNode :n2 ; sh:condition :Sub ; sh:class :Never . :Sub sh:property [ sh:path :b ; sh:minCount 1 ] ; rdfs:subClassOf :Super . :Super a rdfs:Class , sh:NodeShape ; sh:property [ sh:path :a ; sh:minCount 1 ] .";
    assert_eq!(found(&check(plain, ":n2 :b 2 .")), ["<n2> sh:Class <n2>"], "a condition that is no class brings no superclass");
    // a warning breaks a condition, as in any nested check (condition-009)
    let warn = ":T sh:targetNode :w , :wo ; sh:condition :C ; sh:class :Person . :C sh:property [ sh:path :label ; sh:minCount 1 ; sh:severity sh:Warning ] .";
    assert_eq!(found(&check(warn, ":w :label \"x\" . :wo :v 1 .")), ["<w> sh:Class <w>"]);
    // a condition not evaluated leaves the shape unevaluated on the node, unless another condition does not hold
    let r = check(":S sh:targetNode :a ; sh:condition [ sh:sparql [ ] ] ; sh:class :Never .", ":a :p 1 .");
    assert_eq!(unread(&r), ["<a> -: a condition of the shape could not be evaluated on the focus node"]);
    assert_eq!(check(":S sh:targetNode :a ; sh:condition [ sh:sparql [ ] ] , [ sh:class :Never ] ; sh:class :Never .", ":a :p 1 .").verdict(), Verdict::Conforms);
}

#[test]
fn nested_checks_break_only_on_disallowed_severities() {
    // a Debug result is no failure of the nested shape, so sh:not of it fails, as SHACL 1.2 has it
    assert_eq!(found(&check(":S sh:targetNode :a ; sh:not [ sh:class :X ; sh:severity sh:Debug ] .", ":a :p 1 .")), ["<a> sh:Not <a>"]);
    assert_eq!(check(":S sh:targetNode :a ; sh:node [ sh:class :X ; sh:severity sh:Debug ] .", ":a :p 1 .").verdict(), Verdict::Conforms);
    assert_eq!(found(&check(":S sh:targetNode :a ; sh:node [ sh:class :X ; sh:severity sh:Info ] .", ":a :p 1 .")), ["<a> sh:Node <a>"]);
}

#[test]
fn where_targets_are_the_nodes_that_conform_to_their_shape() {
    // W3C's targetWhere-001: adults are the people aged 18 or more
    let shapes = ":S sh:targetWhere [ sh:class :Person ; sh:property [ sh:path :age ; sh:minCount 1 ; sh:minInclusive 18 ] ] ; sh:property [ sh:path :votedFor ; sh:minCount 1 ] .";
    let data = ":a a :Person ; :age 18 . :b a :Person ; :age 17 . :c a :Person ; :age 19 ; :votedFor :a . :d :age 30 .";
    assert_eq!(found(&check(shapes, data)), ["<a> sh:MinCount -"]);
    // a node the where shape cannot be checked against leaves the targets unknown
    let r = check(":S sh:targetWhere [ sh:sparql [ ] ] ; sh:class :Never .", ":a :p 1 .");
    assert_eq!(unread(&r), ["- -: 2 nodes could not be checked against the sh:targetWhere shape, so its targets are not known"]);
}

#[test]
fn unique_values_are_compared_with_the_shapes_own_targets() {
    // W3C's uniqueValuesFor-002: a composite key; no result for a node with no values (004)
    let shapes = ":S sh:targetClass :C ; sh:uniqueValuesFor ( :n :s ) .";
    let data = ":v1 a :C ; :n \"A1\" ; :s :S1 . :v2 a :C ; :n \"A2\" ; :s :S1 . :x1 a :C ; :n \"A1\" ; :s :S2 . :x2 a :C ; :n \"A1\" ; :s :S2 . :e1 a :C . :e2 a :C .";
    let mut got = found(&check(shapes, data));
    got.sort();
    assert_eq!(got, ["<x1> sh:UniqueValuesFor -", "<x2> sh:UniqueValuesFor -"]);
    // values are compared as sets: one more value is another key
    assert_eq!(check(":S sh:targetClass :C ; sh:uniqueValuesFor :n .", ":a a :C ; :n 1 , 2 . :b a :C ; :n 1 .").verdict(), Verdict::Conforms);
    // a node reached through sh:node is compared with the shape's own targets (006)
    let r = check(":R sh:targetClass :Record ; sh:uniqueValuesFor :id . :O sh:targetNode :out ; sh:node :R .", ":r a :Record ; :id \"X\" . :out :id \"X\" . :other :id \"Y\" .");
    assert_eq!(found(&r), ["<out> sh:Node <out>"]);
    // a node the data does not hold has no values
    assert_eq!(check(":R sh:targetClass :Record ; sh:uniqueValuesFor :id . :O sh:targetNode :nowhere ; sh:node :R .", ":r a :Record ; :id \"X\" .").verdict(), Verdict::Conforms);
    // targets not known, or that depend on the shape itself, leave it unevaluated
    let r = check(":S sh:targetClass :C ; sh:target [ ] ; sh:uniqueValuesFor :n .", ":a a :C ; :n 1 .");
    assert!(unread(&r).iter().any(|u| u.contains("the target nodes of the shape are not known")), "{:?}", unread(&r));
    let r = check(":S sh:targetWhere [ sh:node :S ] ; sh:uniqueValuesFor :n .", ":a :n 1 . :b :n 1 .");
    assert_eq!(r.verdict(), Verdict::Unevaluated);
    assert_eq!(unread(&r), ["- -: 3 nodes could not be checked against the sh:targetWhere shape, so its targets are not known"], "inside, the keys found themselves being computed");
    for (c, why) in [("sh:uniqueValuesFor \"n\"", "is not an IRI or a list of IRIs"), ("sh:uniqueValuesFor ( 1 )", "is not a list of IRIs")] {
        let r = check(&format!(":S sh:targetNode :a ; {c} ."), ":a :p 1 .");
        assert!(unread(&r)[0].contains(why), "{c}: {:?}", unread(&r));
    }
}

#[test]
fn node_kinds_may_be_a_list_any_of_which_will_do() {
    // W3C's nodeKind-002
    let r = check(":S sh:nodeKind ( sh:BlankNode sh:IRI ) ; sh:targetNode :john , _:bob , true .", ":john :p 1 .");
    assert_eq!(found(&r), ["\"true\"^^<http://www.w3.org/2001/XMLSchema#boolean> sh:NodeKind \"true\"^^<http://www.w3.org/2001/XMLSchema#boolean>"]);
    // no term read here is a triple term
    assert_eq!(check(":S sh:nodeKind ( sh:Literal sh:TripleTerm ) ; sh:targetNode 1 .", ":a :p 1 .").verdict(), Verdict::Conforms);
    assert_eq!(found(&check(":S sh:nodeKind sh:TripleTerm ; sh:targetNode :a .", ":a :p 1 .")), ["<a> sh:NodeKind <a>"]);
    for (c, why) in [
        ("( sh:BlankNodeOrIRI )", "is not a list of sh:BlankNode, sh:IRI, sh:Literal or sh:TripleTerm"),
        ("( \"IRI\" )", "is not a list of sh:BlankNode"),
        ("( )", "is not a node kind"),
        ("[ rdf:first sh:IRI ]", "is not a well-formed list"),
    ] {
        let r = check(&format!(":S sh:targetNode :a ; sh:nodeKind {c} ."), ":a :p 1 .");
        assert!(unread(&r)[0].contains(why), "{c}: {:?}", unread(&r));
    }
}

#[test]
fn a_callers_disallowed_set_decides_conformance_everywhere_and_is_reported() {
    let s = |t: &str| Shapes::read_turtle(&[&format!("{PREFIXES}{t}")]).unwrap();
    let d = Data::read_turtle(&[&format!("{PREFIXES}:a :p 1 .")]).unwrap();
    let warning = s(":S sh:targetNode :a ; sh:severity sh:Warning ; sh:nodeKind sh:Literal .");
    let violation = format!("{SH}Violation");
    // W3C's conformance-disallows-001
    let r = validate_disallowing(&warning, &d, &[&violation]).unwrap();
    assert_eq!((r.results().len(), r.verdict()), (1, Verdict::Conforms));
    assert!(r.turtle().contains(&format!("<{SH}conformanceDisallows> <{violation}> .")), "{}", r.turtle());
    assert!(r.text(5).contains("conformance is broken only by: sh:Violation"), "{}", r.text(5));
    assert_eq!(r.json()["conformanceDisallows"], serde_json::json!([violation]));
    assert_eq!(r.disallowed(), [violation.as_str()]);
    // the default set, however given, is never named
    let r = validate(&warning, &d);
    assert_eq!(r.verdict(), Verdict::Violated);
    assert!(!r.turtle().contains("conformanceDisallows") && !r.text(5).contains("broken only by"));
    let shuffled = [DISALLOWED[2], DISALLOWED[0], DISALLOWED[1], DISALLOWED[0]];
    assert!(!validate_disallowing(&warning, &d, &shuffled).unwrap().turtle().contains("conformanceDisallows"));
    let other = [DISALLOWED[0], DISALLOWED[1], "http://www.w3.org/ns/shacl#Debug"];
    assert!(validate_disallowing(&warning, &d, &other).unwrap().turtle().contains("conformanceDisallows"), "three, but not the default three");
    // nested checks use the same set: a warning inside sh:not no longer fails it
    let nested = s(":S sh:targetNode :a ; sh:not [ sh:severity sh:Warning ; sh:nodeKind sh:Literal ] .");
    assert_eq!(validate(&nested, &d).verdict(), Verdict::Conforms);
    assert_eq!(validate_disallowing(&nested, &d, &[&violation]).unwrap().verdict(), Verdict::Violated);
    // a set with nothing in it cannot be reported, so it is refused
    assert!(validate_disallowing(&warning, &d, &[]).unwrap_err().to_string().contains("needs at least one severity"));
}
