//! The only place narratives runs git: a reader of the committed state.
//!
//! Reading must never change the repository it reads: people may have
//! uncommitted, staged or untracked work there. So only four read-only
//! commands run (`rev-parse`, `ls-tree`, `cat-file --batch`, `rev-list`),
//! each with `--no-optional-locks` and no fsmonitor, without fetching, without
//! prompting, and with no environment variable able to point git elsewhere.

use anyhow::{bail, ensure, Context};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

/// Variables that would make git read another repository, index or object
/// store than the one given.
const REDIRECTS: [&str; 5] = ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"];

/// A read-only view of one repository's committed state.
pub(crate) struct Git {
    root: PathBuf,
}

/// One entry of a commit's tree, as `ls-tree -r -l` lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeEntry {
    /// The git mode: `100644`, `100755`, `120000` (a symlink), `160000` (a gitlink).
    pub mode: String,
    pub oid: String,
    /// The blob's size in bytes; 0 for a gitlink.
    pub size: u64,
    /// The path from the repository root; bytes that are not UTF-8 are replaced.
    pub path: String,
}

impl Git {
    pub fn open(repo: &Path) -> Git {
        Git { root: repo.to_path_buf() }
    }

    /// git with this reader's flags and environment, run in the repository,
    /// with no input.
    pub(crate) fn cmd(&self, args: &[&str]) -> Command {
        let mut c = Command::new("git");
        c.args(["--no-optional-locks", "-c", "core.fsmonitor=false", "-C"]).arg(&self.root).args(args);
        for var in REDIRECTS {
            c.env_remove(var);
        }
        c.env("GIT_NO_LAZY_FETCH", "1").env("GIT_TERMINAL_PROMPT", "0").env("GIT_NO_REPLACE_OBJECTS", "1");
        c.stdin(Stdio::null());
        c
    }

