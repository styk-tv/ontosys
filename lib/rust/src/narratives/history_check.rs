//! The checker of history narratives: each fact the extractor read from raw
//! objects, asked again of git's own commands (`rev-list --count`, `log`,
//! `log --name-status`, `for-each-ref`, `rev-list` of a merge's range,
//! `notes list`, and
//! `cat-file` for the blobs `notes list` names). A fact the two disagree on
//! is removed before anything is written, and counted. Merge requests are
//! read again from git's messages by a scan of their own.


use super::git::{Git, TagRef};
use super::history::{decode, ident, trailer_people, History, MrForm};
use super::people::{person_id, tokenize, Mailmap, Salt};
use anyhow::{bail, ensure};
use std::collections::{BTreeMap, BTreeSet};

/// What the checker found: commits git counts and those kept, texts and
/// facts verified or removed, by method.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct HistoryTally {
    /// The commits `rev-list --count` reaches from the same tips.
    pub found: usize,
    pub kept: usize,
    /// Messages not read exactly (bytes that are not UTF-8, or another encoding).
    pub lossy: usize,
    pub texts_checked: usize,
    pub texts_differing: usize,
    /// The tag objects git's tag refs name.
    pub tags_found: usize,
    /// The notes git lists for the notes refs read.
    pub notes_found: usize,
    /// The commits kept whose touched paths were not read: shallow
    /// boundaries, or every commit of a clone that lacks trees.
    pub touched_unread: usize,
    pub verified: BTreeMap<&'static str, usize>,
    pub failed: BTreeMap<&'static str, usize>,
    /// What failed, for `build-meta.json`.
    pub failures: Vec<String>,
}

impl HistoryTally {
    /// Counts one check of `method`; a failure is described.
    fn judge(&mut self, method: &'static str, ok: bool, what: impl FnOnce() -> String) -> bool {
        if ok {
            *self.verified.entry(method).or_default() += 1;
        } else {
            *self.failed.entry(method).or_default() += 1;
            self.failures.push(format!("{method} {}", what()));
        }
        ok
    }
}

/// What `log` gives each commit: its parents, identities, committer date
/// (raw), declared encoding, message and trailers (each `Key: value` on its
/// line, unfolded), in that order, NUL between them.
const FORMAT: &str = "%H%x00%P%x00%an%x00%ae%x00%cn%x00%ce%x00%cd%x00%e%x00%B%x00%(trailers:only,unfold)";

/// The fields of one commit in [`FORMAT`].
const FIELDS: usize = 10;

/// One commit as `log` gives it.
#[derive(Debug)]
pub(crate) struct Logged {
    parents: Vec<String>,
    author: (String, String),
    committer: (String, String),
    /// `<epoch> <offset>`.
    date: String,
    encoding: String,
    pub(crate) message: Vec<u8>,
    /// Each trailer's key and value, as git reads them.
    pub(crate) trailers: Vec<(String, String)>,
}

/// `log`'s records in [`FORMAT`], each ended by NUL, by commit id.
pub(crate) fn parse_log(bytes: &[u8]) -> anyhow::Result<BTreeMap<String, Logged>> {
    let fields: Vec<&[u8]> = bytes.split(|&b| b == 0).collect();
    ensure!(fields.len() % FIELDS == 1 && fields.last().is_some_and(|f| f.is_empty()), "git log's records do not parse");
    let text = |f: &[u8]| String::from_utf8_lossy(f).into_owned();
    // git writes each trailer `<key>: <value>`; a key holds no `:`
    let trailer = |line: &str| {
        let (key, value) = line.split_once(':').unwrap_or((line, ""));
        (key.to_string(), value.strip_prefix(' ').unwrap_or(value).to_string())
    };
    Ok(fields
        .chunks_exact(FIELDS)
        .map(|f| {
            let logged = Logged {
                parents: text(f[1]).split_whitespace().map(str::to_string).collect(),
                author: (text(f[2]), text(f[3])),
                committer: (text(f[4]), text(f[5])),
                date: text(f[6]),
                encoding: text(f[7]),
                message: f[8].to_vec(),
                trailers: text(f[9]).lines().map(trailer).collect(),
            };
            (text(f[0]), logged)
        })
        .collect())
}

