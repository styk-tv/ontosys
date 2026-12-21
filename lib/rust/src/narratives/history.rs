//! History narratives: every commit on the refs narratives read (HEAD, local
//! and remote branches, tags), its whole message, its parents and people,
//! the refs themselves, the merge requests the messages name in the
//! forms git holds, every annotated tag's message and every note, and the
//! paths each commit changed. Read from raw objects through one cat-file
//! session, walking parents, trees and notes trees here; the checker (`history_check.rs`) asks git's own commands for
//! the same facts.

use super::git::{parse_tree, Git, RefEntry, Session};
use super::mentions::Mention;
use super::people::{person_id, tokenize, Mailmap, Salt};
use anyhow::{ensure, Context};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// One commit as read from its object. A fact the checker cannot confirm is
/// removed (set to None, or the parents emptied) before anything is written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Commit {
    pub id: String,
    /// The parents read, in the object's order; none for a shallow boundary.
    pub parents: Vec<String>,
    /// The author's and committer's person ids, after the mailmap.
    pub author: Option<String>,
    pub committer: Option<String>,
    /// The committer's date as an xsd:dateTime, with the commit's offset.
    pub committed_at: Option<String>,
    /// The whole message, every identity replaced by its token.
    pub text: Option<String>,
    /// The message was not read exactly: bytes that are not UTF-8, or an
    /// encoding this reader does not decode.
    pub lossy: bool,
    /// A shallow commit whose parents the clone does not hold.
    pub boundary: bool,
    /// The people the message names.
    pub persons: BTreeSet<String>,
    /// For each trailer of a known key ([`TRAILER_LINKS`]), its link and
    /// each person it names, in the trailers' order.
    pub trailer_links: Vec<(&'static str, String)>,
    /// Each other trailer whose key ends `-by` and that names someone.
    pub other_trailers: Vec<Trailer>,
    /// The paths the commit changed against its first parent (a root's
    /// against nothing); None for a shallow boundary, or when the clone
    /// lacks a tree.
    pub touched: Option<BTreeSet<String>>,
    /// The code and files its message names, in text order, resolved
    /// against the built commit.
    pub mentions: Vec<Mention>,
}

/// A trailer of a key ending `-by` that is not one of [`TRAILER_LINKS`]:
/// its place among the commit's trailers (from 1), its key as written, and
/// the people it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Trailer {
    pub n: usize,
    pub key: String,
    pub persons: BTreeSet<String>,
}

/// The trailer keys that link a commit to a person, lower-cased, and their
/// links.
pub(crate) const TRAILER_LINKS: [(&str, &str); 9] = [
    ("signed-off-by", "signedOffBy"),
    ("co-authored-by", "coAuthoredBy"),
    ("reviewed-by", "reviewedBy"),
    ("acked-by", "ackedBy"),
    ("tested-by", "testedBy"),
    ("reported-by", "reportedBy"),
    ("suggested-by", "suggestedBy"),
    ("helped-by", "helpedBy"),
    ("cc", "cc"),
];

/// A ref and the commit it names, after tags are peeled; none when it names
/// a tree or a blob.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Ref {
    pub name: String,
    pub tip: Option<String>,
}

/// The forms a merge request takes in git.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum MrForm {
    /// A squash commit whose subject ends `(#N)`.
    SquashSubject,
    /// A merge commit `Merge pull request #N from …`.
    MergePullRequest,
    /// A merge commit with a line `See merge request <path>!N`.
    GitLabMergeRequest,
}

impl MrForm {
    /// The form's term in the `code:` namespace.
    pub fn local(self) -> &'static str {
        match self {
            MrForm::SquashSubject => "SquashSubject",
            MrForm::MergePullRequest => "MergePullRequest",
            MrForm::GitLabMergeRequest => "GitLabMergeRequest",
        }
    }
}

/// A merge request by its number: every commit that carries it, and the
/// titles and forms they carry it in; for a merge commit, the commits its
/// second parent brings.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct MergeRequest {
    pub number: u64,
    pub titles: BTreeSet<String>,
    pub forms: BTreeSet<MrForm>,
    pub merged_as: BTreeSet<String>,
    pub includes: BTreeSet<String>,
}

/// An annotated tag: the tag object a tag ref names. A tag of a tag is
/// its outer object, peeled to the commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Tag {
    /// The ref's full name, `refs/tags/<name>`.
    pub name: String,
    /// The whole message (a signature included), every identity replaced
    /// by its token; bytes that are not UTF-8 are replaced.
    pub text: Option<String>,
    /// The tagger's person id, after the mailmap; None when the object
    /// names no tagger.
    pub tagger: Option<String>,
    /// The commit it tags; None for a tree or a blob.
    pub target: Option<String>,
    pub persons: BTreeSet<String>,
}

/// A note: a blob a notes ref holds about one object.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Note {
    pub notes_ref: String,
    /// The object it annotates, a commit or any other.
    pub object: String,
    pub blob: String,
    /// The note's text, every identity replaced by its token; None when
    /// the clone lacks its blob.
    pub text: Option<String>,
    pub persons: BTreeSet<String>,
}

/// What history narratives read.
pub(crate) struct History {
    /// HEAD first, then the refs by name; a notes ref names no tip.
    pub refs: Vec<Ref>,
    pub commits: BTreeMap<String, Commit>,
    /// The built commit.
    pub head: String,
    pub mrs: BTreeMap<u64, MergeRequest>,
    /// The annotated tags, by ref name.
    pub tags: BTreeMap<String, Tag>,
    /// The notes, by notes ref and the object they annotate.
    pub notes: BTreeMap<(String, String), Note>,
    /// The notes refs a partial clone lacks a tree of: none of their notes is read.
    pub notes_unread: BTreeSet<String>,
    /// A partial clone lacks a tree a commit's changes need: no commit's are read.
    pub trees_missing: bool,
}

/// Every commit HEAD and the refs reach, each once, by a walk over parents
/// that stops at a shallow clone's boundary; the tag objects tag refs name;
/// the notes each notes ref holds, whose own commits are not walked.
pub(crate) fn read_history(git: &Git, head: &str, salt: &Salt, mailmap: &Mailmap, decorators: &BTreeSet<String>) -> anyhow::Result<History> {
    let shallow = git.shallow_commits()?;
    let mut session = git.session()?;
    let mut refs = vec![Ref { name: "HEAD".to_string(), tip: Some(head.to_string()) }];
    let (mut tags, mut notes, mut notes_unread) = (BTreeMap::new(), BTreeMap::new(), BTreeSet::new());
    for r in git.refs()? {
        if r.name.starts_with("refs/notes/") {
            match read_notes(&mut session, &r, salt, mailmap, decorators)? {
                Some(read) => notes.extend(read.into_iter().map(|n| ((n.notes_ref.clone(), n.object.clone()), n))),
                None => {
                    notes_unread.insert(r.name.clone());
                }
            }
            refs.push(Ref { name: r.name, tip: None });
            continue;
        }
        let (tip, tag) = peel(&mut session, &r)?;
        if let (Some(bytes), true) = (tag, r.name.starts_with("refs/tags/")) {
            tags.insert(r.name.clone(), parse_tag(&r.name, &bytes, tip.clone(), salt, mailmap, decorators));
        }
        refs.push(Ref { tip, name: r.name });
    }
    let mut queue: VecDeque<String> = refs.iter().filter_map(|r| r.tip.clone()).collect();
    let (mut commits, mut trees) = (BTreeMap::new(), BTreeMap::new());
    while let Some(id) = queue.pop_front() {
        if commits.contains_key(&id) {
            continue;
        }
        let (kind, bytes) = session.get(&id)?.with_context(|| format!("the repository holds no commit {id}"))?;
        ensure!(kind == "commit", "{id} is a {kind}, not a commit");
        trees.insert(id.clone(), header(&split_object(&bytes).0, "tree").with_context(|| format!("{id} names no tree"))?);
        let commit = parse_commit(&id, &bytes, shallow.contains(&id), salt, mailmap, decorators);
        queue.extend(commit.parents.iter().cloned());
        commits.insert(id, commit);
    }
    let trees_missing = read_touched(git, &mut commits, &trees)?;
    let mrs = merge_requests(&commits);
    Ok(History { refs, commits, head: head.to_string(), mrs, tags, notes, notes_unread, trees_missing })
}

