//! The only place narratives runs git: a reader of the committed state.
//!
//! Reading must never change the repository it reads: people may have
//! uncommitted, staged or untracked work there. So only seven read-only
//! commands run ([`Sub`]: `rev-parse`, `rev-list`, `cat-file --batch`, in a
//! partial clone `cat-file --batch-check --batch-all-objects`,
//! `for-each-ref`, `log` and `notes list`), each with `--no-optional-locks`,
//! no fsmonitor and no transport, without fetching, without prompting, and
//! with no inherited `GIT_*` variable able to point git elsewhere. Trailers
//! are read with git's default comment character and separator, whatever
//! the repository configures. Revisions
//! reach git only as full object ids. In a partial clone only the objects it
//! holds are asked for.

use anyhow::{bail, ensure, Context};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::ffi::{OsStr, OsString};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::OnceLock;

/// A read-only view of one repository's committed state.
pub(crate) struct Git {
    root: PathBuf,
    /// The environment git runs in: the caller's, without its `GIT_*` variables.
    env: Vec<(OsString, OsString)>,
    /// In a partial clone, the ids of the objects it holds; None otherwise.
    held: OnceLock<Option<HashSet<String>>>,
}

/// The git commands this reader runs, and no other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sub {
    /// HEAD's commit, whether the clone is shallow, where the git folder's files are.
    RevParse,
    /// The commits a commit reaches that have no parent.
    RevList,
    /// Objects' kinds and bytes.
    CatFile,
    /// The ids of every object the repository holds (a partial clone only).
    HeldObjects,
    /// The refs and the objects they name.
    ForEachRef,
    /// Commits' messages, identities, dates, trailers and changed paths.
    Log,
    /// The notes a notes ref holds (`notes --ref=<ref> list`).
    NotesList,
}

impl Sub {
    #[cfg(test)]
    pub(crate) const ALL: [Sub; 7] = [Sub::RevParse, Sub::RevList, Sub::CatFile, Sub::HeldObjects, Sub::ForEachRef, Sub::Log, Sub::NotesList];

    /// The subcommand and its fixed options.
    pub(crate) fn args(self) -> &'static [&'static str] {
        match self {
            Sub::RevParse => &["rev-parse"],
            Sub::RevList => &["rev-list"],
            Sub::CatFile => &["cat-file", "--batch"],
            Sub::HeldObjects => &["cat-file", "--batch-check=%(objectname)", "--batch-all-objects", "--unordered"],
            Sub::ForEachRef => &["for-each-ref"],
            Sub::Log => &["log"],
            Sub::NotesList => &["notes"],
        }
    }
}

/// One entry of a commit's tree: a file, a symlink, a gitlink, or a tree the
/// repository does not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TreeEntry {
    /// The git mode: `100644`, `100755`, `120000` (a symlink), `160000` (a
    /// gitlink), or `040000` for a tree not held, none of whose entries can be read.
    pub mode: String,
    pub oid: String,
    /// The path from the repository root; bytes that are not UTF-8 are replaced.
    pub path: String,
}

/// An object's kind (`blob`, `tree`, `commit`, `tag`) and bytes.
pub(crate) type Object = (String, Vec<u8>);

/// A tag ref as `for-each-ref` reads it: the kind of object it names and,
/// for a tag object, its tagger's name and address and its whole message
/// (`%(contents)`, a signature included).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TagRef {
    pub name: String,
    pub kind: String,
    pub tagger: (String, String),
    pub contents: Vec<u8>,
}

/// One ref narratives read: its name, the object it names and that object's
/// kind (`commit`, `tag`, `tree` or `blob`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RefEntry {
    pub name: String,
    pub oid: String,
    pub kind: String,
}

/// The refs narratives read: local and remote branches, tags, and notes
/// (for their text only). Backups, stashes, replacements, prefetches and
/// bisection refs are not among them.
const REF_PATTERNS: [&str; 4] = ["refs/heads", "refs/remotes", "refs/tags", "refs/notes"];

/// An interactive `cat-file --batch`: one object asked, one answered, in
/// turn, so a walk can ask for what the last answer named.
pub(crate) struct Session<'g> {
    /// In a partial clone, the objects it holds; only those are asked for.
    held: Option<&'g HashSet<String>>,
    child: std::process::Child,
    /// Closed before the child is waited for, so git sees the end of its input.
    input: Option<BufWriter<std::process::ChildStdin>>,
    output: BufReader<std::process::ChildStdout>,
}

impl Session<'_> {
    /// The object's kind and bytes; None when the repository does not hold it.
    pub fn get(&mut self, oid: &str) -> anyhow::Result<Option<Object>> {
        let oid = object_id(oid)?;
        if self.held.is_some_and(|h| !h.contains(&oid.to_ascii_lowercase())) {
            return Ok(None);
        }
        let input = self.input.as_mut().context("the cat-file session is closed")?;
        writeln!(input, "{oid}")?;
        input.flush()?;
        Ok(read_batch(&mut self.output, &[oid.to_string()])?.pop().flatten())
    }
}

impl Drop for Session<'_> {
    fn drop(&mut self) {
        drop(self.input.take());
        let _ = self.child.wait();
    }
}

/// Whether a variable is one of git's own (`GIT_*`, in any case: Windows
/// reads names without case).
pub(crate) fn is_git_variable(name: &OsStr) -> bool {
    name.to_string_lossy().to_ascii_uppercase().starts_with("GIT_")
}

impl Git {
    pub fn open(repo: &Path) -> Git {
        Git::open_with(repo, std::env::vars_os())
    }

    /// The reader of `repo`, git running in `env` without its `GIT_*` variables.
    pub(crate) fn open_with(repo: &Path, env: impl IntoIterator<Item = (OsString, OsString)>) -> Git {
        let env = env.into_iter().filter(|(k, _)| !is_git_variable(k)).collect();
        Git { root: repo.to_path_buf(), env, held: OnceLock::new() }
    }

