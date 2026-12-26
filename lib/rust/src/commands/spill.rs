//! # Spilling a build to disk
//!
//! A build that writes to disk sends each batch of triples to a records file as soon as it is made, then sorts the
//! records on disk into the canonical file: sorted by line, each line once. The bytes are the ones the build in
//! memory writes, because its order is a total one (by line) and it does not depend on when a batch was written.
//!
//! - **graph.nt** is sorted by each line as it is before emails are redacted, and written redacted: the build in
//!   memory sorts, then redacts. A record holds the line it sorts by and, when redaction changes it, the line written.
//! - **complexity.nt** is redacted, then sorted.
//!
//! The sort holds at most its buffer of records at once, writes sorted runs (each key stored as what it shares with
//! the one before and the rest), and merges at most [`FAN_IN`] runs at a time.

use crate::ontology::{TermRef, Triple, TripleRef, TripleSet};
use sha2::{Digest, Sha256};
use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};
use std::hash::{Hash, Hasher};
use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

/// The most runs one merge reads at once.
pub(crate) const FAN_IN: usize = 64;

/// The text checked for strict N-Triples at once.
const PIECE: usize = 16 << 20;

/// What one record's place costs a sort's buffer: the place, and the stable sort's copy of half of them.
const PLACE: usize = 48;

/// A records file being written: each record its key (the line it sorts by) and, when it differs, the line written.
pub(crate) struct Records {
    w: BufWriter<File>,
    path: PathBuf,
    /// Records written.
    pub(crate) count: usize,
}

impl Records {
    pub(crate) fn create(path: PathBuf) -> anyhow::Result<Records> {
        let file = File::create(&path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        Ok(Records { w: BufWriter::with_capacity(1 << 20, file), path, count: 0 })
    }

    fn put(&mut self, key: &[u8], written: Option<&[u8]>) -> std::io::Result<()> {
        put_record(&mut self.w, key.len(), key, written)?;
        self.count += 1;
        Ok(())
    }
}

/// What the member links read from the graph built so far: the Go, Python, TypeScript and JavaScript, and Rust
/// member steps.
const READ_BY_MEMBERS: [&str; 12] = [
    "http://www.w3.org/1999/02/22-rdf-syntax-ns#type",
    "http://www.w3.org/2000/01/rdf-schema#label",
    "http://codeontology.org/ontology/hasField",
    "http://example.org/code/hasTypeParameter",
    "http://example.org/code/hasImport",
    "https://ontosys.io/ns/code#importedName",
    "http://example.org/code/filePath",
    "http://example.org/code/importPath",
    "http://example.org/code/importAlias",
    "http://example.org/code/typeAnnotation",
    "http://example.org/code/startLine",
    "http://example.org/code/endLine",
];

/// The triples of the graph the member links read, in the order they were added (a later fact wins in them), held
/// compactly: each distinct text once, each triple as numbers naming its texts.
#[derive(Default)]
pub(crate) struct MemberView {
    text: String,
    /// Where each text ends in `text`; text `i` starts where text `i - 1` ends.
    ends: Vec<usize>,
    /// A text's hash → the first text with that hash.
    ids: HashMap<u64, u32>,
    /// The texts that share their hash with an earlier, different text.
    collided: HashMap<String, u32>,
    rows: Vec<Row>,
}

/// One triple: its predicate's place in [`READ_BY_MEMBERS`], each term's kind and texts.
#[derive(Clone, Copy)]
struct Row {
    s: u32,
    o: u32,
    /// An object's language or datatype.
    o2: u32,
    p: u8,
    s_kind: u8,
    o_kind: u8,
}

const IRI: u8 = 0;
const STRING: u8 = 1;
const LANG_STRING: u8 = 2;
const TYPED: u8 = 3;
const BLANK: u8 = 4;

impl MemberView {
    /// Keep `t` when the member links read its predicate.
    pub(crate) fn add(&mut self, t: &Triple) -> anyhow::Result<()> {
        let Some(p) = READ_BY_MEMBERS.iter().position(|q| *q == t.predicate.as_str()) else { return Ok(()) };
        let (s_kind, s, _) = self.term(t.subject.borrowed())?;
        let (o_kind, o, o2) = self.term(t.object.borrowed())?;
        self.rows.push(Row { s, o, o2, p: p as u8, s_kind, o_kind });
        Ok(())
    }

