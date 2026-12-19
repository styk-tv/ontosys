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