    /// git with this reader's flags and environment, run in the repository,
    /// with no input.
    pub(crate) fn cmd(&self, sub: Sub, args: &[&str]) -> Command {
        let mut c = Command::new("git");
        c.args(["--no-optional-locks", "-c", "core.fsmonitor=false", "-c", "protocol.allow=never", "-c", "core.commentChar=#", "-c", "trailer.separators=:", "-C"]).arg(&self.root);
        c.args(sub.args()).args(args);
        c.env_clear().envs(self.env.iter().map(|(k, v)| (k, v)));
        c.env("GIT_NO_LAZY_FETCH", "1").env("GIT_TERMINAL_PROMPT", "0").env("GIT_NO_REPLACE_OBJECTS", "1");
        c.stdin(Stdio::null());
        c
    }

    /// Runs git; a non-zero exit is an error carrying git's stderr.
    fn run(&self, sub: Sub, args: &[&str]) -> anyhow::Result<Output> {
        let out = self.cmd(sub, args).output().with_context(|| format!("running git {}", line(sub, args)))?;
        succeeded(sub, args, out)
    }

    /// Runs git with `input` on its stdin, written while its output is read.
    fn run_stdin(&self, sub: Sub, args: &[&str], input: String) -> anyhow::Result<Output> {
        let mut child = self.cmd(sub, args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().with_context(|| format!("running git {}", line(sub, args)))?;
        let mut stdin = child.stdin.take().context("git's input")?;
        let writer = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
        let out = child.wait_with_output().with_context(|| format!("waiting for git {}", line(sub, args)))?;
        // a git that stops early closes its input; its exit says more
        let _ = writer.join();
        succeeded(sub, args, out)
    }

    /// HEAD's commit; None when HEAD is unborn (no commit yet).
    pub fn head(&self) -> anyhow::Result<Option<String>> {
        let args = ["--verify", "-q", "HEAD^{commit}"];
        let out = self.cmd(Sub::RevParse, &args).output().context("running git rev-parse")?;
        if out.status.success() {
            return Ok(Some(String::from_utf8(out.stdout)?.trim().to_string()));
        }
        // -q: a HEAD that names no commit exits 1 and prints nothing; any
        // other failure (no repository, no folder) exits otherwise.
        if out.status.code() == Some(1) && out.stdout.is_empty() && out.stderr.is_empty() {
            return Ok(None);
        }
        bail!("git rev-parse {} failed ({}): {}", args.join(" "), out.status, String::from_utf8_lossy(&out.stderr).trim())
    }

    /// Every file of the commit's tree, recursively, in git's order (by path
    /// bytes): its mode, id and path. A tree the repository does not hold (a
    /// partial clone's) is listed itself, for nothing under it can be read;
    /// it is never fetched.
    pub fn tree(&self, commit: &str) -> anyhow::Result<Vec<TreeEntry>> {
        let commit = object_id(commit)?;
        let Some((kind, bytes)) = self.objects(&[commit.to_string()])?.pop().flatten() else {
            bail!("the repository holds no commit {commit}");
        };
        ensure!(kind == "commit", "{commit} is a {kind}, not a commit");
        let width = commit.len() / 2;
        // (the bytes git orders by, the entry); a tree not held orders as a folder
        let mut out: Vec<(Vec<u8>, TreeEntry)> = Vec::new();
        let mut level: Vec<(String, Vec<u8>)> = vec![(commit_tree(&bytes)?, Vec::new())];
        while !level.is_empty() {
            let got = self.objects(&level.iter().map(|(oid, _)| oid.clone()).collect::<Vec<_>>())?;
            let mut next = Vec::new();
            for ((oid, path), object) in level.into_iter().zip(got) {
                match object {
                    Some((kind, bytes)) if kind == "tree" => {
                        for (mode, name, id) in parse_tree(&bytes, width)? {
                            let full = if path.is_empty() { name } else { [&path[..], b"/", &name].concat() };
                            if mode == "040000" {
                                next.push((id, full));
                            } else {
                                let entry = TreeEntry { mode, oid: id, path: String::from_utf8_lossy(&full).into_owned() };
                                out.push((full, entry));
                            }
                        }
                    }
                    Some((kind, _)) => bail!("{oid} at {:?} is a {kind}, not a tree", String::from_utf8_lossy(&path)),
                    None => {
                        let entry = TreeEntry { mode: "040000".to_string(), oid, path: String::from_utf8_lossy(&path).into_owned() };
                        out.push(([&path[..], b"/"].concat(), entry));
                    }
                }
            }
            level = next;
        }
        out.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(out.into_iter().map(|(_, e)| e).collect())
    }

    /// The bytes of each object, in the order asked; None for an object the
    /// repository does not hold (a partial clone's blob is never fetched).
    pub fn blobs(&self, oids: &[String]) -> anyhow::Result<Vec<Option<Vec<u8>>>> {
        Ok(self.objects(oids)?.into_iter().map(|o| o.map(|(_, bytes)| bytes)).collect())
    }

    /// Each object asked, in order, or None for one the repository does not
    /// hold. In a partial clone git is asked only for what it holds.
    pub(crate) fn objects(&self, oids: &[String]) -> anyhow::Result<Vec<Option<Object>>> {
        if oids.is_empty() {
            return Ok(Vec::new());
        }
        for oid in oids {
            object_id(oid)?;
        }
        let held = self.held()?;
        let holds = |oid: &String| held.is_none_or(|h| h.contains(&oid.to_ascii_lowercase()));
        let mut got = self.batch(&oids.iter().filter(|o| holds(o)).cloned().collect::<Vec<_>>())?.into_iter();
        Ok(oids.iter().map(|oid| if holds(oid) { got.next().flatten() } else { None }).collect())
    }

    /// In a partial clone, the ids of the objects it holds, listed once.
    fn held(&self) -> anyhow::Result<Option<&HashSet<String>>> {
        if let Some(held) = self.held.get() {
            return Ok(held.as_ref());
        }
        let held = if self.is_partial()? {
            let out = self.run(Sub::HeldObjects, &[])?;
            Some(String::from_utf8(out.stdout)?.lines().map(str::to_string).collect())
        } else {
            None
        };
        Ok(self.held.get_or_init(|| held).as_ref())
    }

    /// Whether the repository is a partial clone: a promisor pack in its
    /// object store, or `partialclone` in its config. Plain reads of the git
    /// folder's files; nothing is written.
    fn is_partial(&self) -> anyhow::Result<bool> {
        let out = self.run(Sub::RevParse, &["--git-path", "objects/pack", "--git-path", "config"])?;
        let (pack, config) = git_paths(&self.root, &String::from_utf8(out.stdout)?)?;
        let promisor = std::fs::read_dir(pack).is_ok_and(|d| d.flatten().any(|e| e.path().extension() == Some(OsStr::new("promisor"))));
        let configured = std::fs::read(config).is_ok_and(|b| String::from_utf8_lossy(&b).to_ascii_lowercase().contains("partialclone"));
        Ok(promisor || configured)
    }

    /// Each object asked, through one `cat-file --batch`, in order; None
    /// for one git does not hold.
    fn batch(&self, oids: &[String]) -> anyhow::Result<Vec<Option<Object>>> {
        if oids.is_empty() {
            return Ok(Vec::new());
        }
        let mut child = self
            .cmd(Sub::CatFile, &[])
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
        let objects = read.with_context(|| format!("git cat-file --batch ({status}): {}", stderr.trim()))?;
        ensure!(status.success(), "git cat-file --batch failed ({status}): {}", stderr.trim());
        Ok(objects)
    }

    /// The commits with no parent that `commit` reaches; in a shallow clone,
    /// its boundary commits.
    pub fn roots(&self, commit: &str) -> anyhow::Result<Vec<String>> {
        let out = self.run(Sub::RevList, &["--max-parents=0", object_id(commit)?])?;
        Ok(String::from_utf8(out.stdout)?.lines().map(str::to_string).collect())
    }

    /// Whether the repository is a shallow clone.
    pub fn is_shallow(&self) -> anyhow::Result<bool> {
        shallow_answer(&self.run(Sub::RevParse, &["--is-shallow-repository"])?.stdout)
    }

    /// The refs narratives read, by name; a symbolic ref is left out, for
    /// the ref it names is read itself.
    pub fn refs(&self) -> anyhow::Result<Vec<RefEntry>> {
        let args = [&["--format=%(objectname) %(objecttype) %(refname) %(symref)"][..], &REF_PATTERNS].concat();
        let mut refs = parse_refs(&String::from_utf8(self.run(Sub::ForEachRef, &args)?.stdout)?)?;
        refs.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(refs)
    }

    /// The commits a shallow clone holds without their parents: the ids in
    /// its `shallow` file, read as a plain file. Empty in a full clone.
    pub fn shallow_commits(&self) -> anyhow::Result<BTreeSet<String>> {
        let out = self.run(Sub::RevParse, &["--git-path", "shallow"])?;
        let path = self.root.join(String::from_utf8(out.stdout)?.trim_end_matches('\n'));
        let text = std::fs::read_to_string(path).unwrap_or_default();
        text.lines().map(|l| object_id(l).map(str::to_string)).collect()
    }

    /// An interactive `cat-file --batch` on this repository.
    pub fn session(&self) -> anyhow::Result<Session<'_>> {
        let held = self.held()?;
        let mut child = self.cmd(Sub::CatFile, &[]).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().context("running git cat-file --batch")?;
        let input = BufWriter::new(child.stdin.take().context("cat-file's input")?);
        let output = BufReader::new(child.stdout.take().context("cat-file's output")?);
        Ok(Session { held, child, input: Some(input), output })
    }

