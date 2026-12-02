//! A `.h` that only C++ sources include is C++, not C: the build does not read
//! it as C (which gives only error nodes), and counts it as not read. A header a
//! C source includes is read as before.

use std::fs;
use std::process::Command;

#[test]
fn a_header_only_cpp_includes_is_not_read_as_c_and_is_counted_as_not_read() {
    let root = std::env::temp_dir().join(format!("ontosys-cpph-it-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let repo = root.join("repo");
    fs::create_dir_all(repo.join("src")).unwrap();
    fs::write(repo.join("src/app.c"), "#include \"util.h\"\nint main(void) { return twice(2); }\n").unwrap();
    fs::write(repo.join("src/util.h"), "static inline int twice(int n) { return 2 * n; }\n").unwrap();
    fs::write(repo.join("src/lib.cpp"), "#include \"widget.h\"\nint use() { Widget w; return w.size(); }\n").unwrap();
    fs::write(
        repo.join("src/widget.h"),
        "namespace ui {\ntemplate <typename T> class Box { public: T get() const { return t; } private: T t; };\n}\nclass Widget : public ui::Box<int> {\npublic:\n  int size() const { return 1; }\n};\n",
    )
    .unwrap();
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success());
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qm", "one"]);
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("init").current_dir(&repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let data = repo.join(".ontosys/data");
    let graph = fs::read_to_string(data.join("graph.nt")).unwrap();
    assert!(graph.contains("src/util.h"), "the C header is read");
    assert!(!graph.contains("widget.h"), "the C++ header is not read as C");
    let inputs = fs::read_to_string(data.join("inputs.sha256")).unwrap();
    assert!(inputs.contains("src/util.h") && !inputs.contains("widget.h"), "{inputs}");
    let meta: serde_json::Value = serde_json::from_str(&fs::read_to_string(data.join("build-meta.json")).unwrap()).unwrap();
    assert_eq!(meta["c_parse_error_nodes"], 0, "{}", meta["c_parse_error_nodes"]);
    assert_eq!(meta["unparsed_by_extension"][".h (c++)"], 1, "{}", meta["unparsed_by_extension"]);
    let log = fs::read_to_string(repo.join(".ontosys/cache/build.log")).unwrap();
    assert!(log.contains("not read as C: 1 C++ header of 2 .h files"), "{log}");
    let _ = fs::remove_dir_all(&root);
}
