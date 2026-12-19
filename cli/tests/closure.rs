//! A build's graph is one connected whole: every node it states can be reached
//! from the project node, following links either way. Each test builds a small
//! repository through the command line and checks one kind of node.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Writes the files, commits them, runs `ontosys init` (which builds), and
/// returns the build's data directory.
fn build(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let repo = std::env::temp_dir().join(format!("ontosys-closure-{name}-{}", std::process::id())).join(name);
    let _ = fs::remove_dir_all(&repo);
    for (path, text) in files {
        let p = repo.join(path);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success());
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qm", "c"]);
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("init").current_dir(&repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    repo.join(".ontosys/data")
}

fn read(data: &Path, file: &str) -> String {
    fs::read_to_string(data.join(file)).unwrap_or_default()
}

fn closure(data: &Path) -> ontosys::closure::Closure {
    ontosys::closure::check(&[&read(data, "graph.nt"), &read(data, "complexity.nt")])
}

/// Subjects of `rdf:type <class>`.
fn typed(nt: &str, class: &str) -> Vec<String> {
    let t = format!(" <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{class}> .");
    nt.lines().filter_map(|l| l.strip_suffix(&t)).map(str::to_string).collect()
}

const HAS_FILE: &str = "<http://example.org/code/hasFile>";
const CX: &str = "https://ontosys.io/ns/c#";

#[test]
fn c_files_hang_on_the_project() {
    let data = build("c", &[
        ("src/util.h", "int helper(int x);\n"),
        ("src/util.c", "#include \"util.h\"\nint helper(int x) { return x; }\n"),
        ("src/main.c", "#include \"util.h\"\nint main(void) { return helper(1); }\n"),
    ]);
    let nt = read(&data, "graph.nt");
    let project = typed(&nt, "http://usefulinc.com/ns/doap#Project");
    assert_eq!(project.len(), 1);
    let files: Vec<String> = [typed(&nt, &format!("{CX}SourceFile")), typed(&nt, &format!("{CX}HeaderFile"))].concat();
    assert_eq!(files.len(), 3, "util.h, util.c, main.c");
    for f in &files {
        let link = format!("{} {HAS_FILE} {f} .", project[0]);
        assert!(nt.lines().any(|l| l == link), "missing: {link}");
    }
    let c = closure(&data);
    for class in ["SourceFile", "HeaderFile", "Function"] {
        assert!(!c.islands.keys().any(|k| k.contains(&format!("{CX}{class}"))), "{class} is cut off: {:?}", c.islands);
    }
}