    /// How many commits the tips reach, by git's own walk.
    pub fn rev_count(&self, tips: &[String]) -> anyhow::Result<usize> {
        if tips.is_empty() {
            return Ok(0);
        }
        let out = self.run_stdin(Sub::RevList, &["--count", "--stdin"], id_lines(tips)?)?;
        Ok(String::from_utf8(out.stdout)?.trim().parse()?)
    }

    /// The commits `include` reaches that `exclude` does not (`exclude..include`).
    pub fn range(&self, include: &str, exclude: &str) -> anyhow::Result<Vec<String>> {
        let input = format!("{}\n^{}\n", object_id(include)?, object_id(exclude)?);
        let out = self.run_stdin(Sub::RevList, &["--stdin"], input)?;
        Ok(String::from_utf8(out.stdout)?.lines().map(str::to_string).collect())
    }

    /// `git log` over every commit the tips reach, each in `format`, with
    /// [`log_args`]' fixed options; with `name_status`, the paths each
    /// commit changed against its first parent.
    pub fn log(&self, format: &'static str, name_status: bool, tips: &[String]) -> anyhow::Result<Vec<u8>> {
        if tips.is_empty() {
            return Ok(Vec::new());
        }
        let args = log_args(format, name_status, None);
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(self.run_stdin(Sub::Log, &args, id_lines(tips)?)?.stdout)
    }

    /// `git log` over exactly these commits, each in `format`, their text in
    /// `encoding`: for commits that declare it, their bytes as written.
    pub fn log_verbatim(&self, format: &'static str, encoding: &str, ids: &[String]) -> anyhow::Result<Vec<u8>> {
        ensure!(!encoding.is_empty() && encoding.len() <= 40 && encoding.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b)), "not an encoding name: {encoding:?}");
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let args = log_args(format, false, Some(encoding));
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        Ok(self.run_stdin(Sub::Log, &args, id_lines(ids)?)?.stdout)
    }

    /// Each tag ref, by name, as `for-each-ref` reads it.
    pub fn tag_refs(&self) -> anyhow::Result<Vec<TagRef>> {
        let format = "--format=%(refname)%00%(objecttype)%00%(taggername)%00%(taggeremail)%00%(contents)%00";
        parse_tag_refs(&self.run(Sub::ForEachRef, &[format, "refs/tags"])?.stdout)
    }

    /// The notes of a notes ref: (the note's blob, the object it annotates).
    pub fn notes(&self, notes_ref: &str) -> anyhow::Result<Vec<(String, String)>> {
        ensure!(notes_ref.starts_with("refs/notes/") && !notes_ref.chars().any(|c| c.is_whitespace() || c.is_control()), "not a notes ref: {notes_ref:?}");
        let out = self.run(Sub::NotesList, &[&format!("--ref={notes_ref}"), "list"])?;
        String::from_utf8(out.stdout)?.lines().map(note_line).collect()
    }

    /// Each branch's, remote branch's and tag's name, and the commit it
    /// names by git's own peeling of tags (`%(*objectname)`); None for a
    /// tree or a blob.
    pub fn peeled_refs(&self) -> anyhow::Result<BTreeMap<String, Option<String>>> {
        let out = self.run(Sub::ForEachRef, &["--format=%(refname) %(objecttype) %(objectname) %(*objecttype) %(*objectname)", "refs/heads", "refs/remotes", "refs/tags"])?;
        String::from_utf8(out.stdout)?.lines().map(peeled_line).collect()
    }

}

