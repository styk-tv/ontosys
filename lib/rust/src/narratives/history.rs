//! History narratives: every commit on the refs narratives read (HEAD, local
//! and remote branches, tags), its whole message, its parents and people,
//! the refs themselves, and the merge requests the messages name in the
//! forms git holds. Read from raw objects through one cat-file
//! session, walking parents here; the checker (`history_check.rs`) asks
//! git's own commands for the same facts.

use super::git::{Git, RefEntry, Session};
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
}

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

/// What history narratives read.
pub(crate) struct History {
    /// HEAD first, then the refs by name.
    pub refs: Vec<Ref>,
    pub commits: BTreeMap<String, Commit>,
    /// The built commit.
    pub head: String,
    pub mrs: BTreeMap<u64, MergeRequest>,
}

/// Every commit HEAD and the refs reach, each once, by a walk over parents
/// that stops at a shallow clone's boundary.
pub(crate) fn read_history(git: &Git, head: &str, salt: &Salt, mailmap: &Mailmap, decorators: &BTreeSet<String>) -> anyhow::Result<History> {
    let shallow = git.shallow_commits()?;
    let mut session = git.session()?;
    let mut refs = vec![Ref { name: "HEAD".to_string(), tip: Some(head.to_string()) }];
    for r in git.refs()?.into_iter().filter(|r| !r.name.starts_with("refs/notes/")) {
        refs.push(Ref { tip: peel(&mut session, &r)?, name: r.name });
    }
    let mut queue: VecDeque<String> = refs.iter().filter_map(|r| r.tip.clone()).collect();
    let mut commits = BTreeMap::new();
    while let Some(id) = queue.pop_front() {
        if commits.contains_key(&id) {
            continue;
        }
        let (kind, bytes) = session.get(&id)?.with_context(|| format!("the repository holds no commit {id}"))?;
        ensure!(kind == "commit", "{id} is a {kind}, not a commit");
        let commit = parse_commit(&id, &bytes, shallow.contains(&id), salt, mailmap, decorators);
        queue.extend(commit.parents.iter().cloned());
        commits.insert(id, commit);
    }
    let mrs = merge_requests(&commits);
    Ok(History { refs, commits, head: head.to_string(), mrs })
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

/// The commit a ref names, through any tags; None for a tree or a blob.
fn peel(session: &mut Session, r: &RefEntry) -> anyhow::Result<Option<String>> {
    let (mut kind, mut oid) = (r.kind.clone(), r.oid.clone());
    while kind == "tag" {
        let (_, bytes) = session.get(&oid)?.with_context(|| format!("the repository holds no tag {oid}"))?;
        let (headers, _) = split_object(&bytes);
        oid = header(&headers, "object").context("a tag without its object")?;
        kind = header(&headers, "type").context("a tag without its type")?;
    }
    Ok((kind == "commit").then_some(oid))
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
    }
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
        assert_eq!(names, ["HEAD", "refs/heads/feat", "refs/heads/main", "refs/remotes/origin/main", "refs/tags/a", "refs/tags/l"]);
        assert_eq!(h.refs[4].tip.as_ref(), Some(&main[1]), "an annotated tag is peeled to its commit");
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
        let root = read(&src, "");
        assert!(!root.commits[&ids[0]].boundary, "a root has no parents to cut");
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
}