    /// Keep each of `triples` the member links read.
    pub(crate) fn extend(&mut self, triples: &[Triple]) -> anyhow::Result<()> {
        triples.iter().try_for_each(|t| self.add(t))
    }

    /// The triples kept, in the order they were added.
    pub(crate) fn iter(&self) -> impl Iterator<Item = TripleRef<'_>> {
        self.rows.iter().map(|r| TripleRef {
            subject: self.read(r.s_kind, r.s, 0),
            predicate: READ_BY_MEMBERS[r.p as usize],
            object: self.read(r.o_kind, r.o, r.o2),
        })
    }

    pub(crate) fn len(&self) -> usize {
        self.rows.len()
    }

    fn term(&mut self, t: TermRef<'_>) -> anyhow::Result<(u8, u32, u32)> {
        Ok(match t {
            TermRef::Iri(i) => (IRI, self.intern(i)?, 0),
            TermRef::String(v) => (STRING, self.intern(v)?, 0),
            TermRef::LangString { value, lang } => (LANG_STRING, self.intern(value)?, self.intern(lang)?),
            TermRef::Typed { value, datatype } => (TYPED, self.intern(value)?, self.intern(datatype)?),
            TermRef::BlankNode(b) => (BLANK, self.intern(b)?, 0),
        })
    }

    fn read(&self, kind: u8, id: u32, id2: u32) -> TermRef<'_> {
        let text = self.text(id);
        match kind {
            IRI => TermRef::Iri(text),
            STRING => TermRef::String(text),
            LANG_STRING => TermRef::LangString { value: text, lang: self.text(id2) },
            TYPED => TermRef::Typed { value: text, datatype: self.text(id2) },
            _ => TermRef::BlankNode(text),
        }
    }

    fn text(&self, id: u32) -> &str {
        let i = id as usize;
        let start = if i == 0 { 0 } else { self.ends[i - 1] };
        &self.text[start..self.ends[i]]
    }

    fn intern(&mut self, t: &str) -> anyhow::Result<u32> {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        t.hash(&mut h);
        self.intern_hashed(t, h.finish())
    }

    fn intern_hashed(&mut self, t: &str, hash: u64) -> anyhow::Result<u32> {
        match self.ids.get(&hash).copied() {
            Some(id) if self.text(id) == t => Ok(id),
            Some(_) => match self.collided.get(t) {
                Some(id) => Ok(*id),
                None => {
                    let id = self.push(t)?;
                    self.collided.insert(t.to_string(), id);
                    Ok(id)
                }
            },
            None => {
                let id = self.push(t)?;
                self.ids.insert(hash, id);
                Ok(id)
            }
        }
    }

    fn push(&mut self, t: &str) -> anyhow::Result<u32> {
        let id = u32::try_from(self.ends.len()).map_err(|_| anyhow::anyhow!("the member view holds more texts than it can number"))?;
        self.text.push_str(t);
        self.ends.push(self.text.len());
        Ok(id)
    }
}

/// `triples` of graph.nt into `out`; with `view`, each one the member links read is kept there too, in order.
pub(crate) fn graph(triples: TripleSet, out: &mut Records, redact_emails: bool, mut view: Option<&mut MemberView>) -> anyhow::Result<()> {
    for t in triples {
        if let Some(v) = view.as_deref_mut() {
            v.add(&t)?;
        }
        let key = t.to_ntriples();
        if redact_emails {
            let written = super::build::redact_triple(t).to_ntriples();
            out.put(key.as_bytes(), (written != key).then_some(written.as_bytes()))?;
        } else {
            out.put(key.as_bytes(), None)?;
        }
    }
    Ok(())
}

/// `triples` of complexity.nt into `out`: redacted first, as the build in memory redacts before it sorts.
pub(crate) fn complexity(triples: TripleSet, out: &mut Records, redact_emails: bool) -> anyhow::Result<()> {
    for t in triples {
        let t: Triple = if redact_emails { super::build::redact_triple(t) } else { t };
        out.put(t.to_ntriples().as_bytes(), None)?;
    }
    Ok(())
}

