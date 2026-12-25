//! `ontosys clean`: outside a git repository there is nothing it may clean,
//! and it says so without touching anything.

use std::fs;
use std::process::Command;

#[test]
fn outside_a_git_repository_clean_refuses() {
    let dir = std::env::temp_dir().join(format!("ontosys-clean-{}", std::process::id()));
    fs::create_dir_all(dir.join(".ontosys/cache")).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("clean").current_dir(&dir).output().unwrap();
    let said = format!("{}{}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
    assert!(!out.status.success() && said.contains("Not a git repository"), "{said}");
    assert!(dir.join(".ontosys/cache").is_dir(), "nothing was removed");
    fs::remove_dir_all(&dir).unwrap();
}