/// A git command as one line, for messages.
fn line(sub: Sub, args: &[&str]) -> String {
    [sub.args(), args].concat().join(" ")
}

/// git's output when it exited zero; otherwise an error carrying its stderr.
fn succeeded(sub: Sub, args: &[&str], out: Output) -> anyhow::Result<Output> {
    if !out.status.success() {
        bail!("git {} failed ({}): {}", line(sub, args), out.status, String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(out)
}

/// The ids, one per line, each a full object id.
fn id_lines(ids: &[String]) -> anyhow::Result<String> {
    ids.iter().map(|id| object_id(id).map(|id| format!("{id}\n"))).collect()
}

/// `log`'s options: ids on stdin, NUL between commits, no colour, no
/// signature check, no mailmap, no notes, UTF-8 (or, `verbatim`, only the
/// commits given, in that encoding: git writes a commit that declares it as
/// written), raw dates, the format;
/// with `name_status`, every path a commit changed against its first parent
/// (a root's against nothing), gitlinks included whatever the repository
/// says to ignore, without renames, external diffs or text conversion.
/// None of them depends on the caller's configuration.
pub(crate) fn log_args(format: &str, name_status: bool, verbatim: Option<&str>) -> Vec<String> {
    let mut args: Vec<String> = ["--stdin", "-z", "--no-color", "--no-show-signature", "--no-use-mailmap", "--no-notes"].map(String::from).into();
    match verbatim {
        Some(encoding) => args.extend(["--no-walk=unsorted".to_string(), format!("--encoding={encoding}")]),
        None => args.push("--encoding=UTF-8".to_string()),
    }
    args.extend(["--date=raw".to_string(), format!("--format={format}")]);
    if name_status {
        args.extend(["--name-status", "--no-renames", "--no-relative", "--root", "--diff-merges=first-parent", "--no-ext-diff", "--no-textconv", "--ignore-submodules=none"].map(String::from));
    }
    args
}

/// `for-each-ref`'s lines, `<id> <kind> <name> <symbolic target>`; a
/// symbolic ref is left out.
fn parse_refs(text: &str) -> anyhow::Result<Vec<RefEntry>> {
    let mut refs = Vec::new();
    for line in text.lines() {
        let [oid, kind, name, symref] = line.splitn(4, ' ').collect::<Vec<_>>()[..] else { bail!("git for-each-ref printed {line:?}") };
        if symref.is_empty() {
            refs.push(RefEntry { name: name.to_string(), oid: object_id(oid)?.to_string(), kind: kind.to_string() });
        }
    }
    Ok(refs)
}

/// `for-each-ref`'s `<name> NUL <kind> NUL <tagger name> NUL <<address>>
/// NUL <contents> NUL LF` records.
fn parse_tag_refs(mut rest: &[u8]) -> anyhow::Result<Vec<TagRef>> {
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let mut out = Vec::new();
    while !rest.is_empty() {
        let [name, kind, tagger, address, contents, tail] = rest.splitn(6, |&b| b == 0).collect::<Vec<_>>()[..] else { bail!("git for-each-ref's tags end early") };
        let address = address.strip_prefix(b"<").and_then(|a| a.strip_suffix(b">")).unwrap_or(address);
        out.push(TagRef { name: text(name), kind: text(kind), tagger: (text(tagger), text(address)), contents: contents.to_vec() });
        rest = tail.strip_prefix(b"\n").context("git for-each-ref's tags end early")?;
    }
    Ok(out)
}

/// A `notes list` line, `<note blob> <annotated object>`.
fn note_line(line: &str) -> anyhow::Result<(String, String)> {
    match line.split(' ').collect::<Vec<_>>()[..] {
        [blob, object] => Ok((object_id(blob)?.to_string(), object_id(object)?.to_string())),
        _ => bail!("git notes list printed {line:?}"),
    }
}

/// A `for-each-ref` line `<name> <kind> <id> <peeled kind> <peeled id>`:
/// the name and the commit it names, if any.
fn peeled_line(line: &str) -> anyhow::Result<(String, Option<String>)> {
    match line.split(' ').collect::<Vec<_>>()[..] {
        [name, "commit", id, "", ""] | [name, "tag", _, "commit", id] => Ok((name.to_string(), Some(object_id(id)?.to_string()))),
        [name, _, _, _, _] => Ok((name.to_string(), None)),
        _ => bail!("git for-each-ref printed {line:?}"),
    }
}

/// `rev-parse --git-path <a> --git-path <b>`'s answer: two paths, each from
/// the repository's folder unless absolute.
fn git_paths(root: &Path, text: &str) -> anyhow::Result<(PathBuf, PathBuf)> {
    match text.lines().collect::<Vec<_>>()[..] {
        [a, b] => Ok((root.join(a), root.join(b))),
        _ => bail!("git rev-parse --git-path printed {text:?}"),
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

/// A commit object's tree: its first line, `tree <id>`.
fn commit_tree(bytes: &[u8]) -> anyhow::Result<String> {
    let line = bytes.split(|&b| b == b'\n').next().unwrap_or_default();
    let id = line.strip_prefix(b"tree ").context("a commit without its tree")?;
    Ok(object_id(&String::from_utf8_lossy(id))?.to_string())
}

/// A tree object's entries, `<mode> SP <name> NUL <id>` each, the id
/// `width` raw bytes: (the mode as `ls-tree` writes it, six digits; the
/// name; the id in hex).
pub(crate) fn parse_tree(bytes: &[u8], width: usize) -> anyhow::Result<Vec<(String, Vec<u8>, String)>> {
    let mut entries = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let space = rest.iter().position(|&b| b == b' ').context("a tree entry without a mode")?;
        let mode = &rest[..space];
        ensure!(!mode.is_empty() && mode.len() <= 6 && mode.iter().all(|b| (b'0'..=b'7').contains(b)), "a tree entry's mode: {:?}", String::from_utf8_lossy(mode));
        let nul = space + 1 + rest[space + 1..].iter().position(|&b| b == 0).context("a tree entry without the end of its name")?;
        let id = rest.get(nul + 1..nul + 1 + width).context("a tree entry cut short")?;
        let hex = id.iter().map(|b| format!("{b:02x}")).collect();
        entries.push((format!("{:0>6}", String::from_utf8_lossy(mode)), rest[space + 1..nul].to_vec(), hex));
        rest = &rest[nul + 1 + width..];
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
fn read_batch(mut rd: impl BufRead, oids: &[String]) -> anyhow::Result<Vec<Option<Object>>> {
    let mut objects = Vec::with_capacity(oids.len());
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
            [got, "missing" | "ambiguous"] if got == oid => objects.push(None),
            [got, kind, size] if got.eq_ignore_ascii_case(oid) => {
                let size: usize = size.parse().with_context(|| format!("a cat-file size: {size}"))?;
                let mut bytes = vec![0; size];
                rd.read_exact(&mut bytes)?;
                let mut end = [0; 1];
                rd.read_exact(&mut end)?;
                if end != *b"\n" {
                    bail!("cat-file's answer for {oid} does not end its bytes with a newline");
                }
                objects.push(Some((kind.to_string(), bytes)));
            }
            _ => bail!("cat-file answered {line:?} when asked for {oid}"),
        }
    }
    Ok(objects)
}

#[cfg(test)]
mod tests {
    use super::super::testrepo::*;
    use super::*;
    use std::path::Path;

    /// In a blobless clone the reader reads the blobs the clone holds and
    /// reports the others missing. It never fetches: nothing under `.git`
    /// changes.
    #[test]
    fn a_blobless_clone_reads_what_it_holds_and_fetches_nothing() {
        let src = repo(&[("a.rs", "// a\n"), ("b.rs", "// b\n")]);
        let dst = partial_clone(&src, "blob:none");
        let a = out_of(&src, &["rev-parse", "HEAD:a.rs"]);
        let b = out_of(&src, &["rev-parse", "HEAD:b.rs"]);
        // the fixture fetches a.rs; b.rs stays on the other side
        out_of(&dst, &["cat-file", "-p", &a]);
        let before = snapshot(&dst.join(".git"));
        for path in gits() {
            let g = Git::open_with(&dst, with_path(&path));
            let head = g.head().unwrap().unwrap();
            let tree = g.tree(&head).unwrap();
            assert_eq!(tree.iter().map(|e| (e.path.as_str(), e.oid.as_str())).collect::<Vec<_>>(), [("a.rs", a.as_str()), ("b.rs", b.as_str())]);
            assert_eq!(g.blobs(&[a.clone(), b.clone()]).unwrap(), [Some(b"// a\n".to_vec()), None], "git from {path:?}");
            g.roots(&head).unwrap();
            assert!(!g.is_shallow().unwrap());
            assert_eq!(snapshot(&dst.join(".git")), before, "nothing fetched, nothing written (git from {path:?})");
        }
    }

    /// In a treeless clone a tree the clone does not hold is listed itself,
    /// for nothing under it can be read, and is never fetched.
    #[test]
    fn a_treeless_clone_lists_the_trees_it_lacks_and_fetches_nothing() {
        let src = init();
        std::fs::create_dir(src.join("src")).unwrap();
        std::fs::write(src.join("src/a.rs"), "// a\n").unwrap();
        commit(&src);
        let dst = partial_clone(&src, "tree:0");
        let root = out_of(&src, &["rev-parse", "HEAD^{tree}"]);
        let before = snapshot(&dst.join(".git"));
        for path in gits() {
            let g = Git::open_with(&dst, with_path(&path));
            let tree = g.tree(&g.head().unwrap().unwrap()).unwrap();
            assert_eq!(tree, [TreeEntry { mode: "040000".to_string(), oid: root.clone(), path: String::new() }], "git from {path:?}");
            assert_eq!(snapshot(&dst.join(".git")), before, "nothing fetched, nothing written (git from {path:?})");
        }
    }

    /// The folders whose git the partial clone tests run: the one on PATH,
    /// and /usr/bin's (an older one on macOS) when there is one.
    fn gits() -> Vec<std::ffi::OsString> {
        let mut out = vec![std::env::var_os("PATH").unwrap_or_default()];
        if Path::new("/usr/bin/git").exists() {
            out.push("/usr/bin".into());
        }
        out
    }

    /// The caller's environment with this PATH.
    fn with_path(path: &std::ffi::OsStr) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
        std::env::vars_os().filter(|(k, _)| k != "PATH").chain([("PATH".into(), path.to_os_string())]).collect()
    }

    /// No inherited GIT_* variable reaches git: one that names another
    /// repository, namespace or configuration changes nothing read.
    #[test]
    fn every_inherited_git_variable_is_dropped() {
        let r = repo(&[("a.rs", "// one\n")]);
        let other = repo(&[("b.rs", "// two\n")]);
        let od = other.join(".git").into_os_string();
        let mut objects = od.clone();
        objects.push("/objects");
        let inherited: Vec<(std::ffi::OsString, std::ffi::OsString)> = [
            ("GIT_DIR", od.clone()),
            ("GIT_COMMON_DIR", od),
            ("GIT_OBJECT_DIRECTORY", objects),
            ("GIT_NAMESPACE", "elsewhere".into()),
            ("GIT_CONFIG_PARAMETERS", "'core.bare'='true'".into()),
            ("GIT_CONFIG_COUNT", "1".into()),
            ("GIT_CONFIG_KEY_0", "core.bare".into()),
            ("GIT_CONFIG_VALUE_0", "true".into()),
            ("Git_Replace_Ref_Base", "refs/elsewhere/".into()),
            ("ONTOSYS_KEPT", "1".into()),
        ]
        .into_iter()
        .map(|(k, v)| (k.into(), v))
        .chain(std::env::vars_os())
        .collect();
        let (clean, g) = (Git::open(&r), Git::open_with(&r, inherited));
        let head = g.head().unwrap().unwrap();
        assert_eq!(Some(&head), clean.head().unwrap().as_ref());
        let tree = g.tree(&head).unwrap();
        assert_eq!(tree, clean.tree(&head).unwrap());
        assert_eq!(g.blobs(&[tree[0].oid.clone()]).unwrap(), [Some(b"// one\n".to_vec())]);
        let c = g.cmd(Sub::RevParse, &["HEAD"]);
        let mut git_vars: Vec<String> = c.get_envs().map(|(k, _)| k.to_string_lossy().into_owned()).filter(|k| is_git_variable(k.as_ref())).collect();
        git_vars.sort();
        assert_eq!(git_vars, ["GIT_NO_LAZY_FETCH", "GIT_NO_REPLACE_OBJECTS", "GIT_TERMINAL_PROMPT"]);
        assert!(c.get_envs().any(|(k, v)| k == "ONTOSYS_KEPT" && v == Some(std::ffi::OsStr::new("1"))), "other variables are kept");
    }

    /// The reader runs seven git commands and no other, each named by its
    /// own variant, never by a free string, and none of them writes.
    #[test]
    fn the_closed_set_is_seven_read_only_commands() {
        let table: Vec<(Sub, &[&str])> = Sub::ALL.iter().map(|s| (*s, s.args())).collect();
        let want: [(Sub, &[&str]); 7] = [
            (Sub::RevParse, &["rev-parse"]),
            (Sub::RevList, &["rev-list"]),
            (Sub::CatFile, &["cat-file", "--batch"]),
            (Sub::HeldObjects, &["cat-file", "--batch-check=%(objectname)", "--batch-all-objects", "--unordered"]),
            (Sub::ForEachRef, &["for-each-ref"]),
            (Sub::Log, &["log"]),
            (Sub::NotesList, &["notes"]),
        ];
        assert_eq!(table, want);
        for s in Sub::ALL {
            assert!(!s.args().iter().any(|a| ["--write", "fetch", "gc", "update", "add", "-w"].contains(a)), "{s:?}");
        }
        let c = Git::open(Path::new("/r")).cmd(Sub::RevList, &["x"]);
        let args: Vec<String> = c.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
        let fixed = ["--no-optional-locks", "-c", "core.fsmonitor=false", "-c", "protocol.allow=never", "-c", "core.commentChar=#", "-c", "trailer.separators=:"];
        assert_eq!(args, [&fixed[..], &["-C", "/r", "rev-list", "x"]].concat(), "trailers are read as git reads them by default");
    }

    #[test]
    fn refs_leave_out_symbolic_backup_and_stash_refs() {
        let (r, main, feat) = refs_fixture();
        let refs = Git::open(&r).refs().unwrap();
        let names: Vec<&str> = refs.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["refs/heads/feat", "refs/heads/main", "refs/notes/commits", "refs/remotes/origin/main", "refs/tags/a", "refs/tags/l"]);
        let kind = |n: &str| refs.iter().find(|e| e.name == n).map(|e| (e.kind.as_str(), e.oid.clone())).unwrap();
        assert_eq!(kind("refs/tags/l"), ("commit", main[0].clone()));
        assert_eq!(kind("refs/heads/feat"), ("commit", feat));
        assert_eq!(kind("refs/tags/a").0, "tag");
    }

    #[test]
    fn a_ref_line_git_did_not_write_is_refused() {
        assert_eq!(parse_refs("").unwrap(), []);
        assert!(parse_refs("abc commit").is_err());
        assert!(parse_refs(&format!("{} commit refs/heads/x ", "z".repeat(40))).is_err());
    }

    #[test]
    fn a_session_answers_each_object_in_turn() {
        let r = repo(&[("a.txt", "a\n")]);
        let head = out_of(&r, &["rev-parse", "HEAD"]);
        let tree = out_of(&r, &["rev-parse", "HEAD^{tree}"]);
        let g = Git::open(&r);
        let mut s = g.session().unwrap();
        let first = s.get(&head).unwrap();
        assert_eq!(first.as_ref().map(|o| o.0.as_str()), Some("commit"));
        assert_eq!(s.get(&tree).unwrap().map(|o| o.0), Some("tree".to_string()));
        assert_eq!(s.get(&"0".repeat(40)).unwrap(), None);
        assert_eq!(s.get(&head).unwrap(), first, "the same bytes the second time");
        assert!(s.get("HEAD").is_err(), "only a full id reaches git");
    }

    #[test]
    fn a_session_in_a_partial_clone_asks_only_for_what_it_holds() {
        let src = repo(&[("a.rs", "// a\n")]);
        let dst = partial_clone(&src, "blob:none");
        let blob = out_of(&src, &["rev-parse", "HEAD:a.rs"]);
        let before = snapshot(&dst.join(".git"));
        let g = Git::open(&dst);
        let mut s = g.session().unwrap();
        assert_eq!(s.get(&blob).unwrap(), None);
        assert!(s.get(&g.head().unwrap().unwrap()).unwrap().is_some());
        drop(s);
        assert_eq!(snapshot(&dst.join(".git")), before, "nothing fetched");
    }

    #[test]
    fn many_tips_go_on_stdin() {
        let (r, ids) = chain();
        let lines: String = (0..3000).map(|n| format!("create refs/heads/b{n} {}\n", ids[n % 3])).collect();
        git_stdin(&r, &["update-ref", "--stdin"], &lines);
        let g = Git::open(&r);
        let tips: Vec<String> = g.refs().unwrap().into_iter().map(|e| e.oid).collect();
        assert_eq!(tips.len(), 3001);
        assert_eq!(g.rev_count(&tips).unwrap(), 3);
        assert_eq!(g.rev_count(&[]).unwrap(), 0);
        assert!(g.rev_count(&["HEAD".to_string()]).is_err(), "only full ids reach git");
        let log = g.log("%H", false, &tips).unwrap();
        assert_eq!(log.split(|&b| b == 0).filter(|c| !c.is_empty()).count(), 3);
        assert_eq!(g.log("%H", false, &[]).unwrap(), b"");
    }

    #[test]
    fn log_args_carry_the_fixed_options() {
        assert_eq!(log_args("%H", false, None), ["--stdin", "-z", "--no-color", "--no-show-signature", "--no-use-mailmap", "--no-notes", "--encoding=UTF-8", "--date=raw", "--format=%H"]);
        let with = log_args("@%H", true, None);
        assert_eq!(with[9..], ["--name-status", "--no-renames", "--no-relative", "--root", "--diff-merges=first-parent", "--no-ext-diff", "--no-textconv", "--ignore-submodules=none"]);
        assert_eq!(log_args("%B", false, Some("Shift_JIS"))[6..], ["--no-walk=unsorted", "--encoding=Shift_JIS", "--date=raw", "--format=%B"]);
        let g = Git::open(Path::new("/r"));
        for bad in ["", "a b", "--x=1;", &"x".repeat(41)] {
            assert!(g.log_verbatim("%B", bad, &[]).is_err(), "{bad:?}");
        }
        assert_eq!(g.log_verbatim("%B", "UTF-8", &[]).unwrap(), b"", "no ids run no git");
        assert_eq!(peeled_line(&format!("refs/tags/t tag {0} tree {0}", "a".repeat(40))).unwrap(), ("refs/tags/t".to_string(), None));
        assert!(peeled_line("refs/heads/x commit").is_err());
    }

    #[test]
    fn a_range_is_what_the_second_parent_brings() {
        let (r, [_, f1, f2, c, _]) = merged();
        let mut got = Git::open(&r).range(&f2, &c).unwrap();
        got.sort();
        let mut want = vec![f1, f2];
        want.sort();
        assert_eq!(got, want);
        assert!(Git::open(&r).range("HEAD", &c).is_err());
    }

    #[test]
    fn notes_list_pairs_blob_and_object() {
        let (r, main, _) = refs_fixture();
        let g = Git::open(&r);
        let blob = out_of(&r, &["rev-parse", &format!("refs/notes/commits:{}", main[0])]);
        assert_eq!(g.notes("refs/notes/commits").unwrap(), [(blob, main[0].clone())]);
        assert_eq!(g.notes("refs/notes/none").unwrap(), []);
        for bad in ["refs/heads/main", "refs/notes/a b", "--ref=x", "refs/notes/a\n"] {
            assert!(g.notes(bad).is_err(), "{bad:?}");
        }
        assert!(note_line("a b").is_err() && note_line(&"a".repeat(40)).is_err());
    }

    #[test]
    fn tag_refs_carry_kind_tagger_and_whole_message() {
        let (r, _, _) = refs_fixture();
        let got = Git::open(&r).tag_refs().unwrap();
        let kinds: Vec<(&str, &str)> = got.iter().map(|t| (t.name.as_str(), t.kind.as_str())).collect();
        assert_eq!(kinds, [("refs/tags/a", "tag"), ("refs/tags/l", "commit")]);
        assert_eq!(got[0].tagger, ("t".to_string(), "t@localhost".to_string()));
        assert_eq!(got[0].contents, b"Release a.\n");
        assert_eq!(got[1].tagger, (String::new(), String::new()), "a lightweight tag has no tagger");
        assert_eq!(parse_tag_refs(b"").unwrap(), []);
        assert!(parse_tag_refs(b"refs/tags/x\0tag\0t\0<t@x>\0text").is_err());
        assert!(parse_tag_refs(b"refs/tags/x\0tag\0t\0<t@x>\0text\0").is_err());
    }

    #[test]
    fn log_reads_messages_and_name_status() {
        let (r, [a, _, _, _, m]) = merged();
        let g = Git::open(&r);
        let bodies = g.log("%H%x00%B", false, std::slice::from_ref(&m)).unwrap();
        let text = String::from_utf8(bodies).unwrap();
        assert!(text.contains(&format!("{m}\0Merge pull request #7 from ann/feat\n\nFeat title\n")), "{text:?}");
        let names = String::from_utf8(g.log("@%H", true, std::slice::from_ref(&m)).unwrap()).unwrap();
        let after = |id: &str| names.split('@').find(|c| c.starts_with(id)).unwrap().to_string();
        assert_eq!(after(&m), format!("{m}\0\nA\0f1.txt\0A\0f2.txt\0"), "a merge lists what its first parent lacks");
        assert_eq!(after(&a), format!("{a}\0\nA\0a.txt\0"), "a root lists its files as added");
    }

    #[test]
    fn a_signed_commits_bytes_come_back_as_written() {
        let r = repo(&[("a.txt", "a\n")]);
        let tree = out_of(&r, &["rev-parse", "HEAD^{tree}"]);
        let bytes = format!("tree {tree}\nauthor Ann Example <ann@example.org> 1797793585 +0130\ncommitter Ann Example <ann@example.org> 1797793585 +0130\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n iQEz\n -----END PGP SIGNATURE-----\n\nSigned.\n");
        let id = raw_commit(&r, &bytes);
        let g = Git::open(&r);
        assert_eq!(g.session().unwrap().get(&id).unwrap(), Some(("commit".to_string(), bytes.into_bytes())));
    }

    #[test]
    fn the_shallow_file_is_read_not_written() {
        let (src, ids) = chain();
        let dst = clone_of(&src, &["--depth", "1"]);
        let before = (snapshot(&src.join(".git")), snapshot(&dst.join(".git")));
        assert_eq!(Git::open(&dst).shallow_commits().unwrap(), [ids[2].clone()].into());
        assert_eq!(Git::open(&src).shallow_commits().unwrap(), Default::default());
        assert_eq!((snapshot(&src.join(".git")), snapshot(&dst.join(".git"))), before);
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
        let c = g.cmd(Sub::RevParse, &["HEAD"]);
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
        assert_eq!(Git::open(&init()).head().unwrap(), None);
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
        assert_eq!((link.mode.as_str(), link.oid.as_str()), ("160000", "1".repeat(40).as_str()));
        let file = tree.iter().find(|e| e.path == "a.rs").unwrap();
        assert_eq!(file.mode.as_str(), "100644");
    }

    #[test]
    fn a_folder_git_cannot_read_is_an_error_not_an_unborn_head() {
        let missing = std::env::temp_dir().join(format!("ontosys-git-no-such-folder-{}", std::process::id()));
        let err = Git::open(&missing).head().unwrap_err().to_string();
        assert!(!err.is_empty());
    }

    #[test]
    fn a_commit_the_repository_does_not_hold_or_an_object_of_another_kind_is_an_error() {
        let r = repo(&[("a.rs", "// one\n")]);
        let g = Git::open(&r);
        let none = "1".repeat(40);
        assert_eq!(g.tree(&none).unwrap_err().to_string(), format!("the repository holds no commit {none}"));
        let blob = out_of(&r, &["rev-parse", "HEAD:a.rs"]);
        assert_eq!(g.tree(&blob).unwrap_err().to_string(), format!("{blob} is a blob, not a commit"));
        // a tree whose folder entry names a blob
        let mut bytes = b"40000 sub\0".to_vec();
        bytes.extend((0..20).map(|i| u8::from_str_radix(&blob[2 * i..2 * i + 2], 16).unwrap()));
        std::fs::write(r.join("odd-tree"), bytes).unwrap();
        let odd = out_of(&r, &["hash-object", "-t", "tree", "--literally", "-w", "odd-tree"]);
        let c = out_of(&r, &["-c", "user.name=t", "-c", "user.email=t@localhost", "commit-tree", &odd, "-m", "odd"]);
        assert_eq!(g.tree(&c).unwrap_err().to_string(), format!("{blob} at \"sub\" is a blob, not a tree"));
    }

    #[test]
    fn no_ids_run_no_git_and_a_folder_git_cannot_enter_stops_the_batch() {
        let missing = std::env::temp_dir().join(format!("ontosys-git-no-such-folder-b-{}", std::process::id()));
        let g = Git::open(&missing);
        assert_eq!(g.blobs(&[]).unwrap(), Vec::<Option<Vec<u8>>>::new());
        let err = format!("{:#}", g.blobs(&["1".repeat(40)]).unwrap_err());
        assert!(err.starts_with("git rev-parse --git-path"), "{err}");
    }

    #[test]
    fn git_paths_are_two_from_the_repository_or_absolute() {
        let root = Path::new("/r");
        assert_eq!(git_paths(root, ".git/objects/pack\n/abs/config\n").unwrap(), (PathBuf::from("/r/.git/objects/pack"), PathBuf::from("/abs/config")));
        assert_eq!(git_paths(root, "one\n").unwrap_err().to_string(), "git rev-parse --git-path printed \"one\\n\"");
    }

    #[test]
    fn shallow_is_true_or_false_and_nothing_else() {
        assert!(shallow_answer(b"true\n").unwrap());
        assert!(!shallow_answer(b"false\n").unwrap());
        // what a git older than the option prints
        assert!(shallow_answer(b"--is-shallow-repository\n").is_err());
    }

    #[test]
    fn tree_objects_are_parsed_or_refused() {
        let entry = |mode: &str, name: &[u8], id: u8, width: usize| [mode.as_bytes(), b" ", name, b"\0", &vec![id; width]].concat();
        let bytes = [entry("100644", b"a b.rs", 0xaa, 20), entry("40000", b"src", 0xbb, 20), entry("160000", b"caf\xe9", 0x01, 20)].concat();
        let got = parse_tree(&bytes, 20).unwrap();
        assert_eq!(
            got,
            [
                ("100644".to_string(), b"a b.rs".to_vec(), "aa".repeat(20)),
                ("040000".to_string(), b"src".to_vec(), "bb".repeat(20)),
                ("160000".to_string(), b"caf\xe9".to_vec(), "01".repeat(20)),
            ]
        );
        assert_eq!(parse_tree(&entry("100644", b"x", 0xcd, 32), 32).unwrap()[0].2, "cd".repeat(32), "a SHA-256 repository");
        let err = |bytes: &[u8]| parse_tree(bytes, 20).unwrap_err().to_string();
        assert_eq!(err(b"100644"), "a tree entry without a mode");
        assert_eq!(err(b"10x644 a\0"), "a tree entry's mode: \"10x644\"");
        assert_eq!(err(b"100644 a"), "a tree entry without the end of its name");
        assert_eq!(err(b"100644 a\0\x01\x02"), "a tree entry cut short");
        let id = "ab".repeat(20);
        assert_eq!(commit_tree(format!("tree {id}\nparent x\n").as_bytes()).unwrap(), id);
        assert_eq!(commit_tree(b"parent x\n").unwrap_err().to_string(), "a commit without its tree");
        assert!(commit_tree(b"tree HEAD\n").is_err());
    }

    #[test]
    fn batch_answers_are_read_in_order_or_refused() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let ids = [a.clone(), b.clone()];
        let read = |bytes: &[u8], ids: &[String]| read_batch(bytes, ids);
        let answer = format!("{a} blob 2\nhi\n{b} ambiguous\n");
        assert_eq!(read(answer.as_bytes(), &ids).unwrap(), [Some(("blob".to_string(), b"hi".to_vec())), None]);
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