/// What a sort wrote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Sorted {
    pub(crate) sha256: String,
    pub(crate) lines: usize,
}

/// `records` sorted into `out`, each key once, the strict N-Triples check applied to every line; the records and
/// runs are removed. `name` names the file in a refusal, as the build in memory names it. `tmp` holds the runs;
/// `buffer` bytes of records are held at once.
pub(crate) fn sort(records: Records, out: &Path, tmp: &Path, buffer: usize, name: &str) -> anyhow::Result<Sorted> {
    let Records { mut w, path, .. } = records;
    w.flush()?;
    drop(w);
    let stem = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut runs = Vec::new();
    {
        let mut r = BufReader::with_capacity(1 << 20, File::open(&path)?);
        // Three quarters of the buffer hold the records' bytes, a quarter their places.
        let bytes = buffer / 4 * 3;
        let places = (buffer / 4 / PLACE).max(1);
        // Reserved at once, up to 1 GiB (a larger buffer grows as it fills).
        let mut buf: Vec<u8> = Vec::with_capacity(bytes.min(1 << 30));
        let mut recs: Vec<(usize, usize, usize, usize)> = Vec::with_capacity(places.min((1 << 30) / PLACE));
        let mut rec: Vec<u8> = Vec::new();
        let mut flush = |recs: &mut Vec<(usize, usize, usize, usize)>, buf: &mut Vec<u8>| -> anyhow::Result<()> {
            let p = tmp.join(format!("{stem}.run{}", runs.len()));
            write_run(recs, buf, &p)?;
            runs.push(p);
            buf.clear();
            recs.clear();
            Ok(())
        };
        while let Some(kl) = get_varint(&mut r)? {
            rec.clear();
            rec.resize(kl, 0);
            r.read_exact(&mut rec)?;
            let wl = get_varint(&mut r)?.ok_or_else(|| anyhow::anyhow!("{}: a record cut short", path.display()))?;
            if wl > 0 {
                rec.resize(kl + wl - 1, 0);
                r.read_exact(&mut rec[kl..])?;
            }
            if !recs.is_empty() && (buf.len() + rec.len() > bytes || recs.len() == places) {
                flush(&mut recs, &mut buf)?;
            }
            let ka = buf.len();
            buf.extend_from_slice(&rec);
            recs.push((ka, kl, ka + kl, wl));
        }
        if !recs.is_empty() {
            flush(&mut recs, &mut buf)?;
        }
    }
    std::fs::remove_file(&path)?;
    // Merge in levels until one merge reads every run left.
    let mut level = 0;
    while runs.len() > FAN_IN {
        let mut next = Vec::new();
        for (i, group) in runs.chunks(FAN_IN).enumerate() {
            let p = tmp.join(format!("{stem}.run{level}-{i}"));
            let mut w = RunWriter::create(&p)?;
            merge(group, |key, written| Ok(w.push(key, written)?))?;
            w.finish()?;
            for p in group {
                std::fs::remove_file(p)?;
            }
            next.push(p);
        }
        runs = next;
        level += 1;
    }
    let mut o = BufWriter::with_capacity(1 << 20, File::create(out)?);
    let mut sha = Sha256::new();
    let mut lines = 0usize;
    let mut piece = String::new();
    let mut before = 0usize;
    let mut refused: Vec<crate::ontology::Violation> = Vec::new();
    let mut refused_count = 0usize;
    let check = |piece: &mut String, before: &mut usize, refused: &mut Vec<crate::ontology::Violation>, refused_count: &mut usize| {
        let found = crate::ontology::strict_violations(piece);
        *refused_count += found.len();
        refused.extend(found.into_iter().take(5usize.saturating_sub(refused.len())).map(|v| crate::ontology::Violation { line: *before + v.line, reason: v.reason }));
        *before += piece.lines().count();
        piece.clear();
    };
    merge(&runs, |key, written| {
        let line = written.unwrap_or(key);
        o.write_all(line)?;
        o.write_all(b"\n")?;
        sha.update(line);
        sha.update(b"\n");
        lines += 1;
        piece.push_str(std::str::from_utf8(line).map_err(|_| anyhow::anyhow!("{name}: a line that is not UTF-8"))?);
        piece.push('\n');
        if piece.len() >= PIECE {
            check(&mut piece, &mut before, &mut refused, &mut refused_count);
        }
        Ok(())
    })?;
    if !piece.is_empty() {
        check(&mut piece, &mut before, &mut refused, &mut refused_count);
    }
    o.flush()?;
    drop(o);
    for p in &runs {
        std::fs::remove_file(p)?;
    }
    if refused_count > 0 {
        let _ = std::fs::remove_file(out);
        let shown: Vec<String> = refused.iter().map(|v| format!("line {}: {}", v.line, v.reason)).collect();
        anyhow::bail!("{name} is not strict N-Triples: {refused_count} line(s) refused, e.g. {}", shown.join("; "));
    }
    Ok(Sorted { sha256: sha.finalize().iter().map(|b| format!("{b:02x}")).collect(), lines })
}

