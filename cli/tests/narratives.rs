//! Narratives read back from the graph what it states of spans and docs:
//! every entity with a start line, in its file.

mod common;
use common::{build, every_language, read};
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
        fs::write(repo.join(format!("{f}.rs")), format!("/// The {f}.\npub fn {f}() {{}}\n")).unwrap();
    }
    git(&["add", "-A"]);
    commit("files");
    fs::write(repo.join(".gitignore"), "c.rs\n.ontosys/\n").unwrap();
    git(&["add", ".gitignore"]);
    commit("ignore c.rs");
    fs::write(repo.join("a.rs"), "// edited\n/// The a.\npub fn a() {}\n").unwrap();
    fs::remove_file(repo.join("b.rs")).unwrap();
    fs::write(repo.join("d.rs"), "/// The d.\npub fn d() {}\n").unwrap();
    fs::write(repo.join("f.rs"), "/// The f.\r\npub fn f() {}\r\n").unwrap();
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
}

#[test]
fn a_repository_with_no_commit_has_no_narratives() {
    let repo = std::env::temp_dir().join(format!("ontosys-narratives-unborn-{}", std::process::id()));
    let _ = fs::remove_dir_all(&repo);
    fs::create_dir_all(&repo).unwrap();
    assert!(Command::new("git").args(["init", "-q"]).current_dir(&repo).status().unwrap().success());
    assert_eq!(ontosys::narratives::narratives_summary(&repo, "").unwrap(), "");
}

/// Reads a built fixture's narratives as a build would: its records, its
/// build node, every language, addresses redacted.
fn read_built(data: &std::path::Path) -> ontosys::narratives::Output {
    use ontosys::commands::Language;
    let (graph, complexity, build) = (read(data, "graph.nt"), read(data, "complexity.nt"), read(data, "build.nt"));
    let build_iri = build.lines().find_map(|l| l.strip_suffix(" <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://ontosys.io/ns/code#Build> .")).unwrap().trim_matches(['<', '>']).to_string();
    let project = build_iri.split('/').nth(4).unwrap().to_string();
    let all = [Language::Rust, Language::Python, Language::TypeScript, Language::JavaScript, Language::C, Language::Go];
    let repo = data.parent().unwrap().parent().unwrap();
    let input = ontosys::narratives::Input { repo, project_id: &project, build_iri: &build_iri, languages: &all, graph_nt: &graph, complexity_nt: &complexity, build_nt: &build, redact_emails: true };
    ontosys::narratives::read(&input).unwrap().unwrap()
}

/// A repository with each position in each language.
fn narrated(name: &str) -> PathBuf {
    build(name, &[
        ("Cargo.toml", "[package]\nname = \"n\"\nversion = \"0.1.0\"\n"),
        ("src/lib.rs", "//! The crate.\n\n/// A point.\n#[derive(Debug)]\npub struct Point {\n    /// Across.\n    pub x: i32,\n    pub y: i32, // down\n}\n\n// Above a function.\npub fn f() -> i32 {\n    // Inside f, thanks to Ann Example <ann@example.org>.\n    1\n}\n\npub mod inner {\n    //! The inner module.\n\n    /// In inner.\n    pub fn g() {}\n}\n"),
        ("pkg/mod.py", "\"\"\"The module.\"\"\"\n\n# Above a class.\nclass C:\n    \"\"\"The class.\"\"\"\n\n    def m(self):\n        \"\"\"The method.\"\"\"\n        # inside m\n        return 1  # trailing\n\n\ndef f():\n    # inside f\n    pass\n"),
        ("go.mod", "module example.com/m\n\ngo 1.21\n"),
        ("m.go", "// Package m does things.\npackage m\n\n// T is a thing.\ntype T struct {\n\t// A is a field.\n\tA int\n}\n\n// New makes a T.\n//\n//go:noinline\nfunc New() T {\n\t// inside New\n\treturn T{}\n}\n"),
        ("web/app.ts", "// header\n\n/** Doc of A. */\nexport class A {\n  /** Doc of m. */\n  m(): number {\n    // inside m\n    return 1;\n  }\n}\n"),
        ("web/util.js", "/** Doc of f. */\nfunction f() {\n  // inside f\n  return 1;\n}\n"),
        ("csrc/util.c", "/* A point. */\nstruct point {\n  int x; /* across */\n  int y;\n};\n\n/* Doubles x. */\nint twice(int x) {\n  /* inside twice */\n  return x * 2;\n}\n"),
        ("notes.md", "# Notes\n"),
    ])
}

#[test]
fn every_language_has_zero_failures_and_zero_islands() {
    let out = read_built(&narrated("checked"));
    let m = &out.meta;
    assert!(m.failed.values().all(|&v| v == 0) && m.first_failures.is_empty(), "{:#?}", m.first_failures);
    assert_eq!((m.islands, m.texts_differing), (0, 0), "{m:#?}");
    assert!(m.texts_checked > 0 && m.verified["documents"] > 0 && m.verified["reverse"] > 0, "{m:#?}");
    assert_eq!(m.found, m.kept);
    for lang in ["rust", "python", "go", "c", "javascript", "typescript"] {
        for position in ["Doc", "InsideBody"] {
            assert!(m.kept.get(&format!("{lang}/{position}")).is_some_and(|&n| n > 0), "no {lang}/{position}: {:?}", m.kept);
        }
    }
    let read_node = out.jsonl.lines().last().unwrap();
    for total in ["commentsFound", "commentsKept", "textsDiffering", "linksFailed", "unlinkedCount", "islands", "blobsMissing", "lossyFiles", "shallow"] {
        assert!(read_node.contains(&format!("\"{total}\":")), "{total} on {read_node}");
    }
}
