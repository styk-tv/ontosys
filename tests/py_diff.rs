//! Two Python definitions of one name in one file are told apart by what
//! holds them (a class, an enclosing function), never by their line: lines
//! shifted above them change no identity, so `ontosys diff` reports only the
//! real change.

use std::fs;
use std::path::Path;
use std::process::Command;

const OLD: &str = r#"def send(x):
    return x


class A:
    def send(self, x):
        return x + 1

    def only(self):
        return 0


class B:
    def send(self, x):
        return x + 2


def test_one():
    def cli():
        return 1
    return cli()


def test_two():
    class Bad:
        pass

    def cli():
        return 2
    return cli()


def test_three():
    class Bad:
        pass
    return Bad


class C:
    @property
    def x(self):
        return 1

    @x.setter
    def x(self, v):
        pass


def caller():
    return A().send(1)
"#;

fn diff_json(root: &Path, old: &Path, new: &Path) -> serde_json::Value {
    let json_path = root.join("diff.json");
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys"))
        .args(["diff"])
        .arg(old)
        .arg(new)
        .arg("--json")
        .arg(&json_path)
        .arg("--out")
        .arg(root.join("diff.md"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    serde_json::from_slice(&fs::read(&json_path).unwrap()).unwrap()
}

/// A new method that a call on an untyped value may reach changes that call's
/// list of candidates, not the code that makes the call: the caller is not a
/// changed function, and `impact` still names it as a possible caller of the
/// new method.
#[test]
fn a_new_candidate_does_not_change_the_callers_of_its_name() {
    let root = std::env::temp_dir().join(format!("ontosys-py-cand-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let base = "class A:\n    def write(self):\n        return 1\n\n\ndef caller(x):\n    return x.write()\n";
    let old = build(&root.join("old"), base);
    let new = build(&root.join("new"), &format!("{base}\n\nclass B:\n    def write(self):\n        return 2\n"));

    let doc = diff_json(&root, &old, &new);
    let entities = doc["entities"].as_array().unwrap();
    let labels: Vec<String> = entities.iter().map(|e| format!("{} {}", e["class"], e["label"])).collect();
    assert!(!entities.iter().any(|e| e["label"] == "caller"), "caller's code did not change: {labels:#?}");
    assert!(entities.iter().any(|e| e["label"] == "B"), "B is new: {labels:#?}");

    let impact = Command::new(env!("CARGO_BIN_EXE_ontosys"))
        .args(["impact"])
        .arg(&old)
        .arg(&new)
        .arg("--out")
        .arg(root.join("impact.md"))
        .output()
        .unwrap();
    assert!(impact.status.success(), "{}", String::from_utf8_lossy(&impact.stderr));
    let md = fs::read_to_string(root.join("impact.md")).unwrap();
    assert!(!md.contains("## `caller`"), "caller is not a changed function: {md}");
    assert!(md.contains("`caller`"), "caller may reach the new write: {md}");

    let _ = fs::remove_dir_all(&root);
}

fn build(parent: &Path, text: &str) -> std::path::PathBuf {
    let repo = parent.join("repo");
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("m.py"), text).unwrap();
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

fn subjects(repo: &Path) -> Vec<String> {
    let nt = fs::read_to_string(repo.join(".ontosys/data/graph.nt")).unwrap();
    let mut s: Vec<String> = nt.lines().filter_map(|l| l.split(' ').next()).map(str::to_string).collect();
    s.sort();
    s.dedup();
    s
}

#[test]
fn same_named_python_definitions_keep_their_identity_when_lines_shift() {
    let root = std::env::temp_dir().join(format!("ontosys-py-diff-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let old = build(&root.join("old"), OLD);
    let shifted = format!("# one\n# two\n# three\n{}", OLD.replace("return x + 2", "return x + 3"));
    let new = build(&root.join("new"), &shifted);

    // Each definition is named by its owner, the line appears nowhere.
    let subs = subjects(&old);
    let fns: Vec<&str> = subs
        .iter()
        .filter(|s| s.contains("/m.py/") && !s.contains("/param/"))
        .map(|s| s.rsplit('/').next().unwrap().trim_end_matches('>'))
        .collect();
    for want in ["send", "send~A", "send~B", "cli~test_one", "cli~test_two", "Bad~test_two", "Bad~test_three", "x~C", "x~C~2"] {
        assert!(fns.contains(&want), "{want} in {fns:?}");
    }
    assert!(!subs.iter().any(|s| s.contains("~L")), "no line in any identity: {subs:?}");
    // A name used once keeps the IRI it always had.
    assert!(fns.contains(&"only") && !fns.iter().any(|f| f.starts_with("only~")), "{fns:?}");
    // Moving everything down three lines changes no identity.
    assert_eq!(subs, subjects(&new), "the same subjects in both builds");

    let json_path = root.join("diff.json");
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys"))
        .args(["diff"])
        .arg(&old)
        .arg(&new)
        .arg("--json")
        .arg(&json_path)
        .arg("--out")
        .arg(root.join("diff.md"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let doc: serde_json::Value = serde_json::from_slice(&fs::read(&json_path).unwrap()).unwrap();
    let entities = doc["entities"].as_array().unwrap();
    let labels: Vec<String> = entities.iter().map(|e| format!("{} {}", e["class"], e["iri"])).collect();
    assert_eq!(entities.len(), 1, "only B.send changed: {labels:#?}");
    assert!(entities[0]["iri"].as_str().unwrap().ends_with("/fn/send~B"), "{labels:?}");
    assert!(doc["moves"].as_array().unwrap().is_empty(), "nothing moved");

    let _ = fs::remove_dir_all(&root);
}
