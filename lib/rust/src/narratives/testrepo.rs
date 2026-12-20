//! Fixture repositories for the narratives tests: git at a fixed date,
//! untouched by the caller's environment, hooks and background maintenance.

use super::git::is_git_variable;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// A repository in a fresh folder under the system's temp folder, removed
/// when dropped; it reads as the folder's path.
pub(crate) struct Repo(pub(crate) tempfile::TempDir);

impl std::ops::Deref for Repo {
    type Target = Path;
    fn deref(&self) -> &Path {
        self.0.path()
    }
}

/// git for the test fixtures, at a fixed date, untouched by the caller's
/// environment and hooks.
pub(crate) fn git_in(dir: &Path, args: &[&str]) {
    let mut c = std::process::Command::new("git");
    for (k, _) in std::env::vars_os().filter(|(k, _)| is_git_variable(k)) {
        c.env_remove(k);
    }
    c.arg("-C").arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@localhost", "-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z");
    let out = c.output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
}

pub(crate) fn init() -> Repo {
    let r = Repo(tempfile::Builder::new().prefix("ontosys-git-").tempdir_in(std::env::temp_dir()).unwrap());
    git_in(&r, &["init", "-q", "-b", "main"]);
    git_in(&r, &["config", "maintenance.auto", "false"]);
    git_in(&r, &["config", "gc.auto", "0"]);
    r
}

pub(crate) fn commit(r: &Path) {
    git_in(r, &["add", "-A"]);
    git_in(r, &["commit", "-q", "--no-verify", "-m", "fixture"]);
}

/// A repository holding these files in one commit.
pub(crate) fn repo(files: &[(&str, &str)]) -> Repo {
    let r = init();
    for (path, text) in files {
        std::fs::write(r.join(path), text).unwrap();
    }
    commit(&r);
    r
}