/// Each commit's touched paths: its tree against its first parent's (a
/// root's against nothing), none for a shallow boundary. When the clone
/// lacks a tree, no commit's are read and the answer is true.
fn read_touched(git: &Git, commits: &mut BTreeMap<String, Commit>, trees: &BTreeMap<String, String>) -> anyhow::Result<bool> {
    let mut pairs = Vec::with_capacity(commits.len());
    for c in commits.values().filter(|c| !c.boundary) {
        let old = c.parents.first().map(|p| trees.get(p).with_context(|| format!("{p} was not read"))).transpose()?;
        pairs.push((old.cloned(), trees[&c.id].clone()));
    }
    let Some(sets) = tree_diffs(git, &pairs)? else { return Ok(true) };
    for (c, paths) in commits.values_mut().filter(|c| !c.boundary).zip(sets) {
        c.touched = Some(paths);
    }
    Ok(false)
}

/// For each pair of trees (old, new), the paths whose mode or object
/// differ, or that one side lacks, as `log --name-status --no-renames`
/// lists them: only trees that differ are read, a tree on one side lists
/// every path under it, a file that becomes a folder lists both, and a
/// gitlink is a path. The trees are read level by level, all of a level's
/// in one batch, each once; two trees are walked side by side in git's
/// order of their entries. None when the repository does not hold a tree
/// read.
pub(crate) fn tree_diffs(git: &Git, pairs: &[(Option<String>, String)]) -> anyhow::Result<Option<Vec<BTreeSet<String>>>> {
    use std::cmp::Ordering;
    let mut out = vec![BTreeSet::new(); pairs.len()];
    // (the pair's place, the old and new tree at this path, the path)
    let mut level: Vec<(usize, Option<String>, Option<String>, String)> = pairs.iter().enumerate().map(|(i, (a, b))| (i, a.clone(), Some(b.clone()), String::new())).collect();
    while !level.is_empty() {
        let ids: Vec<String> = level.iter().flat_map(|(_, a, b, _)| a.iter().chain(b)).cloned().collect::<std::collections::HashSet<_>>().into_iter().collect();
        let mut read = std::collections::HashMap::with_capacity(ids.len());
        for (id, object) in ids.iter().zip(git.objects(&ids)?) {
            let Some((kind, bytes)) = object else { return Ok(None) };
            ensure!(kind == "tree", "{id} is a {kind}, not a tree");
            read.insert(id.as_str(), bytes);
        }
        let entries = |tree: &Option<String>| match tree {
            Some(tree) => tree_entries(&read[tree.as_str()], tree.len() / 2),
            None => Ok(Vec::new()),
        };
        let mut next = Vec::new();
        for (i, a, b, prefix) in &level {
            let (a, b) = (entries(a)?, entries(b)?);
            let (mut ai, mut bi) = (a.iter().peekable(), b.iter().peekable());
            loop {
                let order = match (ai.peek(), bi.peek()) {
                    (None, None) => break,
                    (Some(x), Some(y)) => x.key().cmp(y.key()),
                    (Some(_), None) => Ordering::Less,
                    (None, Some(_)) => Ordering::Greater,
                };
                let (x, y) = match order {
                    Ordering::Less => (ai.next(), None),
                    Ordering::Greater => (None, bi.next()),
                    Ordering::Equal => (ai.next(), bi.next()),
                };
                if x.zip(y).is_some_and(|(x, y)| x.mode == y.mode && x.id == y.id) {
                    continue;
                }
                let name = x.or(y).map_or(&[][..], |e| e.name);
                let path = format!("{prefix}{}", String::from_utf8_lossy(name));
                if x.or(y).is_some_and(|e| !e.tree) {
                    out[*i].insert(path.clone());
                }
                let subtree = |e: Option<&TreeItem>| e.filter(|e| e.tree).map(|e| hex(e.id));
                let (tx, ty) = (subtree(x), subtree(y));
                if tx.is_some() || ty.is_some() {
                    next.push((*i, tx, ty, format!("{path}/")));
                }
            }
        }
        level = next;
    }
    Ok(Some(out))
}

/// One entry of a tree object, borrowed from its bytes.
struct TreeItem<'a> {
    mode: &'a [u8],
    name: &'a [u8],
    id: &'a [u8],
    tree: bool,
}

impl TreeItem<'_> {
    /// git's order of a tree's entries: by name, a tree's as if it ended `/`.
    fn key(&self) -> impl Iterator<Item = u8> + '_ {
        self.name.iter().copied().chain(self.tree.then_some(b'/'))
    }
}

/// A tree object's entries, `<mode> SP <name> NUL <id>` each, the id
/// `width` raw bytes, in the object's order.
fn tree_entries(bytes: &[u8], width: usize) -> anyhow::Result<Vec<TreeItem<'_>>> {
    let mut entries = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let space = rest.iter().position(|&b| b == b' ').context("a tree entry without a mode")?;
        let nul = space + 1 + rest[space + 1..].iter().position(|&b| b == 0).context("a tree entry without the end of its name")?;
        let id = rest.get(nul + 1..nul + 1 + width).context("a tree entry cut short")?;
        let mode = &rest[..space];
        let tree = mode.iter().skip_while(|&&b| b == b'0').eq(b"40000".iter());
        entries.push(TreeItem { mode, name: &rest[space + 1..nul], id, tree });
        rest = &rest[nul + 1 + width..];
    }
    Ok(entries)
}

/// Bytes as lowercase hex.
fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    bytes.iter().flat_map(|b| [DIGITS[usize::from(b >> 4)] as char, DIGITS[usize::from(b & 15)] as char]).collect()
}

/// The merge requests the commits' messages name, by number.
fn merge_requests(commits: &BTreeMap<String, Commit>) -> BTreeMap<u64, MergeRequest> {
    let mut mrs: BTreeMap<u64, MergeRequest> = BTreeMap::new();
    for c in commits.values() {
        let Some((number, form, title)) = c.text.as_deref().and_then(mr_of) else { continue };
        let mr = mrs.entry(number).or_insert_with(|| MergeRequest { number, ..MergeRequest::default() });
        mr.titles.extend((!title.is_empty()).then_some(title));
        mr.forms.insert(form);
        mr.merged_as.insert(c.id.clone());
        if let ([first, second, ..], false) = (&c.parents[..], form == MrForm::SquashSubject) {
            let before = ancestors(commits, first);
            mr.includes.extend(ancestors(commits, second).into_iter().filter(|id| !before.contains(id)));
        }
    }
    mrs
}

/// A commit and every commit read that it reaches through parents.
fn ancestors(commits: &BTreeMap<String, Commit>, from: &str) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut queue = vec![from.to_string()];
    while let Some(id) = queue.pop() {
        if let Some(c) = commits.get(&id).filter(|_| !seen.contains(&id)) {
            queue.extend(c.parents.iter().cloned());
            seen.insert(id);
        }
    }
    seen
}

/// The merge request a message names, its form and title. A merge commit's
/// form (`Merge pull request #N from …`, or a line `See merge request
/// <path>!N`) wins over a subject ending `(#N)`; a merge commit's title is
/// the first non-empty line after its subject, unless that line is the
/// request line. A number is at most 19 digits; whitespace is ASCII.
pub(crate) fn mr_of(text: &str) -> Option<(u64, MrForm, String)> {
    let subject = text.split('\n').next().unwrap_or_default();
    let title = || {
        let line = text.split('\n').skip(1).map(str::trim_ascii).find(|l| !l.is_empty()).unwrap_or_default();
        if line.starts_with(GITLAB) { String::new() } else { line.to_string() }
    };
    if let Some(rest) = subject.strip_prefix("Merge pull request #") {
        let digits = rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(rest.len());
        if let (Some(n), true) = (number(&rest[..digits]), rest[digits..].starts_with(" from ")) {
            return Some((n, MrForm::MergePullRequest, title()));
        }
    }
    if let Some(n) = text.split('\n').map(str::trim_ascii).find_map(gitlab_number) {
        return Some((n, MrForm::GitLabMergeRequest, title()));
    }
    let body = subject.trim_ascii_end().strip_suffix(')')?;
    let hash = body.rfind("(#")?;
    Some((number(&body[hash + 2..])?, MrForm::SquashSubject, body[..hash].trim_ascii().to_string()))
}

/// What a GitLab request line starts with.
const GITLAB: &str = "See merge request ";

/// The number in a line `See merge request <path>!N`, the path not empty and
/// with no whitespace.
fn gitlab_number(line: &str) -> Option<u64> {
    let (path, n) = line.strip_prefix(GITLAB)?.rsplit_once('!')?;
    number(n).filter(|_| !path.is_empty() && !path.contains(|c: char| c.is_ascii_whitespace()))
}