/// Checks every commit, ref, tag and note against git (V1–V3) and removes
/// what does not agree: a commit git does not list, and any fact of a
/// commit, a ref's tip, a tag or a note that git states otherwise.
pub(crate) fn check_history(git: &Git, h: &mut History, salt: &Salt, mailmap: &Mailmap, decorators: &BTreeSet<String>) -> anyhow::Result<HistoryTally> {
    let mut t = HistoryTally::default();
    let tips: Vec<String> = h.refs.iter().filter_map(|r| r.tip.clone()).collect::<BTreeSet<_>>().into_iter().collect();
    t.found = git.rev_count(&tips)?;
    let mut logged = parse_log(&git.log(FORMAT, false, &tips)?)?;
    // a commit in an encoding the extractor does not decode exactly: its
    // bytes as written, as the extractor read them
    let mut other: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (id, l) in logged.iter().filter(|(_, l)| !l.encoding.is_empty() && !decode(b"", Some(&l.encoding)).1) {
        other.entry(l.encoding.clone()).or_default().push(id.clone());
    }
    for (encoding, ids) in other {
        logged.extend(parse_log(&git.log_verbatim(FORMAT, &encoding, &ids)?)?);
    }
    // V1: the commits git lists are the commits read
    h.commits.retain(|id, _| t.judge("commits", logged.contains_key(id), || format!("{id} read, not listed by git")));
    for id in logged.keys().filter(|id| !h.commits.contains_key(*id)) {
        t.judge("commits", false, || format!("{id} listed by git, not read"));
    }
    let (found, listed) = (t.found, logged.len());
    t.judge("commits", found == listed, || format!("rev-list counts {found}, log lists {listed}"));
    t.kept = h.commits.len();
    let mut requests: Vec<(String, u64, MrForm, String)> = Vec::new();
    let id_of = |(name, address): &(String, String)| {
        let (name, address) = mailmap.map(name, address);
        person_id(salt, &name, &address)
    };
    for (id, c) in h.commits.iter_mut() {
        let l = &logged[id];
        t.lossy += usize::from(c.lossy);
        t.texts_checked += 1;
        let text = tokenize(&String::from_utf8_lossy(&l.message), salt, mailmap, decorators).0;
        if c.text.as_deref() != Some(text.as_str()) {
            t.texts_differing += 1;
            t.failures.push(format!("text {id}"));
            (c.text, c.persons) = (None, BTreeSet::new());
        }
        if let Some((n, form, title)) = scan_request(text.as_bytes()) {
            requests.push((id.clone(), n, form, title));
        }
        let (links, others) = trailer_people(&l.trailers, salt, mailmap, decorators);
        let read_any = !c.trailer_links.is_empty() || !c.other_trailers.is_empty();
        if (read_any || !links.is_empty() || !others.is_empty()) && !t.judge("trailers", c.trailer_links == links && c.other_trailers == others, || id.clone()) {
            (c.trailer_links, c.other_trailers) = (Vec::new(), Vec::new());
        }
        if !t.judge("parent", c.parents == l.parents, || format!("{id}: read {:?}, git {:?}", c.parents, l.parents)) {
            c.parents.clear();
        }
        if !t.judge("authoredBy", c.author.as_deref() == Some(id_of(&l.author).as_str()), || id.clone()) {
            c.author = None;
        }
        if !t.judge("committedBy", c.committer.as_deref() == Some(id_of(&l.committer).as_str()), || id.clone()) {
            c.committer = None;
        }
        let date = ident(&format!("<> {}", l.date)).2;
        if !t.judge("committedAt", c.committed_at == date, || format!("{id}: read {:?}, git {:?}", c.committed_at, l.date)) {
            c.committed_at = None;
        }
    }
    check_requests(git, h, &logged, requests, &mut t)?;
    check_touched(git, h, &tips, &mut t)?;
    t.judge("builtAs", h.commits.contains_key(&h.head), || format!("{} is not among the commits kept", h.head));
    let peeled = git.peeled_refs()?;
    for r in h.refs.iter_mut().filter(|r| r.name != "HEAD" && !r.name.starts_with("refs/notes/")) {
        let git_tip = peeled.get(&r.name).cloned().flatten();
        if !t.judge("tip", r.tip == git_tip, || format!("{}: read {:?}, git {:?}", r.name, r.tip, git_tip)) {
            r.tip = None;
        }
    }
    let text_of = |bytes: &[u8]| tokenize(&String::from_utf8_lossy(bytes), salt, mailmap, decorators).0;
    check_tags(git, h, &peeled, &id_of, &text_of, &mut t)?;
    check_notes(git, h, &text_of, &mut t)?;
    Ok(t)
}

/// Checks every annotated tag against `for-each-ref`: that its ref names a
/// tag object (and that every tag object's ref was read), the commit it
/// tags by git's peeling, its tagger and its message.
fn check_tags(git: &Git, h: &mut History, peeled: &BTreeMap<String, Option<String>>, id_of: &dyn Fn(&(String, String)) -> String, text_of: &dyn Fn(&[u8]) -> String, t: &mut HistoryTally) -> anyhow::Result<()> {
    let refs = git.tag_refs()?;
    let objects: BTreeMap<&str, &TagRef> = refs.iter().filter(|r| r.kind == "tag").map(|r| (r.name.as_str(), r)).collect();
    t.tags_found = objects.len();
    for name in objects.keys().filter(|n| !h.tags.contains_key(**n)) {
        t.judge("tagObject", false, || format!("{name}: a tag object, not read"));
    }
    h.tags.retain(|name, _| t.judge("tagObject", objects.contains_key(name.as_str()), || format!("{name}: names no tag object in git")));
    for (name, tag) in h.tags.iter_mut() {
        let g = objects[name.as_str()];
        let target = peeled.get(name).cloned().flatten();
        if !t.judge("tags", tag.target == target, || format!("{name}: read {:?}, git {target:?}", tag.target)) {
            tag.target = None;
        }
        let tagger = (!g.tagger.0.is_empty() || !g.tagger.1.is_empty()).then(|| id_of(&g.tagger));
        if (tag.tagger.is_some() || tagger.is_some()) && !t.judge("taggedBy", tag.tagger == tagger, || name.clone()) {
            tag.tagger = None;
        }
        t.texts_checked += 1;
        if tag.text.as_deref() != Some(text_of(&g.contents).as_str()) {
            t.texts_differing += 1;
            t.failures.push(format!("text {name}"));
            (tag.text, tag.persons) = (None, BTreeSet::new());
        }
    }
    Ok(())
}