/// How many bytes `a` and `b` share at their start.
fn shared(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}

/// The runs at `paths` read in key order, each key once, given to `each` with its written line.
fn merge(paths: &[PathBuf], mut each: impl FnMut(&[u8], Option<&[u8]>) -> anyhow::Result<()>) -> anyhow::Result<()> {
    let mut open: Vec<Run> = paths
        .iter()
        .map(|p| Ok(Run { r: BufReader::with_capacity(1 << 16, File::open(p)?), key: Vec::new() }))
        .collect::<anyhow::Result<_>>()?;
    let mut heap = BinaryHeap::new();
    for (i, run) in open.iter_mut().enumerate() {
        if let Some((k, w)) = run.next()? {
            heap.push(Reverse((k, i, w)));
        }
    }
    let mut last: Option<Vec<u8>> = None;
    while let Some(Reverse((k, i, w))) = heap.pop() {
        if last.as_deref() != Some(k.as_slice()) {
            each(&k, w.as_deref())?;
            last = Some(k);
        }
        if let Some((k2, w2)) = open[i].next()? {
            heap.push(Reverse((k2, i, w2)));
        }
    }
    Ok(())
}

/// A sorted run being written: each key as the bytes it shares with the one before and the rest, then its written
/// line.
struct RunWriter {
    w: BufWriter<File>,
    prev: Vec<u8>,
}

impl RunWriter {
    fn create(path: &Path) -> anyhow::Result<RunWriter> {
        Ok(RunWriter { w: BufWriter::with_capacity(1 << 18, File::create(path)?), prev: Vec::new() })
    }

    fn push(&mut self, key: &[u8], written: Option<&[u8]>) -> std::io::Result<()> {
        let n = shared(&self.prev, key);
        put_varint(&mut self.w, n)?;
        put_record(&mut self.w, key.len() - n, &key[n..], written)?;
        self.prev.clear();
        self.prev.extend_from_slice(key);
        Ok(())
    }

    fn finish(mut self) -> std::io::Result<()> {
        self.w.flush()
    }
}

/// A sorted run being read.
struct Run {
    r: BufReader<File>,
    key: Vec<u8>,
}

impl Run {
    fn next(&mut self) -> anyhow::Result<Option<(Vec<u8>, Option<Vec<u8>>)>> {
        let Some(shared) = get_varint(&mut self.r)? else { return Ok(None) };
        let rest = get_varint(&mut self.r)?.ok_or_else(|| anyhow::anyhow!("a run cut short"))?;
        anyhow::ensure!(shared <= self.key.len(), "a run's key shares more than the key before it");
        self.key.truncate(shared);
        let at = self.key.len();
        self.key.resize(at + rest, 0);
        self.r.read_exact(&mut self.key[at..])?;
        let wl = get_varint(&mut self.r)?.ok_or_else(|| anyhow::anyhow!("a run cut short"))?;
        let written = if wl > 0 {
            let mut v = vec![0u8; wl - 1];
            self.r.read_exact(&mut v)?;
            Some(v)
        } else {
            None
        };
        Ok(Some((self.key.clone(), written)))
    }
}

