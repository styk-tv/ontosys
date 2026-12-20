//! Narratives read back from the graph what it states of spans and docs:
//! every entity with a start line, in its file.

mod common;
use common::{every_language, read};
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
