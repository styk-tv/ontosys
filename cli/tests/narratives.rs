//! Narratives read back from the graph what it states of spans and docs:
//! every entity with a start line, in its file.

mod common;
use common::{build, every_language, narrated, ontosys, read};
use std::collections::BTreeSet;
use std::{fs, path::PathBuf, process::Command};

const STARTS: [&str; 3] = [
    "<http://example.org/code/startLine>",
    "<https://ontosys.io/ns/c#line>",
    "<https://ontosys.io/ns/c#startLine>",
];

/// The subjects of the lines whose predicate is `pred`, or whose object is
/// `object` with predicate rdf:type.
fn subjects<'a>(nt: &'a str, pred: &str, object: Option<&str>) -> BTreeSet<&'a str> {
    nt.lines()
        .filter_map(|l| {
            let (s, rest) = l.split_once(' ')?;
            let (p, o) = rest.split_once(' ')?;
            (p == pred && object.is_none_or(|want| o.starts_with(want))).then_some(s)
        })
        .collect()
}

/// A subject's `rdfs:label`.
fn label<'a>(nt: &'a str, subject: &str) -> &'a str {
    let head = format!("{subject} <http://www.w3.org/2000/01/rdf-schema#label> \"");
    nt.lines().find_map(|l| l.strip_prefix(head.as_str())?.split_once('"').map(|(v, _)| v)).unwrap_or_else(|| panic!("{subject} has no label"))
}

#[test]
fn facts_cover_every_language() {
    let data = every_language("facts");
    let nt = read(&data, "graph.nt");
    let groups = subjects(&nt, "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>", Some("<https://ontosys.io/ns/code#Comment>"));
    let started: BTreeSet<&str> = STARTS.iter().flat_map(|p| subjects(&nt, p, None)).filter(|s| !groups.contains(s)).collect();
    assert!(started.len() > 90, "{} entities start somewhere", started.len());
    let summary = ontosys::narratives::graph_facts_summary(&nt);
    let lines: Vec<Vec<&str>> = summary.lines().map(|l| l.split(' ').collect()).collect();
    assert_eq!(lines.iter().filter(|l| l[1] != "-").count(), started.len(), "every entity with a start line is in a file:\n{summary}");
    let rdf_type = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
    for (kind, path) in [("<http://example.org/code/EnumVariant>", "src/lib.rs"), ("<https://ontosys.io/ns/c#Field>", "csrc/util.h"), ("<https://ontosys.io/ns/c#EnumMember>", "csrc/util.h")] {
        let all = subjects(&nt, rdf_type, Some(kind));
        assert!(!all.is_empty(), "no {kind}");
        for s in all {
            let name = label(&nt, s);
            let line = lines.iter().find(|l| l[0] == path && l[3] == name).unwrap_or_else(|| panic!("{name} ({kind}) is not in {path}:\n{summary}"));
            assert!(line[1] != "-" && line[2] != "-", "{name} has no span: {line:?}");
        }
    }
    let files = nt.lines().filter_map(|l| l.split_once(" <http://example.org/code/hasFile> ").map(|(_, o)| o.trim_end_matches(" ."))).collect::<BTreeSet<_>>();
    let docs: BTreeSet<&str> = ["<http://example.org/code/documentation>", "<http://www.w3.org/2000/01/rdf-schema#comment>"]
        .iter()
        .flat_map(|p| subjects(&nt, p, None))
        .filter(|s| !files.contains(s))
        .collect();
    assert!(docs.len() >= 5, "{} entities have a doc", docs.len());
    assert_eq!(lines.iter().filter(|l| l[4] == "true").count(), docs.len(), "every entity's doc is read:\n{summary}");
}

/// A repository whose working tree has moved on from its commit.
fn moved_on(name: &str) -> (PathBuf, String) {
    let repo = std::env::temp_dir().join(format!("ontosys-narratives-{name}-{}", std::process::id())).join(name);
    let _ = fs::remove_dir_all(&repo);
    fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success(), "git {args:?}");
    let commit = |m: &str| git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qm", m]);
    git(&["init", "-q"]);
    for f in ["a", "b", "c", "e", "f"] {
        fs::write(repo.join(format!("{f}.rs")), format!("/// The {f}, as `e`.\npub fn {f}() {{}}\n")).unwrap();
    }
    git(&["add", "-A"]);
    commit("files");
    fs::write(repo.join(".gitignore"), "c.rs\n.ontosys/\n").unwrap();
    git(&["add", ".gitignore"]);
    commit("ignore c.rs");
    fs::write(repo.join("a.rs"), "// edited\n/// The a, as `e`.\npub fn a() {}\n").unwrap();
    fs::remove_file(repo.join("b.rs")).unwrap();
    fs::write(repo.join("d.rs"), "/// The d.\npub fn d() {}\n").unwrap();
    fs::write(repo.join("f.rs"), "/// The f, as `e`.\r\npub fn f() {}\r\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("init").current_dir(&repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let graph = read(&repo.join(".ontosys/data"), "graph.nt");
    (repo, graph)
}