/// Checks every note against `notes list` of its ref: the object it
/// annotates and its blob (and that every note git lists was read), and its
/// text against the bytes git gives for that blob. A notes ref read as
/// unread is one git cannot list either.
fn check_notes(git: &Git, h: &mut History, text_of: &dyn Fn(&[u8]) -> String, t: &mut HistoryTally) -> anyhow::Result<()> {
    let mut said: BTreeMap<(String, String), String> = BTreeMap::new();
    for r in h.refs.iter().filter(|r| r.name.starts_with("refs/notes/")) {
        if h.notes_unread.contains(&r.name) {
            t.judge("annotates", git.notes(&r.name).is_err(), || format!("{}: read as unread, git lists its notes", r.name));
            continue;
        }
        said.extend(git.notes(&r.name)?.into_iter().map(|(blob, object)| ((r.name.clone(), object), blob)));
    }
    t.notes_found = said.len();
    for ((notes_ref, object), blob) in said.iter().filter(|(key, _)| !h.notes.contains_key(*key)) {
        t.judge("annotates", false, || format!("{notes_ref} {object}: git lists blob {blob}, not read"));
    }
    h.notes.retain(|(notes_ref, object), n| t.judge("annotates", said.get(&(notes_ref.clone(), object.clone())) == Some(&n.blob), || format!("{notes_ref} {object}: blob {}", n.blob)));
    let blobs: Vec<String> = h.notes.values().map(|n| n.blob.clone()).collect();
    for (n, bytes) in h.notes.values_mut().zip(git.blobs(&blobs)?) {
        let text = bytes.map(|b| text_of(&b));
        if n.text.is_some() || text.is_some() {
            t.texts_checked += 1;
            if n.text != text {
                t.texts_differing += 1;
                t.failures.push(format!("text {} {}", n.notes_ref, n.object));
                (n.text, n.persons) = (None, BTreeSet::new());
            }
        }
    }
    Ok(())
}

/// Checks each commit's touched paths against `log --name-status` (first
/// parent, a root against nothing): a set git does not list is dropped. A
/// shallow boundary's is not read, and git's is not compared. When the
/// clone lacks trees none is read, and git must fail to list them too.
fn check_touched(git: &Git, h: &mut History, tips: &[String], t: &mut HistoryTally) -> anyhow::Result<()> {
    t.touched_unread = h.commits.values().filter(|c| c.touched.is_none()).count();
    if h.trees_missing {
        t.judge("touched", git.log("@%H", true, tips).is_err(), || "trees read as missing, while git lists the changes".to_string());
        return Ok(());
    }
    let listed = parse_name_status(&git.log("@%H", true, tips)?)?;
    for (id, c) in h.commits.iter_mut().filter(|(_, c)| c.touched.is_some()) {
        if !t.judge("touched", c.touched.as_ref() == listed.get(id), || id.clone()) {
            c.touched = None;
        }
    }
    Ok(())
}

/// `log -z --name-status`'s records in `@%H`: each commit's id, then its
/// status and path pairs, the first status after a line break. A status is
/// one capital letter; the token after it is a path, whatever it holds.
pub(crate) fn parse_name_status(bytes: &[u8]) -> anyhow::Result<BTreeMap<String, BTreeSet<String>>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let mut at: Option<String> = None;
    let mut tokens = bytes.split(|&b| b == 0);
    while let Some(token) = tokens.next() {
        match token.strip_prefix(b"\n").unwrap_or(token) {
            [] => {}
            [b'@', id @ ..] => {
                let id = String::from_utf8_lossy(id).into_owned();
                out.entry(id.clone()).or_default();
                at = Some(id);
            }
            [status] if status.is_ascii_uppercase() => match (&at, tokens.next()) {
                (Some(id), Some(path)) if !path.is_empty() => {
                    out.entry(id.clone()).or_default().insert(String::from_utf8_lossy(path).into_owned());
                }
                _ => bail!("git log's changes do not parse: a status without its commit or its path"),
            },
            other => bail!("git log's changes do not parse at {:?}", String::from_utf8_lossy(other)),
        }
    }
    Ok(out)
}

/// What git's messages say of one merge request.
#[derive(Default)]
struct Said {
    commits: BTreeSet<String>,
    forms: BTreeSet<MrForm>,
    titles: BTreeSet<String>,
    includes: BTreeSet<String>,
}

