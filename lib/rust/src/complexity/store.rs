//! # Definitions on disk
//!
//! A build in a memory budget keeps the model's definitions (each function's
//! calls, loops, evidence and targets) in a file of its work folder and holds
//! in memory only where each function's are. [`super::model::Model::defs`]
//! reads them back, one function at a time, as they were written.

use super::engine::{CallKind, CallSite, LoopSite, TierA};
use super::findings::Evidence;
use super::loops::{Assumption, BoundClass, LoopFact, MinTrips};
use super::model::{DefRec, Target};
use crate::ontology::Iri;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;

/// Where one record is in its file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Span {
    pub offset: u64,
    pub len: u32,
}

/// Records of definitions, written one after another.
pub(crate) struct Writer {
    out: BufWriter<std::fs::File>,
    at: u64,
    buf: Vec<u8>,
    path: PathBuf,
}

impl Writer {
    pub(crate) fn create(path: PathBuf) -> std::io::Result<Writer> {
        Ok(Writer { out: BufWriter::new(std::fs::File::create(&path)?), at: 0, buf: Vec::new(), path })
    }

    /// A writer whose every write fails: a file opened to be read, and no buffer.
    #[cfg(test)]
    pub(crate) fn failing(path: PathBuf) -> std::io::Result<Writer> {
        std::fs::write(&path, b"")?;
        Ok(Writer { out: BufWriter::with_capacity(0, std::fs::File::open(&path)?), at: 0, buf: Vec::new(), path })
    }

    /// Write a function's definitions as one record.
    pub(crate) fn put(&mut self, defs: &[DefRec]) -> std::io::Result<Span> {
        self.buf.clear();
        put_defs(&mut self.buf, defs);
        let len = u32::try_from(self.buf.len()).map_err(|_| std::io::Error::other("one function's definitions take 4 GiB or more"))?;
        self.out.write_all(&self.buf)?;
        let span = Span { offset: self.at, len };
        self.at += u64::from(len);
        Ok(span)
    }

    /// Done writing: the records, to be read.
    pub(crate) fn finish(self) -> std::io::Result<Reader> {
        drop(self.out.into_inner().map_err(std::io::IntoInnerError::into_error)?);
        Ok(Reader { file: BufReader::new(std::fs::File::open(&self.path)?), pos: 0, path: self.path })
    }
}

/// Records of definitions, read back by where each is. The file is removed
/// when the reader is dropped.
pub(crate) struct Reader {
    file: BufReader<std::fs::File>,
    pos: u64,
    path: PathBuf,
}

impl Reader {
    /// The definitions of one record. A record that follows the last one read
    /// is read without a seek, so a pass in written order reads the file once.
    pub(crate) fn get(&mut self, span: Span) -> anyhow::Result<Vec<DefRec>> {
        let follows = span.offset == self.pos;
        // Not known until the read ends: one that fails leaves the file anywhere.
        self.pos = u64::MAX;
        if !follows {
            self.file.seek(SeekFrom::Start(span.offset))?;
        }
        let mut buf = vec![0u8; span.len as usize];
        self.file.read_exact(&mut buf)?;
        self.pos = span.offset + u64::from(span.len);
        get_defs(&buf)
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// What the model keeps in memory of a function whose definitions are on disk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct At {
    pub span: Span,
    pub defs: usize,
    /// Every definition is a stub.
    pub stub: bool,
    /// Some definition is deferred (a generator or async function).
    pub deferred: bool,
}

impl At {
    pub(crate) fn of(span: Span, defs: &[DefRec]) -> At {
        At { span, defs: defs.len(), stub: defs.iter().all(|d| d.stub), deferred: defs.iter().any(|d| d.tier_a.deferred) }
    }
}

/// The definitions of the model's functions from `from` on, on disk.
pub(crate) struct Store {
    reader: std::sync::Mutex<Reader>,
    pub(crate) from: usize,
    pub(crate) at: Vec<At>,
    /// The first read that failed: its definitions were given as none, and the
    /// build that reads them fails.
    error: std::sync::Mutex<Option<String>>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Store {{ from: {}, functions: {} }}", self.from, self.at.len())
    }
}

