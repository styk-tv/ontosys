//! A Python repository goes through the whole path: its declarations have real
//! spans and docstrings, its calls are edges of the graph, and `impact` and
//! `claims` read them.

use std::fs;
use std::path::Path;
use std::process::Command;

const CORE: &str = r#"from .util import helper


class Engine:
    def __init__(self):
        self.count = 0

    def go(self, items):
        """Go over items in O(n) time."""
        for i in items:
            helper(i)
            self.step()

    def step(self):
        pass


def run(engine: Engine):
    engine.go([1])
    return len([])
"#;

fn write(repo: &Path, files: &[(&str, &str)]) {
    for (name, text) in files {
        let p = repo.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
}

fn commit(repo: &Path) {
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(repo).output().unwrap().status.success());
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qm", "c"]);
}

fn init(repo: &Path) {
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("init").current_dir(repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

fn edges_of<'a>(nt: &'a str, subject_suffix: &str) -> Vec<&'a str> {
    let calls = "<https://ontosys.io/ns/code#calls> ";
    nt.lines()
        .filter(|l| l.contains(calls) && l.split(' ').next().is_some_and(|s| s.ends_with(&format!("{subject_suffix}>"))))
        .map(|l| l.split(calls).nth(1).unwrap().trim_end_matches(" ."))
        .collect()
}

#[test]
fn python_calls_are_edges_and_declarations_have_spans_and_docstrings() {
    let root = std::env::temp_dir().join(format!("ontosys-py-it-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let repo = root.join("repo");
    write(
        &repo,
        &[
            ("pkg/__init__.py", ""),
            ("pkg/core.py", CORE),
            ("pkg/util.py", "def helper(x):\n    return x\n"),
        ],
    );
    commit(&repo);
    init(&repo);
    let nt = fs::read_to_string(repo.join(".ontosys/data/graph.nt")).unwrap();

    // Spans and the docstring.
    let go = "/file/pkg/core.py/fn/go";
    let has = |s: &str, what: &str| nt.lines().any(|l| l.contains(s) && l.contains(what));
    assert!(has(go, "endLine> \"12\"") && has(go, "startLine> \"8\""), "go spans lines 8 to 12");
    assert!(has(go, "documentation> \"Go over items in O(n) time.\""), "its own docstring");
    assert!(has("/file/pkg/core.py/struct/Engine", "endLine> \"15\""), "the class ends at its last method");

    // Edges: a function of an imported module, a method on self, a typed parameter, a builtin.
    let from_go = edges_of(&nt, go);
    assert!(from_go.iter().any(|e| e.ends_with("/file/pkg/util.py/fn/helper>")), "{from_go:?}");
    assert!(from_go.iter().any(|e| e.ends_with("/file/pkg/core.py/fn/step>")), "{from_go:?}");
    let from_run = edges_of(&nt, "/file/pkg/core.py/fn/run");
    assert!(from_run.iter().any(|e| e.ends_with("/file/pkg/core.py/fn/go>")), "a parameter annotated Engine: {from_run:?}");
    assert!(from_run.iter().any(|e| e.contains("/xsym/len>")), "a builtin is an external symbol: {from_run:?}");

    // Same commit, same graph.
    let again = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("build").current_dir(&repo).output().unwrap();
    assert!(again.status.success());
    assert_eq!(nt, fs::read_to_string(repo.join(".ontosys/data/graph.nt")).unwrap());

    // Claims: the docstring says linear; one loop agrees.
    let json = root.join("claims.json");
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys"))
        .args(["claims", "--json"])
        .arg(&json)
        .arg("--out")
        .arg(root.join("claims.md"))
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&fs::read(&json).unwrap()).unwrap();
    let claim = doc["claims"].as_array().unwrap().iter().find(|c| c["label"] == "go").expect("a claim on go");
    assert_eq!((claim["kind"].as_str(), claim["verdict"].as_str()), (Some("complexity"), Some("confirmed")), "{claim}");

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn impact_follows_python_callers_through_imports_and_self() {
    let root = std::env::temp_dir().join(format!("ontosys-py-impact-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let files = |util: &'static str| [("pkg/__init__.py", ""), ("pkg/core.py", CORE), ("pkg/util.py", util)];
    let old = root.join("old/repo");
    let new = root.join("new/repo");
    write(&old, &files("def helper(x):\n    return x\n"));
    write(&new, &files("def helper(x):\n    return x + 1\n"));
    for r in [&old, &new] {
        commit(r);
        init(r);
    }
    let json = root.join("impact.json");
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys"))
        .arg("impact")
        .arg(&old)
        .arg(&new)
        .arg("--json")
        .arg(&json)
        .arg("--out")
        .arg(root.join("impact.md"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&fs::read(&json).unwrap()).unwrap();
    let helper = doc["seeds"].as_array().unwrap().iter().find(|s| s["label"] == "helper").expect("helper changed");
    let callers: Vec<(&str, u64)> =
        helper["callers"].as_array().unwrap().iter().map(|c| (c["label"].as_str().unwrap(), c["hops"].as_u64().unwrap())).collect();
    assert_eq!(callers, vec![("go", 1), ("run", 2)]);
    assert_eq!(doc["calls_stated"], true);
    let _ = fs::remove_dir_all(&root);
}
