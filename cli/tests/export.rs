//! `ontosys export` writes the build's graph in the format asked for, and refuses a format it does not write, naming
//! the ones it does.

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

fn repo(name: &str) -> PathBuf {
    let repo = std::env::temp_dir().join(format!("ontosys-export-{name}-{}", std::process::id())).join(name);
    let _ = fs::remove_dir_all(&repo);
    fs::create_dir_all(&repo).unwrap();
    fs::write(repo.join("orders.py"), "def total(prices):\n    return sum(prices)\n").unwrap();
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success());
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qm", "c"]);
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("init").current_dir(&repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    repo
}

fn export(repo: &PathBuf, format: &str, out: &PathBuf) -> Output {
    Command::new(env!("CARGO_BIN_EXE_ontosys")).args(["export", "--format", format]).arg(out).current_dir(repo).output().unwrap()
}

#[test]
fn export_ntriples_writes_the_builds_graph() {
    let r = repo("nt");
    let out = r.join("graph-copy.nt");
    let run = export(&r, "ntriples", &out);
    assert!(run.status.success(), "{}", String::from_utf8_lossy(&run.stderr));
    assert_eq!(fs::read(&out).unwrap(), fs::read(r.join(".ontosys/data/graph.nt")).unwrap());
    let _ = fs::remove_dir_all(r.parent().unwrap());
}

#[test]
fn an_unknown_format_is_refused_naming_the_formats() {
    let r = repo("xml");
    let out = r.join("graph.xml");
    let run = export(&r, "xml", &out);
    assert!(!run.status.success());
    let said = String::from_utf8_lossy(&run.stdout).into_owned() + &String::from_utf8_lossy(&run.stderr);
    #[cfg(feature = "hdt")]
    let formats = "turtle, ntriples, jsonld, or hdt";
    #[cfg(not(feature = "hdt"))]
    let formats = "turtle, ntriples, or jsonld";
    assert!(said.contains(&format!("Unsupported format: xml. Use {formats}")), "{said}");
    assert!(!out.exists());
    let _ = fs::remove_dir_all(r.parent().unwrap());
}