#[test]
fn changed_deleted_and_untracked_files() {
    let (repo, graph) = moved_on("moved");
    let summary = ontosys::narratives::narratives_summary(&repo, &graph).unwrap();
    let line = |path: &str| summary.lines().filter(|l| l.starts_with(&format!("{path} "))).collect::<Vec<_>>();
    let a = line("a.rs");
    assert_eq!(a.len(), 1, "{summary}");
    assert!(a[0].contains(" Doc http://example.org/data/project/moved/file/a.rs [] Some(FileChangedSinceCommit)"), "an edited file is linked to nothing: {}", a[0]);
    for f in ["b.rs", "c.rs"] {
        let l = line(f);
        assert_eq!(l.len(), 1, "{summary}");
        assert!(l[0].contains(&format!(" Doc https://ontosys.io/id/moved/file/{f} [] Some(NotInGraph)")), "a deleted or ignored file is a text file the graph does not hold: {}", l[0]);
    }
    assert!(line("d.rs").is_empty(), "an untracked file is not in the commit:\n{summary}");
    let e = line("e.rs");
    assert!(e[0].contains("[(Documents, \"http://example.org/data/project/moved/file/e.rs/fn/e\")] None"), "an unchanged file is linked: {}", e[0]);
    let f = line("f.rs");
    assert!(f[0].contains("[(Documents, \"http://example.org/data/project/moved/file/f.rs/fn/f\")] None"), "a file checked out with CRLF line endings keeps its lines: {}", f[0]);
    let mention = |path: &str| summary.lines().skip_while(|l| !l.starts_with(&format!("{path} "))).nth(1).unwrap_or_default().to_string();
    assert_eq!(mention("e.rs"), "  mention e http://example.org/data/project/moved/file/e.rs/fn/e", "a bare name its own file defines links:\n{summary}");
    assert_eq!(mention("f.rs"), "  mention e NoMatch", "only in its own file");
    assert_eq!(mention("a.rs"), "  mention e FileChangedSinceCommit", "an edited file's mentions are not resolved");
}

#[test]
fn a_repository_with_no_commit_has_no_narratives() {
    let repo = std::env::temp_dir().join(format!("ontosys-narratives-unborn-{}", std::process::id()));
    let _ = fs::remove_dir_all(&repo);
    fs::create_dir_all(&repo).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&repo).status().unwrap().success());
    assert_eq!(ontosys::narratives::narratives_summary(&repo, "").unwrap(), "");
}

/// A repository with each position in each language.
const NARRATED: &[(&str, &str)] = &[
    ("Cargo.toml", "[package]\nname = \"n\"\nversion = \"0.1.0\"\n"),
    ("src/lib.rs", "//! The crate.\n\n/// A point.\n#[derive(Debug)]\npub struct Point {\n    /// Across.\n    pub x: i32,\n    pub y: i32, // down\n}\n\n// Above a function.\npub fn f() -> i32 {\n    // Inside f, thanks to Ann Example <ann@example.org>.\n    1\n}\n\npub mod inner {\n    //! The inner module.\n\n    /// In inner.\n    pub fn g() {}\n}\n"),
    ("pkg/mod.py", "\"\"\"The module.\"\"\"\n\n# Above a class.\nclass C:\n    \"\"\"The class.\"\"\"\n\n    def m(self):\n        \"\"\"The method.\"\"\"\n        # inside m\n        return 1  # trailing\n\n\ndef f():\n    # inside f\n    pass\n"),
    ("go.mod", "module example.com/m\n\ngo 1.21\n"),
    ("m.go", "// Package m does things.\npackage m\n\n// T is a thing.\ntype T struct {\n\t// A is a field.\n\tA int\n}\n\n// New makes a T.\n//\n//go:noinline\nfunc New() T {\n\t// inside New\n\treturn T{}\n}\n"),
    ("web/app.ts", "// header\n\n/** Doc of A. */\nexport class A {\n  /** Doc of m. */\n  m(): number {\n    // inside m\n    return 1;\n  }\n}\n"),
    ("web/util.js", "/** Doc of f. */\nfunction f() {\n  // inside f\n  return 1;\n}\n"),
    ("csrc/util.c", "/* A point. */\nstruct point {\n  int x; /* across */\n  int y;\n};\n\n/* Doubles x. */\nint twice(int x) {\n  /* inside twice */\n  return x * 2;\n}\n\n#define API __attribute__((visibility(\"default\")))\n\n/* Halves x. */\nAPI\nint half(int x) { return x / 2; }\n"),
    ("csrc/say.c", "/* Prints. */\nFMT(1, 2)\nvoid say(const char *f, ...) {\n}\n#ifdef X /* only with X */\nint x;\n#endif\n"),
    ("notes.md", "# Notes\n"),
];

