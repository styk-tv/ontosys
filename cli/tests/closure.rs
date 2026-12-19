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
    ontosys::closure::check(&[&read(data, "graph.nt"), &read(data, "complexity.nt"), &read(data, "build.nt")])
}

/// Subjects of `rdf:type <class>`.
fn typed(nt: &str, class: &str) -> Vec<String> {
    let t = format!(" <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <{class}> .");
    nt.lines().filter_map(|l| l.strip_suffix(&t)).map(str::to_string).collect()
}

/// `(subject, object)` of every triple with this predicate.
fn pairs<'a>(nt: &'a str, predicate: &str) -> Vec<(&'a str, &'a str)> {
    let p = format!(" {predicate} ");
    nt.lines()
        .filter_map(|l| {
            let (s, rest) = l.split_once(&p)?;
            Some((s, rest.strip_suffix(" .")?))
        })
        .collect()
}

const HAS_FILE: &str = "<http://example.org/code/hasFile>";
const FILE_PATH: &str = "<http://example.org/code/filePath>";
const IN_FILE: &str = "<https://ontosys.io/ns/code#inFile>";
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

#[test]
fn every_declaration_links_to_its_file() {
    let data = build("decls", &[
        ("src/lib.rs", concat!(
            "pub const LIMIT: u32 = 10;\n",
            "pub static COUNT: u32 = 0;\n",
            "pub type Id = u64;\n",
            "macro_rules! twice { ($x:expr) => { $x * 2 }; }\n",
            "pub trait Shape { fn area(&self) -> f64; }\n",
            "pub struct Square<T> { side: T }\n",
            "// a note above the impl\n",
            "\n",
            "/// The side.\n",
            "impl<T: Copy> Square<T> {\n    pub fn side(&self) -> T { self.side }\n}\n",
            "impl Shape for Square<f64> { fn area(&self) -> f64 { self.side * self.side } }\n",
        )),
        ("pkg/mod.py", "LIMIT = 10\ncounter = 0\n\nclass Box:\n    def size(self):\n        return 1\n"),
        ("src/util.c", concat!(
            "#define MAX 4\n",
            "typedef int myint;\n",
            "struct point { int x; int y; };\n",
            "enum color { RED, GREEN };\n",
            "static int counter = 0;\n",
            "int helper(int x);\n",
            "int helper(int x) { return x + MAX; }\n",
        )),
    ]);
    let nt = read(&data, "graph.nt");
    let files: Vec<&str> = pairs(&nt, HAS_FILE).into_iter().map(|(_, f)| f).collect();
    let in_file = pairs(&nt, IN_FILE);
    let links = |s: &str, f: &str| in_file.iter().any(|&(a, b)| a == s && b == f);

    // Rust, Python and the rest: a declaration with a path links to the file of that path.
    let path_of: std::collections::HashMap<&str, &str> = pairs(&nt, FILE_PATH).into_iter().collect();
    let mut checked = 0;
    for (s, path) in pairs(&nt, FILE_PATH) {
        if files.contains(&s) || s.ends_with("/go.mod>") {
            continue;
        }
        let file = files.iter().find(|f| path_of.get(*f) == Some(&path)).unwrap_or_else(|| panic!("no file for {path}"));
        assert!(links(s, file), "missing: {s} {IN_FILE} {file} .");
        checked += 1;
    }
    assert!(checked >= 12, "only {checked} declarations checked");

    // C: what is defined or declared in a file links to it, its fields and members too.
    for p in [format!("<{CX}definedIn>"), format!("<{CX}declaredIn>")] {
        for (s, file) in pairs(&nt, &p) {
            assert!(links(s, file), "missing: {s} {IN_FILE} {file} .");
        }
    }
    let c_file = files.iter().find(|f| f.contains("util.c")).unwrap();
    for class in ["Field", "EnumMember"] {
        let nodes = typed(&nt, &format!("{CX}{class}"));
        assert_eq!(nodes.len(), 2, "{class}");
        for n in nodes {
            assert!(links(&n, c_file), "missing: {n} {IN_FILE} {c_file} .");
        }
    }

    // What is still cut off is what the later changes close: the vocabulary
    // declarations C's graph carries.
    let later = ["http://www.w3.org/2002/07/owl#"];
    let c = closure(&data);
    let rest: Vec<&String> = c.islands.keys().filter(|k| !later.iter().any(|l| k.contains(l))).collect();
    assert!(rest.is_empty(), "cut off: {rest:?}\n{:?}", c.islands);
}

#[test]
fn blockers_hang_on_their_estimate() {
    let data = build("blockers", &[(
        "src/run.c",
        "int apply(int (*fn)(int), int x) { return fn(x); }\nint spin(int x) { again: if (x) { x--; goto again; } return x; }\n",
    )]);
    let nt = read(&data, "complexity.nt");
    let blockers = typed(&nt, "https://ontosys.io/ns/code#Blocker");
    assert!(blockers.len() >= 2, "{nt}");
    let has_blocker = pairs(&nt, "<https://ontosys.io/ns/code#hasBlocker>");
    for b in &blockers {
        let estimate = format!("{}/estimate>", b.split("/blocker/").next().unwrap());
        assert!(has_blocker.iter().any(|&(e, o)| e == estimate && o == b), "missing: {estimate} hasBlocker {b}");
    }
    let c = closure(&data);
    assert!(!c.islands.keys().any(|k| k.ends_with("#Blocker")), "{:?}", c.islands);
}