/// 1 to 19 ASCII digits as a number.
fn number(digits: &str) -> Option<u64> {
    if digits.is_empty() || digits.len() > 19 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}

/// The commit a ref names, through any tags (None for a tree or a blob),
/// and the bytes of the tag object it names, if it names one.
fn peel(session: &mut Session, r: &RefEntry) -> anyhow::Result<(Option<String>, Option<Vec<u8>>)> {
    let (mut kind, mut oid, mut first) = (r.kind.clone(), r.oid.clone(), None);
    while kind == "tag" {
        let (_, bytes) = session.get(&oid)?.with_context(|| format!("the repository holds no tag {oid}"))?;
        let (headers, _) = split_object(&bytes);
        oid = header(&headers, "object").context("a tag without its object")?;
        kind = header(&headers, "type").context("a tag without its type")?;
        first.get_or_insert(bytes);
    }
    Ok(((kind == "commit").then_some(oid), first))
}

/// A tag object read: its tagger after the mailmap, and its whole message
/// (a signature included) read as UTF-8, each invalid sequence replaced.
fn parse_tag(name: &str, bytes: &[u8], target: Option<String>, salt: &Salt, mailmap: &Mailmap, decorators: &BTreeSet<String>) -> Tag {
    let (headers, message) = split_object(bytes);
    let tagger = header(&headers, "tagger").map(|value| {
        let (name, address, _) = ident(&value);
        let (name, address) = mailmap.map(&name, &address);
        person_id(salt, &name, &address)
    });
    let (text, persons) = tokenize(&String::from_utf8_lossy(message), salt, mailmap, decorators);
    Tag { name: name.to_string(), text: Some(text), tagger, target, persons }
}

/// The notes a notes ref holds, by git's rule: each blob of its commit's
/// tree whose path, folders of two hex digits (a fanout) and its name
/// joined, spells a full object id. None when the clone lacks one of the
/// trees; a note whose blob it lacks has no text.
fn read_notes(session: &mut Session, r: &RefEntry, salt: &Salt, mailmap: &Mailmap, decorators: &BTreeSet<String>) -> anyhow::Result<Option<Vec<Note>>> {
    let hex = r.oid.len();
    let (_, bytes) = session.get(&r.oid)?.with_context(|| format!("the repository holds no commit {}", r.oid))?;
    let mut trees = vec![(header(&split_object(&bytes).0, "tree").context("a notes commit without its tree")?, String::new())];
    let mut notes = Vec::new();
    while let Some((tree, prefix)) = trees.pop() {
        let Some((_, bytes)) = session.get(&tree)? else { return Ok(None) };
        for (mode, name, oid) in parse_tree(&bytes, hex / 2)? {
            let path = format!("{prefix}{}", String::from_utf8_lossy(&name)).to_ascii_lowercase();
            if !path.bytes().all(|b| b.is_ascii_hexdigit()) {
                continue;
            }
            if mode == "040000" && name.len() == 2 && path.len() < hex {
                trees.push((oid, path));
            } else if mode.starts_with("10") && path.len() == hex {
                let (text, persons) = match session.get(&oid)? {
                    Some((_, b)) => {
                        let (text, persons) = tokenize(&String::from_utf8_lossy(&b), salt, mailmap, decorators);
                        (Some(text), persons)
                    }
                    None => (None, BTreeSet::new()),
                };
                notes.push(Note { notes_ref: r.name.clone(), object: path, blob: oid, text, persons });
            }
        }
    }
    Ok(Some(notes))
}

/// A commit object read: its parents, people, date and message.
fn parse_commit(id: &str, bytes: &[u8], shallow: bool, salt: &Salt, mailmap: &Mailmap, decorators: &BTreeSet<String>) -> Commit {
    let (headers, message) = split_object(bytes);
    let encoding = header(&headers, "encoding");
    let parents: Vec<String> = headers.iter().filter(|(k, _)| *k == b"parent").map(|(_, v)| String::from_utf8_lossy(v).into_owned()).collect();
    let person = |key: &str| {
        let value = headers.iter().find(|(k, _)| *k == key.as_bytes()).map(|(_, v)| decode(v, encoding.as_deref()).0).unwrap_or_default();
        ident(&value)
    };
    let (author, committer) = (person("author"), person("committer"));
    let id_of = |(name, address, _): &(String, String, Option<String>)| {
        let (name, address) = mailmap.map(name, address);
        person_id(salt, &name, &address)
    };
    let (raw, exact) = decode(message, encoding.as_deref());
    let (text, persons) = tokenize(&raw, salt, mailmap, decorators);
    let (trailer_links, other_trailers) = trailer_people(&trailers(&raw), salt, mailmap, decorators);
    Commit {
        id: id.to_string(),
        boundary: shallow && !parents.is_empty(),
        parents: if shallow { Vec::new() } else { parents },
        author: Some(id_of(&author)),
        committer: Some(id_of(&committer)),
        committed_at: committer.2,
        text: Some(text),
        lossy: !exact,
        persons,
        trailer_links,
        other_trailers,
        touched: None,
        mentions: Vec::new(),
    }
}

