//! `ontosys impact OLD NEW`: for every function a change touches, the
//! functions that call it, nearest first, and the ones that may.

use std::fs;
use std::path::Path;
use std::process::Command;

const OLD: &str = r#"package main

type S struct{}

type H interface {
	Serve()
}

func Leaf() int {
	return 1
}

func Mid() int {
	return Leaf()
}

func Top() int {
	return Mid()
}

func Other() int {
	return 2
}

func (s *S) Serve() {}

func Use(h H) {
	h.Serve()
}

func Gone() int {
	return 5
}

func CallsGone() int {
	return Gone()
}
"#;

/// `Leaf` and `Serve` get new bodies, `Mid` a new parameter that its caller
/// `Top` has not followed, `Gone` is deleted; `Other` and `Top` are untouched.
const NEW: &str = r#"package main

type S struct{}

type H interface {
	Serve()
}

func Leaf() int {
	return 3
}

func Mid(n int) int {
	return Leaf() + n
}

func Top() int {
	return Mid()
}

func Other() int {
	return 2
}

func (s *S) Serve() {
	println("serving")
}

func Use(h H) {
	h.Serve()
}

func CallsGone() int {
	return 0
}
"#;

fn build(parent: &Path, text: &str) -> std::path::PathBuf {
    let repo = parent.join("repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("main.go"), text).unwrap();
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

fn run(old: &Path, new: &Path, json: &Path, extra: &[&str]) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys"))
        .arg("impact")
        .arg(old)
        .arg(new)
        .arg("--json")
        .arg(json)
        .arg("--out")
        .arg(json.with_extension("md"))
        .args(extra)
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&fs::read(json).unwrap()).unwrap()
}

fn labels(v: &serde_json::Value) -> Vec<String> {
    v.as_array().unwrap().iter().map(|c| c["label"].as_str().unwrap().to_string()).collect()
}