#[test]
fn rust_trait_methods_sit_under_their_trait() {
    let data = build("traits", &[(
        "src/lib.rs",
        concat!(
            "pub trait Shape {\n",
            "    type Unit;\n",
            "    const SIDES: u32;\n",
            "    fn area(&self) -> f64;\n",
            "    fn describe(&self) -> String {\n",
            "        fn inner() -> u8 { 1 }\n",
            "        let mut s = String::new();\n",
            "        for _ in 0..inner() { s.push('x'); }\n",
            "        s\n",
            "    }\n",
            "}\n",
            "pub fn area() -> f64 { 0.0 }\n",
        ),
    )]);
    let nt = read(&data, "graph.nt");
    let file = "http://example.org/data/project/traits/file/src/lib.rs";
    let shape = format!("<{file}/trait/Shape>");
    let has_method = pairs(&nt, "<http://codeontology.org/ontology/hasMethod>");
    for m in ["area", "describe"] {
        let iri = format!("<{file}/trait/Shape/fn/{m}>");
        assert!(typed(&nt, "http://codeontology.org/ontology/Function").contains(&iri), "no function {iri}\n{nt}");
        assert!(has_method.contains(&(shape.as_str(), iri.as_str())), "missing: {shape} co:hasMethod {iri}");
    }
    // The free function of the same name keeps its own IRI, no suffix; what
    // a default method's body defines, and the trait's constant, stay as they were.
    let functions = typed(&nt, "http://codeontology.org/ontology/Function");
    assert!(functions.contains(&format!("<{file}/fn/area>")), "{functions:?}");
    assert!(!functions.iter().any(|f| f.contains("~")), "{functions:?}");
    assert!(functions.contains(&format!("<{file}/fn/inner>")), "{functions:?}");
    assert!(nt.contains(&format!("<{file}/const/SIDES> ")), "SIDES moved");
    // an associated type is the trait's, and sits in the file
    let unit = format!("<{file}/trait/Shape/type/Unit>");
    assert!(pairs(&nt, "<https://ontosys.io/ns/code#hasAssociatedType>").contains(&(shape.as_str(), unit.as_str())), "{nt}");
    assert!(pairs(&nt, IN_FILE).contains(&(unit.as_str(), format!("<{file}>").as_str())), "{nt}");
    // complexity still attaches to the method where it now sits
    let cx = read(&data, "complexity.nt");
    assert!(cx.contains(&format!("<{file}/trait/Shape/fn/describe/estimate> ")), "{cx}");
}

#[test]
fn the_build_hangs_on_the_project_and_the_same_inputs_give_the_same_node() {
    let data = build("node", &[("app.py", "def f():\n    return 1\n"), ("notes.txt", "not read\n")]);
    let first = read(&data, "build.nt");
    let link = pairs(&first, "<https://ontosys.io/ns/code#build>");
    assert_eq!(link.len(), 1, "{first}");
    assert_eq!(link[0].0, "<http://example.org/data/project/node>");
    assert!(link[0].1.starts_with("<https://ontosys.io/id/node/build/"), "{first}");
    assert!(first.contains("<https://ontosys.io/ns/code#notRead>"), "the .txt file is not read: {first}");
    let c = closure(&data);
    assert!(c.islands.is_empty(), "{:?}", c.islands);

    let repo = data.parent().unwrap().parent().unwrap();
    let ontosys = |args: &[&str]| assert!(Command::new(env!("CARGO_BIN_EXE_ontosys")).args(args).current_dir(repo).output().unwrap().status.success());
    ontosys(&["build"]);
    assert_eq!(read(&data, "build.nt"), first, "a rebuild of the same inputs");

    fs::write(repo.join("app.py"), "def f():\n    return 2\n").unwrap();
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(repo).output().unwrap().status.success());
    git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qam", "c2"]);
    ontosys(&["build"]);
    let second = read(&data, "build.nt");
    assert_ne!(pairs(&second, "<https://ontosys.io/ns/code#build>")[0].1, link[0].1, "other inputs, another node");
}

#[test]
fn the_build_records_its_closure_and_stats_prints_it() {
    let data = build("meta", &[("app.py", "X = 1\n\n\ndef f():\n    return X\n")]);
    let meta: serde_json::Value = serde_json::from_str(&read(&data, "build-meta.json")).unwrap();
    let c = &meta["closure"];
    assert!(c["nodes"].as_u64().is_some_and(|n| n > 0), "{c}");
    assert_eq!(c["components"], 1, "{c}");
    assert_eq!(c["nodes"], c["with_project"], "{c}");
    assert_eq!(c["island_nodes"], 0, "{c}");
    assert_eq!(c["islands"], serde_json::json!({}), "{c}");

    let repo = data.parent().unwrap().parent().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("stats").current_dir(repo).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(text.lines().any(|l| l.trim() == "Islands: 0"), "{text}");
}