/// The people each trailer names, as a commit's text names them: the
/// trailer `Key: value` tokenized. A known key's links, and the other
/// `-by` trailers that name someone, numbered by their place.
pub(crate) fn trailer_people(trailers: &[(String, String)], salt: &Salt, mailmap: &Mailmap, decorators: &BTreeSet<String>) -> (Vec<(&'static str, String)>, Vec<Trailer>) {
    let (mut links, mut others) = (Vec::new(), Vec::new());
    for (i, (key, value)) in trailers.iter().enumerate() {
        let lower = key.to_ascii_lowercase();
        let known = TRAILER_LINKS.iter().find(|(k, _)| *k == lower).map(|&(_, link)| link);
        if known.is_none() && !lower.ends_with("-by") {
            continue;
        }
        let persons = tokenize(&format!("{key}: {value}"), salt, mailmap, decorators).1;
        match known {
            Some(link) => links.extend(persons.into_iter().map(|id| (link, id))),
            None if !persons.is_empty() => others.push(Trailer { n: i + 1, key: key.clone(), persons }),
            None => {}
        }
    }
    (links, others)
}

/// C's `isspace`, which git's trailer parser uses.
fn space(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r')
}

/// The start of the line after the one holding `at`, or the end.
fn next_line(b: &[u8], at: usize) -> usize {
    b[at..].iter().position(|&c| c == b'\n').map_or(b.len(), |p| at + p + 1)
}

/// The line from `at` holds only whitespace.
fn blank_line(b: &[u8], at: usize) -> bool {
    b[at..].iter().take_while(|&&c| c != b'\n').all(|&c| space(c))
}

/// Where a trailer's key ends: a run of letters, digits and `-`, then
/// spaces or tabs, then `:`. Git's `find_separator`.
fn separator(line: &[u8]) -> Option<usize> {
    let mut spaced = false;
    for (i, &c) in line.iter().enumerate() {
        if c == b':' {
            return Some(i);
        }
        if !spaced && (c.is_ascii_alphanumeric() || c == b'-') {
            continue;
        }
        if i > 0 && (c == b' ' || c == b'\t') {
            spaced = true;
            continue;
        }
        break;
    }
    None
}

/// Where the message ends for its trailers: before the comment lines,
/// empty lines and old `Conflicts:` block that close it, and anything from
/// a scissors line on. Git's `find_end_of_log_message` as `log` calls it:
/// a `---` line is text, not the start of a patch.
fn message_end(b: &[u8]) -> usize {
    let end = b.len();
    const SCISSORS: &[u8] = b"\n# ------------------------ >8 ------------------------\n";
    let cutoff = if b.starts_with(&SCISSORS[1..]) { 0 } else { b.windows(SCISSORS.len()).position(|w| w == SCISSORS).map_or(end, |p| (p + 1).min(end)) };
    // where the closing lines start, 0 for none, as git keeps it (`boc`)
    let (mut closing, mut conflicts, mut at) = (0, false, 0);
    while at < cutoff {
        let line = &b[at..end];
        if line.starts_with(b"#") || line.starts_with(b"\n") {
            closing = if closing == 0 { at } else { closing };
        } else if line.starts_with(b"Conflicts:\n") {
            conflicts = true;
            closing = if closing == 0 { at } else { closing };
        } else if conflicts && line.starts_with(b"\t") {
        } else if closing != 0 {
            (closing, conflicts) = (0, false);
        }
        at = next_line(&b[..end], at);
    }
    if closing != 0 { closing } else { cutoff }
}

/// Where the trailer block starts in `b`, a message up to its end; `b.len()`
/// when it has none. The last paragraph, never the first: every line a
/// trailer or a continuation, or one line `Signed-off-by: ` or `(cherry
/// picked from commit ` and three trailers for each other line at most.
/// Git's `find_trailer_block_start`.
fn block_start(b: &[u8]) -> usize {
    let mut title = 0;
    while title < b.len() && (b[title..].starts_with(b"#") || !blank_line(b, title)) {
        title = next_line(b, title);
    }
    // the start of the line holding byte `len - 1`; a final line break
    // belongs to the line it ends
    let last_line = |len: usize| (len > 0).then(|| b[..len - 1].iter().rposition(|&c| c == b'\n').map_or(0, |i| i + 1));
    let (mut only_spaces, mut recognized) = (true, false);
    let (mut trailer, mut other, mut continued) = (0usize, 0usize, 0usize);
    let mut at = last_line(b.len());
    while let Some(bol) = at.filter(|&l| l >= title) {
        at = last_line(bol);
        let line = &b[bol..];
        if line.starts_with(b"#") {
            other += continued;
            continued = 0;
        } else if blank_line(b, bol) {
            if only_spaces {
                continue;
            }
            other += continued;
            let ok = (recognized && trailer * 3 >= other) || (trailer > 0 && other == 0);
            return if ok { next_line(b, bol) } else { b.len() };
        } else {
            only_spaces = false;
            if line.starts_with(b"Signed-off-by: ") || line.starts_with(b"(cherry picked from commit ") {
                (trailer, continued, recognized) = (trailer + 1, 0, true);
            } else if separator(line).is_some_and(|p| p >= 1) && !space(line[0]) {
                (trailer, continued) = (trailer + 1, 0);
            } else if space(line[0]) {
                continued += 1;
            } else {
                (other, continued) = (other + 1 + continued, 0);
            }
        }
    }
    b.len()
}

/// A value's continuation lines joined: each line break and the
/// whitespace after it become one space. Git's `unfold_value`.
fn unfold(value: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(value.len());
    let mut i = 0;
    while i < value.len() {
        if value[i] == b'\n' {
            i += 1;
            while i < value.len() && space(value[i]) {
                i += 1;
            }
            out.push(b' ');
        } else {
            out.push(value[i]);
            i += 1;
        }
    }
    trim(&out).to_vec()
}

/// `b` without C whitespace at either end.
fn trim(b: &[u8]) -> &[u8] {
    let start = b.iter().position(|&c| !space(c)).unwrap_or(b.len());
    let end = b.iter().rposition(|&c| !space(c)).map_or(start, |e| e + 1);
    &b[start..end]
}

/// A message's trailers as `git log` reads them (`%(trailers:only,unfold)`,
/// after the blank lines that open the message): each key, trimmed, and
/// value, trimmed and unfolded, in order. Comment lines in the block are
/// skipped; a line that starts with whitespace continues the trailer
/// before it.
pub(crate) fn trailers(text: &str) -> Vec<(String, String)> {
    let mut b = text.as_bytes();
    while !b.is_empty() && blank_line(b, 0) {
        b = &b[next_line(b, 0)..];
    }
    let b = &b[..message_end(b)];
    let mut items: Vec<Vec<u8>> = Vec::new();
    let mut last: Option<usize> = None;
    let mut at = block_start(b);
    while at < b.len() {
        let line = &b[at..next_line(b, at)];
        at = next_line(b, at);
        if line.starts_with(b"#") {
            continue;
        }
        match last {
            Some(i) if space(line[0]) => items[i].extend_from_slice(line),
            _ if separator(line).is_some_and(|p| p >= 1) => {
                items.push(line.to_vec());
                last = Some(items.len() - 1);
            }
            _ => last = None,
        }
    }
    let text = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    items
        .iter()
        .filter_map(|item| {
            let p = separator(item)?;
            Some((text(trim(&item[..p])), text(&unfold(trim(&item[p + 1..])))))
        })
        .collect()
}

/// An object's header lines: each key, and its value with continuation
/// lines joined by `\n`.
pub(crate) type Headers<'a> = Vec<(&'a [u8], Vec<u8>)>;

/// An object's header lines, then the message after the first empty line.
pub(crate) fn split_object(bytes: &[u8]) -> (Headers<'_>, &[u8]) {
    let mut headers: Headers = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let end = rest.iter().position(|&b| b == b'\n').unwrap_or(rest.len());
        let (line, next) = (&rest[..end], rest.get(end + 1..).unwrap_or_default());
        if line.is_empty() {
            return (headers, next);
        }
        match (line.strip_prefix(b" "), headers.last_mut()) {
            (Some(more), Some((_, value))) => {
                value.push(b'\n');
                value.extend_from_slice(more);
            }
            _ => {
                let space = line.iter().position(|&b| b == b' ').unwrap_or(line.len());
                headers.push((&line[..space], line.get(space + 1..).unwrap_or_default().to_vec()));
            }
        }
        rest = next;
    }
    (headers, rest)
}

/// The first value of a header, as text.
fn header(headers: &[(&[u8], Vec<u8>)], key: &str) -> Option<String> {
    headers.iter().find(|(k, _)| *k == key.as_bytes()).map(|(_, v)| String::from_utf8_lossy(v).into_owned())
}

/// The names git gives ISO-8859-1, whose bytes are their characters.
const LATIN1: [&str; 10] = ["cp819", "csisolatin1", "ibm819", "iso-8859-1", "iso-ir-100", "iso8859-1", "iso_8859-1", "l1", "latin-1", "latin1"];

/// Bytes as text by the object's declared encoding, and whether they were
/// read exactly: UTF-8 (declared or not) as is, ISO-8859-1 byte by byte,
/// anything else, or bytes that are not UTF-8, lossily.
pub(crate) fn decode(bytes: &[u8], encoding: Option<&str>) -> (String, bool) {
    let encoding = encoding.map(str::to_ascii_lowercase);
    match encoding.as_deref() {
        Some(e) if LATIN1.contains(&e) => (bytes.iter().map(|&b| char::from(b)).collect(), true),
        None | Some("utf-8" | "utf8") => match std::str::from_utf8(bytes) {
            Ok(text) => (text.to_string(), true),
            Err(_) => (String::from_utf8_lossy(bytes).into_owned(), false),
        },
        Some(_) => (String::from_utf8_lossy(bytes).into_owned(), false),
    }
}

/// An identity, `Name <address> <epoch> <offset>`: the name, the address,
/// and the date as an xsd:dateTime when it parses.
pub(crate) fn ident(value: &str) -> (String, String, Option<String>) {
    let Some(lt) = value.find('<') else { return (value.trim().to_string(), String::new(), None) };
    let gt = value[lt..].find('>').map_or(value.len(), |n| lt + n);
    let mut date = value.get(gt + 1..).unwrap_or_default().split_whitespace();
    let at = date.next().zip(date.next()).and_then(|(epoch, offset)| date_time(epoch, offset));
    (value[..lt].trim().to_string(), value[lt + 1..gt].trim().to_string(), at)
}

/// A date as git writes it (`<epoch> <±hhmm>`) as an xsd:dateTime with that
/// offset: `2026-12-20T20:36:25+01:30`. `-0000` is `+00:00`.
pub(crate) fn date_time(epoch: &str, offset: &str) -> Option<String> {
    let (sign, digits) = (offset.get(..1)?, offset.get(1..)?);
    let sign = match sign {
        "+" => 1,
        "-" => -1,
        _ => return None,
    };
    let (hours, minutes): (i32, i32) = (digits.get(..2)?.parse().ok()?, digits.get(2..)?.parse().ok()?);
    if digits.len() != 4 || !digits.bytes().all(|b| b.is_ascii_digit()) || minutes >= 60 {
        return None;
    }
    let offset = jiff::tz::Offset::from_seconds(sign * (hours * 3600 + minutes * 60)).ok()?;
    let at = jiff::Timestamp::from_second(epoch.parse().ok()?).ok()?;
    Some(at.display_with_offset(offset).to_string())
}

#[cfg(test)]
mod tests {
    use super::super::testrepo::*;
    use super::*;

    fn salt() -> Salt {
        super::super::people::salt(&["0".repeat(40)]).unwrap()
    }