/// Checks every merge request against what git's messages say: each commit
/// it is merged as, its forms and titles, and the commits a merge includes
/// (`rev-list` of the second parent but not the first, among the commits
/// kept). What disagrees is removed; a request left with no commit is
/// dropped. What git says and the extractor did not read is counted.
fn check_requests(git: &Git, h: &mut History, logged: &BTreeMap<String, Logged>, requests: Vec<(String, u64, MrForm, String)>, t: &mut HistoryTally) -> anyhow::Result<()> {
    let mut said: BTreeMap<u64, Said> = BTreeMap::new();
    for (id, n, form, title) in requests {
        let s = said.entry(n).or_default();
        if let ([first, second, ..], false) = (&logged[&id].parents[..], form == MrForm::SquashSubject) {
            s.includes.extend(git.range(second, first)?.into_iter().filter(|c| h.commits.contains_key(c)));
        }
        s.forms.insert(form);
        s.titles.extend((!title.is_empty()).then_some(title));
        s.commits.insert(id);
    }
    let none = Said::default();
    for (n, mr) in h.mrs.iter_mut() {
        let s = said.get(n).unwrap_or(&none);
        let merged_as = std::mem::take(&mut mr.merged_as);
        for id in s.commits.difference(&merged_as) {
            t.judge("mergedAs", false, || format!("request {n}: git names {id}, not read"));
        }
        for id in s.includes.difference(&mr.includes) {
            t.judge("includesCommit", false, || format!("request {n}: git includes {id}, not read"));
        }
        mr.merged_as = merged_as.into_iter().filter(|id| t.judge("mergedAs", s.commits.contains(id), || format!("request {n}: {id}"))).collect();
        mr.forms.retain(|f| t.judge("form", s.forms.contains(f), || format!("request {n}: {f:?}")));
        mr.titles.retain(|x| t.judge("title", s.titles.contains(x), || format!("request {n}: {x:?}")));
        mr.includes.retain(|id| t.judge("includesCommit", s.includes.contains(id), || format!("request {n}: {id}")));
    }
    for (n, s) in said.iter().filter(|(n, _)| !h.mrs.contains_key(n)) {
        for id in &s.commits {
            t.judge("mergedAs", false, || format!("request {n}: git names {id}, not read"));
        }
    }
    h.mrs.retain(|_, mr| !mr.merged_as.is_empty());
    Ok(())
}

/// The merge request a message names, read again byte by byte: a subject
/// `Merge pull request #N from …`, else a line `See merge request <path>!N`
/// (a path with no ASCII whitespace), else a subject ending `(#N)`. The
/// title of a merge form is the first non-empty line after the subject,
/// unless that is the request line; the title of a subject form is the
/// subject before `(#`. Lines are trimmed of ASCII whitespace; a number is
/// 1 to 19 digits.
fn scan_request(text: &[u8]) -> Option<(u64, MrForm, String)> {
    const PULL: &[u8] = b"Merge pull request #";
    const SEE: &[u8] = b"See merge request ";
    let lines: Vec<&[u8]> = text.split(|&b| b == b'\n').collect();
    let digits = |b: &[u8]| -> Option<u64> {
        let ok = (1..=19).contains(&b.len()) && b.iter().all(u8::is_ascii_digit);
        ok.then(|| b.iter().fold(0u64, |n, d| n * 10 + u64::from(d - b'0')))
    };
    let owned = |b: &[u8]| String::from_utf8_lossy(b).into_owned();
    let title = || match lines.iter().skip(1).map(|l| l.trim_ascii()).find(|l| !l.is_empty()) {
        Some(l) if !l.starts_with(SEE) => owned(l),
        _ => String::new(),
    };
    if let Some(rest) = lines[0].strip_prefix(PULL) {
        let end = rest.iter().position(|b| !b.is_ascii_digit()).unwrap_or(rest.len());
        match digits(&rest[..end]) {
            Some(n) if rest[end..].starts_with(b" from ") => return Some((n, MrForm::MergePullRequest, title())),
            _ => {}
        }
    }
    for line in lines.iter().map(|l| l.trim_ascii()) {
        let Some(rest) = line.strip_prefix(SEE) else { continue };
        let Some(bang) = rest.iter().rposition(|&b| b == b'!') else { continue };
        let path = &rest[..bang];
        match digits(&rest[bang + 1..]) {
            Some(n) if !path.is_empty() && !path.iter().any(u8::is_ascii_whitespace) => return Some((n, MrForm::GitLabMergeRequest, title())),
            _ => {}
        }
    }
    let subject = lines[0].trim_ascii_end().strip_suffix(b")")?;
    let open = subject.windows(2).rposition(|w| w == b"(#")?;
    Some((digits(&subject[open + 2..])?, MrForm::SquashSubject, owned(subject[..open].trim_ascii())))
}

#[cfg(test)]
mod tests {
    use super::super::history::{mr_of, read_history, History, MergeRequest, MrForm, Note, Tag};
    use super::super::people::{salt, Mailmap, Salt};
    use super::super::git::Git;
    use super::super::testrepo::*;
    use super::*;

    fn s() -> Salt {
        salt(&["0".repeat(40)]).unwrap()
    }

    fn read(r: &std::path::Path) -> (Git, History) {
        let g = Git::open(r);
        let h = read_history(&g, &g.head().unwrap().unwrap(), &s(), &Mailmap::parse(""), &BTreeSet::new()).unwrap();
        (g, h)
    }