/// Every path under `dir`, folders included, with its length and mtime.
pub(crate) fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (u64, SystemTime)> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<PathBuf, (u64, SystemTime)>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let m = std::fs::symlink_metadata(&p).unwrap();
            out.insert(p.strip_prefix(root).unwrap().to_path_buf(), (m.len(), m.modified().unwrap()));
            if m.is_dir() {
                walk(root, &p, out);
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// git's answer, trimmed, for the test fixtures.
pub(crate) fn out_of(dir: &Path, args: &[&str]) -> String {
    let mut c = std::process::Command::new("git");
    for (k, _) in std::env::vars_os().filter(|(k, _)| is_git_variable(k)) {
        c.env_remove(k);
    }
    let out = c.arg("-C").arg(dir).args(args).output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A partial clone of `src` with this filter, nothing checked out.
pub(crate) fn partial_clone(src: &Path, filter: &str) -> Repo {
    clone_of(src, &["--no-checkout", &format!("--filter={filter}")])
}

/// git's output for these arguments and this input, for the test fixtures.
pub(crate) fn git_stdin(dir: &Path, args: &[&str], input: &str) -> String {
    use std::io::Write;
    let mut c = std::process::Command::new("git");
    for (k, _) in std::env::vars_os().filter(|(k, _)| is_git_variable(k)) {
        c.env_remove(k);
    }
    let mut child = c.arg("-C").arg(dir).args(args).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

/// A clone of `src` through `file://` with these options (`--depth 1`, a
/// filter), with background maintenance off.
pub(crate) fn clone_of(src: &Path, options: &[&str]) -> Repo {
    let dst = Repo(tempfile::Builder::new().prefix("ontosys-git-clone-").tempdir_in(std::env::temp_dir()).unwrap());
    git_in(src, &["config", "uploadpack.allowFilter", "true"]);
    let url = format!("file://{}", src.display());
    git_in(&dst, &[&["clone", "-q"][..], options, &[&url, "."]].concat());
    git_in(&dst, &["config", "maintenance.auto", "false"]);
    git_in(&dst, &["config", "gc.auto", "0"]);
    dst
}

/// A commit object written as these bytes, for headers git's commands do
/// not write (a signature); its id.
pub(crate) fn raw_commit(r: &Path, bytes: &str) -> String {
    git_stdin(r, &["hash-object", "-t", "commit", "-w", "--stdin"], bytes)
}

/// A repository with every kind of ref, the excluded ones included:
/// (the repository, main's two commits, feat's commit).
pub(crate) fn refs_fixture() -> (Repo, [String; 2], String) {
    let r = repo(&[("a.txt", "a\n")]);
    std::fs::write(r.join("b.txt"), "b\n").unwrap();
    commit(&r);
    let main = [out_of(&r, &["rev-parse", "HEAD~1"]), out_of(&r, &["rev-parse", "HEAD"])];
    git_in(&r, &["checkout", "-q", "-b", "feat"]);
    std::fs::write(r.join("c.txt"), "c\n").unwrap();
    commit(&r);
    let feat = out_of(&r, &["rev-parse", "HEAD"]);
    git_in(&r, &["checkout", "-q", "main"]);
    git_in(&r, &["update-ref", "refs/remotes/origin/main", &main[1]]);
    git_in(&r, &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"]);
    git_in(&r, &["tag", "l", &main[0]]);
    git_in(&r, &["tag", "-a", "a", "-m", "Release a.", &main[1]]);
    git_in(&r, &["notes", "add", "-m", "A note.", &main[0]]);
    for name in ["refs/original/refs/heads/main", "refs/stash", &format!("refs/replace/{}", main[0]), "refs/bisect/bad", "refs/prefetch/remotes/origin/main"] {
        git_in(&r, &["update-ref", name, &feat]);
    }
    (r, main, feat)
}

/// A chain of three commits: (the repository, the ids from the first).
pub(crate) fn chain() -> (Repo, Vec<String>) {
    let r = repo(&[("a.txt", "1\n")]);
    for n in 2..=3 {
        std::fs::write(r.join("a.txt"), format!("{n}\n")).unwrap();
        commit(&r);
    }
    let ids = (0..3).rev().map(|n| out_of(&r, &["rev-parse", &format!("HEAD~{n}")])).collect();
    (r, ids)
}

/// Commits that change paths every way `log --name-status` lists them:
/// (the repository, the six commits from the first). The root adds a.txt,
/// x, gone.txt, d/e/f.txt and d/kept.txt; the second changes a.txt and
/// d/e/f.txt and makes x executable; the third deletes gone.txt and turns
/// x into a folder x/y; the fourth adds a gitlink sub, the fifth changes
/// it; the sixth changes nothing.
pub(crate) fn changes() -> (Repo, Vec<String>) {
    use std::os::unix::fs::PermissionsExt;
    let r = init();
    let write = |path: &str, text: &str| {
        let p = r.join(path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    };
    for (path, text) in [("a.txt", "a\n"), ("x", "x\n"), ("gone.txt", "g\n"), ("d/e/f.txt", "f\n"), ("d/kept.txt", "k\n")] {
        write(path, text);
    }
    commit(&r);
    write("a.txt", "a2\n");
    write("d/e/f.txt", "f2\n");
    std::fs::set_permissions(r.join("x"), std::fs::Permissions::from_mode(0o755)).unwrap();
    commit(&r);
    std::fs::remove_file(r.join("gone.txt")).unwrap();
    std::fs::remove_file(r.join("x")).unwrap();
    write("x/y", "y\n");
    commit(&r);
    for (message, id) in [("Add a gitlink.", "01".repeat(20)), ("Change it.", "23".repeat(20))] {
        git_in(&r, &["update-index", "--add", "--cacheinfo", &format!("160000,{id},sub")]);
        git_in(&r, &["commit", "-q", "-m", message]);
    }
    git_in(&r, &["commit", "-q", "--allow-empty", "-m", "Nothing."]);
    let ids = (0..6).rev().map(|n| out_of(&r, &["rev-parse", &format!("HEAD~{n}")])).collect();
    (r, ids)
}

/// main: A, then C; feat (from A): F1, F2; then M merges feat into main.
/// (the repository, [A, F1, F2, C, M]).
pub(crate) fn merged() -> (Repo, [String; 5]) {
    let r = repo(&[("a.txt", "a\n")]);
    let a = out_of(&r, &["rev-parse", "HEAD"]);
    git_in(&r, &["checkout", "-q", "-b", "feat"]);
    for (f, text) in [("f1.txt", "1\n"), ("f2.txt", "2\n")] {
        std::fs::write(r.join(f), text).unwrap();
        commit(&r);
    }
    let (f1, f2) = (out_of(&r, &["rev-parse", "HEAD~1"]), out_of(&r, &["rev-parse", "HEAD"]));
    git_in(&r, &["checkout", "-q", "main"]);
    std::fs::write(r.join("c.txt"), "c\n").unwrap();
    commit(&r);
    let c = out_of(&r, &["rev-parse", "HEAD"]);
    git_in(&r, &["merge", "-q", "--no-ff", "feat", "-m", "Merge pull request #7 from ann/feat\n\nFeat title"]);
    let m = out_of(&r, &["rev-parse", "HEAD"]);
    (r, [a, f1, f2, c, m])
}

/// git's output for these arguments and these bytes on its input.
pub(crate) fn git_stdin_bytes(dir: &Path, args: &[&str], input: &[u8]) -> String {
    use std::io::Write;
    let mut child = std::process::Command::new("git").arg("-C").arg(dir).args(args).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(input).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}