/// The `narratives` part of a build's `build-meta.json`.
fn meta(data: &std::path::Path) -> serde_json::Value {
    let mut m: serde_json::Value = serde_json::from_str(&read(data, "build-meta.json")).unwrap();
    m["narratives"].take()
}

#[test]
fn every_language_has_zero_failures_and_zero_islands() {
    let data = narrated("checked", NARRATED);
    let m = meta(&data);
    assert!(m["failed"].as_object().unwrap().is_empty() && m["first_failures"].as_array().unwrap().is_empty(), "{m:#}");
    assert_eq!((m["islands"].as_u64(), m["texts_differing"].as_u64()), (Some(0), Some(0)), "{m:#}");
    assert!(m["texts_checked"].as_u64() > Some(0) && m["verified"]["documents"].as_u64() > Some(0) && m["verified"]["reverse"].as_u64() > Some(0), "{m:#}");
    assert_eq!(m["found"], m["kept"]);
    for lang in ["rust", "python", "go", "c", "javascript", "typescript"] {
        for position in ["Doc", "InsideBody"] {
            assert!(m["kept"][format!("{lang}/{position}")].as_u64() > Some(0), "no {lang}/{position}: {:#}", m["kept"]);
        }
    }
    let lines = read(&data, "narratives.jsonl");
    let read_node = lines.lines().last().unwrap();
    for total in ["commentsFound", "commentsKept", "textsDiffering", "linksFailed", "unlinkedCount", "islands", "blobsMissing", "lossyFiles", "shallow"] {
        assert!(read_node.contains(&format!("\"{total}\":")), "{total} on {read_node}");
    }
    let twice = lines.lines().find(|l| l.contains("\"text\":\"Doubles x. \"")).unwrap();
    assert!(twice.contains("\"documents\":\"https://ontosys.io/id/checked/fn/csrc/util.c/twice\""), "{twice}");
    // the macro the graph's parse erases stands between a doc and its function
    let half = lines.lines().find(|l| l.contains("\"text\":\"Halves x. \"")).unwrap();
    assert!(half.contains("\"documents\":\"https://ontosys.io/id/checked/fn/csrc/util.c/half\""), "{half}");
    // and so does a line the graph's re-parse blanks
    let say = lines.lines().find(|l| l.contains("\"text\":\"Prints. \"")).unwrap();
    assert!(say.contains("\"documents\":\"https://ontosys.io/id/checked/fn/csrc/say.c/say\""), "{say}");
    let only = lines.lines().find(|l| l.contains("\"text\":\"only with X \"")).unwrap();
    assert!(only.contains("\"position\":\"Trailing\""), "{only}");
}

/// The sha256 of `bytes`, in hex.
fn sha256(bytes: &[u8]) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

#[test]
fn the_three_graph_files_are_the_same_with_narratives_on_and_off() {
    let data = build("nar-onoff", common::EVERY_LANGUAGE);
    let names = ["graph.nt", "complexity.nt", "build.nt"];
    let off: Vec<String> = names.iter().map(|f| read(&data, f)).collect();
    assert!(!data.join("narratives.jsonl").exists());
    ontosys(&data, &["build", "--narratives"]);
    for (f, before) in names.iter().zip(&off) {
        assert_eq!(&read(&data, f), before, "{f}");
    }
    assert!(data.join("narratives.jsonl").is_file());
    assert_eq!(read(&data, "narratives.context.jsonld"), ontosys::narratives::CONTEXT, "the context the lines name sits beside them");
}

#[test]
fn two_builds_write_the_same_bytes() {
    let data = narrated("nar-twice", NARRATED);
    let first = read(&data, "narratives.jsonl");
    ontosys(&data, &["build", "--narratives"]);
    assert_eq!(read(&data, "narratives.jsonl"), first);
    assert!(!first.is_empty());
}