    /// Runs git; a non-zero exit is an error carrying git's stderr.
    fn run(&self, args: &[&str]) -> anyhow::Result<Output> {
        let out = self.cmd(args).output().with_context(|| format!("running git {}", args.join(" ")))?;
        if !out.status.success() {
            bail!("git {} failed ({}): {}", args.join(" "), out.status, String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(out)
    }

    /// HEAD's commit; None when HEAD is unborn (no commit yet).
    pub fn head(&self) -> anyhow::Result<Option<String>> {
        let args = ["rev-parse", "--verify", "-q", "HEAD^{commit}"];
        let out = self.cmd(&args).output().context("running git rev-parse")?;
        if out.status.success() {
            return Ok(Some(String::from_utf8(out.stdout)?.trim().to_string()));
        }
        // -q: a HEAD that names no commit exits 1 and prints nothing; any
        // other failure (no repository, no folder) exits otherwise.
        if out.status.code() == Some(1) && out.stdout.is_empty() && out.stderr.is_empty() {
            return Ok(None);
        }
        bail!("git {} failed ({}): {}", args.join(" "), out.status, String::from_utf8_lossy(&out.stderr).trim())
    }

    /// Every entry of the commit's tree, recursively (no tree entries).
    pub fn tree(&self, commit: &str) -> anyhow::Result<Vec<TreeEntry>> {
        parse_tree(&self.run(&["ls-tree", "-r", "-z", "-l", object_id(commit)?])?.stdout)
    }

    /// The bytes of each object, in the order asked, through one
    /// `cat-file --batch`; None for an object the repository does not hold
    /// (a partial clone's blob is never fetched).
    pub fn blobs(&self, oids: &[String]) -> anyhow::Result<Vec<Option<Vec<u8>>>> {
        if oids.is_empty() {
            return Ok(Vec::new());
        }
        for oid in oids {
            object_id(oid)?;
        }
        let mut child = self
            .cmd(&["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .context("running git cat-file --batch")?;
        // write on a thread while reading, so neither pipe can fill and stall
        let input = child.stdin.take().context("cat-file's input")?;
        let asked = oids.to_vec();
        let writer = std::thread::spawn(move || -> std::io::Result<()> {
            let mut w = BufWriter::new(input);
            for oid in asked {
                writeln!(w, "{oid}")?;
            }
            w.flush()
        });
        let mut errors = child.stderr.take().context("cat-file's errors")?;
        let stderr = std::thread::spawn(move || {
            let mut text = String::new();
            let _ = errors.read_to_string(&mut text);
            text
        });
        // read_batch owns the reader and drops it when it returns, so after a
        // failed read git's next write fails, git exits and the writer cannot
        // stay blocked
        let read = read_batch(BufReader::new(child.stdout.take().context("cat-file's output")?), oids);
        // once every answer is read, git has had every id: the writer's own
        // result adds nothing, and after a failed read the read's error says more
        let _ = writer.join();
        let status = child.wait().context("waiting for git cat-file")?;
        let stderr = stderr.join().unwrap_or_default();
        let blobs = read.with_context(|| format!("git cat-file --batch ({status}): {}", stderr.trim()))?;
        ensure!(status.success(), "git cat-file --batch failed ({status}): {}", stderr.trim());
        Ok(blobs)
    }

    /// The commits with no parent that `commit` reaches; in a shallow clone,
    /// its boundary commits.
    pub fn roots(&self, commit: &str) -> anyhow::Result<Vec<String>> {
        let out = self.run(&["rev-list", "--max-parents=0", object_id(commit)?])?;
        Ok(String::from_utf8(out.stdout)?.lines().map(str::to_string).collect())
    }

    /// Whether the repository is a shallow clone.
    pub fn is_shallow(&self) -> anyhow::Result<bool> {
        shallow_answer(&self.run(&["rev-parse", "--is-shallow-repository"])?.stdout)
    }
}

/// `rev-parse --is-shallow-repository`'s answer. A git too old to know the
/// option echoes it instead, which is an error, never a guess.
fn shallow_answer(out: &[u8]) -> anyhow::Result<bool> {
    match String::from_utf8_lossy(out).trim() {
        "true" => Ok(true),
        "false" => Ok(false),
        other => bail!("git rev-parse --is-shallow-repository printed {other:?}"),
    }
}

/// `ls-tree -r -z -l`'s records: `<mode> SP <type> SP <oid> SP+ <size> TAB
/// <path> NUL`, the size right-aligned and `-` for a gitlink.
fn parse_tree(out: &[u8]) -> anyhow::Result<Vec<TreeEntry>> {
    let mut entries = Vec::new();
    for record in out.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let tab = record.iter().position(|&b| b == b'\t').context("an ls-tree record without a tab")?;
        let meta = std::str::from_utf8(&record[..tab]).context("an ls-tree record that is not text")?;
        let [mode, _kind, oid, size] = meta.split_ascii_whitespace().collect::<Vec<_>>()[..] else {
            bail!("an ls-tree record of an unknown shape: {meta}");
        };
        entries.push(TreeEntry {
            mode: mode.to_string(),
            oid: oid.to_string(),
            size: if size == "-" { 0 } else { size.parse().with_context(|| format!("an ls-tree size: {size}"))? },
            path: String::from_utf8_lossy(&record[tab + 1..]).into_owned(),
        });
    }
    Ok(entries)
}

/// `id` when it is a full object id (40 or 64 hex digits), so nothing but an
/// object id (no option, no revision expression) ever reaches git.
fn object_id(id: &str) -> anyhow::Result<&str> {
    if matches!(id.len(), 40 | 64) && id.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(id)
    } else {
        bail!("not a full object id: {id:?}")
    }
}

/// cat-file's answers, one per id asked, in order: `<oid> <type> <size>\n`,
/// the bytes and `\n`; or `<oid> missing\n`.
fn read_batch(mut rd: impl BufRead, oids: &[String]) -> anyhow::Result<Vec<Option<Vec<u8>>>> {
    let mut blobs = Vec::with_capacity(oids.len());
    let mut header = Vec::new();
    for oid in oids {
        header.clear();
        rd.read_until(b'\n', &mut header)?;
        let line = std::str::from_utf8(&header).context("a cat-file header that is not text")?;
        let Some(line) = line.strip_suffix('\n') else {
            bail!("cat-file stopped before answering {oid}");
        };
        match line.split(' ').collect::<Vec<_>>()[..] {
            // `ambiguous` cannot happen for a full id; if it does, the object
            // is not one this reader can name, so it is as good as missing
            [got, "missing" | "ambiguous"] if got == oid => blobs.push(None),
            [got, _kind, size] if got.eq_ignore_ascii_case(oid) => {
                let size: usize = size.parse().with_context(|| format!("a cat-file size: {size}"))?;
                let mut bytes = vec![0; size];
                rd.read_exact(&mut bytes)?;
                let mut end = [0; 1];
                rd.read_exact(&mut end)?;
                if end != *b"\n" {
                    bail!("cat-file's answer for {oid} does not end its bytes with a newline");
                }
                blobs.push(Some(bytes));
            }
            _ => bail!("cat-file answered {line:?} when asked for {oid}"),
        }
    }
    Ok(blobs)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::time::SystemTime;

    /// A repository in a fresh folder under the system's temp folder, removed
    /// when dropped; it reads as the folder's path.
    struct Repo(tempfile::TempDir);

    impl std::ops::Deref for Repo {
        type Target = Path;
        fn deref(&self) -> &Path {
            self.0.path()
        }
    }

    /// git for the test fixtures, at a fixed date, untouched by the caller's
    /// environment and hooks.
    fn git_in(dir: &Path, args: &[&str]) {
        let mut c = std::process::Command::new("git");
        c.arg("-C").arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@localhost", "-c", "commit.gpgsign=false"])
            .args(args)
            .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z");
        for var in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"] {
            c.env_remove(var);
        }
        let out = c.output().unwrap();
        assert!(out.status.success(), "git {args:?}: {}", String::from_utf8_lossy(&out.stderr));
    }

    fn init() -> Repo {
        let r = Repo(tempfile::Builder::new().prefix("ontosys-git-").tempdir_in(std::env::temp_dir()).unwrap());
        git_in(&r, &["init", "-q"]);
        git_in(&r, &["config", "maintenance.auto", "false"]);
        git_in(&r, &["config", "gc.auto", "0"]);
        r
    }

    fn commit(r: &Path) {
        git_in(r, &["add", "-A"]);
        git_in(r, &["commit", "-q", "--no-verify", "-m", "fixture"]);
    }

    /// A repository holding these files in one commit.
    fn repo(files: &[(&str, &str)]) -> Repo {
        let r = init();
        for (path, text) in files {
            std::fs::write(r.join(path), text).unwrap();
        }
        commit(&r);
        r
    }

    /// Every path under `dir`, folders included, with its length and mtime.
    fn snapshot(dir: &Path) -> BTreeMap<PathBuf, (u64, SystemTime)> {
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

    #[test]
    fn reads_head_tree_and_blobs_of_the_commit_not_the_working_tree() {
        let r = repo(&[("a.rs", "// one\n")]);
        std::fs::write(r.join("a.rs"), "// edited\n").unwrap();
        let g = Git::open(&r);
        let head = g.head().unwrap().unwrap();
        let tree = g.tree(&head).unwrap();
        assert_eq!(tree.iter().map(|e| e.path.as_str()).collect::<Vec<_>>(), ["a.rs"]);
        assert_eq!(g.blobs(&[tree[0].oid.clone()]).unwrap()[0].as_deref(), Some(&b"// one\n"[..]));
    }

    /// A commit can start git's auto-maintenance in the background, which
    /// takes and drops `objects/maintenance.lock` while a test looks at
    /// `.git`. A fixture repository turns it off, so only what is read can
    /// change there.
    #[test]
    fn a_fixture_repository_starts_no_background_maintenance() {
        let r = init();
        let get = |key: &str| {
            let out = std::process::Command::new("git").arg("-C").arg(&*r).args(["config", "--get", key]).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        assert_eq!(get("maintenance.auto"), "false");
        assert_eq!(get("gc.auto"), "0");
    }

    #[test]
    fn reading_changes_nothing_in_git() {
        let r = repo(&[("a.rs", "// one\n")]);
        let before = snapshot(&r.join(".git"));
        let g = Git::open(&r);
        let head = g.head().unwrap().unwrap();
        let tree = g.tree(&head).unwrap();
        g.blobs(&tree.iter().map(|e| e.oid.clone()).collect::<Vec<_>>()).unwrap();
        g.roots(&head).unwrap();
        g.is_shallow().unwrap();
        assert_eq!(snapshot(&r.join(".git")), before);
    }

    #[test]
    fn environment_cannot_redirect_and_missing_blobs_are_counted() {
        let r = repo(&[("a.rs", "// one\n")]);
        let g = Git::open(&r);
        let c = g.cmd(&["rev-parse", "HEAD"]);
        for var in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE", "GIT_OBJECT_DIRECTORY", "GIT_ALTERNATE_OBJECT_DIRECTORIES"] {
            assert!(c.get_envs().any(|(k, v)| k == var && v.is_none()), "{var} is not removed");
        }
        for (var, val) in [("GIT_NO_LAZY_FETCH", "1"), ("GIT_TERMINAL_PROMPT", "0"), ("GIT_NO_REPLACE_OBJECTS", "1")] {
            assert!(c.get_envs().any(|(k, v)| k == var && v == Some(std::ffi::OsStr::new(val))), "{var}");
        }
        let args: Vec<String> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        assert!(args.iter().any(|a| a == "--no-optional-locks") && args.iter().any(|a| a == "core.fsmonitor=false"), "{args:?}");
        assert_eq!(g.blobs(&["0".repeat(40)]).unwrap(), vec![None]);
    }

    #[test]
    fn blobs_come_back_in_the_order_asked() {
        let r = repo(&[("a.rs", "// a\n"), ("b.rs", "// b\n")]);
        let g = Git::open(&r);
        let tree = g.tree(&g.head().unwrap().unwrap()).unwrap();
        let (a, b) = (tree[0].oid.clone(), tree[1].oid.clone());
        let got = g.blobs(&[b.clone(), "0".repeat(40), a.clone(), b]).unwrap();
        assert_eq!(got, [Some(b"// b\n".to_vec()), None, Some(b"// a\n".to_vec()), Some(b"// b\n".to_vec())]);
    }

    #[test]
    fn an_unborn_head_has_no_commit() {
        let r = std::env::temp_dir().join(format!("ontosys-git-unborn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&r);
        std::fs::create_dir_all(&r).unwrap();
        assert!(std::process::Command::new("git").args(["init", "-q"]).current_dir(&r).status().unwrap().success());
        assert_eq!(Git::open(&r).head().unwrap(), None);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn a_gitlink_is_listed_with_its_mode() {
        let r = init();
        git_in(&r, &["update-index", "--add", "--cacheinfo", &format!("160000,{},vendor/lib", "1".repeat(40))]);
        std::fs::write(r.join("a.rs"), "// one\n").unwrap();
        // not `add -A`: vendor/lib has no folder, so -A would stage its removal
        git_in(&r, &["add", "a.rs"]);
        git_in(&r, &["commit", "-q", "--no-verify", "-m", "fixture"]);
        let g = Git::open(&r);
        let tree = g.tree(&g.head().unwrap().unwrap()).unwrap();
        let link = tree.iter().find(|e| e.path == "vendor/lib").expect("the gitlink is listed");
        assert_eq!((link.mode.as_str(), link.size, link.oid.as_str()), ("160000", 0, "1".repeat(40).as_str()));
        let file = tree.iter().find(|e| e.path == "a.rs").unwrap();
        assert_eq!((file.mode.as_str(), file.size), ("100644", 7));
    }

    #[test]
    fn a_folder_git_cannot_read_is_an_error_not_an_unborn_head() {
        let missing = std::env::temp_dir().join(format!("ontosys-git-no-such-folder-{}", std::process::id()));
        let err = Git::open(&missing).head().unwrap_err().to_string();
        assert!(!err.is_empty());
    }

    #[test]
    fn a_commit_git_does_not_hold_is_an_error_with_gits_words() {
        let r = repo(&[("a.rs", "// one\n")]);
        let err = Git::open(&r).tree(&"1".repeat(40)).unwrap_err().to_string();
        assert!(err.starts_with("git ls-tree") && err.contains("fatal"), "{err}");
    }

    #[test]
    fn no_ids_run_no_git_and_a_folder_git_cannot_enter_stops_the_batch() {
        let missing = std::env::temp_dir().join(format!("ontosys-git-no-such-folder-b-{}", std::process::id()));
        let g = Git::open(&missing);
        assert_eq!(g.blobs(&[]).unwrap(), Vec::<Option<Vec<u8>>>::new());
        let err = format!("{:#}", g.blobs(&["1".repeat(40)]).unwrap_err());
        assert!(err.contains("cat-file stopped before answering"), "{err}");
    }

    #[test]
    fn shallow_is_true_or_false_and_nothing_else() {
        assert!(shallow_answer(b"true\n").unwrap());
        assert!(!shallow_answer(b"false\n").unwrap());
        // what a git older than the option prints
        assert!(shallow_answer(b"--is-shallow-repository\n").is_err());
    }

    #[test]
    fn tree_records_are_parsed_or_refused() {
        let oid = "a".repeat(40);
        let ok = parse_tree(format!("100644 blob {oid}     12\tsrc/a b.rs\0160000 commit {oid}       -\tvendor\0").as_bytes()).unwrap();
        assert_eq!(ok.iter().map(|e| (e.mode.as_str(), e.size, e.path.as_str())).collect::<Vec<_>>(), [("100644", 12, "src/a b.rs"), ("160000", 0, "vendor")]);
        // a path that is not UTF-8 is kept, its bad byte replaced
        let mut latin1 = format!("100644 blob {oid} 1\tcaf").into_bytes();
        latin1.extend_from_slice(b"\xe9.md\0");
        assert_eq!(parse_tree(&latin1).unwrap()[0].path, "caf\u{fffd}.md");
        let err = |bytes: &[u8]| parse_tree(bytes).unwrap_err().to_string();
        assert_eq!(err(b"100644 blob x 1 no-tab\0"), "an ls-tree record without a tab");
        assert_eq!(err(b"100644 \xff x 1\ta\0"), "an ls-tree record that is not text");
        assert!(err(b"100644 blob x\ta\0").starts_with("an ls-tree record of an unknown shape"));
        assert_eq!(err(b"100644 blob x big\ta\0"), "an ls-tree size: big");
    }

    #[test]
    fn batch_answers_are_read_in_order_or_refused() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let ids = [a.clone(), b.clone()];
        let read = |bytes: &[u8], ids: &[String]| read_batch(bytes, ids);
        let answer = format!("{a} blob 2\nhi\n{b} ambiguous\n");
        assert_eq!(read(answer.as_bytes(), &ids).unwrap(), [Some(b"hi".to_vec()), None]);
        let err = |bytes: &[u8]| format!("{:#}", read(bytes, &ids[..1]).unwrap_err());
        assert_eq!(err(b""), format!("cat-file stopped before answering {a}"));
        assert_eq!(err(b"\xff\n"), "a cat-file header that is not text: invalid utf-8 sequence of 1 bytes from index 0");
        assert_eq!(err(format!("{b} blob 2\nhi\n").as_bytes()), format!("cat-file answered \"{b} blob 2\" when asked for {a}"));
        assert_eq!(err(format!("{a} blob two\n").as_bytes()), "a cat-file size: two: invalid digit found in string");
        assert_eq!(err(format!("{a} blob 2\nhi!").as_bytes()), format!("cat-file's answer for {a} does not end its bytes with a newline"));
        assert!(err(format!("{a} blob 5\nhi\n").as_bytes()).contains("fill whole buffer"));
    }

    #[test]
    fn an_object_id_that_is_not_hex_never_reaches_git() {
        let r = repo(&[("a.rs", "// one\n")]);
        let g = Git::open(&r);
        assert!(g.roots("--all").is_err());
        assert!(g.tree("HEAD").is_err());
        assert!(g.blobs(&["HEAD:a.rs".to_string()]).is_err());
    }
}
