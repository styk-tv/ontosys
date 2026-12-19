//! Stamps the binary with the ontosys commit it was built from, so every
//! `.ontosys/data/build-meta.json` names the exact tool that wrote it.

use std::process::Command;

fn git(args: &[&str]) -> Option<String> {
    let out = Command::new("git").args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// A crate built from crates.io has no git checkout: `cargo publish` wrote
/// the commit into `.cargo_vcs_info.json` instead, and that file is the
/// only honest source there (git would find whatever repository happens to
/// hold the registry).
fn packaged() -> Option<(String, bool)> {
    let text = std::fs::read_to_string(".cargo_vcs_info.json").ok()?;
    let rest = &text[text.find("\"sha1\"")? + 6..];
    let rest = &rest[rest.find('"')? + 1..];
    let sha: String = rest.chars().take_while(char::is_ascii_hexdigit).collect();
    (sha.len() == 40).then(|| (sha, text.contains("\"dirty\": true")))
}

fn main() {
    let (commit, dirty) = packaged().unwrap_or_else(|| {
        let commit = git(&["rev-parse", "HEAD"])
            .filter(|c| c.len() == 40)
            .unwrap_or_else(|| "unknown".into());
        let dirty = git(&["status", "--porcelain", "--untracked-files=no"])
            .map(|s| !s.is_empty())
            .unwrap_or(false);
        (commit, dirty)
    });
    println!("cargo:rustc-env=ONTOSYS_COMMIT={commit}");
    println!("cargo:rustc-env=ONTOSYS_DIRTY={dirty}");
    // The crate lives in lib/rust, so ask git where its directory is rather
    // than assuming `.git` sits beside Cargo.toml.
    if let Some(git_dir) = git(&["rev-parse", "--git-dir"]) {
        for name in ["HEAD", "index", "refs", "packed-refs"] {
            println!("cargo:rerun-if-changed={git_dir}/{name}");
        }
    }
    for path in ["src", "ontology", "Cargo.toml"] {
        println!("cargo:rerun-if-changed={path}");
    }
}