    fn read(r: &std::path::Path, mailmap: &str) -> History {
        let g = Git::open(r);
        read_history(&g, &g.head().unwrap().unwrap(), &salt(), &Mailmap::parse(mailmap), &BTreeSet::new()).unwrap()
    }

    const SIGNED: &str = "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904\nauthor Ann Example <ann@example.org> 1797793585 +0130\ncommitter Ann Example <ann@example.org> 1797793585 -0000\ngpgsig -----BEGIN PGP SIGNATURE-----\n \n iQEz\n -----END PGP SIGNATURE-----\n\nSigned.\n";

    #[test]
    fn split_object_skips_continued_headers() {
        let (headers, message) = split_object(SIGNED.as_bytes());
        assert_eq!(message, b"Signed.\n");
        let keys: Vec<&[u8]> = headers.iter().map(|(k, _)| *k).collect();
        assert_eq!(keys, [&b"tree"[..], b"author", b"committer", b"gpgsig"]);
        assert_eq!(headers[3].1, b"-----BEGIN PGP SIGNATURE-----\n\niQEz\n-----END PGP SIGNATURE-----");
        assert_eq!(split_object(b"tree x\nparent"), (vec![(&b"tree"[..], b"x".to_vec()), (&b"parent"[..], Vec::new())], &b""[..]));
        assert_eq!(split_object(b"tree x\n\n"), (vec![(&b"tree"[..], b"x".to_vec())], &b""[..]));
    }

    #[test]
    fn messages_are_decoded_by_their_declared_encoding() {
        assert_eq!(decode("Café".as_bytes(), None), ("Café".to_string(), true));
        assert_eq!(decode("Café".as_bytes(), Some("UTF8")), ("Café".to_string(), true));
        assert_eq!(decode(b"Caf\xe9", Some("ISO-8859-1")), ("Café".to_string(), true));
        assert_eq!(decode(b"Caf\xe9", Some("latin1")), ("Café".to_string(), true));
        assert_eq!(decode(b"Caf\xe9", None), ("Caf\u{FFFD}".to_string(), false));
        assert_eq!(decode(b"\x82\xa0", Some("Shift_JIS")), ("\u{FFFD}\u{FFFD}".to_string(), false));
    }

    #[test]
    fn identities_and_dates_are_read_as_git_writes_them() {
        assert_eq!(ident("Ann Example <ann@example.org> 1797793585 +0130"), ("Ann Example".into(), "ann@example.org".into(), Some("2026-12-20T20:36:25+01:30".into())));
        assert_eq!(ident("Ann <a@x> 1797793585 -0000").2.as_deref(), Some("2026-12-20T19:06:25+00:00"));
        assert_eq!(ident("Ann <a@x> 1797793585 -0800").2.as_deref(), Some("2026-12-20T11:06:25-08:00"));
        assert_eq!(ident("Ann <a@x"), ("Ann".into(), "a@x".into(), None));
        assert_eq!(ident("Nobody"), ("Nobody".into(), String::new(), None));
        for (epoch, offset) in [("1", "0130"), ("1", "+013"), ("1", "+0160"), ("1", "+-130"), ("x", "+0000"), ("1", "")] {
            assert_eq!(date_time(epoch, offset), None, "{epoch} {offset}");
        }
    }

