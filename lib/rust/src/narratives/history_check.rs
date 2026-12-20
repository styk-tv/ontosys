//! The checker of history narratives: each fact the extractor read from raw
//! objects, asked again of git's own commands (`rev-list --count`, `log`,
//! `for-each-ref`). A fact the two disagree on is removed before anything
//! is written, and counted.


use super::git::Git;
use super::history::{decode, ident, History};
use super::people::{person_id, tokenize, Mailmap, Salt};
use anyhow::ensure;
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
/// (raw), declared encoding and message, in that order, NUL between them.
const FORMAT: &str = "%H%x00%P%x00%an%x00%ae%x00%cn%x00%ce%x00%cd%x00%e%x00%B";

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
}

/// `log`'s records in [`FORMAT`], each ended by NUL, by commit id.
pub(crate) fn parse_log(bytes: &[u8]) -> anyhow::Result<BTreeMap<String, Logged>> {
    let fields: Vec<&[u8]> = bytes.split(|&b| b == 0).collect();
    ensure!(fields.len() % 9 == 1 && fields.last().is_some_and(|f| f.is_empty()), "git log's records do not parse");
    let text = |f: &[u8]| String::from_utf8_lossy(f).into_owned();
    Ok(fields
        .chunks_exact(9)
        .map(|f| {
            let logged = Logged {
                parents: text(f[1]).split_whitespace().map(str::to_string).collect(),
                author: (text(f[2]), text(f[3])),
                committer: (text(f[4]), text(f[5])),
                date: text(f[6]),
                encoding: text(f[7]),
                message: f[8].to_vec(),
            };
            (text(f[0]), logged)
        })
        .collect())
}

/// Checks every commit and ref against git (V1–V3) and removes what does
/// not agree: a commit git does not list, and any fact of a commit or a
/// ref's tip that git states otherwise.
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
    t.judge("builtAs", h.commits.contains_key(&h.head), || format!("{} is not among the commits kept", h.head));
    let peeled = git.peeled_refs()?;
    for r in h.refs.iter_mut().filter(|r| r.name != "HEAD") {
        let git_tip = peeled.get(&r.name).cloned().flatten();
        if !t.judge("tip", r.tip == git_tip, || format!("{}: read {:?}, git {:?}", r.name, r.tip, git_tip)) {
            r.tip = None;
        }
    }
    Ok(t)
}

#[cfg(test)]
mod tests {
    use super::super::history::{read_history, History};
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
        assert_eq!((t.found, t.kept, t.texts_checked, t.texts_differing, t.lossy), (9, 9, 9, 0, 1));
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

    #[test]
    fn a_log_that_does_not_parse_is_refused() {
        assert!(parse_log(b"a\0b\0").is_err());
        assert_eq!(parse_log(b"").unwrap().len(), 0);
        let one = [&b"f"[..]; 1].iter().map(|_| format!("{}\0\0A\0a@x\0A\0a@x\x001 +0000\0\0m\n\0", "a".repeat(40))).collect::<String>();
        assert_eq!(parse_log(one.as_bytes()).unwrap()[&"a".repeat(40)].message, b"m\n");
    }
}