    fn check(g: &Git, h: &mut History) -> HistoryTally {
        check_history(g, h, &s(), &Mailmap::parse(""), &BTreeSet::new()).unwrap()
    }

    /// A merged history with tags, a signed commit, a message with no final
    /// line break, and a Latin-1 and a Shift_JIS message.
    fn rich() -> (Repo, [String; 5], Vec<String>) {
        let (r, ids) = merged();
        git_in(&r, &["tag", "-a", "v1", "-m", "One.", &ids[3]]);
        git_in(&r, &["tag", "light", &ids[1]]);
        let tree = out_of(&r, &["rev-parse", "HEAD^{tree}"]);
        let head = |enc: &str| format!("tree {tree}\nparent {}\nauthor A <a@example.org> 1797793585 +0130\ncommitter A <a@example.org> 1797793585 -0000\n{enc}", ids[4]);
        let raws: Vec<Vec<u8>> = vec![
            [head("gpgsig -----BEGIN-----\n \n -----END-----\n\n").as_bytes(), b"Signed.\n"].concat(),
            [head("\n").as_bytes(), b"No final break"].concat(),
            [head("encoding ISO-8859-1\n\n").as_bytes(), b"Caf\xe9\n"].concat(),
            [head("encoding Shift_JIS\n\n").as_bytes(), b"\x82\xa0\n"].concat(),
        ];
        let extra: Vec<String> = raws.iter().map(|b| git_stdin_bytes(&r, &["hash-object", "-t", "commit", "-w", "--stdin"], b)).collect();
        for (n, id) in extra.iter().enumerate() {
            git_in(&r, &["update-ref", &format!("refs/heads/raw{n}"), id]);
        }
        (r, ids, extra)
    }

    #[test]
    fn the_checker_agrees_with_git_on_a_rich_history() {
        let (r, ids, extra) = rich();
        let (g, mut h) = read(&r);
        let before = h.commits.clone();
        let t = check(&g, &mut h);
        assert_eq!(t.failed, BTreeMap::new(), "{:?}", t.failures);
        assert_eq!((t.found, t.kept, t.texts_checked, t.texts_differing, t.lossy), (9, 9, 10, 0, 1), "nine commits' texts and tag v1's");
        assert_eq!(h.commits, before, "nothing removed");
        for method in ["commits", "parent", "authoredBy", "committedBy", "committedAt", "tip", "builtAs"] {
            assert!(t.verified.get(method).is_some_and(|&n| n > 0), "{method}: {:?}", t.verified);
        }
        assert_eq!(h.commits[&extra[1]].text.as_deref(), Some("No final break"));
        assert_eq!(h.commits[&ids[4]].parents.len(), 2);
    }

    #[test]
    fn a_tampered_fact_is_removed_and_counted() {
        let (r, ids, _) = rich();
        let (g, mut h) = read(&r);
        let c = h.commits.get_mut(&ids[2]).unwrap();
        c.text = Some("changed".into());
        c.parents = vec![ids[0].clone()];
        c.author = Some("0".repeat(16));
        c.committed_at = Some("2000-01-01T00:00:00+00:00".into());
        h.commits.get_mut(&ids[1]).unwrap().committer = None;
        h.refs.iter_mut().find(|r| r.name == "refs/tags/v1").unwrap().tip = Some(ids[0].clone());
        let t = check(&g, &mut h);
        let failed: Vec<(&str, usize)> = t.failed.iter().map(|(k, v)| (*k, *v)).collect();
        assert_eq!(failed, [("authoredBy", 1), ("committedAt", 1), ("committedBy", 1), ("parent", 1), ("tip", 1)]);
        assert_eq!(t.texts_differing, 1);
        let c = &h.commits[&ids[2]];
        assert_eq!((c.text.as_ref(), c.parents.len(), c.author.as_ref(), c.committed_at.as_ref()), (None, 0, None, None));
        assert!(c.persons.is_empty());
        assert_eq!(h.refs.iter().find(|r| r.name == "refs/tags/v1").unwrap().tip, None);
        assert_eq!(t.failures.len(), 6, "{:?}", t.failures);
    }

    #[test]
    fn commits_git_does_not_list_are_dropped_and_missing_ones_counted() {
        let (r, ids) = chain();
        let (g, mut h) = read(&r);
        let mut fake = h.commits[&ids[0]].clone();
        fake.id = "f".repeat(40);
        h.commits.insert(fake.id.clone(), fake);
        h.commits.remove(&ids[1]);
        let t = check(&g, &mut h);
        assert_eq!(t.failed.get("commits"), Some(&2));
        assert_eq!((t.found, t.kept), (3, 2));
        assert!(!h.commits.contains_key(&"f".repeat(40)));
    }

    #[test]
    fn a_shallow_boundary_is_what_git_says() {
        let (src, _) = chain();
        let dst = clone_of(&src, &["--depth", "1"]);
        let (g, mut h) = read(&dst);
        let t = check(&g, &mut h);
        assert_eq!(t.failed, BTreeMap::new(), "{:?}", t.failures);
        assert_eq!((t.found, t.kept), (1, 1));
    }