impl Store {
    pub(crate) fn new(reader: Reader, from: usize, at: Vec<At>) -> Store {
        Store { reader: std::sync::Mutex::new(reader), from, at, error: std::sync::Mutex::new(None) }
    }

    /// The definitions of the `k`th function on disk; none when they cannot be
    /// read, and the error is kept. A lock a panic left is taken as it is: the
    /// reader forgets its place before it reads, and the error is a value.
    pub(crate) fn get(&self, k: usize) -> Vec<DefRec> {
        let got = self.reader.lock().unwrap_or_else(std::sync::PoisonError::into_inner).get(self.at[k].span);
        got.unwrap_or_else(|e| {
            let mut first = self.error.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            first.get_or_insert_with(|| format!("{e:#}"));
            Vec::new()
        })
    }

    /// The first read that failed, if one did.
    pub(crate) fn error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }
}

// ---- the record format ---------------------------------------------------
//
// Numbers are unsigned LEB128, a text is its length and its UTF-8 bytes, a
// list its length and its items, an option a 0 or a 1 and the value, an enum
// its place in the lists below.

const CALL_KINDS: [CallKind; 5] = [CallKind::Direct, CallKind::Method, CallKind::Indirect, CallKind::Operator, CallKind::Macro];
const BOUND_CLASSES: [BoundClass; 6] =
    [BoundClass::Constant, BoundClass::Size, BoundClass::Sentinel, BoundClass::Halving, BoundClass::Unbounded, BoundClass::Unknown];
const ASSUMPTIONS: [Assumption; 7] = [
    Assumption::ConstantName,
    Assumption::LoopShape,
    Assumption::CatalogCase,
    Assumption::OverlayCap,
    Assumption::BuiltinReceiver,
    Assumption::MergedDefinitions,
    Assumption::OverlayCost,
];
const MIN_TRIPS: [MinTrips; 3] = [MinTrips::Zero, MinTrips::One, MinTrips::Bound];

fn call_kind(k: CallKind) -> u8 {
    match k {
        CallKind::Direct => 0,
        CallKind::Method => 1,
        CallKind::Indirect => 2,
        CallKind::Operator => 3,
        CallKind::Macro => 4,
    }
}

fn bound_class(c: BoundClass) -> u8 {
    match c {
        BoundClass::Constant => 0,
        BoundClass::Size => 1,
        BoundClass::Sentinel => 2,
        BoundClass::Halving => 3,
        BoundClass::Unbounded => 4,
        BoundClass::Unknown => 5,
    }
}

fn assumption(a: Assumption) -> u8 {
    match a {
        Assumption::ConstantName => 0,
        Assumption::LoopShape => 1,
        Assumption::CatalogCase => 2,
        Assumption::OverlayCap => 3,
        Assumption::BuiltinReceiver => 4,
        Assumption::MergedDefinitions => 5,
        Assumption::OverlayCost => 6,
    }
}

fn min_trips(t: MinTrips) -> u8 {
    match t {
        MinTrips::Zero => 0,
        MinTrips::One => 1,
        MinTrips::Bound => 2,
    }
}

fn put_n(o: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        o.push((v as u8) | 0x80);
        v >>= 7;
    }
    o.push(v as u8);
}

fn put_s(o: &mut Vec<u8>, s: &str) {
    put_n(o, s.len() as u64);
    o.extend_from_slice(s.as_bytes());
}

fn put_os(o: &mut Vec<u8>, s: Option<&str>) {
    o.push(u8::from(s.is_some()));
    if let Some(s) = s {
        put_s(o, s);
    }
}

fn put_on(o: &mut Vec<u8>, v: Option<u64>) {
    o.push(u8::from(v.is_some()));
    if let Some(v) = v {
        put_n(o, v);
    }
}

fn put_texts<'a>(o: &mut Vec<u8>, n: usize, v: impl Iterator<Item = &'a String>) {
    put_n(o, n as u64);
    for s in v {
        put_s(o, s);
    }
}

pub(crate) fn put_defs(o: &mut Vec<u8>, defs: &[DefRec]) {
    put_n(o, defs.len() as u64);
    for d in defs {
        put_def(o, d);
    }
}

