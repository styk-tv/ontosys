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
        self.push_row(p as u8, t.subject.borrowed(), t.object.borrowed())
    }

    /// Keep a row: its predicate's place in [`READ_BY_MEMBERS`], its subject and object.
    fn push_row(&mut self, p: u8, subject: TermRef<'_>, object: TermRef<'_>) -> anyhow::Result<()> {
        let (s_kind, s, _) = self.term(subject)?;
        let (o_kind, o, o2) = self.term(object)?;
        self.rows.push(Row { s, o, o2, p, s_kind, o_kind });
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

/// The rows of the member view, written to disk as the build makes them: each row the member links read (an IRI
/// subject, for every member step passes over the others, and a predicate of [`READ_BY_MEMBERS`]) as a record keyed by
/// its subject, then by its place in the order the rows came. [`project`] reads them back.
pub(crate) struct ViewRecords {
    records: Records,
}

impl ViewRecords {
    pub(crate) fn create(path: PathBuf) -> anyhow::Result<ViewRecords> {
        Ok(ViewRecords { records: Records::create(path)? })
    }

    /// Write `t` when the member links read it.
    pub(crate) fn add(&mut self, t: &Triple) -> anyhow::Result<()> {
        let Some(p) = READ_BY_MEMBERS.iter().position(|q| *q == t.predicate.as_str()) else { return Ok(()) };
        let TermRef::Iri(subject) = t.subject.borrowed() else { return Ok(()) };
        let mut key = Vec::with_capacity(subject.len() + 10);
        put_text(&mut key, subject.as_bytes());
        key.extend_from_slice(&(self.records.count as u64).to_be_bytes());
        let mut row = vec![p as u8];
        put_term(&mut row, t.object.borrowed())?;
        self.records.put(&key, Some(&row))?;
        Ok(())
    }

    /// The rows written.
    pub(crate) fn len(&self) -> usize {
        self.records.count
    }
}

/// `text` into `key` so that keys sort by it and no text's key begins another's: each 0 byte as 0, 255, and two 0
/// bytes at the end.
fn put_text(key: &mut Vec<u8>, text: &[u8]) {
    for &b in text {
        key.push(b);
        if b == 0 {
            key.push(255);
        }
    }
    key.extend_from_slice(&[0, 0]);
}

/// The text [`put_text`] put at the start of `key`, and where the rest begins.
fn get_text(key: &[u8]) -> anyhow::Result<(Vec<u8>, usize)> {
    let mut out = Vec::with_capacity(key.len());
    let mut i = 0;
    loop {
        match (key.get(i), key.get(i + 1)) {
            (Some(0), Some(0)) => return Ok((out, i + 2)),
            (Some(0), Some(255)) => {
                out.push(0);
                i += 2;
            }
            (Some(&b), _) if b != 0 => {
                out.push(b);
                i += 1;
            }
            _ => anyhow::bail!("a member-view key cut short"),
        }
    }
}

/// An object as its kind, then each of its texts as its length and bytes.
fn put_term(row: &mut Vec<u8>, t: TermRef<'_>) -> std::io::Result<()> {
    let (kind, a, b) = match t {
        TermRef::Iri(i) => (IRI, i, None),
        TermRef::String(v) => (STRING, v, None),
        TermRef::LangString { value, lang } => (LANG_STRING, value, Some(lang)),
        TermRef::Typed { value, datatype } => (TYPED, value, Some(datatype)),
        TermRef::BlankNode(b) => (BLANK, b, None),
    };
    row.push(kind);
    for text in std::iter::once(a).chain(b) {
        put_varint(row, text.len())?;
        row.extend_from_slice(text.as_bytes());
    }
    Ok(())
}

/// One row read back: its place in the order the rows came, its predicate's place, its object's kind and texts.
struct ViewRow {
    seq: u64,
    p: u8,
    kind: u8,
    a: String,
    b: String,
}

impl ViewRow {
    fn read(key: &[u8], row: &[u8]) -> anyhow::Result<(Vec<u8>, ViewRow)> {
        let (subject, at) = get_text(key)?;
        let seq = u64::from_be_bytes(key.get(at..).and_then(|b| b.try_into().ok()).ok_or_else(|| anyhow::anyhow!("a member-view key without its place"))?);
        let (&p, rest) = row.split_first().ok_or_else(|| anyhow::anyhow!("a member-view row cut short"))?;
        let (&kind, mut rest) = rest.split_first().ok_or_else(|| anyhow::anyhow!("a member-view row cut short"))?;
        let mut text = || -> anyhow::Result<String> {
            let n = get_varint(&mut rest)?.ok_or_else(|| anyhow::anyhow!("a member-view row cut short"))?;
            anyhow::ensure!(n <= rest.len(), "a member-view row cut short");
            let (t, r) = rest.split_at(n);
            rest = r;
            Ok(String::from_utf8(t.to_vec())?)
        };
        let a = text()?;
        let b = if matches!(kind, LANG_STRING | TYPED) { text()? } else { String::new() };
        Ok((subject, ViewRow { seq, p, kind, a, b }))
    }

    fn object(&self) -> TermRef<'_> {
        match self.kind {
            IRI => TermRef::Iri(&self.a),
            STRING => TermRef::String(&self.a),
            LANG_STRING => TermRef::LangString { value: &self.a, lang: &self.b },
            TYPED => TermRef::Typed { value: &self.a, datatype: &self.b },
            _ => TermRef::BlankNode(&self.a),
        }
    }
}