    /// [`merged`]'s request 7, a squash request 5 and a GitLab merge of
    /// request 34.
    fn requests() -> (Repo, [String; 5], String, String) {
        let (r, ids) = merged();
        git_in(&r, &["commit", "-q", "--allow-empty", "-m", "Squashed (#5)"]);
        let squash = out_of(&r, &["rev-parse", "HEAD"]);
        git_in(&r, &["checkout", "-q", "-b", "g", &ids[0]]);
        git_in(&r, &["commit", "-q", "--allow-empty", "-m", "G"]);
        git_in(&r, &["checkout", "-q", "main"]);
        git_in(&r, &["merge", "-q", "--no-ff", "g", "-m", "Merge branch 'g' into 'main'\n\nG title\n\nSee merge request grp/proj!34"]);
        let gitlab = out_of(&r, &["rev-parse", "HEAD"]);
        (r, ids, squash, gitlab)
    }

    #[test]
    fn requests_are_checked_against_git() {
        let (r, ids, squash, gitlab) = requests();
        let (g, mut h) = read(&r);
        let before = h.mrs.clone();
        let t = check(&g, &mut h);
        assert_eq!(t.failed, BTreeMap::new(), "{:?}", t.failures);
        assert_eq!(h.mrs, before);
        for method in ["mergedAs", "form", "title", "includesCommit"] {
            assert!(t.verified.get(method).is_some_and(|&n| n > 0), "{method}: {:?}", t.verified);
        }
        assert_eq!((h.mrs[&5].merged_as.iter().next(), h.mrs[&34].merged_as.iter().next()), (Some(&squash), Some(&gitlab)));
        assert_eq!(h.mrs[&34].includes.len(), 1);

        let (g, mut h) = read(&r);
        let seven = h.mrs.get_mut(&7).unwrap();
        seven.includes.remove(&ids[1]);
        seven.includes.insert(ids[0].clone());
        seven.titles.insert("Wrong".into());
        seven.forms.insert(MrForm::SquashSubject);
        h.mrs.insert(99, MergeRequest { number: 99, merged_as: [ids[3].clone()].into(), ..MergeRequest::default() });
        h.mrs.remove(&5);
        h.mrs.get_mut(&34).unwrap().merged_as.clear();
        let t = check(&g, &mut h);
        let failed: Vec<(&str, usize)> = t.failed.iter().map(|(k, v)| (*k, *v)).collect();
        assert_eq!(failed, [("form", 1), ("includesCommit", 2), ("mergedAs", 3), ("title", 1)], "{:?}", t.failures);
        assert_eq!(h.mrs.keys().collect::<Vec<_>>(), [&7], "a request with no commit left is dropped");
        assert_eq!(h.mrs[&7], MergeRequest { includes: [ids[2].clone()].into(), ..before[&7].clone() });
    }

    #[test]
    fn the_scan_and_the_extractor_read_requests_alike() {
        let cases = [
            "Add c (#12)",
            "Add c (#12)  \n\nBody (#3)\n",
            "Fix\t(#4)\r\n",
            "Fix (#007)",
            "(#5)",
            "x (#1) (#2)",
            "Caf\u{e9} (#3)",
            "Merge pull request #7 from ann/feat\n\nFeat title\n",
            "Merge pull request #7 from ann/feat\n",
            "Merge pull request #7 from a/b (#9)\n\nT\n",
            "Merge pull request #7 from b\n\nSee merge request a/b!5\n",
            "Merge pull request #7 fromage (#8)",
            "Merge pull request #12345678901234567890 from x",
            "Merge branch 'f' into 'main'\n\nTitle\n\nSee merge request grp/proj!34\n",
            "Merge branch 'f'\n\nSee merge request g/p!3\n",
            "T\n  See merge request a/b!5  \n",
            "T\n\nSee merge request a/b!\n",
            "T\nSee merge request a/b!5x\n",
            "T\n\nSee merge request !x\n",
            "T\n\nSee merge request a b!3\n",
            "Fix (#12)\u{a0}",
            "Fix (#12) later",
            "Merge pull request from x",
            "Merge pull request #x from y",
            "(#12345678901234567890)",
            "Fix (#)",
            "Fix #12)",
            "",
        ];
        for text in cases {
            assert_eq!(scan_request(text.as_bytes()), mr_of(text), "{text:?}");
        }
    }

    #[test]
    fn a_shallow_merge_is_what_git_says() {
        let (src, [_, _, f2, _, _]) = merged();
        let dst = clone_of(&src, &["--depth", "2"]);
        let (g, mut h) = read(&dst);
        let t = check(&g, &mut h);
        assert_eq!(t.failed, BTreeMap::new(), "{:?}", t.failures);
        assert_eq!(h.mrs[&7].includes, [f2].into());
    }

    #[test]
    fn a_log_that_does_not_parse_is_refused() {
        assert!(parse_log(b"a\0b\0").is_err());
        assert_eq!(parse_log(b"").unwrap().len(), 0);
        let one = format!("{}\0\0A\0a@x\0A\0a@x\x001 +0000\0\0m\n\0Acked-by: B\nTested-by: \n\0", "a".repeat(40));
        let logged = &parse_log(one.as_bytes()).unwrap()[&"a".repeat(40)];
        assert_eq!(logged.message, b"m\n");
        assert_eq!(logged.trailers, [("Acked-by".to_string(), "B".to_string()), ("Tested-by".to_string(), String::new())]);
    }