fn put_def(o: &mut Vec<u8>, d: &DefRec) {
    let DefRec { tier_a, loops, evidence, definition_sha256, targets, stub } = d;
    put_tier_a(o, tier_a);
    put_n(o, loops.len() as u64);
    for l in loops {
        let LoopFact { site, class, bound_expression, controls, assumptions, min_trips: trips } = l;
        put_loop_site(o, site);
        o.push(bound_class(*class));
        put_s(o, bound_expression);
        put_texts(o, controls.len(), controls.iter());
        put_n(o, assumptions.len() as u64);
        o.extend(assumptions.iter().map(|a| assumption(*a)));
        o.push(min_trips(*trips));
    }
    let Evidence { list_names, concat_in_loops } = evidence;
    put_texts(o, list_names.len(), list_names.iter());
    put_n(o, concat_in_loops.len() as u64);
    for (line, text) in concat_in_loops {
        put_n(o, *line as u64);
        put_s(o, text);
    }
    put_os(o, definition_sha256.as_deref());
    put_n(o, targets.len() as u64);
    for t in targets {
        put_target(o, t);
    }
    o.push(u8::from(*stub));
}

fn put_tier_a(o: &mut Vec<u8>, a: &TierA) {
    let TierA {
        statements,
        cyclomatic,
        cognitive,
        max_nesting,
        loop_count,
        max_loop_nesting,
        self_calls,
        error_nodes,
        backward_gotos,
        calls,
        loops,
        memoized,
        deferred,
    } = a;
    for n in [*statements, *cyclomatic, *cognitive, *max_nesting as usize, *loop_count, *max_loop_nesting as usize, *self_calls, *error_nodes] {
        put_n(o, n as u64);
    }
    put_n(o, backward_gotos.len() as u64);
    for g in backward_gotos {
        put_n(o, *g as u64);
    }
    put_n(o, calls.len() as u64);
    for c in calls {
        let CallSite { kind, callee, receiver, args, line, start_byte, args_range, loop_path, conditional, in_condition_of, in_anonymous } = c;
        o.push(call_kind(*kind));
        put_s(o, callee);
        put_os(o, receiver.as_deref());
        put_texts(o, args.len(), args.iter());
        for n in [*line, *start_byte, args_range.0, args_range.1] {
            put_n(o, n as u64);
        }
        put_n(o, loop_path.len() as u64);
        for p in loop_path {
            put_n(o, u64::from(*p));
        }
        o.push(u8::from(*conditional));
        put_on(o, in_condition_of.map(u64::from));
        put_on(o, in_anonymous.map(|b| b as u64));
    }
    put_n(o, loops.len() as u64);
    for l in loops {
        put_loop_site(o, l);
    }
    o.push(u8::from(*memoized));
    o.push(u8::from(*deferred));
}

fn put_loop_site(o: &mut Vec<u8>, l: &LoopSite) {
    let LoopSite { line, start_byte, end_byte, depth, parent, early_exit, conditional } = l;
    for n in [*line, *start_byte, *end_byte, *depth as usize] {
        put_n(o, n as u64);
    }
    put_on(o, parent.map(u64::from));
    o.push(u8::from(*early_exit));
    o.push(u8::from(*conditional));
}

fn put_target(o: &mut Vec<u8>, t: &Target) {
    match t {
        Target::Repo(i) => {
            o.push(0);
            put_n(o, *i as u64);
        }
        Target::Macro(iris) => {
            o.push(1);
            put_n(o, iris.len() as u64);
            for i in iris {
                put_s(o, i.as_str());
            }
        }
        Target::External(s) => {
            o.push(2);
            put_s(o, s);
        }
        Target::Ambiguous(v) => {
            o.push(3);
            put_n(o, v.len() as u64);
            for i in v {
                put_n(o, *i as u64);
            }
        }
        Target::Indirect => o.push(4),
        Target::Unattached(s) => {
            o.push(5);
            put_s(o, s);
        }
    }
}

/// A record being read.
struct In<'a> {
    b: &'a [u8],
}

impl<'a> In<'a> {
    fn byte(&mut self) -> anyhow::Result<u8> {
        let (&x, rest) = self.b.split_first().ok_or_else(|| anyhow::anyhow!("a definition record cut short"))?;
        self.b = rest;
        Ok(x)
    }

