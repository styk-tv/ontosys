//! `ontosys diff` of two Go builds is an entity-level change list: what was
//! added, removed, moved or changed, with line shifts and comments not
//! counted, each entity in a class of its own and not in "other".

use std::fs;
use std::path::Path;
use std::process::Command;

const OLD: &str = r#"package main

// Server serves.
type Server struct {
	Name string
}

func (s *Server) Start() {
	s.Serve()
}

func (s *Server) Serve() {
	println("serve")
}

func helper(n int) int {
	return n + 1
}

func steady() int {
	return 7
}

func mover() int {
	return 1
}

func gone() {}

func init() {
	println("first")
}

func init() {
	println("second")
}
"#;

/// Three comment lines shift everything; `Start` also calls `helper`; `Serve`
/// has a new body; `helper` has a new parameter; `added` is new; `mover`
/// lives in another file; `gone` is deleted; `steady` and `Server` are only
/// shifted.
const NEW: &str = r#"package main

// A comment that was not there
// and another
// and a third

// Server serves.
type Server struct {
	Name string
}

func (s *Server) Start() {
	s.Serve()
	helper(1, 2)
}

func (s *Server) Serve() {
	println("serving")
}

func helper(n int, m int) int {
	return n + 1
}

func steady() int {
	return 7
}

func added() {}

func init() {
	println("first")
}

func init() {
	println("second")
}
"#;

const MOVED: &str = "package main\n\nfunc mover() int {\n\treturn 1\n}\n";

fn build(parent: &Path, files: &[(&str, &str)]) -> std::path::PathBuf {
    let repo = parent.join("repo");
    fs::create_dir_all(&repo).unwrap();
    for (name, text) in files {
        fs::write(repo.join(name), text).unwrap();
    }
    let git = |args: &[&str]| {
        assert!(Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success())
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qm", "c"]);
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("init").current_dir(&repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    repo
}

#[test]
fn a_go_diff_lists_entities_by_class_and_ignores_where_they_sit() {
    let root = std::env::temp_dir().join(format!("ontosys-go-diff-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let old = build(&root.join("old"), &[("main.go", OLD)]);
    let new = build(&root.join("new"), &[("main.go", NEW), ("moved.go", MOVED)]);

    let json_path = root.join("diff.json");
    let md_path = root.join("diff.md");
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys"))
        .args(["diff"])
        .arg(&old)
        .arg(&new)
        .arg("--json")
        .arg(&json_path)
        .arg("--out")
        .arg(&md_path)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&fs::read(&json_path).unwrap()).unwrap();
    let entities = doc["entities"].as_array().unwrap();
    let find = |label: &str, class: &str| {
        entities.iter().find(|e| e["label"] == label && e["class"] == class)
    };
    let changed_preds = |e: &serde_json::Value| -> Vec<String> {
        ["added", "removed"]
            .iter()
            .flat_map(|k| e[k].as_array().unwrap().iter().map(|f| f["p"].as_str().unwrap().to_string()))
            .collect()
    };

    // Shifted lines are not changes.
    for quiet in ["steady", "Server"] {
        assert!(
            !entities.iter().any(|e| e["label"] == quiet),
            "{quiet} only moved down the file: {entities:#?}"
        );
    }
    // Two functions of one name in one file are told apart by order, never by
    // line, so a shifted line changes no identity and is not a move.
    assert!(!entities.iter().any(|e| e["label"] == "init"), "init only shifted: {entities:#?}");
    assert!(!doc["moves"].as_array().unwrap().iter().any(|m| m["label"] == "init"));
    // Every entity is in a class of its own.
    assert!(
        !entities.iter().any(|e| e["class"] == "other"),
        "no entity falls in `other`: {:?}",
        entities.iter().filter(|e| e["class"] == "other").map(|e| e["iri"].clone()).collect::<Vec<_>>()
    );

    let start = find("Start", "co:Function").expect("Start changed");
    assert!(changed_preds(start).contains(&"oc:calls".to_string()), "a new call: {start}");
    let serve = find("Serve", "co:Function").expect("Serve changed");
    assert!(changed_preds(serve).contains(&"oc:definitionSha256".to_string()), "a new body: {serve}");
    let helper = find("helper", "co:Function").expect("helper changed");
    assert!(changed_preds(helper).contains(&"co:hasParameter".to_string()), "a new parameter: {helper}");

    assert!(find("added", "co:Function").is_some_and(|e| e["removed"].as_array().unwrap().is_empty()), "added is new");
    assert!(find("gone", "co:Function").is_some_and(|e| e["added"].as_array().unwrap().is_empty()), "gone is removed");

    // `mover` kept its body and changed its file: a move, not an add and a remove.
    let moves = doc["moves"].as_array().expect("the JSON lists moves");
    assert_eq!(moves.len(), 1, "{moves:?}");
    assert_eq!(moves[0]["label"], "mover");
    assert!(find("mover", "co:Function").is_none(), "a move is not also a change: {entities:#?}");

    // The report names the class of each entity.
    let md = fs::read_to_string(&md_path).unwrap();
    assert!(md.contains("## Functions"), "{md}");
    assert!(md.contains("`Start`"), "{md}");

    let _ = fs::remove_dir_all(&root);
}