    #[test]
    fn a_walk_reads_every_ref_once_and_no_excluded_ref() {
        let (r, main, feat) = refs_fixture();
        // refs_fixture points every excluded ref at feat; one more commit only they reach
        git_in(&r, &["checkout", "-q", "--detach", &feat]);
        git_in(&r, &["commit", "-q", "--allow-empty", "-m", "only on a backup"]);
        let backup = out_of(&r, &["rev-parse", "HEAD"]);
        git_in(&r, &["update-ref", "refs/original/refs/heads/main", &backup]);
        git_in(&r, &["checkout", "-q", "main"]);
        let h = read(&r, "");
        let want: BTreeSet<String> = out_of(&r, &["rev-list", "HEAD", "feat", "origin/main", "a", "l"]).lines().map(str::to_string).collect();
        assert_eq!(h.commits.keys().cloned().collect::<BTreeSet<_>>(), want);
        assert!(!h.commits.contains_key(&backup));
        let names: Vec<&str> = h.refs.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["HEAD", "refs/heads/feat", "refs/heads/main", "refs/notes/commits", "refs/remotes/origin/main", "refs/tags/a", "refs/tags/l"]);
        assert_eq!(h.refs[5].tip.as_ref(), Some(&main[1]), "an annotated tag is peeled to its commit");
        assert_eq!(h.commits[&main[1]].parents, [main[0].clone()]);
    }

    #[test]
    fn a_tag_of_a_tree_names_no_commit() {
        let r = repo(&[("a.txt", "a\n")]);
        let tree = out_of(&r, &["rev-parse", "HEAD^{tree}"]);
        git_in(&r, &["tag", "-a", "t", "-m", "A tree.", &tree]);
        git_in(&r, &["tag", "tl", &tree]);
        let h = read(&r, "");
        assert_eq!(h.refs.iter().map(|r| (r.name.as_str(), r.tip.is_some())).collect::<Vec<_>>(), [("HEAD", true), ("refs/heads/main", true), ("refs/tags/t", false), ("refs/tags/tl", false)]);
        let t = &h.tags["refs/tags/t"];
        assert_eq!((t.target.as_ref(), t.text.as_deref()), (None, Some("A tree.\n")), "a tag of a tree keeps its message");
        assert!(!h.tags.contains_key("refs/tags/tl"), "a lightweight tag has no tag object");
    }

    #[test]
    fn annotated_tags_keep_their_message_and_tagger() {
        let (r, main, _) = refs_fixture();
        let message = "Release b.\n\nBy Ann Example <ann@example.org>.\n";
        git_in(&r, &["-c", "user.name=Bo Example", "-c", "user.email=bo@example.org", "tag", "-a", "b", "-m", message, &main[0]]);
        let a = out_of(&r, &["rev-parse", "refs/tags/a"]);
        git_in(&r, &["tag", "-a", "outer", "-m", "Outer.", &a]);
        let old = git_stdin(&r, &["hash-object", "-t", "tag", "-w", "--stdin", "--literally"], &format!("object {}\ntype commit\ntag old\n\nNo tagger.\n", main[0]));
        git_in(&r, &["update-ref", "refs/tags/old", &old]);
        let h = read(&r, "");
        let names: Vec<&str> = h.tags.keys().map(String::as_str).collect();
        assert_eq!(names, ["refs/tags/a", "refs/tags/b", "refs/tags/old", "refs/tags/outer"], "a lightweight tag has no tag object");
        let s = salt();
        let (bo, t) = (person_id(&s, "Bo Example", "bo@example.org"), person_id(&s, "t", "t@localhost"));
        let (text, persons) = tokenize(message, &s, &Mailmap::parse(""), &BTreeSet::new());
        let b = &h.tags["refs/tags/b"];
        assert_eq!((b.target.as_ref(), b.tagger.as_ref(), b.text.as_deref(), &b.persons), (Some(&main[0]), Some(&bo), Some(text.as_str()), &persons));
        assert_eq!(persons.len(), 1);
        assert_eq!(h.tags["refs/tags/a"].tagger.as_ref(), Some(&t));
        let outer = &h.tags["refs/tags/outer"];
        assert_eq!((outer.target.as_ref(), outer.text.as_deref()), (Some(&main[1]), Some("Outer.\n")), "a tag of a tag: its own message, peeled to the commit");
        assert_eq!(h.tags["refs/tags/old"].tagger, None, "a tag object without a tagger");
        let mapped = read(&r, "Ann Example <ann@example.org> Bo Example <bo@example.org>");
        assert_eq!(mapped.tags["refs/tags/b"].tagger, Some(person_id(&s, "Ann Example", "ann@example.org")), "the tagger after the mailmap");
    }

    #[test]
    fn notes_annotate_their_objects_and_their_refs_are_not_walked() {
        let (r, main, feat) = refs_fixture();
        let review = "Looks right to Ann Example <ann@example.org>.\n";
        git_in(&r, &["notes", "--ref=review", "add", "-m", review.trim_end(), &main[1]]);
        let blob = out_of(&r, &["rev-parse", "HEAD:a.txt"]);
        git_in(&r, &["notes", "--ref=review", "add", "-m", "On a blob.", &blob]);
        let h = read(&r, "");
        let keys: Vec<(&str, &str)> = h.notes.keys().map(|(r, o)| (r.as_str(), o.as_str())).collect();
        let mut want = vec![("refs/notes/commits", main[0].as_str()), ("refs/notes/review", main[1].as_str()), ("refs/notes/review", blob.as_str())];
        want.sort();
        assert_eq!(keys, want);
        let note = &h.notes[&("refs/notes/commits".to_string(), main[0].clone())];
        assert_eq!((note.notes_ref.as_str(), note.object.as_str(), note.text.as_deref()), ("refs/notes/commits", main[0].as_str(), Some("A note.\n")));
        assert_eq!(note.blob, out_of(&r, &["rev-parse", &format!("refs/notes/commits:{}", main[0])]));
        let (text, persons) = tokenize(review, &salt(), &Mailmap::parse(""), &BTreeSet::new());
        let on_main = &h.notes[&("refs/notes/review".to_string(), main[1].clone())];
        assert_eq!((on_main.text.as_deref(), &on_main.persons), (Some(text.as_str()), &persons));
        let notes_refs: Vec<(&str, bool)> = h.refs.iter().filter(|r| r.name.starts_with("refs/notes/")).map(|r| (r.name.as_str(), r.tip.is_some())).collect();
        assert_eq!(notes_refs, [("refs/notes/commits", false), ("refs/notes/review", false)], "a notes ref is listed, never walked");
        assert!(!h.commits.contains_key(&out_of(&r, &["rev-parse", "refs/notes/review"])));
        assert!(h.commits.contains_key(&feat) && h.notes_unread.is_empty());
    }

    #[test]
    fn a_fanned_out_notes_tree_is_read() {
        let r = repo(&[("a.txt", "a\n")]);
        let mut stream = String::new();
        for i in 1..=300 {
            let m = format!("c{i}");
            stream += &format!("commit refs/heads/many\nmark :{i}\ncommitter t <t@localhost> 1797793585 +0000\ndata {}\n{m}\n", m.len());
        }
        // beside the notes, entries git does not read as notes: a file, a
        // two-digit file, a folder of three digits
        stream += "commit refs/notes/many\ncommitter t <t@localhost> 1797793585 +0000\ndata 0\n";
        stream += "M 100644 inline README\ndata 4\nodd\nM 100644 inline ab\ndata 4\nodd\nM 100644 inline abc/0000000000000000000000000000000000000\ndata 4\nodd\n";
        for i in 1..=300 {
            let n = format!("note {i}");
            stream += &format!("N inline :{i}\ndata {}\n{n}\n", n.len());
        }
        git_stdin(&r, &["fast-import", "--quiet"], &stream);
        let top = out_of(&r, &["ls-tree", "refs/notes/many"]);
        assert!(top.lines().any(|l| l.ends_with("\tab")) && !top.lines().any(|l| l.split('\t').nth(1).is_some_and(|n| n.len() == 40)), "git fans the notes out: {top}");
        let h = read(&r, "");
        let listed: BTreeSet<(String, String)> = out_of(&r, &["notes", "--ref=refs/notes/many", "list"]).lines().map(|l| (l[41..].to_string(), l[..40].to_string())).collect();
        let got: BTreeSet<(String, String)> = h.notes.values().map(|n| (n.object.clone(), n.blob.clone())).collect();
        assert_eq!((got.len(), got), (300, listed));
        assert!(h.notes.values().all(|n| n.text.as_deref().is_some_and(|t| t.starts_with("note "))));
    }

    #[test]
    fn a_partial_clone_reads_the_notes_it_holds_and_fetches_nothing() {
        let (src, main, _) = refs_fixture();
        for (filter, notes, unread) in [("--filter=blob:none", 1, 0), ("--filter=tree:0", 0, 1)] {
            let c = clone_of(&src, &[filter, "--no-checkout"]);
            git_in(&c, &["fetch", "-q", "origin", "refs/notes/commits:refs/notes/commits"]);
            let before = out_of(&c, &["count-objects", "-v"]);
            let h = read(&c, "");
            assert_eq!((h.notes.len(), h.notes_unread.len()), (notes, unread), "{filter}");
            if let Some(n) = h.notes.values().next() {
                assert_eq!((n.object.as_str(), n.text.as_ref()), (main[0].as_str(), None), "a note whose blob the clone lacks has no text");
            }
            assert_eq!(out_of(&c, &["count-objects", "-v"]), before, "{filter}: nothing fetched");
        }
    }

    #[test]
    fn an_orphan_branch_is_read_and_the_salt_stays_heads() {
        let (r, ids) = chain();
        let g = Git::open(&r);
        let roots = g.roots(&ids[2]).unwrap();
        git_in(&r, &["checkout", "-q", "--orphan", "other"]);
        git_in(&r, &["commit", "-q", "--allow-empty", "-m", "a second root"]);
        let orphan = out_of(&r, &["rev-parse", "HEAD"]);
        git_in(&r, &["checkout", "-q", "main"]);
        assert_eq!(g.roots(&ids[2]).unwrap(), roots, "the salt comes from HEAD's roots only");
        let h = read(&r, "");
        assert!(h.commits.contains_key(&orphan) && h.commits[&orphan].parents.is_empty());
        assert_eq!(h.commits.len(), 4);
    }

    #[test]
    fn authors_are_hashed_through_the_mailmap() {
        let r = repo(&[("a.txt", "a\n")]);
        git_in(&r, &["-c", "user.name=Old", "-c", "user.email=old@example.org", "commit", "-q", "--allow-empty", "-m", "Old."]);
        let old = out_of(&r, &["rev-parse", "HEAD"]);
        git_in(&r, &["-c", "user.name=Ann Example", "-c", "user.email=ann@example.org", "commit", "-q", "--allow-empty", "-m", "New.\n\nThanks: Bo Example <bo@example.org>."]);
        let new = out_of(&r, &["rev-parse", "HEAD"]);
        let h = read(&r, "Ann Example <ann@example.org> Old <old@example.org>\n");
        assert_eq!(h.commits[&old].author, h.commits[&new].author);
        assert_eq!(h.commits[&old].author, h.commits[&old].committer);
        let ann = person_id(&salt(), "Ann Example", "ann@example.org");
        assert_eq!(h.commits[&old].author.as_deref(), Some(ann.as_str()));
        let bo = person_id(&salt(), "Bo Example", "bo@example.org");
        assert_eq!(h.commits[&new].text.as_deref(), Some(format!("New.\n\nThanks: [person:{bo}].\n").as_str()));
        assert_eq!(h.commits[&new].persons, [bo].into());
        let unmapped = read(&r, "");
        assert_ne!(unmapped.commits[&old].author, unmapped.commits[&new].author);
    }

    #[test]
    fn a_signed_commit_keeps_its_date_offset_and_message() {
        let r = repo(&[("a.txt", "a\n")]);
        let id = raw_commit(&r, SIGNED);
        git_in(&r, &["update-ref", "refs/heads/signed", &id]);
        let c = &read(&r, "").commits[&id];
        assert_eq!(c.text.as_deref(), Some("Signed.\n"));
        assert_eq!(c.committed_at.as_deref(), Some("2026-12-20T19:06:25+00:00"));
        assert!(!c.lossy);
    }

    #[test]
    fn a_shallow_boundary_states_no_parent() {
        let (src, ids) = chain();
        let dst = clone_of(&src, &["--depth", "1"]);
        let h = read(&dst, "");
        assert_eq!(h.commits.keys().collect::<Vec<_>>(), [&ids[2]]);
        let c = &h.commits[&ids[2]];
        assert!(c.parents.is_empty() && c.boundary);
        assert_eq!(c.touched, None, "a boundary's parent is not held: what it changed is not read");
        let root = read(&src, "");
        assert!(!root.commits[&ids[0]].boundary, "a root has no parents to cut");
        assert_eq!(root.commits[&ids[0]].touched, Some(["a.txt".to_string()].into()), "a root against nothing");
    }

    /// git's own `log --name-status` (first parent, a root against
    /// nothing): the paths of each commit.
    fn name_status(r: &std::path::Path) -> BTreeMap<String, BTreeSet<String>> {
        let text = out_of(r, &["log", "--all", "--format=@%H", "--name-status", "--no-renames", "--root", "--diff-merges=first-parent"]);
        let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut at = String::new();
        for line in text.lines() {
            if let Some(id) = line.strip_prefix('@') {
                at = id.to_string();
                out.entry(at.clone()).or_default();
            } else if let Some((_, path)) = line.split_once('\t') {
                out.get_mut(&at).unwrap().insert(path.to_string());
            }
        }
        out
    }

    #[test]
    fn tree_diff_matches_name_status() {
        let (r, ids) = changes();
        let h = read(&r, "");
        let git = name_status(&r);
        for id in &ids {
            assert_eq!(h.commits[id].touched.as_ref(), Some(&git[id]), "{id}");
        }
        let set = |paths: &[&str]| paths.iter().map(|p| p.to_string()).collect::<BTreeSet<_>>();
        assert_eq!(git[&ids[0]], set(&["a.txt", "d/e/f.txt", "d/kept.txt", "gone.txt", "x"]));
        assert_eq!(git[&ids[1]], set(&["a.txt", "d/e/f.txt", "x"]), "a mode change is a change");
        assert_eq!(git[&ids[2]], set(&["gone.txt", "x", "x/y"]), "a file becoming a folder lists both");
        assert_eq!((&git[&ids[3]], &git[&ids[4]], git[&ids[5]].len()), (&set(&["sub"]), &set(&["sub"]), 0), "a gitlink is a path");
        let g = Git::open(&r);
        let tree = |c: &str| out_of(&r, &["rev-parse", &format!("{c}^{{tree}}")]);
        let pairs = [(Some(tree(&ids[3])), tree(&ids[4])), (None, tree(&ids[0])), (Some(tree(&ids[4])), tree(&ids[5]))];
        assert_eq!(tree_diffs(&g, &pairs).unwrap(), Some(vec![set(&["sub"]), git[&ids[0]].clone(), BTreeSet::new()]), "pairs read in one batch per level");
        let back: BTreeSet<String> = out_of(&r, &["diff-tree", "-r", "--no-renames", "--name-only", &ids[2], &ids[0]]).lines().map(str::to_string).collect();
        assert_eq!(back, set(&["a.txt", "d/e/f.txt", "gone.txt", "x", "x/y"]));
        assert_eq!(tree_diffs(&g, &[(Some(tree(&ids[2])), tree(&ids[0]))]).unwrap(), Some(vec![back]), "the old tree's last entries the new one lacks");
        assert_eq!(tree_diffs(&g, &[(Some(tree(&ids[0])), "0".repeat(40))]).unwrap(), None, "a tree the repository does not hold");
        assert!(tree_diffs(&g, &[(None, ids[0].clone())]).is_err(), "a commit is not a tree");
    }

    #[test]
    fn a_merge_touches_what_its_first_parent_lacks() {
        let (r, [_, _, _, c, m]) = merged();
        let h = read(&r, "");
        assert_eq!(h.commits[&m].touched, Some(["f1.txt".to_string(), "f2.txt".to_string()].into()));
        assert_eq!(h.commits[&c].touched, Some(["c.txt".to_string()].into()));
    }

    #[test]
    fn a_clone_missing_trees_reads_no_touched() {
        let (src, ids) = changes();
        let treeless = clone_of(&src, &["--filter=tree:0", "--no-checkout"]);
        let before = out_of(&treeless, &["count-objects", "-v"]);
        let h = read(&treeless, "");
        assert!(h.trees_missing && h.commits.values().all(|c| c.touched.is_none()));
        assert_eq!(out_of(&treeless, &["count-objects", "-v"]), before, "nothing fetched");
        let blobless = read(&clone_of(&src, &["--filter=blob:none", "--no-checkout"]), "");
        let full = read(&src, "");
        assert!(!blobless.trees_missing && !full.trees_missing);
        assert_eq!(blobless.commits[&ids[1]].touched, full.commits[&ids[1]].touched, "trees are enough; no blob is read");
    }

    #[test]
    fn a_detached_head_is_its_own_ref() {
        let (r, ids) = chain();
        git_in(&r, &["checkout", "-q", "--detach", &ids[1]]);
        let h = read(&r, "");
        assert_eq!(h.refs[0], Ref { name: "HEAD".to_string(), tip: Some(ids[1].clone()) });
        assert_eq!(h.head, ids[1]);
        assert_eq!(h.commits.len(), 3, "main's tip is still read");
    }

    #[test]
    fn a_latin1_message_is_decoded_and_another_encoding_is_lossy() {
        let r = repo(&[("a.txt", "a\n")]);
        let tree = out_of(&r, &["rev-parse", "HEAD^{tree}"]);
        let head = |enc: &str| format!("tree {tree}\nauthor A <a@example.org> 1797793585 +0000\ncommitter A <a@example.org> 1797793585 +0000\nencoding {enc}\n\n");
        let mut latin = head("ISO-8859-1").into_bytes();
        latin.extend(b"Caf\xe9\n");
        let mut sjis = head("Shift_JIS").into_bytes();
        sjis.extend(b"\x82\xa0\n");
        let ids: Vec<String> = [latin, sjis].iter().map(|b| git_stdin_bytes(&r, &["hash-object", "-t", "commit", "-w", "--stdin"], b)).collect();
        for (n, id) in ids.iter().enumerate() {
            git_in(&r, &["update-ref", &format!("refs/heads/e{n}"), id]);
        }
        let h = read(&r, "");
        assert_eq!((h.commits[&ids[0]].text.as_deref(), h.commits[&ids[0]].lossy), (Some("Café\n"), false));
        assert_eq!((h.commits[&ids[1]].text.as_deref(), h.commits[&ids[1]].lossy), (Some("\u{FFFD}\u{FFFD}\n"), true));
    }

    #[test]
    fn the_three_forms_and_their_near_misses() {
        use MrForm::*;
        assert_eq!(mr_of("Add c (#12)"), Some((12, SquashSubject, "Add c".to_string())));
        assert_eq!(mr_of("Add c (#12)  \n\nBody (#3)\n"), Some((12, SquashSubject, "Add c".to_string())));
        assert_eq!(mr_of("Merge pull request #7 from ann/feat\n\nFeat title\n"), Some((7, MergePullRequest, "Feat title".to_string())));
        assert_eq!(mr_of("Merge pull request #7 from ann/feat\n"), Some((7, MergePullRequest, String::new())));
        assert_eq!(mr_of("Merge branch 'f' into 'main'\n\nTitle\n\nSee merge request grp/proj!34\n"), Some((34, GitLabMergeRequest, "Title".to_string())));
        assert_eq!(mr_of("Merge pull request #7 from a/b (#9)\n\nT\n"), Some((7, MergePullRequest, "T".to_string())), "a merge-commit form wins");
        assert_eq!(mr_of("Fix (#007)"), Some((7, SquashSubject, "Fix".to_string())));
        assert_eq!(mr_of("Merge branch 'f'\n\nSee merge request g/p!3\n"), Some((3, GitLabMergeRequest, String::new())), "the request line is no title");
        assert_eq!(mr_of("Fix\t(#4)\r\n"), Some((4, SquashSubject, "Fix".to_string())));
        for miss in ["Fix (#12)\u{a0}", "Fix (#12) later", "Merge pull request from x", "Merge pull request #x from y", "T\n\nSee merge request !x\n", "T\n\nSee merge request a b!3\n", "(#12345678901234567890)", "Fix (#)", "Fix #12)", ""] {
            assert_eq!(mr_of(miss), None, "{miss:?}");
        }
    }

    #[test]
    fn a_merge_commit_includes_what_its_second_parent_brings() {
        let (r, [a, f1, f2, c, m]) = merged();
        git_in(&r, &["commit", "-q", "--allow-empty", "-m", "Squashed (#5)"]);
        let squash = out_of(&r, &["rev-parse", "HEAD"]);
        let h = read(&r, "");
        let seven = &h.mrs[&7];
        assert_eq!((seven.merged_as.iter().collect::<Vec<_>>(), &seven.includes), (vec![&m], &[f1, f2].into()));
        assert_eq!(seven.forms, [MrForm::MergePullRequest].into());
        assert_eq!(seven.titles, ["Feat title".to_string()].into());
        let five = &h.mrs[&5];
        assert_eq!((five.merged_as.iter().collect::<Vec<_>>(), five.includes.len()), (vec![&squash], 0), "a squash request includes nothing");
        assert_eq!(h.mrs.len(), 2, "{a} and {c} are no requests");
    }

    #[test]
    fn a_number_on_two_commits_is_one_request() {
        let r = repo(&[("a.txt", "a\n")]);
        git_in(&r, &["commit", "-q", "--allow-empty", "-m", "A (#5)"]);
        let first = out_of(&r, &["rev-parse", "HEAD"]);
        git_in(&r, &["checkout", "-q", "-b", "release", "HEAD~1"]);
        git_in(&r, &["commit", "-q", "--allow-empty", "-m", "A (#5)\n\n(cherry picked from commit x)"]);
        let pick = out_of(&r, &["rev-parse", "HEAD"]);
        git_in(&r, &["checkout", "-q", "main"]);
        let h = read(&r, "");
        assert_eq!(h.mrs.len(), 1);
        assert_eq!(h.mrs[&5].merged_as, [first, pick].into());
        assert_eq!(h.mrs[&5].titles, ["A".to_string()].into());
    }

    #[test]
    fn a_shallow_merge_includes_only_what_was_read() {
        let (src, [_, _, f2, _, m]) = merged();
        let dst = clone_of(&src, &["--depth", "2"]);
        let h = read(&dst, "");
        assert_eq!(h.mrs[&7].merged_as, [m].into());
        assert_eq!(h.mrs[&7].includes, [f2].into(), "f1 is past the boundary");
    }

    #[test]
    fn trailers_follow_gits_rule() {
        // each list as git 2.51's `log --format=%(trailers:only,unfold)` printed it for a
        // commit of the same message (log reads a `---` line as text, not as a divider,
        // and starts after any blank lines that open the message)
        let kv = |pairs: &[(&str, &str)]| -> Vec<(String, String)> { pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect() };
        let (ann, bo, b) = ("Ann Example <ann@example.org>", "Bo Example <bo@example.org>", "B <b@example.org>");
        let cases = [
            ("Pure.\n\nCo-authored-by: Ann Example <ann@example.org>\nReviewed-by: Bo Example <bo@example.org>\n", kv(&[("Co-authored-by", ann), ("Reviewed-by", bo)])),
            ("Mixed with sign-off.\n\nSome words here\nmore words\nSigned-off-by: Ann Example <ann@example.org>\n", kv(&[("Signed-off-by", ann)])),
            ("Mixed without.\n\nSome words here\nmore words\nReviewed-by: Bo Example <bo@example.org>\n", kv(&[])),
            ("One: paragraph only\n", kv(&[])),
            ("Subject: only\nSigned-off-by: A <a@example.org>\n", kv(&[])),
            ("Folded.\n\nCo-authored-by: Ann\n  Example <ann@example.org>\nKey  : spaced\n", kv(&[("Co-authored-by", ann), ("Key", "spaced")])),
            ("Comment.\n\nBody.\n\n#123 a comment line\nAcked-by: Bo <bo@example.org>\n", kv(&[("Acked-by", "Bo <bo@example.org>")])),
            ("Divider.\n\nBody.\n\nSigned-off-by: A <a@example.org>\n---\nnot: a trailer\n", kv(&[("Signed-off-by", "A <a@example.org>"), ("not", "a trailer")])),
            ("Divider before.\n\nBody.\n---\nupdated: x\n\nSigned-off-by: S <s@example.org>\n", kv(&[("Signed-off-by", "S <s@example.org>")])),
            ("CRLF divider.\r\n\r\nBody.\r\n---\r\n\r\nSigned-off-by: R <r@example.org>\r\n", kv(&[("Signed-off-by", "R <r@example.org>")])),
            ("Divider no space.\n\nBody.\n\nAcked-by: B <b@example.org>\n---x\nTested-by: C <c@example.org>\n", kv(&[])),
            ("Pick.\n\nBody.\n\nReviewed-by: B <b@example.org>\n(cherry picked from commit abc)\n", kv(&[("Reviewed-by", b)])),
            ("Conflicts.\n\nBody.\n\nAcked-by: B <b@example.org>\n\nConflicts:\n\ta.c\n", kv(&[("Acked-by", b)])),
            ("Scissors.\n\nBody.\n\nAcked-by: B <b@example.org>\n# ------------------------ >8 ------------------------\nTested-by: C <c@example.org>\n", kv(&[("Acked-by", b)])),
            ("Words.\n\nKey word: x\nAcked-by: B <b@example.org>\n", kv(&[])),
            ("No final break.\n\nAcked-by: B <b@example.org>", kv(&[("Acked-by", b)])),
            ("Trailing blanks.\n\nAcked-by: B <b@example.org>\n\n\n", kv(&[("Acked-by", b)])),
            ("Quarter.\n\na\nb\nc\nd\ne\nf\nSigned-off-by: S <s@example.org>\nAcked-by: B <b@example.org>\n", kv(&[("Signed-off-by", "S <s@example.org>"), ("Acked-by", b)])),
            ("Under.\n\na\nb\nc\nd\ne\nf\ng\nSigned-off-by: S <s@example.org>\nAcked-by: B <b@example.org>\n", kv(&[])),
            ("Continued after other.\n\nSigned-off-by: S <s@example.org>\nfree text\n  indented\nAcked-by: B\n  <b@example.org>\n", kv(&[("Signed-off-by", "S <s@example.org>"), ("Acked-by", b)])),
            ("Empty value.\n\nAcked-by:\nTested-by:   \n", kv(&[("Acked-by", ""), ("Tested-by", "")])),
            ("Tab.\n\nAcked-by:\tB <b@example.org>\n\tcontinued\n", kv(&[("Acked-by", "B <b@example.org> continued")])),
            ("CRLF.\r\n\r\nAcked-by: B <b@example.org>\r\n", kv(&[("Acked-by", b)])),
            ("\n\nLeading blank.\n\nAcked-by: B <b@example.org>\n", kv(&[("Acked-by", b)])),
            ("Comment title.\n# c\n\nAcked-by: B <b@example.org>\n", kv(&[("Acked-by", b)])),
            ("\nAcked-by: B <b@example.org>\n", kv(&[])),
            ("Spaces.\n\nAcked-by: B <b@example.org>\n  \n\t\n", kv(&[("Acked-by", b)])),
            ("Spaces only.\n\n  \n", kv(&[])),
            ("x", kv(&[])),
            ("", kv(&[])),
        ];
        for (text, want) in cases {
            assert_eq!(trailers(text), want, "{text:?}");
        }
    }

    #[test]
    fn each_known_key_links_and_others_keep_theirs() {
        let keys = ["Signed-off-by", "co-authored-by", "Reviewed-by", "Acked-by", "Tested-by", "Reported-by", "Suggested-by", "Helped-by", "Cc"];
        let mut message = "Known keys.\n\n".to_string();
        for (n, key) in keys.iter().enumerate() {
            message += &format!("{key}: P{n} Example <p{n}@example.org>\n");
        }
        message += "Approved-by: Bo Example <bo@example.org>\nGenerated-by: a tool\nAssisted-by: @bo-example\n";
        let r = repo(&[("a.txt", "a\n")]);
        git_in(&r, &["commit", "-q", "--allow-empty", "-m", &message]);
        let h = read(&r, "");
        let head = &h.commits[&h.head];
        let links: Vec<&str> = head.trailer_links.iter().map(|(link, _)| *link).collect();
        assert_eq!(links, ["signedOffBy", "coAuthoredBy", "reviewedBy", "ackedBy", "testedBy", "reportedBy", "suggestedBy", "helpedBy", "cc"]);
        let ids: BTreeSet<&String> = head.trailer_links.iter().map(|(_, id)| id).collect();
        assert_eq!(ids.len(), 9);
        assert!(ids.iter().all(|id| head.persons.contains(*id)), "each is the text's own token");
        let others: Vec<(usize, &str, usize)> = head.other_trailers.iter().map(|t| (t.n, t.key.as_str(), t.persons.len())).collect();
        assert_eq!(others, [(10, "Approved-by", 1), (12, "Assisted-by", 1)], "a value naming no one is no node");
        let text = head.text.as_deref().unwrap();
        assert!(!text.contains("example.org") && text.contains("Generated-by: a tool") && text.contains("Approved-by: [person:"), "{text}");
    }

    #[test]
    fn a_trailer_and_an_author_are_one_person() {
        let r = repo(&[("a.txt", "a\n")]);
        git_in(&r, &["-c", "user.name=Ann Example", "-c", "user.email=ann@old.example.org", "commit", "-q", "--allow-empty", "-m", "Mine.\n\nSigned-off-by: Ann Example <ann@old.example.org>"]);
        let h = read(&r, "Ann Example <ann@example.org> <ann@old.example.org>\n");
        let head = &h.commits[&h.head];
        assert_eq!(head.trailer_links, [("signedOffBy", head.author.clone().unwrap())]);
        assert_eq!(head.author.as_deref(), Some(person_id(&salt(), "Ann Example", "ann@example.org").as_str()), "after the mailmap");
    }
}