    fn n(&mut self) -> anyhow::Result<u64> {
        let mut v = 0u64;
        for shift in (0..64).step_by(7) {
            let x = self.byte()?;
            v |= u64::from(x & 0x7f) << shift;
            if x & 0x80 == 0 {
                return Ok(v);
            }
        }
        anyhow::bail!("a definition record with a number too long")
    }

    fn u(&mut self) -> anyhow::Result<usize> {
        Ok(usize::try_from(self.n()?)?)
    }

    fn u32(&mut self) -> anyhow::Result<u32> {
        Ok(u32::try_from(self.n()?)?)
    }

    fn flag(&mut self) -> anyhow::Result<bool> {
        Ok(self.byte()? != 0)
    }

    fn s(&mut self) -> anyhow::Result<String> {
        let n = self.u()?;
        anyhow::ensure!(n <= self.b.len(), "a definition record cut short");
        let (text, rest) = self.b.split_at(n);
        self.b = rest;
        Ok(std::str::from_utf8(text)?.to_string())
    }

    fn os(&mut self) -> anyhow::Result<Option<String>> {
        Ok(if self.flag()? { Some(self.s()?) } else { None })
    }

    fn on(&mut self) -> anyhow::Result<Option<u64>> {
        Ok(if self.flag()? { Some(self.n()?) } else { None })
    }

    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> anyhow::Result<T>) -> anyhow::Result<Vec<T>> {
        let n = self.u()?;
        // Every item takes a byte at least: a count beyond what is left is a cut record.
        anyhow::ensure!(n <= self.b.len(), "a definition record cut short");
        (0..n).map(|_| item(self)).collect()
    }

    fn of<T: Copy>(&mut self, all: &[T], what: &str) -> anyhow::Result<T> {
        let t = self.byte()?;
        all.get(t as usize).copied().ok_or_else(|| anyhow::anyhow!("a definition record with an unknown {what} ({t})"))
    }
}

pub(crate) fn get_defs(b: &[u8]) -> anyhow::Result<Vec<DefRec>> {
    let mut r = In { b };
    let defs = r.list(get_def)?;
    anyhow::ensure!(r.b.is_empty(), "a definition record with {} bytes after its end", r.b.len());
    Ok(defs)
}

fn get_def(r: &mut In) -> anyhow::Result<DefRec> {
    let tier_a = get_tier_a(r)?;
    let loops = r.list(|r| {
        Ok(LoopFact {
            site: get_loop_site(r)?,
            class: r.of(&BOUND_CLASSES, "bound class")?,
            bound_expression: r.s()?,
            controls: r.list(In::s)?,
            assumptions: r.list(|r| r.of(&ASSUMPTIONS, "assumption"))?,
            min_trips: r.of(&MIN_TRIPS, "count of trips")?,
        })
    })?;
    let evidence = Evidence {
        list_names: r.list(In::s)?.into_iter().collect(),
        concat_in_loops: r.list(|r| Ok((r.u()?, r.s()?)))?,
    };
    Ok(DefRec { tier_a, loops, evidence, definition_sha256: r.os()?, targets: r.list(get_target)?, stub: r.flag()? })
}

fn get_tier_a(r: &mut In) -> anyhow::Result<TierA> {
    Ok(TierA {
        statements: r.u()?,
        cyclomatic: r.u()?,
        cognitive: r.u()?,
        max_nesting: r.u32()?,
        loop_count: r.u()?,
        max_loop_nesting: r.u32()?,
        self_calls: r.u()?,
        error_nodes: r.u()?,
        backward_gotos: r.list(In::u)?,
        calls: r.list(|r| {
            Ok(CallSite {
                kind: r.of(&CALL_KINDS, "kind of call")?,
                callee: r.s()?,
                receiver: r.os()?,
                args: r.list(In::s)?,
                line: r.u()?,
                start_byte: r.u()?,
                args_range: (r.u()?, r.u()?),
                loop_path: r.list(In::u32)?,
                conditional: r.flag()?,
                in_condition_of: r.on()?.map(u32::try_from).transpose()?,
                in_anonymous: r.on()?.map(usize::try_from).transpose()?,
            })
        })?,
        loops: r.list(get_loop_site)?,
        memoized: r.flag()?,
        deferred: r.flag()?,
    })
}