/// `recs` (offsets into `buf`) sorted by key, each key once, written to `path` as a run.
fn write_run(recs: &mut [(usize, usize, usize, usize)], buf: &[u8], path: &Path) -> anyhow::Result<()> {
    recs.sort_by(|a, b| buf[a.0..a.0 + a.1].cmp(&buf[b.0..b.0 + b.1]));
    let mut w = RunWriter::create(path)?;
    let mut prev: Option<&[u8]> = None;
    for &(ka, kl, wa, wl) in recs.iter() {
        let key = &buf[ka..ka + kl];
        if prev == Some(key) {
            continue;
        }
        w.push(key, (wl > 0).then(|| &buf[wa..wa + wl - 1]))?;
        prev = Some(key);
    }
    w.finish()?;
    Ok(())
}

/// A record: the length given, the key bytes, then 0 for no written line or its length plus one and its bytes.
fn put_record(w: &mut impl Write, len: usize, key: &[u8], written: Option<&[u8]>) -> std::io::Result<()> {
    put_varint(w, len)?;
    w.write_all(key)?;
    match written {
        None => put_varint(w, 0),
        Some(x) => {
            put_varint(w, x.len() + 1)?;
            w.write_all(x)
        }
    }
}

fn put_varint(w: &mut impl Write, mut v: usize) -> std::io::Result<()> {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            return w.write_all(&[b]);
        }
        w.write_all(&[b | 0x80])?;
    }
}

