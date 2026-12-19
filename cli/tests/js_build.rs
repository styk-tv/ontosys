//! A TypeScript repository goes through the whole path: its calls are edges of
//! the graph (through relative imports, a workspace package and `this`), an
//! interface-typed call lists candidates and links to none, and `impact` reads
//! the edges.

use std::fs;
use std::path::Path;
use std::process::Command;

const SVC: &str = r#"import { helper } from '@acme/util';
import { Store } from './store';
import type { Sink } from './sink';

export class Service {
  constructor(private store: Store, private sink: Sink) {}

  run(items: string[]): number {
    for (const i of items) {
      helper(i);
      this.step(i);
    }
    this.sink.write('done');
    return items.length;
  }

  step(i: string) {
    this.store.put(i);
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
        ("packages/util/package.json", r#"{ "name": "@acme/util", "main": "build/src/index.js" }"#),
        ("packages/util/src/index.ts", "export { helper } from './helper';\n"),
        ("packages/util/src/helper.ts", util),
        ("packages/app/src/service.ts", SVC),
        ("packages/app/src/store.ts", "export class Store {\n  put(x: string) {}\n}\n"),
        ("packages/app/src/sink.ts", "export interface Sink { write(s: string): void }\nexport class FileSink implements Sink {\n  write(s: string) {}\n}\n"),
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
fn typescript_calls_are_edges_through_imports_packages_and_this() {
    let root = std::env::temp_dir().join(format!("ontosys-js-it-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let repo = root.join("repo");
    write(&repo, &files("export function helper(x: string) {\n  return x;\n}\n"));
    commit(&repo);
    init(&repo);
    let nt = fs::read_to_string(repo.join(".ontosys/data/graph.nt")).unwrap();

    let run = edges_of(&nt, "/file/packages/app/src/service.ts/fn/run");
    assert!(run.iter().any(|e| e.ends_with("/file/packages/util/src/helper.ts/fn/helper>")), "a workspace package, through its re-export: {run:?}");
    assert!(run.iter().any(|e| e.ends_with("/file/packages/app/src/service.ts/fn/step>")), "this.step: {run:?}");
    // The interface-typed receiver names its implementer as a candidate and links to none.
    assert!(
        !run.iter().any(|e| e.ends_with("/fn/write>")),
        "an interface call is no link: {run:?}"
    );
    let candidates = "<https://ontosys.io/ns/code#candidates> ";
    assert!(
        nt.lines().any(|l| l.contains(candidates) && l.trim_end_matches(" .").ends_with("/file/packages/app/src/sink.ts/fn/write>")),
        "the implementer is a candidate"
    );
    let step = edges_of(&nt, "/file/packages/app/src/service.ts/fn/step");
    assert!(step.iter().any(|e| e.ends_with("/file/packages/app/src/store.ts/fn/put>")), "a constructor parameter property: {step:?}");

    // Same commit, same graph.
    let again = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("build").current_dir(&repo).output().unwrap();
    assert!(again.status.success());
    assert_eq!(nt, fs::read_to_string(repo.join(".ontosys/data/graph.nt")).unwrap());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn impact_follows_typescript_callers_through_a_workspace_package() {
    let root = std::env::temp_dir().join(format!("ontosys-js-impact-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let old = root.join("old/repo");
    let new = root.join("new/repo");
    write(&old, &files("export function helper(x: string) {\n  return x;\n}\n"));
    write(&new, &files("export function helper(x: string) {\n  return x + '!';\n}\n"));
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
    let callers = serde_json::to_string(helper).unwrap();
    assert!(callers.contains("run"), "run calls helper through the package: {callers}");
    let _ = fs::remove_dir_all(&root);
}
