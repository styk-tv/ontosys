//! `ontosys validate`: a build checked against the shapes ontosys ships, the
//! report's forms, and the exit status for each verdict.

mod common;

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

fn validate(repo: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("validate").args(args).current_dir(repo).output().unwrap()
}

fn said(out: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr))
}

#[test]
fn a_build_conforms_to_its_shapes_and_a_changed_one_does_not() {
    let data = common::every_language("validate");
    let repo = data.parent().unwrap().parent().unwrap();
    let out = validate(repo, &["--out", "report.ttl", "--json", "report.json"]);
    assert!(out.status.success(), "{}", said(&out));
    assert!(said(&out).contains("conforms: ") && said(&out).contains("digest "), "{}", said(&out));
    let report = fs::read_to_string(repo.join("report.ttl")).unwrap();
    assert!(report.contains("<http://www.w3.org/ns/shacl#conforms> \"true\""), "{report}");
    let json: serde_json::Value = serde_json::from_str(&fs::read_to_string(repo.join("report.json")).unwrap()).unwrap();
    assert_eq!(json["verdict"], "conforms");
    assert!(json["checks"].as_u64().unwrap() > 0);

    // a second fan-in on one analysed function breaks sh:maxCount 1
    let complexity = common::read(&data, "complexity.nt");
    let line = complexity.lines().find(|l| l.contains("<https://ontosys.io/ns/code#fanIn>")).expect("a fan-in");
    let subject = line.split(' ').next().unwrap();
    let changed = format!("{complexity}{subject} <https://ontosys.io/ns/code#fanIn> \"99\"^^<http://www.w3.org/2001/XMLSchema#integer> .\n");
    fs::write(repo.join("changed.nt"), changed).unwrap();
    let graph = data.join("graph.nt");
    let out = validate(repo, &[graph.to_str().unwrap(), "changed.nt"]);
    assert!(!out.status.success());
    assert!(said(&out).contains("Does not conform: 1 results, 0 unevaluated"), "{}", said(&out));
    assert!(said(&out).contains("sh:MaxCountConstraintComponent"), "{}", said(&out));

    // shapes this checker does not evaluate: never a pass
    fs::write(repo.join("unread.ttl"), "@prefix sh: <http://www.w3.org/ns/shacl#> .\n<http://e/S> sh:targetSubjectsOf <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> ; sh:sparql [ ] .\n").unwrap();
    let out = validate(repo, &["--shapes", "unread.ttl"]);
    assert!(!out.status.success());
    assert!(said(&out).contains("Not shown to conform"), "{}", said(&out));

    let out = validate(repo, &["--shapes", "missing.ttl"]);
    assert!(!out.status.success() && said(&out).contains("missing.ttl"), "{}", said(&out));
}

#[test]
fn with_no_build_there_is_nothing_to_check() {
    let dir = std::env::temp_dir().join(format!("ontosys-validate-none-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let out = validate(&dir, &[]);
    assert!(!out.status.success() && said(&out).contains("No graph at"), "{}", said(&out));
}

#[test]
fn the_caller_names_the_severities_that_break_conformance() {
    let dir = std::env::temp_dir().join(format!("ontosys-validate-disallow-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    // W3C's conformance-disallows-001: a warning, and only violations break conformance
    fs::write(dir.join("shapes.ttl"), "@prefix sh: <http://www.w3.org/ns/shacl#> .\n<http://e/S> sh:targetNode <http://e/a> ; sh:severity sh:Warning ; sh:nodeKind sh:Literal .\n").unwrap();
    fs::write(dir.join("data.nt"), "<http://e/a> <http://e/p> \"1\" .\n").unwrap();
    let out = validate(&dir, &["data.nt", "--shapes", "shapes.ttl"]);
    assert!(!out.status.success() && said(&out).contains("Does not conform: 1 results"), "{}", said(&out));
    let out = validate(&dir, &["data.nt", "--shapes", "shapes.ttl", "--disallow", "sh:Violation", "--out", "report.ttl"]);
    assert!(out.status.success(), "{}", said(&out));
    assert!(said(&out).contains("conformance is broken only by: sh:Violation"), "{}", said(&out));
    let report = fs::read_to_string(dir.join("report.ttl")).unwrap();
    assert!(report.contains("<http://www.w3.org/ns/shacl#conformanceDisallows> <http://www.w3.org/ns/shacl#Violation> ."), "{report}");
    // a bare name and a full IRI name SHACL's severities too; a text that is no IRI is refused
    let out = validate(&dir, &["data.nt", "--shapes", "shapes.ttl", "--disallow", "Violation", "--disallow", "http://www.w3.org/ns/shacl#Info"]);
    assert!(out.status.success(), "{}", said(&out));
    let out = validate(&dir, &["data.nt", "--shapes", "shapes.ttl", "--disallow", "a b"]);
    assert!(!out.status.success() && said(&out).contains("--disallow a b: not an IRI"), "{}", said(&out));
    fs::remove_dir_all(&dir).unwrap();
}