#[test]
fn impact_lists_the_callers_of_what_a_change_touches_nearest_first() {
    let root = std::env::temp_dir().join(format!("ontosys-impact-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let old = build(&root.join("old"), OLD);
    let new = build(&root.join("new"), NEW);

    let doc = run(&old, &new, &root.join("impact.json"), &[]);
    let seeds = doc["seeds"].as_array().unwrap();
    let seed = |label: &str| seeds.iter().find(|s| s["label"] == label).unwrap_or_else(|| panic!("no seed {label}: {doc:#}"));

    // What changed is a seed; what did not is not.
    for touched in ["Leaf", "Mid", "Serve", "Gone", "CallsGone"] {
        seed(touched);
    }
    for quiet in ["Other", "Top", "Use"] {
        assert!(!seeds.iter().any(|s| s["label"] == quiet), "{quiet} was not changed");
    }

    // Callers, nearest first, with how far they are and whether they changed.
    let leaf = seed("Leaf");
    assert_eq!(leaf["change"], "changed");
    assert_eq!(leaf["kind"], "implementation");
    let callers = &leaf["callers"];
    assert_eq!(labels(callers), vec!["Mid", "Top"], "{leaf:#}");
    assert_eq!(callers[0]["hops"], 1);
    assert_eq!(callers[1]["hops"], 2);
    assert_eq!(callers[0]["changed"], true, "Mid is a seed too");
    assert_eq!(callers[1]["changed"], false, "Top is only affected");

    // A new parameter is a contract change; its caller did not follow.
    let mid = seed("Mid");
    assert_eq!(mid["kind"], "contract");
    assert!(labels(&mid["callers"]).contains(&"Top".to_string()));

    // A call through a value of unwritten type is a possible caller, not a caller.
    let serve = seed("Serve");
    assert!(labels(&serve["callers"]).is_empty(), "{serve:#}");
    assert_eq!(labels(&serve["possible_callers"]), vec!["Use"], "{serve:#}");

    // A removed function is listed with the callers it had.
    let gone = seed("Gone");
    assert_eq!(gone["change"], "removed");
    assert_eq!(labels(&gone["callers"]), vec!["CallsGone"], "{gone:#}");

    // One hop stops at the nearest callers.
    let near = run(&old, &new, &root.join("near.json"), &["--hops", "1"]);
    let leaf1 = near["seeds"].as_array().unwrap().iter().find(|s| s["label"] == "Leaf").unwrap();
    assert_eq!(labels(&leaf1["callers"]), vec!["Mid"]);

    // The report names each seed and says how far each caller is.
    let md = fs::read_to_string(root.join("impact.md")).unwrap();
    assert!(md.contains("## `Leaf` — changed (implementation)"), "{md}");
    assert!(md.contains("- `Top` — 2 calls away"), "{md}");
    assert!(md.contains("**Possible callers**"), "{md}");
    let _ = fs::remove_dir_all(&root);
}

/// A repository with several commits, each dated, so history can be read back
/// in a known order.
fn history_repo(parent: &Path) -> std::path::PathBuf {
    let repo = parent.join("repo");
    fs::create_dir_all(&repo).unwrap();
    let commit = |dates: &str, message: &str| {
        let run = |args: &[&str]| {
            let out = Command::new("git")
                .args(args)
                .env("GIT_AUTHOR_DATE", dates)
                .env("GIT_COMMITTER_DATE", dates)
                .current_dir(&repo)
                .output()
                .unwrap();
            assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        };
        run(&["add", "-A"]);
        run(&[
            "-c",
            "user.name=Secret Author",
            "-c",
            "user.email=author-secret@example.org",
            "commit",
            "-q",
            "-m",
            message,
        ]);
    };
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&repo).output().unwrap().status.success());
    fs::write(repo.join("main.go"), "package main\n\nfunc Leaf() int {\n\treturn 1\n}\n\nfunc Other() int {\n\treturn 2\n}\n").unwrap();
    commit("2024-01-01T00:00:00Z", "initial");
    fs::write(repo.join("main.go"), "package main\n\nfunc Leaf() int {\n\treturn 2\n}\n\nfunc Other() int {\n\treturn 2\n}\n").unwrap();
    commit(
        "2024-02-01T00:00:00Z",
        "perf: Leaf answers 2 (#12)\n\nCloses #34. See docs/adr/0003-leaf.md for why.\n\nSigned-off-by: Dev <dev@example.org>",
    );
    fs::write(repo.join("main.go"), "package main\n\nfunc Leaf() int {\n\treturn 2\n}\n\nfunc Other() int {\n\treturn 3\n}\n").unwrap();
    commit("2024-03-01T00:00:00Z", "touch only Other");
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("init").current_dir(&repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    repo
}

#[test]
fn impact_history_lists_the_commits_behind_each_changed_function() {
    let root = std::env::temp_dir().join(format!("ontosys-impact-history-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let old = history_repo(&root.join("old"));
    let new = build(
        &root.join("new"),
        "package main\n\nfunc Leaf() int {\n\treturn 9\n}\n\nfunc Other() int {\n\treturn 3\n}\n",
    );

    let doc = run(&old, &new, &root.join("h.json"), &["--history"]);
    let leaf = doc["seeds"].as_array().unwrap().iter().find(|s| s["label"] == "Leaf").expect("Leaf changed");
    let commits = leaf["history"]["commits"].as_array().unwrap();
    let subjects: Vec<&str> = commits.iter().map(|c| c["subject"].as_str().unwrap()).collect();
    // The two commits that wrote Leaf's lines, newest first; the one that
    // only touched Other is not there.
    assert_eq!(subjects, vec!["perf: Leaf answers 2 (#12)", "initial"], "{leaf:#}");
    assert_eq!(commits[0]["sha"].as_str().unwrap().len(), 12);
    assert_eq!(commits[0]["date"], "2024-02-01");
    assert_eq!(commits[0]["lines"], 1, "one line of Leaf is from that commit");
    let refs: Vec<&str> = commits[0]["refs"].as_array().unwrap().iter().map(|r| r.as_str().unwrap()).collect();
    assert_eq!(refs, vec!["#12", "#34"]);
    let body = commits[0]["body"].as_str().unwrap();
    assert!(body.contains("docs/adr/0003-leaf.md"), "{body}");
    assert!(!body.contains("Signed-off-by") && !body.contains("dev@example.org"), "{body}");
    assert_eq!(leaf["history"]["span"], serde_json::json!({"start": 3, "end": 5}));

    // Nobody is named.
    let text = fs::read_to_string(root.join("h.json")).unwrap();
    for secret in ["Secret Author", "author-secret", "example.org>", "Dev <"] {
        assert!(!text.contains(secret), "{secret} leaked: {text}");
    }
    // Without the flag there is no history.
    let plain = run(&old, &new, &root.join("p.json"), &[]);
    assert!(plain["seeds"][0].get("history").is_none());
    let _ = fs::remove_dir_all(&root);
}
