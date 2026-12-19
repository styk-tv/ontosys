//! A C repository goes through the whole path: `cx:calls` is what it was, and
//! `code:calls` states the same calls in the vocabulary every language shares,
//! linking only where C's linking makes the definition certain; `impact` reads
//! them.

use std::fs;
use std::path::Path;
use std::process::Command;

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

fn files(util: &str) -> Vec<(&'static str, &str)> {
    vec![
        ("src/util.c", util),
        ("src/util.h", "int helper(int x);\n"),
        ("src/main.c", "#include \"util.h\"\nstatic int local(void) { return 1; }\nint run(void) { return helper(local()) + twice(); }\n"),
        ("tools/a/twice.c", "int twice(void) { return 1; }\n"),
        ("tools/b/twice.c", "int twice(void) { return 2; }\n"),
    ]
}

#[test]
fn c_calls_are_code_calls_too_and_impact_reads_them() {
    let root = std::env::temp_dir().join(format!("ontosys-c-it-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let old = root.join("old/repo");
    let new = root.join("new/repo");
    write(&old, &files("int helper(int x) { return x; }\n"));
    write(&new, &files("int helper(int x) { return x + 1; }\n"));
    for r in [&old, &new] {
        commit(r);
        init(r);
    }
    let nt = fs::read_to_string(old.join(".ontosys/data/graph.nt")).unwrap();
    let edge = |p: &str, from: &str, to: &str| nt.lines().any(|l| l.contains(&format!("/fn/src/main.c/{from}> <{p}>")) && l.contains(to));
    let oc = "https://ontosys.io/ns/code#calls";
    assert!(edge(oc, "run", "/fn/src/util.c/helper>"), "the only definition");
    assert!(edge(oc, "run", "/fn/src/main.c/local>"), "the file's own");
    assert!(edge(oc, "run", "/xsym/twice~"), "two definitions: a symbol listing both");
    assert!(edge("https://ontosys.io/ns/c#calls", "run", "/fn/src/util.c/helper>"), "cx:calls stays");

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
    let callers: Vec<&str> = helper["callers"].as_array().unwrap().iter().filter_map(|c| c["label"].as_str()).collect();
    assert_eq!(callers, vec!["run"], "one caller, counted once though two predicates state it");
    let _ = fs::remove_dir_all(&root);
}
