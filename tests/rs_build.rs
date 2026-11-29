//! A Rust workspace goes through the whole path: its calls are edges of the
//! graph (through `use`, a workspace crate, `Self::`, a typed field), a call on a
//! trait-bound value lists the impls as candidates and links to none, and
//! `impact` reads the edges.

use std::fs;
use std::path::Path;
use std::process::Command;

const ENGINE: &str = r#"use util::helper;

pub trait Sink {
    fn write(&self, s: &str);
}

pub struct Store;

impl Store {
    pub fn put(&self, x: &str) {
        helper(x);
    }
}

pub struct Engine {
    store: Store,
}

impl Engine {
    pub fn new() -> Self {
        Self::check();
        Engine { store: Store }
    }

    fn check() {}

    pub fn run(&self, items: &[String], sink: &dyn Sink) {
        for i in items {
            self.store.put(i);
        }
        sink.write("done");
    }
}

pub struct FileSink;

impl Sink for FileSink {
    fn write(&self, s: &str) {
        helper(s);
    }
}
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

fn files(util: &str) -> Vec<(&'static str, &str)> {
    vec![
        ("Cargo.toml", "[workspace]\nmembers = [\"util\", \"engine\"]\n"),
        ("util/Cargo.toml", "[package]\nname = \"util\"\nversion = \"0.1.0\"\n"),
        ("util/src/lib.rs", util),
        ("engine/Cargo.toml", "[package]\nname = \"engine\"\nversion = \"0.1.0\"\n"),
        ("engine/src/lib.rs", ENGINE),
    ]
}

fn edges_of<'a>(nt: &'a str, subject_suffix: &str) -> Vec<&'a str> {
    let calls = "<https://ontosys.io/ns/code#calls> ";
    nt.lines()
        .filter(|l| l.contains(calls) && l.split(' ').next().is_some_and(|s| s.ends_with(&format!("{subject_suffix}>"))))
        .map(|l| l.split(calls).nth(1).unwrap().trim_end_matches(" ."))
        .collect()
}

#[test]
fn rust_calls_are_edges_through_use_crates_self_and_fields() {
    let root = std::env::temp_dir().join(format!("ontosys-rs-it-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let repo = root.join("repo");
    write(&repo, &files("pub fn helper(x: &str) -> usize {\n    x.len()\n}\n"));
    commit(&repo);
    init(&repo);
    let nt = fs::read_to_string(repo.join(".ontosys/data/graph.nt")).unwrap();
    let fns = "/file/engine/src/lib.rs/fn/";
    let put = edges_of(&nt, &format!("{fns}put"));
    assert!(put.iter().any(|e| e.ends_with("/file/util/src/lib.rs/fn/helper>")), "a workspace crate through use: {put:?}");
    let new = edges_of(&nt, &format!("{fns}new"));
    assert!(new.iter().any(|e| e.ends_with(&format!("{fns}check>"))), "Self::check: {new:?}");
    let run = edges_of(&nt, &format!("{fns}run"));
    assert!(run.iter().any(|e| e.ends_with(&format!("{fns}put>"))), "a field's type: {run:?}");
    // the trait-object call names the impl as a candidate and links to none
    assert!(!run.iter().any(|e| e.contains("/fn/write")), "a dyn call is no link: {run:?}");
    let candidates = "<https://ontosys.io/ns/code#candidates> ";
    // (the impl's `write` shares its file with the trait's signature, so its
    // IRI names what holds it: the impl block, never a line)
    assert!(
        nt.lines().any(|l| l.contains(candidates) && l.contains(&format!("{fns}write~Sink-for-FileSink>"))),
        "the impl is a candidate"
    );
    assert!(nt.contains(&format!("{fns}write~Sink>")), "the trait's signature is held by the trait");

    // Same commit, same graph.
    let again = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("build").current_dir(&repo).output().unwrap();
    assert!(again.status.success());
    assert_eq!(nt, fs::read_to_string(repo.join(".ontosys/data/graph.nt")).unwrap());
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn impact_follows_rust_callers_across_crates() {
    let root = std::env::temp_dir().join(format!("ontosys-rs-impact-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let old = root.join("old/repo");
    let new = root.join("new/repo");
    write(&old, &files("pub fn helper(x: &str) -> usize {\n    x.len()\n}\n"));
    write(&new, &files("pub fn helper(x: &str) -> usize {\n    x.len() + 1\n}\n"));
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
    let callers: Vec<&str> = helper["callers"].as_array().unwrap().iter().filter_map(|c| c["label"].as_str()).collect();
    assert!(callers.contains(&"put") && callers.contains(&"run"), "put calls helper, run calls put: {callers:?}");
    let _ = fs::remove_dir_all(&root);
}
