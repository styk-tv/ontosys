//! `ontosys query` reads a build as one store: the graph, the complexity facts
//! and the build node together.

use std::fs;
use std::path::PathBuf;
use std::process::Command;

const ORDERS: &str = "def contains(items, value):\n    for item in items:\n        if item == value:\n            return True\n    return False\n\n\n\
    def common(a, b):\n    found = []\n    for x in a:\n        if contains(b, x):\n            found.append(x)\n    return found\n";

fn repo(name: &str) -> PathBuf {
    let repo = std::env::temp_dir().join(format!("ontosys-query-{name}-{}", std::process::id())).join(name);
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

fn query(repo: &PathBuf, sparql: &str) -> String {
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).args(["query", sparql, "--format", "csv"]).current_dir(repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// The README's example: `common`'s loop depth through its call to `contains`.
#[test]
fn a_query_joins_the_graph_and_its_complexity() {
    let r = repo("depth");
    let out = query(&r, "SELECT ?depth WHERE { ?f <http://www.w3.org/2000/01/rdf-schema#label> \"common\" ; \
        <https://ontosys.io/ns/code#transitiveLoopDepth> ?depth }");
    assert_eq!(out.lines().map(str::trim).collect::<Vec<_>>(), ["depth", "2"], "{out}");
}

#[test]
fn a_query_reaches_the_build_from_the_project() {
    let r = repo("build");
    let head = String::from_utf8(Command::new("git").args(["rev-parse", "HEAD"]).current_dir(&r).output().unwrap().stdout).unwrap();
    let out = query(&r, "SELECT ?commit WHERE { ?p a <http://usefulinc.com/ns/doap#Project> ; \
        <https://ontosys.io/ns/code#build> ?b . ?b <https://ontosys.io/ns/code#commit> ?commit }");
    assert_eq!(out.lines().map(str::trim).collect::<Vec<_>>(), ["commit", head.trim()], "{out}");
}

/// A graph edited after its build is still queried, read checked, and the
/// query says so on stderr; a build as written says nothing.
#[test]
fn a_graph_changed_after_its_build_is_named_on_stderr() {
    let r = repo("changed");
    let sparql = "SELECT ?l WHERE { <urn:added> <http://www.w3.org/2000/01/rdf-schema#label> ?l }";
    let run = || Command::new(env!("CARGO_BIN_EXE_ontosys")).args(["query", sparql, "--format", "csv"]).current_dir(&r).output().unwrap();
    let out = run();
    assert!(out.status.success() && out.stderr.is_empty(), "{}", String::from_utf8_lossy(&out.stderr));
    let graph = r.join(".ontosys/data/graph.nt");
    let mut text = fs::read_to_string(&graph).unwrap();
    text.push_str("<urn:added> <http://www.w3.org/2000/01/rdf-schema#label> \"added\" .\n");
    fs::write(&graph, text).unwrap();
    let out = run();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).lines().map(str::trim).collect::<Vec<_>>(), ["l", "added"]);
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("graph.nt") && err.contains("differs from the sha256 its build-meta.json records"), "{err}");
}

/// `query -v` says how long loading took and how each file was read.
#[test]
fn a_verbose_query_says_how_each_file_was_read() {
    let r = repo("verbose");
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).args(["query", "ASK { ?s ?p ?o }", "-v"]).current_dir(&r).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("graph.nt verified") && err.contains("complexity.nt verified") && err.contains("build.nt unrecorded"), "{err}");
    assert!(err.contains(" ms"), "{err}");
}

/// A repository with a documented function, built with its narratives.
fn narrated(name: &str) -> PathBuf {
    let repo = std::env::temp_dir().join(format!("ontosys-query-{name}-{}", std::process::id())).join(name);
    let _ = fs::remove_dir_all(&repo);
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("finds.py"), "def find(items):\n    \"\"\"Finds the first item.\"\"\"\n    # the first\n    return items[0]\n").unwrap();
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success());
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qm", "c"]);
    for args in [&["init"][..], &["build", "--narratives"]] {
        let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).args(args).current_dir(&repo).output().unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    repo
}

const DOCUMENTED: &str = "SELECT (COUNT(*) AS ?n) WHERE { ?c <https://ontosys.io/ns/code#documents> ?e . ?e <http://example.org/code/documentation> ?d }";

#[test]
fn query_sees_narratives_beside_the_graph() {
    let r = narrated("narratives");
    assert_eq!(query(&r, DOCUMENTED).lines().map(str::trim).collect::<Vec<_>>(), ["n", "1"]);
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).args(["query", "ASK { ?s ?p ?o }", "-v"]).current_dir(&r).output().unwrap();
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("narratives.jsonl verified"), "{err}");
}

#[test]
fn a_changed_narratives_file_is_read_checked() {
    let r = narrated("narratives-changed");
    let path = r.join(".ontosys/data/narratives.jsonl");
    let mut text = fs::read_to_string(&path).unwrap();
    text.push_str("{\"broken\"\n");
    fs::write(&path, text).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).args(["query", DOCUMENTED, "--format", "csv"]).current_dir(&r).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert_eq!(String::from_utf8_lossy(&out.stdout).lines().map(str::trim).collect::<Vec<_>>(), ["n", "1"], "the lines that parse still load");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("narratives.jsonl differs from the sha256 its build-meta.json records"), "{err}");
    assert!(err.contains("narratives.jsonl: left out 1 lines that are not valid narrative lines"), "{err}");
}