/// The next varint, or `None` at the end of the input.
fn get_varint(r: &mut impl Read) -> anyhow::Result<Option<usize>> {
    let (mut v, mut shift) = (0usize, 0);
    loop {
        let mut b = [0u8];
        if r.read(&mut b)? == 0 {
            anyhow::ensure!(shift == 0, "a number cut short");
            return Ok(None);
        }
        anyhow::ensure!(shift < 64, "a number too long");
        v |= ((b[0] & 0x7f) as usize) << shift;
        if b[0] & 0x80 == 0 {
            return Ok(Some(v));
        }
        shift += 7;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ontology::{Iri, Literal};

    fn t(s: &str, o: &str) -> Triple {
        Triple::new(Iri::new(format!("http://e/{s}")), Iri::new("http://e/p"), Literal::string(o))
    }

    fn sorted_text(dir: &Path, records: Records, buffer: usize, name: &str) -> (Sorted, String) {
        let out = dir.join("out.nt");
        let sorted = sort(records, &out, dir, buffer, name).unwrap();
        (sorted, std::fs::read_to_string(out).unwrap())
    }

    /// The graph is sorted by each line as it was before redaction and written redacted, each line once, as the
    /// build in memory canonicalizes then redacts; the member links' triples are kept in order.
    #[test]
    fn graph_records_sort_by_the_line_before_redaction_and_keep_the_view() {
        let dir = tempfile::tempdir().unwrap();
        let mut set = TripleSet::new();
        set.add(t("b", "zz a@b.io"));
        set.add(t("b", "<email> aa"));
        set.add(t("a", "x"));
        set.add(t("a", "x"));
        set.add(Triple::type_of(Iri::new("http://e/c"), Iri::new("http://e/C")));
        let mut expected = set.clone();
        expected.canonicalize();
        let expected = super::super::build::redact_triples_for_test(expected).to_ntriples();
        let mut r = Records::create(dir.path().join("g.records")).unwrap();
        let mut view = MemberView::default();
        graph(set, &mut r, true, Some(&mut view)).unwrap();
        assert_eq!(r.count, 5);
        assert_eq!(view.len(), 1, "only rdf:type is read by the member links");
        let (sorted, text) = sorted_text(dir.path(), r, 1 << 20, "graph");
        assert_eq!(text, expected);
        assert_eq!(sorted.lines, 4);
        assert_eq!(sorted.sha256, Sha256::digest(expected.as_bytes()).iter().map(|b| format!("{b:02x}")).collect::<String>());
        assert!(!dir.path().join("g.records").exists(), "the records are removed");
    }

    /// The view gives back every triple the member links read, in the order it was kept, each term as it was: a
    /// repeat is kept (in the member links a later fact wins); each text is held once.
    #[test]
    fn the_member_view_gives_back_what_it_kept_in_order() {
        use crate::ontology::Term;
        let label = Iri::new("http://www.w3.org/2000/01/rdf-schema#label");
        let integer = Iri::new("http://www.w3.org/2001/XMLSchema#integer");
        let a = || Iri::new("http://e/a");
        let kept = vec![
            Triple::new(a(), label.clone(), Literal::string("A")),
            Triple::new(Term::blank("b0"), label.clone(), Literal::LangString { value: "A".into(), lang: "en".into() }),
            Triple::new(a(), Iri::new("http://example.org/code/startLine"), Literal::Typed { value: "3".into(), datatype: integer }),
            Triple::type_of(a(), Iri::new("http://e/C")),
            Triple::new(a(), label.clone(), Literal::string("A")),
        ];
        let mut view = MemberView::default();
        view.extend(&kept[..2]).unwrap();
        view.add(&Triple::new(a(), Iri::new("http://e/unread"), Literal::string("x"))).unwrap();
        view.extend(&kept[2..]).unwrap();
        assert_eq!(view.iter().collect::<Vec<_>>(), kept.iter().map(Triple::borrowed).collect::<Vec<_>>());
        // http://e/a, A, b0, en, 3, the datatype, http://e/C
        assert_eq!(view.ends.len(), 7);
    }

    /// Two texts with one hash are two texts.
    #[test]
    fn two_texts_of_one_hash_are_told_apart() {
        let mut view = MemberView::default();
        let ids: Vec<u32> = ["a", "b", "b", "a"].iter().map(|t| view.intern_hashed(t, 7).unwrap()).collect();
        assert_eq!(ids, [0, 1, 1, 0]);
        assert_eq!((view.text(0), view.text(1)), ("a", "b"));
    }

    /// No records sort into an empty file; a key in several runs is written once.
    #[test]
    fn no_records_are_an_empty_file_and_a_key_in_many_runs_is_one_line() {
        let dir = tempfile::tempdir().unwrap();
        let r = Records::create(dir.path().join("e.records")).unwrap();
        let (sorted, text) = sorted_text(dir.path(), r, 1 << 20, "graph");
        assert_eq!((sorted.lines, text.as_str()), (0, ""));
        assert_eq!(sorted.sha256, Sha256::digest(b"").iter().map(|b| format!("{b:02x}")).collect::<String>());
        let mut r = Records::create(dir.path().join("d.records")).unwrap();
        for line in [t("b", "y"), t("a", "x"), t("b", "y"), t("a", "x"), t("b", "y")] {
            r.put(line.to_ntriples().as_bytes(), None).unwrap();
        }
        // one record a run: each copy of a key is in a run of its own
        let (sorted, text) = sorted_text(dir.path(), r, 1, "graph");
        assert_eq!((sorted.lines, text), (2, format!("{}\n{}\n", t("a", "x").to_ntriples(), t("b", "y").to_ntriples())));
    }

    /// Complexity is redacted first, then sorted, so two lines redaction makes one are one.
    #[test]
    fn complexity_records_are_redacted_then_sorted() {
        let dir = tempfile::tempdir().unwrap();
        let mut set = TripleSet::new();
        set.add(t("a", "mail a@b.io"));
        set.add(t("a", "mail c@d.io"));
        let mut r = Records::create(dir.path().join("c.records")).unwrap();
        complexity(set.clone(), &mut r, true).unwrap();
        let (sorted, text) = sorted_text(dir.path(), r, 1 << 20, "complexity.nt");
        assert_eq!((sorted.lines, text.as_str()), (1, "<http://e/a> <http://e/p> \"mail <email>\" .\n"));
        let mut r = Records::create(dir.path().join("c.records")).unwrap();
        complexity(set.clone(), &mut r, false).unwrap();
        assert_eq!(sorted_text(dir.path(), r, 1 << 20, "complexity.nt").0.lines, 2);
        let mut r = Records::create(dir.path().join("c.records")).unwrap();
        graph(set, &mut r, false, None).unwrap();
        assert_eq!(sorted_text(dir.path(), r, 1 << 20, "graph").0.lines, 2);
    }

    /// A buffer of one record makes a run of each, so the merge goes in levels; the answer is the same.
    #[test]
    fn many_runs_merge_in_levels_to_the_same_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut set = TripleSet::new();
        for i in (0..FAN_IN * 3 + 7).rev() {
            set.add(t(&format!("s{:04}", i % 150), &format!("v{}", i % 7)));
        }
        let mut expected = set.clone();
        expected.canonicalize();
        let expected = expected.to_ntriples();
        let mut r = Records::create(dir.path().join("m.records")).unwrap();
        graph(set, &mut r, false, None).unwrap();
        let (sorted, text) = sorted_text(dir.path(), r, 1, "graph");
        assert_eq!(text, expected);
        assert_eq!(sorted.lines, expected.lines().count());
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["out.nt"], "every run is removed");
    }

    /// A line a strict loader refuses refuses the file, named as the build in memory names it, and nothing is left.
    #[test]
    fn a_line_a_strict_loader_refuses_fails_the_sort() {
        let dir = tempfile::tempdir().unwrap();
        let mut set = TripleSet::new();
        set.add(t("a", "x"));
        set.add(Triple::new(Iri::new("http://e/a b"), Iri::new("http://e/p"), Literal::string("y")));
        let mut r = Records::create(dir.path().join("s.records")).unwrap();
        graph(set, &mut r, false, None).unwrap();
        let err = sort(r, &dir.path().join("out.nt"), dir.path(), 1 << 20, "graph").unwrap_err().to_string();
        assert!(err.starts_with("graph is not strict N-Triples: 1 line(s) refused, e.g. line 1: "), "{err}");
        assert!(!dir.path().join("out.nt").exists());
    }

    /// The strict check runs a piece at a time, numbering lines across the pieces.
    #[test]
    fn lines_are_numbered_across_the_pieces_checked() {
        let dir = tempfile::tempdir().unwrap();
        let mut r = Records::create(dir.path().join("p.records")).unwrap();
        let long = "x".repeat(PIECE / 2);
        for i in 0..3 {
            r.put(format!("<http://e/a{i}> <http://e/p> \"{long}\" .").as_bytes(), None).unwrap();
        }
        r.put(b"<http://e/z z> <http://e/p> \"y\" .", None).unwrap();
        let err = sort(r, &dir.path().join("out.nt"), dir.path(), usize::MAX, "complexity.nt").unwrap_err().to_string();
        assert!(err.starts_with("complexity.nt is not strict N-Triples: 1 line(s) refused, e.g. line 4: "), "{err}");
    }

    /// A records file or a run cut short is an error, never a shorter file.
    #[test]
    fn damaged_records_and_runs_are_errors() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        let records = |bytes: &[u8]| {
            std::fs::write(p.join("r.records"), bytes).unwrap();
            let w = BufWriter::new(std::fs::OpenOptions::new().append(true).open(p.join("r.records")).unwrap());
            Records { w, path: p.join("r.records"), count: 0 }
        };
        let err = |bytes: &[u8]| sort(records(bytes), &p.join("out.nt"), p, 1 << 20, "graph").unwrap_err().to_string();
        assert!(err(&[3, b'a', b'b', b'c']).contains("a record cut short"));
        assert!(err(&[0x80]).contains("a number cut short"));
        assert!(err(&[0xff; 11]).contains("a number too long"));
        assert!(err(&[2, 0xff, 0xfe, 0]).contains("a line that is not UTF-8"));
        let run = |bytes: &[u8]| {
            std::fs::write(p.join("x.run"), bytes).unwrap();
            merge(&[p.join("x.run")], |_, _| Ok(())).unwrap_err().to_string()
        };
        assert!(run(&[0]).contains("a run cut short"));
        assert!(run(&[0, 1, b'a']).contains("a run cut short"));
        assert!(run(&[5, 1, b'a', 0]).contains("shares more than the key before it"));
        assert!(Records::create(p.join("no/such/dir/r")).err().unwrap().to_string().contains("no/such/dir/r"));
        // Written lines survive a run: they are what the merge writes.
        std::fs::write(p.join("w.run"), [0, 1, b'k', 3, b'w', b'!']).unwrap();
        let mut got = Vec::new();
        merge(&[p.join("w.run")], |k, w| {
            got.push((k.to_vec(), w.map(<[u8]>::to_vec)));
            Ok(())
        })
        .unwrap();
        assert_eq!(got, [(b"k".to_vec(), Some(b"w!".to_vec()))]);
    }
}