    #[test]
    fn the_checker_agrees_with_git_on_trailers() {
        let (r, _, _) = rich();
        let message = "T.\n\nBody.\n\nSigned-off-by: Ann Example <ann@example.org>\nApproved-by: Bo Example <bo@example.org>\nCo-authored-by: Cy\n  Example <cy@example.org>\n";
        git_in(&r, &["commit", "-q", "--allow-empty", "-m", message]);
        let (g, mut h) = read(&r);
        let before = h.commits.clone();
        let t = check(&g, &mut h);
        assert_eq!(t.failed, BTreeMap::new(), "{:?}", t.failures);
        assert_eq!(h.commits, before, "nothing removed");
        assert_eq!(t.verified.get("trailers"), Some(&1), "{:?}", t.verified);
        let head = h.head.clone();
        assert_eq!((h.commits[&head].trailer_links.len(), h.commits[&head].other_trailers.len()), (2, 1));

        let (g, mut h) = read(&r);
        h.commits.get_mut(&head).unwrap().trailer_links.push(("ackedBy", "0".repeat(16)));
        let t = check(&g, &mut h);
        assert_eq!(t.failed.get("trailers"), Some(&1), "{:?}", t.failures);
        let c = &h.commits[&head];
        assert!(c.trailer_links.is_empty() && c.other_trailers.is_empty(), "the commit's trailer links are dropped");
    }

    /// rich(), with a tag naming someone, a tag of a tree, and notes in two refs.
    fn tagged() -> (Repo, [String; 5]) {
        let (r, ids, _) = rich();
        git_in(&r, &["-c", "user.name=Bo Example", "-c", "user.email=bo@example.org", "tag", "-a", "v2", "-m", "Two by Ann Example <ann@example.org>.", &ids[4]]);
        let tree = out_of(&r, &["rev-parse", "HEAD^{tree}"]);
        git_in(&r, &["tag", "-a", "of-tree", "-m", "A tree.", &tree]);
        git_in(&r, &["notes", "add", "-m", "A note.", &ids[0]]);
        git_in(&r, &["notes", "--ref=review", "add", "-m", "Reviewed.", &ids[4]]);
        (r, ids)
    }

    #[test]
    fn the_checker_agrees_with_git_on_tags_and_notes() {
        let (r, _) = tagged();
        let (g, mut h) = read(&r);
        let (tags, notes) = (h.tags.clone(), h.notes.clone());
        let t = check(&g, &mut h);
        assert_eq!(t.failed, BTreeMap::new(), "{:?}", t.failures);
        assert_eq!((h.tags.clone(), h.notes.clone()), (tags, notes), "nothing removed");
        assert_eq!((t.tags_found, t.notes_found, t.texts_checked), (3, 2, 9 + 3 + 2));
        for (method, n) in [("tagObject", 3), ("tags", 3), ("taggedBy", 3), ("annotates", 2)] {
            assert_eq!(t.verified.get(method), Some(&n), "{method}: {:?}", t.verified);
        }
        let tips = h.refs.iter().filter(|r| r.name != "HEAD" && !r.name.starts_with("refs/notes/")).count();
        assert_eq!(t.verified.get("tip"), Some(&tips), "a notes ref has no tip to check");
    }

    #[test]
    fn a_tampered_tag_or_note_is_removed_and_counted() {
        let (r, ids) = tagged();
        let (g, mut h) = read(&r);
        let v1 = h.tags.get_mut("refs/tags/v1").unwrap();
        (v1.target, v1.tagger, v1.text) = (Some(ids[0].clone()), Some("0".repeat(16)), Some("changed".into()));
        let light = Tag { name: "refs/tags/light".into(), text: None, tagger: None, target: None, persons: BTreeSet::new() };
        h.tags.insert(light.name.clone(), light);
        h.tags.remove("refs/tags/v2");
        let first = ("refs/notes/commits".to_string(), ids[0].clone());
        h.notes.get_mut(&first).unwrap().text = Some("changed".into());
        h.notes.get_mut(&("refs/notes/review".to_string(), ids[4].clone())).unwrap().blob = "0".repeat(40);
        let fake = Note { notes_ref: first.0.clone(), object: ids[1].clone(), blob: "1".repeat(40), text: None, persons: BTreeSet::new() };
        h.notes.insert((fake.notes_ref.clone(), fake.object.clone()), fake);
        let t = check(&g, &mut h);
        let failed: Vec<(&str, usize)> = t.failed.iter().map(|(k, v)| (*k, *v)).collect();
        assert_eq!(failed, [("annotates", 2), ("tagObject", 2), ("taggedBy", 1), ("tags", 1)], "{:?}", t.failures);
        assert_eq!(t.texts_differing, 2);
        let v1 = &h.tags["refs/tags/v1"];
        assert_eq!((v1.target.as_ref(), v1.tagger.as_ref(), v1.text.as_ref(), v1.persons.len()), (None, None, None, 0));
        assert_eq!(h.tags.keys().map(String::as_str).collect::<Vec<_>>(), ["refs/tags/of-tree", "refs/tags/v1"]);
        assert_eq!(h.notes.keys().collect::<Vec<_>>(), [&first]);
        assert_eq!(h.notes[&first].text, None);
        assert_eq!(t.failures.len(), 8, "{:?}", t.failures);
    }