/// The places in [`READ_BY_MEMBERS`] of `hasField`, `filePath`, `rdf:type`, and the links a declaration holds:
/// `hasField`, `hasTypeParameter`, `hasImport`.
const P_TYPE: u8 = 0;
const P_HAS_FIELD: u8 = 2;
const P_FILE_PATH: u8 = 6;
const P_LINKS: [u8; 3] = [2, 3, 4];

/// The kinds of node the member steps look a node of a file up as: what is declared in it, or holds its imports.
const DECLARES: [&str; 12] = [
    "http://codeontology.org/ontology/File",
    "http://codeontology.org/ontology/Module",
    "http://codeontology.org/ontology/Struct",
    "http://codeontology.org/ontology/Enum",
    "http://codeontology.org/ontology/Trait",
    "http://codeontology.org/ontology/TypeAlias",
    "http://example.org/code/File",
    "http://example.org/code/Module",
    "http://example.org/code/Struct",
    "http://example.org/code/Enum",
    "http://example.org/code/Trait",
    "http://example.org/code/TypeAlias",
];

/// Whether a node's rows make it one the member steps look up by its file: it has a file path and is a declaration
/// or holds fields.
fn declares(rows: &[ViewRow]) -> bool {
    rows.iter().any(|r| r.p == P_FILE_PATH)
        && rows.iter().any(|r| r.p == P_HAS_FIELD || (r.p == P_TYPE && r.kind == IRI && DECLARES.contains(&r.a.as_str())))
}

