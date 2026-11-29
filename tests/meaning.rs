//! `ontosys claims` reads what doc comments say against what the graph
//! states; `impact --meaning` says which of those a change makes false and
//! which documents name the functions it touches.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const SRC: &str = r#"package main

import "errors"

// Sum adds the numbers in xs in O(1) time.
func Sum(xs []int) int {
	t := 0
	for _, a := range xs {
		for _, b := range xs {
			t += a * b
		}
	}
	return t
}

// Count is linear in the length of xs.
func Count(xs []int) int {
	t := 0
	for range xs {
		t++
	}
	return t
}

// Fact computes the factorial of n recursively.
func Fact(n int) int {
	if n < 2 {
		return 1
	}
	return n * Fact(n-1)
}

// Open returns an error if the name is empty.
func Open(name string) int {
	return len(name)
}

// Close returns an error if it cannot close.
func Close() error {
	return errors.New("x")
}

// Old is the previous entry point.
//
// Deprecated: use Count.
func Old(xs []int) int {
	return Count(xs)
}

func UseOld1() int { return Old(nil) }

func UseOld2() int { return Old(nil) }
"#;

fn git(repo: &Path, args: &[&str]) {
    let out = Command::new("git").args(args).current_dir(repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

fn init(repo: &Path) {
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("init").current_dir(repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

fn commit(repo: &Path, date: &str, message: &str) {
    git(repo, &["add", "-A"]);
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-q", "-m", message])
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .current_dir(repo)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
}

fn repo_with(parent: &Path, files: &[(&str, &str)]) -> PathBuf {
    let repo = parent.join("repo");
    fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q"]);
    for (name, text) in files {
        let path = repo.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    repo
}

fn claims_of(doc: &serde_json::Value, label: &str) -> Vec<serde_json::Value> {
    doc["claims"].as_array().unwrap().iter().filter(|c| c["label"] == label).cloned().collect()
}

#[test]
fn claims_are_checked_against_what_the_graph_states() {
    let root = std::env::temp_dir().join(format!("ontosys-claims-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let repo = repo_with(&root, &[("main.go", SRC)]);
    commit(&repo, "2024-01-01T00:00:00Z", "initial");
    init(&repo);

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
    let verdict = |label: &str, kind: &str| -> String {
        let c = claims_of(&doc, label);
        let hit = c.iter().find(|c| c["kind"] == kind).unwrap_or_else(|| panic!("no {kind} claim on {label}: {doc:#}"));
        hit["verdict"].as_str().unwrap().to_string()
    };

    assert_eq!(verdict("Sum", "complexity"), "contradicted", "O(1) over a nest of two loops");
    assert_eq!(verdict("Count", "complexity"), "confirmed", "one loop");
    assert_eq!(verdict("Fact", "recursion"), "confirmed", "it calls itself");
    assert_eq!(verdict("Open", "returns-error"), "contradicted", "it returns an int");
    assert_eq!(verdict("Close", "returns-error"), "confirmed");
    let old = &claims_of(&doc, "Old")[0];
    assert_eq!((old["kind"].as_str(), old["verdict"].as_str()), (Some("deprecated"), Some("info")));
    assert_eq!(old["evidence"], "still called by 2 functions");
    assert!(claims_of(&doc, "UseOld1").is_empty(), "no doc comment, no claim");

    // Where each claim is, and the summary.
    let sum = &claims_of(&doc, "Sum")[0];
    assert_eq!((sum["file"].as_str(), sum["line"].as_u64()), (Some("main.go"), Some(6)));
    assert_eq!(sum["said"], "O(1)");
    assert_eq!(doc["summary"]["complexity"]["contradicted"], 1);
    let md = fs::read_to_string(root.join("claims.md")).unwrap();
    assert!(md.contains("## Contradicted (2)"), "{md}");
    assert!(md.contains("`Sum`") && md.contains("`Open`"), "{md}");
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn impact_meaning_says_which_claims_a_change_breaks_and_which_documents_name_the_function() {
    let root = std::env::temp_dir().join(format!("ontosys-impact-meaning-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let old_src = "package main\n\n// Sum adds the numbers in xs in O(n) time.\nfunc Sum(xs []int) int {\n\tt := 0\n\tfor _, a := range xs {\n\t\tt += a\n\t}\n\treturn t\n}\n";
    let adr = "# ADR 3: keep Sum linear\n\nWe keep `Sum` linear (see #12).\nCode is in main.go.\n";
    let old = repo_with(&root.join("old"), &[("main.go", old_src), ("docs/adr/0003.md", adr)]);
    commit(&old, "2024-01-01T00:00:00Z", "feat: Sum (#12)\n\nThe reason is in docs/adr/0003.md.");
    init(&old);
    let new_src = "package main\n\n// Sum adds the numbers in xs in O(n) time.\nfunc Sum(xs []int) int {\n\tt := 0\n\tfor _, a := range xs {\n\t\tfor _, b := range xs {\n\t\t\tt += a * b\n\t\t}\n\t}\n\treturn t\n}\n";
    let new = repo_with(&root.join("new"), &[("main.go", new_src), ("docs/adr/0003.md", adr)]);
    commit(&new, "2024-02-01T00:00:00Z", "change");
    init(&new);

    let json = root.join("m.json");
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys"))
        .args(["impact"])
        .arg(&old)
        .arg(&new)
        .args(["--meaning", "--json"])
        .arg(&json)
        .arg("--out")
        .arg(root.join("m.md"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&fs::read(&json).unwrap()).unwrap();
    let sum = doc["seeds"].as_array().unwrap().iter().find(|s| s["label"] == "Sum").expect("Sum changed");
    let meaning = &sum["meaning"];

    let claim = &meaning["claims"][0];
    assert_eq!(claim["kind"], "complexity");
    assert_eq!(claim["before"], "confirmed");
    assert_eq!(claim["after"], "contradicted");
    assert_eq!(claim["status"], "broken", "the change makes the doc comment false: {meaning:#}");
    assert!(claim["evidence"].as_str().unwrap().contains("O(n^2)"), "{claim}");

    // The ADR names it three ways: the issue its history cites, its name, its file.
    let how: Vec<(&str, u64)> = meaning["decisions"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| (d["via"].as_str().unwrap(), d["line"].as_u64().unwrap()))
        .collect();
    assert_eq!(how, vec![("ref", 3), ("symbol", 3), ("path", 4)], "{meaning:#}");
    assert_eq!(meaning["decisions"][0]["doc"], "docs/adr/0003.md");
    assert_eq!(meaning["decisions"][0]["heading"], "ADR 3: keep Sum linear");
    // History is read for the references, and not printed unless asked.
    assert!(sum.get("history").is_none());
    let _ = fs::remove_dir_all(&root);
}
