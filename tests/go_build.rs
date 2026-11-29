//! A Go repository goes through the whole path: `init` reads its `.go` files
//! (where an earlier build said "No source files found"), the graph holds its
//! declarations with real spans, and the complexity pass attaches to every
//! function and resolves calls by unique name.

use std::fs;
use std::process::Command;

const MAIN_GO: &str = r#"package main

import (
	"fmt"
	str "strings"
)

// Server serves.
type Server struct {
	Name string `json:"name"`
	*Base
}

type Handler interface {
	Serve(path string) error
}

// Start runs the server.
func (s *Server) Start(paths []string) error {
	for _, p := range paths {
		if err := s.Serve(p); err != nil {
			return err
		}
	}
	return nil
}

func (s *Server) Serve(path string) error {
	fmt.Println(str.ToUpper(path), helper(len(path)))
	return nil
}

func helper(n int) int {
	return n + 1
}

func main() {
	s := &Server{Name: "x", Base: new(Base)}
	_ = s.Start(nil)
}
"#;

fn facts<'a>(nt: &'a str, subject_suffix: &str) -> Vec<&'a str> {
    nt.lines()
        .filter(|l| l.starts_with('<') && l.split("> ").next().is_some_and(|s| s.ends_with(subject_suffix)))
        .collect()
}

#[test]
fn a_go_repository_builds_with_declarations_spans_and_call_edges() {
    let root = std::env::temp_dir().join(format!("ontosys-go-it-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let repo = root.join("repo");
    fs::create_dir_all(repo.join("vendor/github.com/dep")).unwrap();
    fs::write(repo.join("main.go"), MAIN_GO).unwrap();
    fs::write(repo.join("go.mod"), "module example.test/x\n\ngo 1.22\n").unwrap();
    // Vendored dependencies are not the project.
    fs::write(repo.join("vendor/modules.txt"), "# github.com/dep v1.0.0\n").unwrap();
    fs::write(repo.join("vendor/github.com/dep/dep.go"), "package dep\n\nfunc Dep() {}\n").unwrap();
    let git = |args: &[&str]| {
        assert!(Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success())
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qm", "one"]);

    let exe = env!("CARGO_BIN_EXE_ontosys");
    let out = Command::new(exe).arg("init").current_dir(&repo).output().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(stdout.contains("Languages:") && stdout.contains("Go"), "{stdout}");
    assert!(!stdout.contains("No source files found"), "{stdout}");

    let nt = fs::read_to_string(repo.join(".ontosys/data/graph.nt")).unwrap();
    let cx = fs::read_to_string(repo.join(".ontosys/data/complexity.nt")).unwrap();
    let has = |f: &[&str], what: &str| f.iter().any(|l| l.contains(what));

    // Declarations, each with its real span.
    let server = facts(&nt, "/file/main.go/struct/Server");
    assert!(has(&server, "startLine> \"9\"") && has(&server, "endLine> \"12\""), "{server:?}");
    let base = facts(&nt, "/file/main.go/struct/Server/field/Base");
    assert!(has(&base, "isEmbedded> \"true\"") && has(&base, "typeAnnotation> \"*Base\""), "{base:?}");
    let handler = facts(&nt, "/file/main.go/trait/Handler");
    assert!(has(&handler, "startLine> \"14\"") && has(&handler, "endLine> \"16\""), "{handler:?}");
    let start = facts(&nt, "/impl/inherent-for-Server/fn/Start");
    assert!(has(&start, "startLine> \"19\"") && has(&start, "endLine> \"26\""), "{start:?}");
    let import = facts(&nt, "/file/main.go/import/strings");
    assert!(has(&import, "importAlias> \"str\""), "{import:?}");

    // The vendored package is not read.
    assert!(!nt.contains("github.com/dep"), "vendored code leaked into the graph");

    // Tier A is attached to every function with a body, and the loop is seen.
    assert!(has(&start, "loopCount> \"1\""), "{start:?}");
    assert!(has(&start, "cyclomatic> \"3\""), "for + if: {start:?}");
    let meta: serde_json::Value =
        serde_json::from_slice(&fs::read(repo.join(".ontosys/data/build-meta.json")).unwrap()).unwrap();
    let go = &meta["complexity"]["tier_a"]["go"];
    assert_eq!((go["analysed"].as_u64(), go["attached"].as_u64(), go["error_nodes"].as_u64()), (Some(4), Some(4), Some(0)), "{go}");

    // Calls resolve by unique name: Start calls Serve, Serve calls helper.
    let start_cx = facts(&cx, "/impl/inherent-for-Server/fn/Start");
    let serve_cx = facts(&cx, "/impl/inherent-for-Server/fn/Serve");
    let helper_cx = facts(&cx, "/file/main.go/fn/helper");
    assert!(has(&start_cx, "fanOut> \"1\""), "{start_cx:?}");
    assert!(has(&serve_cx, "fanOut> \"1\"") && has(&serve_cx, "fanIn> \"1\""), "{serve_cx:?}");
    assert!(has(&helper_cx, "fanIn> \"1\""), "{helper_cx:?}");

    // The same commit builds to the same graph.
    let again = Command::new(exe).arg("build").current_dir(&repo).output().unwrap();
    assert!(again.status.success());
    assert_eq!(nt, fs::read_to_string(repo.join(".ontosys/data/graph.nt")).unwrap());
    assert_eq!(cx, fs::read_to_string(repo.join(".ontosys/data/complexity.nt")).unwrap());

    let _ = fs::remove_dir_all(&root);
}