    #[test]
    fn notes_a_partial_clone_lacks_are_what_git_cannot_list() {
        let (src, _, _) = refs_fixture();
        for filter in ["--filter=blob:none", "--filter=tree:0"] {
            let c = clone_of(&src, &[filter, "--no-checkout"]);
            git_in(&c, &["fetch", "-q", "origin", "refs/notes/commits:refs/notes/commits"]);
            let (g, mut h) = read(&c);
            let t = check(&g, &mut h);
            assert_eq!(t.failed, BTreeMap::new(), "{filter}: {:?}", t.failures);
            assert_eq!(t.verified.get("annotates"), Some(&1), "{filter}: the note read, or git unable to list it too");
        }
        let (g, mut h) = read(&src);
        h.notes.clear();
        let t = check(&g, &mut h);
        assert_eq!((t.failed.get("annotates"), t.notes_found), (Some(&1), 1), "a note git lists, not read: {:?}", t.failures);
        h.notes_unread.insert("refs/notes/commits".into());
        let t = check(&g, &mut h);
        assert_eq!(t.failed.get("annotates"), Some(&1), "said unread, while git lists its notes: {:?}", t.failures);
    }

    #[test]
    fn touched_is_what_git_lists() {
        let (r, ids) = changes();
        let (g, mut h) = read(&r);
        let before = h.commits.clone();
        let t = check(&g, &mut h);
        assert_eq!(t.failed, BTreeMap::new(), "{:?}", t.failures);
        assert_eq!(h.commits, before, "nothing removed");
        assert_eq!((t.verified.get("touched"), t.touched_unread), (Some(&6), 0));
        let (g, mut h) = read(&r);
        h.commits.get_mut(&ids[1]).unwrap().touched.as_mut().unwrap().insert("b.txt".into());
        let t = check(&g, &mut h);
        assert_eq!(t.failed.get("touched"), Some(&1), "{:?}", t.failures);
        assert_eq!(h.commits[&ids[1]].touched, None, "a set git does not list is dropped");
    }

    #[test]
    fn a_gitlink_the_repository_tells_git_to_ignore_is_still_listed() {
        let (r, ids) = changes();
        git_in(&r, &["config", "diff.ignoreSubmodules", "all"]);
        std::fs::write(r.join(".gitmodules"), "[submodule \"sub\"]\n\tpath = sub\n\turl = ./nowhere\n\tignore = all\n").unwrap();
        let (g, mut h) = read(&r);
        let t = check(&g, &mut h);
        assert_eq!(t.failed, BTreeMap::new(), "{:?}", t.failures);
        assert_eq!(h.commits[&ids[4]].touched, Some(["sub".to_string()].into()));
    }

    #[test]
    fn touched_a_clone_cannot_read_is_what_git_cannot_list() {
        let (src, _) = changes();
        let shallow = clone_of(&src, &["--depth", "2"]);
        let (g, mut h) = read(&shallow);
        let t = check(&g, &mut h);
        assert_eq!(t.failed, BTreeMap::new(), "{:?}", t.failures);
        assert_eq!((t.verified.get("touched"), t.touched_unread), (Some(&1), 1), "the boundary's set is not read, and git's is not compared");
        let treeless = clone_of(&src, &["--filter=tree:0", "--no-checkout"]);
        let (g, mut h) = read(&treeless);
        let t = check(&g, &mut h);
        assert_eq!(t.failed, BTreeMap::new(), "{:?}", t.failures);
        assert_eq!((t.verified.get("touched"), t.touched_unread), (Some(&1), 6), "git cannot list them either");
        let (g, mut h) = read(&src);
        h.trees_missing = true;
        h.commits.values_mut().for_each(|c| c.touched = None);
        let t = check(&g, &mut h);
        assert_eq!(t.failed.get("touched"), Some(&1), "trees said missing, while git lists the changes: {:?}", t.failures);
    }

    #[test]
    fn a_name_status_log_that_does_not_parse_is_refused() {
        let (a, b) = ("a".repeat(40), "b".repeat(40));
        let got = parse_name_status(format!("@{a}\0\nA\0x\0M\0@y\0@{b}\0").as_bytes()).unwrap();
        let want: BTreeMap<String, BTreeSet<String>> = [(a.clone(), ["x".to_string(), "@y".to_string()].into()), (b, BTreeSet::new())].into();
        assert_eq!(got, want, "a path may start with @");
        assert_eq!(parse_name_status(b"").unwrap(), BTreeMap::new());
        for bad in ["A\0x\0".to_string(), format!("@{a}\0\nA\0"), format!("@{a}\0\nA"), format!("@{a}\0xy\0z\0")] {
            assert!(parse_name_status(bad.as_bytes()).is_err(), "{bad:?}");
        }
    }
}
