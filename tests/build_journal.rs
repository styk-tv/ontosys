//! A build says what it is doing while it does it: `.ontosys/cache/build.log`
//! is written line by line as the build runs, so a slow or stopped build shows
//! the phase it was in and how far it got. build-meta keeps how long each phase
//! took and the functions whose calls took longest to resolve.

use std::fs;
use std::process::Command;

#[test]
fn a_build_writes_its_journal_as_it_goes_and_keeps_phase_times() {
    let root = std::env::temp_dir().join(format!("ontosys-journal-it-{}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let repo = root.join("repo");
    fs::create_dir_all(repo.join("pkg")).unwrap();
    fs::write(repo.join("pkg/__init__.py"), "").unwrap();
    fs::write(repo.join("pkg/util.py"), "def helper(x):\n    return len(x)\n").unwrap();
    fs::write(repo.join("pkg/app.py"), "from .util import helper\n\ndef run(xs):\n    return helper(xs)\n").unwrap();
    fs::write(repo.join("lib.rs"), "fn a() -> usize { b() }\nfn b() -> usize { 1 }\n").unwrap();
    let git = |args: &[&str]| {
        assert!(Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success());
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qm", "one"]);
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("init").current_dir(&repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    // The journal: every line stamped with the time since the build began.
    let log = fs::read_to_string(repo.join(".ontosys/cache/build.log")).expect("build.log written");
    let lines: Vec<&str> = log.lines().collect();
    assert!(lines.len() > 5, "{log}");
    for l in &lines {
        let (t, rest) = l.split_once(' ').unwrap_or_else(|| panic!("no stamp: {l:?}"));
        assert!(t.starts_with("t=") && t.ends_with('s') && t[2..t.len() - 1].parse::<f64>().is_ok(), "stamp {t:?} in {l:?}");
        assert!(!rest.trim().is_empty(), "{l:?}");
    }
    // Phases begin and end in the order the build runs them.
    let at = |needle: &str| lines.iter().position(|l| l.contains(needle)).unwrap_or_else(|| panic!("no {needle:?} in\n{log}"));
    let order = [
        "begin parse",
        "end parse",
        "begin resolve calls",
        "resolve calls: 4 functions, 3 calls (python 2 functions 2 calls, rust 2 functions 1 call)",
        "end resolve calls",
        "begin write graph",
        "end write graph",
        "begin complexity",
        "end complexity",
        "build complete",
    ];
    let pos: Vec<usize> = order.iter().map(|n| at(n)).collect();
    assert!(pos.windows(2).all(|w| w[0] < w[1]), "out of order: {pos:?}\n{log}");

    // build-meta keeps each phase's time, in the order run, and the slowest
    // functions to resolve with what they are.
    let meta: serde_json::Value = serde_json::from_str(&fs::read_to_string(repo.join(".ontosys/data/build-meta.json")).unwrap()).unwrap();
    let phases: Vec<&str> = meta["phases_ms"].as_array().expect("phases_ms").iter().map(|p| p["phase"].as_str().unwrap()).collect();
    for p in ["parse", "resolve calls", "write graph", "complexity"] {
        assert!(phases.contains(&p), "{p} not in {phases:?}");
    }
    assert!(meta["phases_ms"].as_array().unwrap().iter().all(|p| p["ms"].is_u64()));
    let slow = meta["slowest_functions"].as_array().expect("slowest_functions");
    assert_eq!(slow.len(), 4, "every function, when there are fewer than the cap: {slow:?}");
    for s in slow {
        for k in ["file", "function", "language", "calls", "us"] {
            assert!(!s[k].is_null(), "{k} missing in {s}");
        }
    }
    let _ = fs::remove_dir_all(&root);
}