/// Every path under `.git`, with its length and modification time.
fn snapshot(git: &std::path::Path) -> Vec<(PathBuf, u64, std::time::SystemTime)> {
    let mut all: Vec<_> = walkdir::WalkDir::new(git).into_iter().map(|e| e.unwrap()).map(|e| {
        let m = e.metadata().unwrap();
        (e.path().to_path_buf(), m.len(), m.modified().unwrap())
    }).collect();
    all.sort();
    all
}

#[test]
fn a_build_changes_nothing_in_git() {
    let data = build("nar-git", NARRATED);
    let git = data.parent().unwrap().parent().unwrap().join(".git");
    let before = snapshot(&git);
    ontosys(&data, &["build", "--narratives"]);
    assert_eq!(snapshot(&git), before);
}

#[test]
fn build_meta_records_the_narratives() {
    let data = narrated("nar-meta", NARRATED);
    let m: serde_json::Value = serde_json::from_str(&read(&data, "build-meta.json")).unwrap();
    assert_eq!(m["narratives_sha256"].as_str(), Some(sha256(read(&data, "narratives.jsonl").as_bytes()).as_str()));
    assert!(m["narratives"]["failed"].as_object().unwrap().is_empty(), "{:#}", m["narratives"]);
    assert!(m["narratives"]["timings_ms"].as_object().unwrap().contains_key("closure"));
}

#[test]
fn a_build_without_the_flag_removes_old_narratives() {
    let data = narrated("nar-stale", NARRATED);
    assert!(data.join("narratives.jsonl").is_file());
    ontosys(&data, &["build"]);
    assert!(!data.join("narratives.jsonl").exists());
    let m: serde_json::Value = serde_json::from_str(&read(&data, "build-meta.json")).unwrap();
    assert!(m.get("narratives").is_none() && m.get("narratives_sha256").is_none(), "nothing stated of narratives not read");
}

#[test]
fn a_submodule_is_listed_not_read() {
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let data = common::build_with_gitlink("nar-sub", NARRATED, "vendor/lib", commit);
    ontosys(&data, &["build", "--narratives"]);
    let lines = read(&data, "narratives.jsonl");
    let subs: Vec<&str> = lines.lines().filter(|l| l.contains("\"type\":\"UnreadSubmodule\"")).collect();
    assert_eq!(subs.len(), 1, "{lines}");
    assert!(subs[0].contains("\"path\":\"vendor/lib\"") && subs[0].contains(&format!("\"gitlink\":\"{commit}\"")), "{}", subs[0]);
    assert!(!lines.lines().any(|l| l.contains("/vendor/lib/")), "nothing under it is read");
}

#[test]
fn a_build_with_no_commit_reads_no_narratives() {
    let repo = std::env::temp_dir().join(format!("ontosys-narratives-unborn-build-{}", std::process::id()));
    let _ = fs::remove_dir_all(&repo);
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("a.rs"), "/// A.\npub fn a() {}\n").unwrap();
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&repo).status().unwrap().success());
    let data = repo.join(".ontosys/data");
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("init").current_dir(&repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    fs::write(data.join("narratives.jsonl"), "stale\n").unwrap();
    let printed = ontosys(&data, &["build", "--narratives"]);
    assert!(printed.contains("narratives: the repository has no commit yet; none read"), "{printed}");
    assert!(!data.join("narratives.jsonl").exists(), "a stale file goes");
}

#[test]
fn a_build_reports_its_links_checked() {
    // a doc on an impl, a static, a use: the graph states each, so each link is confirmed
    let lib = "pub struct A;\n\n/// On the impl.\nimpl A {}\n/// On the static.\npub static S: u8 = 1;\n/// On the use.\nuse std::fmt;\n";
    let data = build("nar-checked", &[("Cargo.toml", "[package]\nname = \"f\"\nversion = \"0.1.0\"\n"), ("src/lib.rs", lib)]);
    let repo = data.parent().unwrap().parent().unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).args(["build", "--narratives"]).current_dir(repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let printed = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(printed.contains("narratives.jsonl (3 narratives, 0 links failed)") && !printed.contains("failed their checks"), "{printed}");
    let m = meta(&data);
    assert_eq!((m["failed"].as_object().map(|f| f.len()), m["verified"]["documents"].as_u64()), (Some(0), Some(3)), "{m:#}");
    assert_eq!(read(&data, "narratives.jsonl").matches("\"documents\"").count(), 3, "each link is written");
}