fn hash_of(text: &[u8]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

/// Each node's rows from the sorted `runs`, in the order they came, given to `each` with the node.
fn each_node(runs: &[PathBuf], mut each: impl FnMut(&[u8], &[ViewRow]) -> anyhow::Result<()>) -> anyhow::Result<()> {
    let mut node: Vec<u8> = Vec::new();
    let mut rows: Vec<ViewRow> = Vec::new();
    merge(runs, |key, row| {
        let (subject, r) = ViewRow::read(key, row.unwrap_or_default())?;
        if subject != node {
            if !rows.is_empty() {
                each(&node, &rows)?;
            }
            rows.clear();
            node = subject;
        }
        rows.push(r);
        Ok(())
    })?;
    if !rows.is_empty() {
        each(&node, &rows)?;
    }
    Ok(())
}

/// What the member links read of the view on disk, in memory. Each member step looks a node up only when its file
/// is of the step's language and it is a declaration or holds fields (see [`declares`]), or when such a node holds
/// it through `hasField`, `hasTypeParameter` or `hasImport`, and passes over every other: a view of those nodes
/// alone gives each step its links. The view keeps those nodes, every row of each in the order they came, then the
/// `hasField` rows that name one of them, in the order they came, for a field's owner is the last that names it.
/// The other nodes' rows are no row a step reads, so their order does not matter. The nodes held through the links
/// are matched by a 64-bit hash: one more node kept by a shared hash is one more passed over. Reads the sorted runs
/// twice; `buffer` bytes of records are held at once while they are sorted, and the runs are removed.
pub(crate) fn project(view: ViewRecords, tmp: &Path, buffer: usize) -> anyhow::Result<MemberView> {
    let runs = runs_of(view.records, tmp, buffer, "view")?;
    let mut held: std::collections::HashSet<u64> = std::collections::HashSet::new();
    each_node(&runs, |_, rows| {
        if declares(rows) {
            held.extend(rows.iter().filter(|r| P_LINKS.contains(&r.p) && r.kind == IRI).map(|r| hash_of(r.a.as_bytes())));
        }
        Ok(())
    })?;
    let mut out = MemberView::default();
    let mut fields: Vec<(u64, String, String)> = Vec::new();
    each_node(&runs, |node, rows| {
        let subject = std::str::from_utf8(node)?;
        let keep = declares(rows) || held.contains(&hash_of(node));
        for r in rows {
            if r.p == P_HAS_FIELD {
                if r.kind == IRI && held.contains(&hash_of(r.a.as_bytes())) {
                    fields.push((r.seq, subject.to_string(), r.a.clone()));
                }
            } else if keep {
                out.push_row(r.p, TermRef::Iri(subject), r.object())?;
            }
        }
        Ok(())
    })?;
    for p in &runs {
        std::fs::remove_file(p)?;
    }
    fields.sort_unstable_by_key(|f| f.0);
    for (_, owner, field) in &fields {
        out.push_row(P_HAS_FIELD, TermRef::Iri(owner), TermRef::Iri(field))?;
    }
    Ok(out)
}

/// `triples` of graph.nt into `out`; with `view`, each one the member links read is written there too, in order.
pub(crate) fn graph(triples: TripleSet, out: &mut Records, redact_emails: bool, mut view: Option<&mut ViewRecords>) -> anyhow::Result<()> {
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
    let stem = out.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let runs = runs_of(records, tmp, buffer, &stem)?;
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

/// `records` sorted into at most [`FAN_IN`] runs in `tmp`, named after `stem`, holding `buffer` bytes of records at
/// once; the records file is removed.
fn runs_of(records: Records, tmp: &Path, buffer: usize, stem: &str) -> anyhow::Result<Vec<PathBuf>> {
    let Records { mut w, path, .. } = records;
    w.flush()?;
    drop(w);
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
    Ok(runs)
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
        let mut view = ViewRecords::create(dir.path().join("v.records")).unwrap();
        graph(set, &mut r, true, Some(&mut view)).unwrap();
        assert_eq!(r.count, 5);
        assert_eq!(view.len(), 1, "only rdf:type is read by the member links");
        drop(view);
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

    const CODE: &str = "http://example.org/code/";
    const CO: &str = "http://codeontology.org/ontology/";
    const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";

    fn row(s: &str, p: &str, o: Term) -> Triple {
        Triple::new(Iri::new(s), Iri::new(p), o)
    }

    use crate::ontology::Term;

    /// The view on disk gives each node back once, with every row of it in the order the rows came and every kind
    /// of object as it was, however many runs it is sorted in: a node whose IRI holds a 0 byte, or begins another's,
    /// is still one node. A node that is not an IRI, or a predicate the member links do not read, is not written.
    #[test]
    fn the_view_on_disk_gives_each_node_back_with_its_rows_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let label = "http://www.w3.org/2000/01/rdf-schema#label".to_string();
        let integer = Iri::new("http://www.w3.org/2001/XMLSchema#integer");
        let rows = [
            row("http://e/a", &label, Literal::string("A").into()),
            row("http://e/a\u{0}b", &label, Literal::LangString { value: "AB".into(), lang: "en".into() }.into()),
            row("http://e/a", &format!("{CODE}startLine"), Literal::Typed { value: "3".into(), datatype: integer }.into()),
            row("http://e/a/b", RDF_TYPE, Iri::new("http://e/C").into()),
            row("http://e/a", &label, Term::blank("b0")),
            row("http://e/a", "http://e/unread", Literal::string("x").into()),
            Triple::new(Term::blank("n"), Iri::new(label.as_str()), Literal::string("blank")),
            row("http://e/a", &label, Literal::string("A").into()),
        ];
        let mut view = ViewRecords::create(dir.path().join("v.records")).unwrap();
        rows.iter().try_for_each(|t| view.add(t)).unwrap();
        assert_eq!(view.len(), 6);
        let runs = runs_of(view.records, dir.path(), 1, "view").unwrap();
        assert!(runs.len() > 1);
        let mut nodes: Vec<(String, Vec<(u64, String)>)> = Vec::new();
        each_node(&runs, |node, rows| {
            let triples = rows.iter().map(|r| (r.seq, format!("{} {:?}", READ_BY_MEMBERS[r.p as usize], r.object()))).collect();
            nodes.push((String::from_utf8(node.to_vec()).unwrap(), triples));
            Ok(())
        })
        .unwrap();
        let names: Vec<&str> = nodes.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["http://e/a", "http://e/a\u{0}b", "http://e/a/b"]);
        let seqs: Vec<u64> = nodes[0].1.iter().map(|(s, _)| *s).collect();
        assert_eq!(seqs, [0, 2, 4, 5], "a repeat is kept, in order");
        let a: Vec<String> = rows.iter().filter(|t| t.subject.borrowed() == TermRef::Iri("http://e/a") && t.predicate.as_str() != "http://e/unread")
            .map(|t| format!("{} {:?}", t.predicate.as_str(), t.object.borrowed())).collect();
        assert_eq!(nodes[0].1.iter().map(|(_, t)| t.clone()).collect::<Vec<_>>(), a);
        assert!(nodes[1].1[0].1.contains("LangString"));
        let err = |key: &[u8], row: &[u8]| ViewRow::read(key, row).err().unwrap().to_string();
        assert_eq!(err(b"ab", b""), "a member-view key cut short");
        assert_eq!(err(b"a\0", b""), "a member-view key cut short");
        assert_eq!(err(b"a\0\0", b""), "a member-view key without its place");
        let key = [b'a', 0, 0, 0, 0, 0, 0, 0, 0, 0, 7];
        assert_eq!(err(&key, b""), "a member-view row cut short");
        assert_eq!(err(&key, &[1]), "a member-view row cut short");
        assert_eq!(err(&key, &[1, IRI]), "a member-view row cut short");
        assert_eq!(err(&key, &[1, IRI, 5, b'a']), "a member-view row cut short");
    }

    /// The projection keeps the nodes a member step looks up by their file (a declaration or a holder of fields,
    /// with a file path) and the nodes they hold through their links, each with all its rows in order, then every
    /// `hasField` row that names a held node, in the order they came: a field two owners name keeps both, the last
    /// last. Every other row is left out; an empty view projects to nothing.
    #[test]
    fn the_projection_keeps_what_the_member_steps_read() {
        let dir = tempfile::tempdir().unwrap();
        let s = |t: &str| Literal::string(t).into();
        let i = |t: &str| Term::from(Iri::new(t));
        let (has_field, has_import, has_tp, path, label) =
            (format!("{CO}hasField"), format!("{CODE}hasImport"), format!("{CODE}hasTypeParameter"), format!("{CODE}filePath"), "http://www.w3.org/2000/01/rdf-schema#label".to_string());
        let rows = [
            row("http://e/S", RDF_TYPE, i(&format!("{CODE}Struct"))),
            row("http://e/S", &path, s("a.rs")),
            row("http://e/S", &has_field, i("http://e/S/f")),
            row("http://e/fn", RDF_TYPE, i(&format!("{CO}Function"))),
            row("http://e/fn", &path, s("a.rs")),
            row("http://e/S/f", &label, s("f")),
            row("http://e/S", &has_tp, i("http://e/S/T")),
            row("http://e/S/T", &label, s("T")),
            row("http://e/F", RDF_TYPE, i(&format!("{CO}File"))),
            row("http://e/F", &path, s("a.rs")),
            row("http://e/F", &has_import, i("http://e/F/use")),
            row("http://e/F/use", &format!("{CODE}importAlias"), s("U")),
            // a holder of fields with no type it is looked up as, and one with no file path
            row("http://e/H", &path, s("b.go")),
            row("http://e/H", &has_field, i("http://e/H/g")),
            row("http://e/N", RDF_TYPE, i(&format!("{CODE}Struct"))),
            row("http://e/N", &has_field, i("http://e/N/h")),
            // the field S holds is named again, last, by a node not looked up
            row("http://e/Z", &has_field, i("http://e/S/f")),
            row("http://e/N/h", &label, s("h")),
        ];
        let mut view = ViewRecords::create(dir.path().join("v.records")).unwrap();
        rows.iter().try_for_each(|t| view.add(t)).unwrap();
        let projected = project(view, dir.path(), 1).unwrap();
        let want: Vec<TripleRef<'_>> = [8, 9, 10, 11, 12, 0, 1, 6, 7, 5, 2, 13, 16].iter().map(|&n| rows[n].borrowed()).collect();
        assert_eq!(projected.iter().collect::<Vec<_>>(), want);
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().collect();
        assert!(left.is_empty(), "the records and runs are removed");
        // A view with no row (nothing the member links read) projects to nothing.
        let empty = ViewRecords::create(dir.path().join("e.records")).unwrap();
        assert_eq!(project(empty, dir.path(), 1).unwrap().len(), 0);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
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
