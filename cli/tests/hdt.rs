//! `ontosys export --format hdt` writes a build as one HDT file: the bytes the library writes from the build's files,
//! answering every question as the build does. The npm package's HDT fixture is kept equal to the library's bytes.
#![cfg(feature = "hdt")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use ontosys::commands::hdt::{write, Opened};
use ontosys::commands::store::{Loaded, BESIDE_GRAPH};

const ORDERS: &str = "def contains(items, value):\n    \"\"\"Whether \"value\" is one of items.\"\"\"\n    for item in items:\n        if item == value:\n            return True\n    return False\n\n\n\
    def common(a, b):\n    found = []\n    for x in a:\n        if contains(b, x):\n            found.append(x)\n    return found\n";

fn repo(name: &str) -> PathBuf {
    let repo = std::env::temp_dir().join(format!("ontosys-hdt-{name}-{}", std::process::id())).join(name);
    let _ = fs::remove_dir_all(&repo);
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("orders.py"), ORDERS).unwrap();
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success());
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qm", "c"]);
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("init").current_dir(&repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    repo
}

/// A build's files as the library takes them: `graph.nt` and each of the others that is there.
fn files(data: &Path) -> Vec<(&'static str, Vec<u8>)> {
    std::iter::once("graph.nt").chain(BESIDE_GRAPH).filter_map(|n| fs::read(data.join(n)).ok().map(|b| (n, b))).collect()
}

fn refs<'a>(files: &'a [(&'static str, Vec<u8>)]) -> Vec<(&'static str, &'a [u8])> {
    files.iter().map(|(n, b)| (*n, b.as_slice())).collect()
}

const QUESTIONS: [&str; 4] = [
    "SELECT ?s ?p ?o WHERE { ?s ?p ?o } ORDER BY ?s ?p ?o",
    "SELECT ?f ?depth WHERE { ?f <https://ontosys.io/ns/code#transitiveLoopDepth> ?depth } ORDER BY ?f",
    "SELECT ?doc WHERE { ?f <http://www.w3.org/2000/01/rdf-schema#label> \"contains\" ; ?p ?doc FILTER(isLiteral(?doc) && CONTAINS(STR(?doc), \"\\\"value\\\"\")) }",
    "ASK { ?a <https://ontosys.io/ns/code#calls> ?b }",
];

#[test]
fn export_hdt_writes_the_librarys_bytes_and_answers_as_the_build() {
    let r = repo("export");
    let out = r.join("build.hdt");
    let run = Command::new(env!("CARGO_BIN_EXE_ontosys")).args(["export", "--format", "hdt"]).arg(&out).current_dir(&r).output().unwrap();
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    let hdt = fs::read(&out).unwrap();
    let data = files(&r.join(".ontosys/data"));
    assert!(data.iter().any(|(n, _)| *n == "complexity.nt"), "the build has its complexity facts");
    assert_eq!(hdt, write(&refs(&data)).unwrap());
    assert!(hdt.starts_with(b"$HDT"));
    let (opened, loaded) = (Opened::from_bytes(&hdt).unwrap(), Loaded::from_bytes(&refs(&data)).unwrap());
    assert_eq!(opened.triples(), loaded.store.len().unwrap());
    for q in QUESTIONS {
        assert_eq!(opened.answer(q, 100_000).unwrap(), loaded.answer(q, 100_000).unwrap(), "{q}");
    }
    let doc = opened.answer(QUESTIONS[2], 10).unwrap();
    assert_eq!(doc["rows"].as_array().map(Vec::len), Some(1), "{doc}");
    let _ = fs::remove_dir_all(r.parent().unwrap());
}

#[test]
fn export_hdt_without_a_build_is_refused() {
    let r = repo("unbuilt");
    fs::remove_file(r.join(".ontosys/data/graph.nt")).unwrap();
    let out = r.join("build.hdt");
    let run = Command::new(env!("CARGO_BIN_EXE_ontosys")).args(["export", "--format", "hdt"]).arg(&out).current_dir(&r).output().unwrap();
    assert!(!run.status.success());
    let said = String::from_utf8_lossy(&run.stdout).into_owned() + &String::from_utf8_lossy(&run.stderr);
    assert!(said.contains("No graph data found. Run 'ontosys build' first."), "{said}");
    assert!(!out.exists());
    let _ = fs::remove_dir_all(r.parent().unwrap());
}

/// The npm package's tests open `build.hdt` and compare it with the build it was written from; it must stay the
/// bytes this library writes from those files.
#[test]
fn the_npm_fixture_is_the_hdt_the_library_writes() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lib/js/test/fixtures");
    let data = files(&dir);
    assert_eq!(data.iter().map(|(n, _)| *n).collect::<Vec<_>>(), ["graph.nt", "complexity.nt"]);
    let want = write(&refs(&data)).unwrap();
    let got = fs::read(dir.join("build.hdt")).unwrap_or_default();
    if std::env::var_os("ONTOSYS_WRITE_FIXTURES").is_some() && got != want {
        fs::write(dir.join("build.hdt"), &want).unwrap();
        return;
    }
    assert!(got == want, "lib/js/test/fixtures/build.hdt is not the library's bytes: run this test with ONTOSYS_WRITE_FIXTURES=1");
}