fn get_loop_site(r: &mut In) -> anyhow::Result<LoopSite> {
    Ok(LoopSite {
        line: r.u()?,
        start_byte: r.u()?,
        end_byte: r.u()?,
        depth: r.u32()?,
        parent: r.on()?.map(u32::try_from).transpose()?,
        early_exit: r.flag()?,
        conditional: r.flag()?,
    })
}

fn get_target(r: &mut In) -> anyhow::Result<Target> {
    Ok(match r.byte()? {
        0 => Target::Repo(r.u()?),
        1 => Target::Macro(r.list(|r| Ok(Iri::new(r.s()?)))?),
        2 => Target::External(r.s()?),
        3 => Target::Ambiguous(r.list(In::u)?),
        4 => Target::Indirect,
        5 => Target::Unattached(r.s()?),
        t => anyhow::bail!("a definition record with an unknown kind of target ({t})"),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(kind: CallKind, k: usize) -> CallSite {
        CallSite {
            kind,
            callee: format!("callee{k}"),
            receiver: (k % 2 == 0).then(|| format!("self.r{k}")),
            args: (0..k % 3).map(|a| format!("arg{a}=é{k}")).collect(),
            line: 10 + k,
            start_byte: 300 + k * 1000,
            args_range: (301 + k, 320 + k * 200),
            loop_path: (0..k as u32 % 3).collect(),
            conditional: k % 2 == 1,
            in_condition_of: (k % 2 == 0).then_some(k as u32),
            in_anonymous: (k % 3 == 0).then_some(99_999 + k),
        }
    }

    fn site(k: usize) -> LoopSite {
        LoopSite { line: k, start_byte: 1 << 20, end_byte: (1 << 20) + k, depth: k as u32, parent: (k > 0).then(|| k as u32 - 1), early_exit: k % 2 == 0, conditional: k % 2 == 1 }
    }

    /// One definition with every field set and every kind of call, bound,
    /// assumption, count of trips and target in it.
    fn every() -> DefRec {
        DefRec {
            tier_a: TierA {
                statements: 12,
                cyclomatic: 300,
                cognitive: 70_000,
                max_nesting: 4,
                loop_count: 6,
                max_loop_nesting: 3,
                self_calls: 2,
                error_nodes: 1,
                backward_gotos: vec![8, 1 << 40],
                calls: CALL_KINDS.iter().enumerate().map(|(k, kind)| call(*kind, k)).collect(),
                loops: (0..3).map(site).collect(),
                memoized: true,
                deferred: true,
            },
            loops: BOUND_CLASSES
                .iter()
                .enumerate()
                .map(|(k, class)| LoopFact {
                    site: site(k),
                    class: *class,
                    bound_expression: format!("len(x{k})"),
                    controls: vec![format!("x{k}"), String::new()],
                    assumptions: ASSUMPTIONS.to_vec(),
                    min_trips: MIN_TRIPS[k % 3],
                })
                .collect(),
            evidence: Evidence {
                list_names: ["items", "rows"].map(String::from).into_iter().collect(),
                concat_in_loops: vec![(5, "s += t".to_string())],
            },
            definition_sha256: Some("ab".repeat(32)),
            targets: vec![
                Target::Repo(7),
                Target::Macro(vec![Iri::new("p/file/m.h/macro/M"), Iri::new("p/file/n.h/macro/M")]),
                Target::External("printf".to_string()),
                Target::Ambiguous(vec![1, 1 << 33]),
                Target::Indirect,
                Target::Unattached("helper".to_string()),
            ],
            stub: true,
        }
    }

    #[test]
    fn a_definition_reads_back_as_written() {
        let plain = DefRec {
            tier_a: TierA::default(),
            loops: Vec::new(),
            evidence: Evidence::default(),
            definition_sha256: None,
            targets: Vec::new(),
            stub: false,
        };
        for defs in [vec![], vec![every()], vec![plain, every()]] {
            let mut b = Vec::new();
            put_defs(&mut b, &defs);
            assert_eq!(format!("{:?}", get_defs(&b).unwrap()), format!("{defs:?}"));
        }
        // Every enum's place in its list is the number it is written as.
        for (k, x) in CALL_KINDS.iter().enumerate() {
            assert_eq!(call_kind(*x) as usize, k);
        }
        for (k, x) in BOUND_CLASSES.iter().enumerate() {
            assert_eq!(bound_class(*x) as usize, k);
        }
        for (k, x) in ASSUMPTIONS.iter().enumerate() {
            assert_eq!(assumption(*x) as usize, k);
        }
        for (k, x) in MIN_TRIPS.iter().enumerate() {
            assert_eq!(min_trips(*x) as usize, k);
        }
    }

    #[test]
    fn a_damaged_record_is_refused() {
        let mut b = Vec::new();
        put_defs(&mut b, &[every()]);
        for cut in [0, 1, b.len() / 2, b.len() - 1] {
            let e = get_defs(&b[..cut]).unwrap_err().to_string();
            assert!(e.contains("cut short"), "{cut}: {e}");
        }
        let mut long = b.clone();
        long.push(0);
        assert_eq!(get_defs(&long).unwrap_err().to_string(), "a definition record with 1 bytes after its end");
        // A count of items beyond the bytes left.
        assert!(get_defs(&[0x7f]).unwrap_err().to_string().contains("cut short"));
        // A number of more than ten bytes.
        assert_eq!(get_defs(&[0xff; 11]).unwrap_err().to_string(), "a definition record with a number too long");
        // An unknown kind of call: the record of one definition whose first call's kind is 9.
        let one = DefRec { tier_a: TierA { calls: vec![call(CallKind::Direct, 1)], ..TierA::default() }, ..every() };
        let mut b = Vec::new();
        put_defs(&mut b, std::slice::from_ref(&one));
        // One definition, eight zero counts, no backward goto, then one call and its kind.
        let at = 1 + 8 + 1;
        assert_eq!((b[at], b[at + 1]), (1, 0), "one call, of the first kind");
        b[at + 1] = 9;
        assert_eq!(get_defs(&b).unwrap_err().to_string(), "a definition record with an unknown kind of call (9)");
        // An unknown kind of target.
        let mut b = Vec::new();
        put_defs(&mut b, &[DefRec { targets: vec![Target::Indirect], ..one.clone() }]);
        let at = b.len() - 2;
        assert_eq!(b[at], 4, "the target's kind");
        b[at] = 6;
        assert_eq!(get_defs(&b).unwrap_err().to_string(), "a definition record with an unknown kind of target (6)");
    }

    #[test]
    fn the_store_gives_each_function_back_and_keeps_the_first_failure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("defs.records");
        let mut w = Writer::create(path.clone()).unwrap();
        let a = vec![every()];
        let b = vec![every(), DefRec { stub: false, ..every() }];
        let sa = w.put(&a).unwrap();
        let sb = w.put(&b).unwrap();
        assert_eq!(sb.offset, u64::from(sa.len));
        let reader = w.finish().unwrap();
        let cut = Span { offset: sa.offset, len: sa.len - 1 };
        let past = Span { offset: sb.offset + (1 << 20), len: sb.len };
        let at = vec![At::of(sa, &a), At::of(sb, &b), At::of(cut, &a), At::of(past, &b)];
        assert_eq!((at[0].defs, at[0].stub, at[0].deferred), (1, true, true));
        assert_eq!((at[1].defs, at[1].stub), (2, false));
        let store = Store::new(reader, 3, at);
        assert_eq!(format!("{store:?}"), "Store { from: 3, functions: 4 }");
        // In written order, out of it, and again.
        for k in [0, 1, 0, 1, 1] {
            assert_eq!(format!("{:?}", store.get(k)), format!("{:?}", [&a, &b][k]));
        }
        assert_eq!(store.error(), None);
        // A record cut short, then one past the end of the file: none, and the first error is kept.
        assert!(store.get(2).is_empty());
        assert_eq!(store.error().unwrap(), "a definition record cut short");
        assert!(store.get(3).is_empty());
        assert_eq!(store.error().unwrap(), "a definition record cut short", "the first failure is kept");
        // A failed read leaves the file anywhere: the next one finds its place.
        assert_eq!(format!("{:?}", store.get(1)), format!("{b:?}"));
        drop(store);
        assert!(!path.exists(), "the file goes with its reader");
    }
}
