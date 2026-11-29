//! # Meaning: what a repository says about itself, checked against what it is
//!
//! A doc comment says what a function does: it runs in constant time, it is
//! recursive, it returns an error, it panics, it is deprecated. The graph
//! states facts about the same function. This module reads the first against
//! the second and says, claim by claim, whether the facts agree, disagree, or
//! cannot tell, and why. It also finds the decision documents (design notes,
//! ADRs, change logs) that name a function, by explicit mention only: a file
//! path, a code-formatted name, an issue number its history cites.
//!
//! Nothing here guesses. A claim is read from fixed phrases; a verdict is
//! `contradicted` only when the facts prove the opposite, `confirmed` only when
//! they prove it, and `unknown` with the reason otherwise.

/// A growth class, ordered by cost: O(1) < O(log n) < O(n) < O(n log n) <
/// O(n²) < O(n³) < O(nᵏ) < O(bⁿ).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rank(pub u8);

impl Rank {
    pub const O1: Rank = Rank(0);
    pub const OLOGN: Rank = Rank(1);
    pub const ON: Rank = Rank(2);
    pub const ONLOGN: Rank = Rank(3);
    pub const ON2: Rank = Rank(4);
    pub const ON3: Rank = Rank(5);

    /// From the local name of a `code:GrowthClass` (`ON2`).
    pub fn from_local(name: &str) -> Option<Rank> {
        Some(Rank(match name {
            "O1" => 0,
            "OLogN" => 1,
            "ON" => 2,
            "ONLogN" => 3,
            "ON2" => 4,
            "ON3" => 5,
            "ONK" => 6,
            "OExp" => 7,
            _ => return None,
        }))
    }

    pub fn label(self) -> &'static str {
        ["O(1)", "O(log n)", "O(n)", "O(n log n)", "O(n^2)", "O(n^3)", "O(n^k)", "O(b^n)"][self.0 as usize]
    }
}

/// One thing a doc comment says that can be checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Claim {
    /// `complexity`, `recursion`, `deprecated`, `returns-error`, `panics`
    /// or `never-panics`.
    pub kind: &'static str,
    /// The words that made it a claim.
    pub said: String,
    /// The sentence they are in.
    pub sentence: String,
    /// For `complexity`: the class it states.
    pub bound: Option<Rank>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    /// The facts prove it.
    Confirmed,
    /// The facts prove the opposite.
    Contradicted,
    /// The facts neither prove nor refute it.
    Unknown,
    /// Not true or false: something worth knowing (a deprecated function's callers).
    Info,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Verdict::Confirmed => "confirmed",
            Verdict::Contradicted => "contradicted",
            Verdict::Unknown => "unknown",
            Verdict::Info => "info",
        }
    }
}

/// What the graph states about one function.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// The least the function does on every path, when stated.
    pub lower: Option<Rank>,
    /// The most it does, when nothing in it is unknown.
    pub upper: Option<Rank>,
    pub self_calls: usize,
    pub in_cycle: bool,
    /// The result type as written (`(int, error)`), none for no result.
    pub return_type: Option<String>,
    /// It calls the builtin `panic` directly.
    pub calls_panic: bool,
    /// How many functions call it; `None` when the graph states no call edges
    /// for its language.
    pub callers: Option<usize>,
    /// A Go function (the `error` and `panic` conventions are Go's).
    pub go: bool,
}

/// The start and end of the sentence around `at`: a full stop, `!` or `?`
/// followed by space, or a blank line, ends one; a wrapped line does not.
fn sentence_bounds(text: &str, at: usize, len: usize) -> (usize, usize) {
    let b = text.as_bytes();
    let ends = |i: usize| -> Option<usize> {
        // The index just past the terminator at `i`, if there is one.
        match b[i] {
            b'.' | b'!' | b'?' if b.get(i + 1).map_or(true, |c| c.is_ascii_whitespace()) => Some(i + 1),
            b'\n' if b.get(i + 1) == Some(&b'\n') => Some(i + 2),
            _ => None,
        }
    };
    let start = (0..at).rev().find_map(ends).unwrap_or(0);
    let end = (at + len..b.len()).find_map(|i| ends(i)).unwrap_or(text.len());
    (start, end)
}

fn sentence_around(text: &str, at: usize, len: usize) -> String {
    let (start, end) = sentence_bounds(text, at, len);
    let s: String = text[start..end].split_whitespace().collect::<Vec<_>>().join(" ");
    s.chars().take(200).collect()
}

/// Whether a negation sits just before `at` (`not`, `non-`, `never`, `n't`, `no`).
fn negated(lower: &str, at: usize) -> bool {
    let before = &lower[..at];
    let tail: String = before.chars().rev().take(12).collect::<Vec<_>>().into_iter().rev().collect();
    ["not ", "non-", "non ", "never ", "n't ", "no ", "isn't", "without "].iter().any(|n| tail.contains(n))
}

/// Whether the sentence around `at` is about the function: it begins with the
/// function's name, `It` or `This function`, or (for a claim that does not
/// depend on a name) is the first sentence of the comment and begins with a
/// verb. And nothing before the phrase hands the subject on.
fn about_the_function(doc: &str, at: usize, label: &str, imperative_ok: bool) -> bool {
    let (start, _) = sentence_bounds(doc, at, 0);
    let head = doc[start..at].trim_start();
    let head = head.trim_start_matches(['/', '*', ' ']);
    let lower = head.to_lowercase();
    let own = |w: &str| head.starts_with(w) && !head[w.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_');
    let names_it = (!label.is_empty() && own(label)) || lower.starts_with("it ") || lower.starts_with("this function") || lower.starts_with("this method");
    let first_sentence = start == 0 || doc[..start].trim().is_empty();
    let first_word = lower.split_whitespace().next().unwrap_or("");
    const NOT_VERBS: &[&str] = &[
        "the", "a", "an", "each", "every", "these", "those", "they", "there", "if", "when", "for", "note", "see", "callers", "this", "that", "all", "any",
        "some", "no", "one", "such", "both", "its", "their", "his", "her", "my", "our", "your",
    ];
    let imperative = imperative_ok && first_sentence && !first_word.is_empty() && first_word.chars().all(|c| c.is_alphabetic()) && !NOT_VERBS.contains(&first_word);
    if !(names_it || imperative) {
        return false;
    }
    // Words that hand the subject on: "tests that X ...", "checks whether ...".
    const HANDS_ON: &[&str] = &[" that ", " which ", " when ", " if ", " because ", " so ", " whether ", ";", " but ", " where ", " while ", " unless ", " and then "];
    let l = format!(" {lower} ");
    !HANDS_ON.iter().any(|w| l.contains(w))
}

fn add(out: &mut Vec<Claim>, doc: &str, kind: &'static str, at: usize, len: usize, bound: Option<Rank>) {
    if out.iter().any(|c| c.kind == kind && c.bound == bound) {
        return;
    }
    out.push(Claim { kind, said: doc[at..at + len].to_string(), sentence: sentence_around(doc, at, len), bound });
}

/// The claims a doc comment makes about the function called `label`, from
/// fixed phrases. A sentence that is about something else (a function it
/// returns, a thing a test tests) makes no claim.
pub fn extract(doc: &str, label: &str) -> Vec<Claim> {
    let lower = doc.to_lowercase();
    // Lowercasing can change byte offsets for exotic characters: then read nothing.
    if lower.len() != doc.len() {
        return Vec::new();
    }
    let mut out: Vec<Claim> = Vec::new();
    // Complexity: the longest phrase at a place wins.
    const PHRASES: &[(&str, Rank)] = &[
        ("o(n log n)", Rank::ONLOGN),
        ("o(n*log n)", Rank::ONLOGN),
        ("o(n logn)", Rank::ONLOGN),
        ("o(nlogn)", Rank::ONLOGN),
        ("linearithmic", Rank::ONLOGN),
        ("o(log n)", Rank::OLOGN),
        ("o(logn)", Rank::OLOGN),
        ("logarithmic", Rank::OLOGN),
        ("o(n^2)", Rank::ON2),
        ("o(n²)", Rank::ON2),
        ("o(n*n)", Rank::ON2),
        ("quadratic", Rank::ON2),
        ("o(n^3)", Rank::ON3),
        ("o(n³)", Rank::ON3),
        ("cubic", Rank::ON3),
        ("o(1)", Rank::O1),
        ("constant time", Rank::O1),
        ("constant-time", Rank::O1),
        ("o(n)", Rank::ON),
        ("linear time", Rank::ON),
        ("linear-time", Rank::ON),
        ("linear in ", Rank::ON),
    ];
    let mut taken: Vec<(usize, usize)> = Vec::new();
    for (phrase, rank) in PHRASES {
        let mut from = 0;
        while let Some(i) = lower[from..].find(phrase) {
            let at = from + i;
            from = at + phrase.len();
            if taken.iter().any(|(s, e)| at < *e && at + phrase.len() > *s) || negated(&lower, at) || !about_the_function(doc, at, label, true) {
                continue;
            }
            taken.push((at, at + phrase.len()));
            add(&mut out, doc, "complexity", at, phrase.trim_end().len(), Some(*rank));
        }
    }

    for phrase in ["recursively", "recursive", "calls itself", "recurses"] {
        if let Some(at) = lower.find(phrase) {
            if !negated(&lower, at) && about_the_function(doc, at, label, true) {
                add(&mut out, doc, "recursion", at, phrase.len(), None);
                break;
            }
        }
    }

    // Go convention: a paragraph that begins `Deprecated:`; JSDoc: `@deprecated`.
    for (at, line) in doc.match_indices("Deprecated:").chain(doc.match_indices("@deprecated")) {
        let starts_line = doc[..at].rsplit('\n').next().is_some_and(|l| l.trim().trim_start_matches(['/', '*', ' ']).is_empty());
        if starts_line {
            add(&mut out, doc, "deprecated", at, line.len(), None);
            break;
        }
    }

    for phrase in ["returns an error", "returns error", "returns a non-nil error", "returns a nil error"] {
        if let Some(at) = lower.find(phrase) {
            let after = lower[at + phrase.len()..].split_whitespace().next().unwrap_or("");
            const NOUNS: &[&str] = &["string", "message", "code", "value", "type", "object", "interface", "list", "slice"];
            if !negated(&lower, at) && !NOUNS.contains(&after.trim_matches(|c: char| !c.is_alphabetic())) && about_the_function(doc, at, label, false) {
                add(&mut out, doc, "returns-error", at, phrase.len(), None);
                break;
            }
        }
    }

    for phrase in ["never panics", "does not panic", "doesn't panic", "will not panic", "cannot panic"] {
        if let Some(at) = lower.find(phrase) {
            if about_the_function(doc, at, label, false) {
                add(&mut out, doc, "never-panics", at, phrase.len(), None);
                break;
            }
        }
    }
    if !out.iter().any(|c| c.kind == "never-panics") {
        for phrase in ["panics", "will panic", "panic if", "panic when"] {
            if let Some(at) = lower.find(phrase) {
                if !negated(&lower, at) && about_the_function(doc, at, label, false) {
                    add(&mut out, doc, "panics", at, phrase.len(), None);
                    break;
                }
            }
        }
    }
    out.sort_by(|a, b| (a.kind, a.said.as_str()).cmp(&(b.kind, b.said.as_str())));
    out
}

/// Whether the facts agree with a claim, and the fact that decides it.
pub fn check(claim: &Claim, f: &Facts) -> (Verdict, String) {
    match claim.kind {
        "complexity" => {
            let Some(c) = claim.bound else { return (Verdict::Unknown, "no class".into()) };
            if let Some(lo) = f.lower.filter(|lo| *lo > c) {
                return (Verdict::Contradicted, format!("does at least {} on every path; claims {}", lo.label(), c.label()));
            }
            if let Some(up) = f.upper.filter(|up| *up <= c) {
                return (Verdict::Confirmed, format!("at most {}; claims {}", up.label(), c.label()));
            }
            let reason = match (f.lower, f.upper) {
                (Some(lo), Some(up)) => format!("between {} and {}; claims {}", lo.label(), up.label(), c.label()),
                (Some(lo), None) => format!("at least {}, upper bound unknown; claims {}", lo.label(), c.label()),
                _ => format!("no bound stated; claims {}", c.label()),
            };
            (Verdict::Unknown, reason)
        }
        "recursion" => {
            if f.self_calls > 0 {
                (Verdict::Confirmed, format!("calls itself {} time{}", f.self_calls, if f.self_calls == 1 { "" } else { "s" }))
            } else if f.in_cycle {
                (Verdict::Confirmed, "is in a call cycle".into())
            } else {
                (Verdict::Unknown, "no recursion seen; recursion through a function value is not followed".into())
            }
        }
        "deprecated" => match f.callers {
            Some(0) => (Verdict::Info, "no function calls it".into()),
            Some(n) => (Verdict::Info, format!("still called by {n} function{}", if n == 1 { "" } else { "s" })),
            None => (Verdict::Info, "call edges are not stated for this language".into()),
        },
        "returns-error" if f.go => {
            let t = f.return_type.as_deref().unwrap_or("");
            if t.split(|c: char| !c.is_alphanumeric() && c != '_').any(|w| w == "error") {
                return (Verdict::Confirmed, format!("returns {t}"));
            }
            // Only a result that cannot carry an error refutes the claim: a
            // named type may be an error, a list of them, or a function that
            // returns one.
            const BASIC: &[&str] = &[
                "bool", "string", "byte", "rune", "int", "int8", "int16", "int32", "int64", "uint", "uint8", "uint16", "uint32", "uint64", "uintptr",
                "float32", "float64", "complex64", "complex128",
            ];
            let results: Vec<&str> = t.trim_matches(|c| c == '(' || c == ')').split(',').map(|x| x.trim().rsplit(' ').next().unwrap_or("")).filter(|x| !x.is_empty()).collect();
            if results.iter().all(|r| BASIC.contains(r)) {
                (Verdict::Contradicted, format!("returns {}", if t.is_empty() { "nothing" } else { t }))
            } else {
                (Verdict::Unknown, format!("returns {t}, which is not `error` but may hold one"))
            }
        }
        "panics" if f.go => {
            if f.calls_panic {
                (Verdict::Confirmed, "calls panic".into())
            } else {
                (Verdict::Unknown, "no direct call to panic; a callee may".into())
            }
        }
        "never-panics" if f.go => {
            if f.calls_panic {
                (Verdict::Contradicted, "calls panic".into())
            } else {
                (Verdict::Unknown, "no direct call to panic; a callee may".into())
            }
        }
        _ => (Verdict::Unknown, "not checked for this language".into()),
    }
}

/// The prose documents of a repository, by path, line by line.
#[derive(Debug, Clone, Default)]
pub struct DocIndex {
    docs: Vec<(String, Vec<String>)>,
}

impl DocIndex {
    pub fn from_texts(texts: &[(&str, &str)]) -> Self {
        DocIndex { docs: texts.iter().map(|(p, t)| (p.to_string(), t.lines().map(str::to_string).collect())).collect() }
    }

    /// From `docs.json`'s `markdown` map (path → {content}).
    pub fn from_docs_json(doc: &serde_json::Value) -> Self {
        let mut docs: Vec<(String, Vec<String>)> = doc["markdown"]
            .as_object()
            .map(|m| {
                m.iter()
                    .filter_map(|(path, v)| Some((path.clone(), v["content"].as_str()?.lines().map(str::to_string).collect())))
                    .collect()
            })
            .unwrap_or_default();
        docs.sort_by(|a, b| a.0.cmp(&b.0));
        DocIndex { docs }
    }
}

/// How a document names a function.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mention {
    pub doc: String,
    /// 1-based.
    pub line: usize,
    /// The nearest heading above the line.
    pub heading: Option<String>,
    /// `ref` (an issue number its history cites), `symbol` (its name in code
    /// formatting) or `path` (its file).
    pub via: &'static str,
    pub text: String,
}

/// What a mention needs to know about the function it looks for.
#[derive(Debug, Clone, Default)]
pub struct Target {
    pub label: String,
    pub file: String,
    /// The type a method belongs to.
    pub owner: Option<String>,
}

/// A name as code formatting writes it: `Type.Method`, `(*Type).Method`,
/// `pkg.Func()`, `Func(a, b)` become `["Type", "Method"]`.
fn code_name(span: &str) -> Vec<String> {
    let s = span.trim().replace("(*", "").replace(")", ".").replace('&', "");
    // `Func(a, b)`: the arguments are not part of the name.
    let s = s.split('(').next().unwrap_or("").to_string();
    s.split('.')
        .map(|p| p.trim().trim_start_matches('*').to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

fn is_path_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '/' | '.' | '-')
}

/// Where the documents name `t`: by path, by code-formatted name (a bare name
/// only when `label_count` says no other function has it; a qualified one when
/// the qualifier is its type, its directory or its file), by an issue number
/// in `refs`. Nearest-to-certain first (`ref`, `symbol`, `path`), then by
/// document and line; at most `max`.
pub fn mentions(index: &DocIndex, t: &Target, label_count: usize, refs: &[String], max: usize) -> Vec<Mention> {
    let dir_name = t.file.rsplit_once('/').map_or("", |(d, _)| d.rsplit('/').next().unwrap_or(d));
    let stem = t.file.rsplit('/').next().unwrap_or("").split('.').next().unwrap_or("");
    let mut out: Vec<Mention> = Vec::new();
    for (doc, lines) in &index.docs {
        let mut heading: Option<String> = None;
        for (i, line) in lines.iter().enumerate() {
            if line.starts_with('#') {
                heading = Some(line.trim_start_matches('#').trim().to_string());
            }
            let mut add = |via: &'static str| {
                if !out.iter().any(|m| m.doc == *doc && m.line == i + 1 && m.via == via) {
                    let text: String = line.trim().chars().take(160).collect();
                    out.push(Mention { doc: doc.clone(), line: i + 1, heading: heading.clone(), via, text });
                }
            };
            for r in refs {
                let mut from = 0;
                while let Some(at) = line[from..].find(r.as_str()) {
                    let end = from + at + r.len();
                    let before_ok = line[..from + at].chars().next_back().map_or(true, |c| !c.is_alphanumeric());
                    if before_ok && !line[end..].starts_with(|c: char| c.is_ascii_digit()) {
                        add("ref");
                        break;
                    }
                    from = end;
                }
            }
            for span in line.split('`').skip(1).step_by(2) {
                let parts = code_name(span);
                let Some(last) = parts.last() else { continue };
                if *last != t.label {
                    continue;
                }
                let settled = match parts.len() {
                    1 => label_count == 1,
                    n => {
                        let q = parts[n - 2].as_str();
                        t.owner.as_deref() == Some(q) || q == dir_name || q == stem
                    }
                };
                if settled {
                    add("symbol");
                }
            }
            if !t.file.is_empty() {
                let mut from = 0;
                while let Some(at) = line[from..].find(t.file.as_str()) {
                    let (s, e) = (from + at, from + at + t.file.len());
                    let before_ok = line[..s].chars().next_back().map_or(true, |c| !is_path_char(c));
                    let after_ok = line[e..].chars().next().map_or(true, |c| !is_path_char(c) || c == '.' && !line[e + 1..].starts_with(|d: char| d.is_alphanumeric()));
                    if before_ok && after_ok {
                        add("path");
                        break;
                    }
                    from = e;
                }
            }
        }
    }
    let order = |v: &str| match v {
        "ref" => 0,
        "symbol" => 1,
        _ => 2,
    };
    out.sort_by(|a, b| (order(a.via), &a.doc, a.line).cmp(&(order(b.via), &b.doc, b.line)));
    out.truncate(max);
    out
}

// ---- reading the graph --------------------------------------------------------

use std::collections::{BTreeMap, BTreeSet, HashMap};

const TYPE: &str = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
const LABEL: &str = "<http://www.w3.org/2000/01/rdf-schema#label>";
const COMMENT: &str = "<http://www.w3.org/2000/01/rdf-schema#comment>";
const FN_CO: &str = "<http://codeontology.org/ontology/Function>";
const FN_CX: &str = "<https://ontosys.io/ns/c#Function>";
const XSYM: &str = "<https://ontosys.io/ns/code#ExternalSymbol>";
const DOC: &str = "<http://example.org/code/documentation>";
const FILE_PATH: &str = "<http://example.org/code/filePath>";
const START_CODE: &str = "<http://example.org/code/startLine>";
const START_CX: &str = "<https://ontosys.io/ns/c#startLine>";
const RETURN_TYPE: &str = "<http://example.org/code/returnType>";
const SELF_CALLS: &str = "<https://ontosys.io/ns/code#selfCalls>";
const CALLS_OC: &str = "<https://ontosys.io/ns/code#calls>";
const CALLS_CX: &str = "<https://ontosys.io/ns/c#calls>";
const ESTIMATES: &str = "<https://ontosys.io/ns/code#estimates>";
const LOWER: &str = "<https://ontosys.io/ns/code#lowerClass>";
const UPPER: &str = "<https://ontosys.io/ns/code#upperClass>";
const IN_CYCLE: &str = "<https://ontosys.io/ns/code#inCallCycle>";

/// A function the graph describes, with what its doc comment can be checked against.
#[derive(Debug, Clone)]
pub struct Entity {
    pub iri: String,
    pub label: String,
    pub file: String,
    pub line: usize,
    /// The type a method belongs to.
    pub owner: Option<String>,
    pub doc: Option<String>,
    pub facts: Facts,
}

impl Entity {
    pub fn target(&self) -> Target {
        Target { label: self.label.clone(), file: self.file.clone(), owner: self.owner.clone() }
    }
}

/// Every function of a build and the facts about it.
#[derive(Debug, Default)]
pub struct Loaded {
    pub entities: BTreeMap<String, Entity>,
    label_counts: HashMap<String, usize>,
}

fn split3(line: &str) -> Option<(&str, &str, &str)> {
    let line = line.strip_suffix(" .").unwrap_or(line);
    let (s, rest) = line.split_once(' ')?;
    let (p, o) = rest.split_once(' ')?;
    Some((s, p, o))
}

fn int(o: &str) -> Option<usize> {
    super::diff::literal_text(o)?.parse().ok()
}

fn local(iri: &str) -> &str {
    iri.trim_matches(|c| c == '<' || c == '>').rsplit(['#', '/']).next().unwrap_or("")
}

impl Loaded {
    pub fn load(graph_nt: &str, complexity_nt: &str) -> Loaded {
        let mut is_fn: BTreeSet<&str> = BTreeSet::new();
        let mut xsyms: BTreeSet<&str> = BTreeSet::new();
        let (mut label, mut file, mut line, mut doc, mut ret, mut selfc) =
            (HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new(), HashMap::new());
        let mut calls: Vec<(&str, &str)> = Vec::new();
        let mut cx_calls: Vec<(&str, &str)> = Vec::new();
        for l in graph_nt.lines() {
            let Some((s, p, o)) = split3(l) else { continue };
            match p {
                TYPE if o == FN_CO || o == FN_CX => {
                    is_fn.insert(s);
                }
                TYPE if o == XSYM => {
                    xsyms.insert(s);
                }
                LABEL => {
                    label.insert(s, super::diff::literal_text(o).unwrap_or_default());
                }
                FILE_PATH => {
                    file.insert(s, super::diff::literal_text(o).unwrap_or_default());
                }
                START_CODE | START_CX => {
                    if let Some(n) = int(o) {
                        line.insert(s, n);
                    }
                }
                DOC | COMMENT => {
                    doc.entry(s).or_insert_with(|| super::diff::literal_text(o).unwrap_or_default());
                }
                RETURN_TYPE => {
                    ret.insert(s, super::diff::literal_text(o).unwrap_or_default());
                }
                SELF_CALLS => {
                    selfc.insert(s, int(o).unwrap_or(0));
                }
                CALLS_OC => calls.push((s, o)),
                CALLS_CX => cx_calls.push((s, o)),
                _ => {}
            }
        }
        // C states cx:calls (with a nearest-directory guess) and, since it states
        // oc:calls too, is read through those; an older C graph through cx:calls.
        let c_states_oc = {
            let callers_oc: BTreeSet<&str> = calls.iter().map(|(s, _)| *s).collect();
            cx_calls.iter().any(|(s, _)| callers_oc.contains(s))
        };
        if !c_states_oc {
            calls.extend(cx_calls.iter().copied());
        }
        // Who calls whom, and whether the language states call edges at all.
        let mut callers: HashMap<&str, BTreeSet<&str>> = HashMap::new();
        let mut panics: BTreeSet<&str> = BTreeSet::new();
        let (mut go_edges, mut c_edges) = (false, false);
        for (caller, callee) in &calls {
            let f = file.get(caller).map(String::as_str).unwrap_or("");
            go_edges |= f.ends_with(".go");
            c_edges |= f.ends_with(".c") || f.ends_with(".h");
            if xsyms.contains(callee) {
                if label.get(callee).is_some_and(|l| l == "panic") {
                    panics.insert(caller);
                }
            } else if caller != callee {
                callers.entry(callee).or_default().insert(caller);
            }
        }
        // Growth classes and call cycles, from complexity.nt.
        let (mut est_of, mut lower, mut upper) = (HashMap::new(), HashMap::new(), HashMap::new());
        let mut cyclic: BTreeSet<&str> = BTreeSet::new();
        for l in complexity_nt.lines() {
            let Some((s, p, o)) = split3(l) else { continue };
            match p {
                ESTIMATES => {
                    est_of.insert(s, o);
                }
                LOWER => {
                    lower.insert(s, Rank::from_local(local(o)));
                }
                UPPER => {
                    upper.insert(s, Rank::from_local(local(o)));
                }
                IN_CYCLE => {
                    cyclic.insert(s);
                }
                _ => {}
            }
        }
        let mut by_fn: HashMap<&str, &str> = HashMap::new();
        for (est, f) in &est_of {
            by_fn.insert(f, est);
        }

        let mut out = Loaded::default();
        for f in &is_fn {
            let name = label.get(f).cloned().unwrap_or_default();
            let path = file.get(f).cloned().unwrap_or_default();
            let owner = f
                .split_once("/impl/inherent-for-")
                .and_then(|(_, rest)| rest.split_once('/'))
                .map(|(t, _)| t.to_string());
            let est = by_fn.get(f);
            let stated = (path.ends_with(".go") && go_edges) || ((path.ends_with(".c") || path.ends_with(".h")) && c_edges);
            let facts = Facts {
                lower: est.and_then(|e| lower.get(e).copied().flatten()),
                upper: est.and_then(|e| upper.get(e).copied().flatten()),
                self_calls: selfc.get(f).copied().unwrap_or(0),
                in_cycle: cyclic.contains(f),
                return_type: ret.get(f).cloned(),
                calls_panic: panics.contains(f),
                callers: stated.then(|| callers.get(f).map_or(0, |c| c.len())),
                go: path.ends_with(".go"),
            };
            *out.label_counts.entry(name.clone()).or_default() += 1;
            out.entities.insert(
                f.to_string(),
                Entity {
                    iri: f.to_string(),
                    label: name,
                    file: path,
                    line: line.get(f).copied().unwrap_or(0),
                    owner,
                    doc: doc.get(f).cloned().filter(|d| !d.trim().is_empty()),
                    facts,
                },
            );
        }
        out
    }

    /// How many functions carry this name.
    pub fn label_count(&self, label: &str) -> usize {
        self.label_counts.get(label).copied().unwrap_or(0)
    }
}

/// A claim and what the facts say about it.
#[derive(Debug, Clone)]
pub struct Checked {
    pub claim: Claim,
    pub verdict: Verdict,
    pub evidence: String,
}

/// The claims of an entity's doc comment, checked against its facts.
pub fn check_entity(e: &Entity) -> Vec<Checked> {
    let Some(doc) = &e.doc else { return Vec::new() };
    if e.file.ends_with("_test.go") {
        return Vec::new();
    }
    extract(doc, &e.label)
        .into_iter()
        .map(|claim| {
            let (verdict, evidence) = check(&claim, &e.facts);
            Checked { claim, verdict, evidence }
        })
        .collect()
}

/// The graph and, when it is there, the complexity file beside it.
pub fn read_build(graph_nt: &std::path::Path) -> anyhow::Result<(Loaded, DocIndex)> {
    let dir = graph_nt.parent().unwrap_or_else(|| std::path::Path::new("."));
    let graph = std::fs::read_to_string(graph_nt)?;
    let complexity = std::fs::read_to_string(dir.join("complexity.nt")).unwrap_or_default();
    let docs = std::fs::read(dir.join("docs.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .map(|v| DocIndex::from_docs_json(&v))
        .unwrap_or_default();
    Ok((Loaded::load(&graph, &complexity), docs))
}

/// `ontosys claims`: what every doc comment of a build says, checked.
pub async fn run_claims(
    repo: &std::path::Path,
    json: Option<std::path::PathBuf>,
    out: Option<std::path::PathBuf>,
    all: bool,
) -> anyhow::Result<()> {
    use std::fmt::Write as _;
    let nt = super::diff::resolve_graph(repo)?;
    let (loaded, _) = read_build(&nt)?;
    let mut rows: Vec<(&Entity, Checked)> = Vec::new();
    for e in loaded.entities.values() {
        for c in check_entity(e) {
            rows.push((e, c));
        }
    }
    rows.sort_by(|a, b| (&a.0.file, a.0.line, &a.0.label, a.1.claim.kind).cmp(&(&b.0.file, b.0.line, &b.0.label, b.1.claim.kind)));
    let documented = loaded.entities.values().filter(|e| e.doc.is_some()).count();
    let mut summary: BTreeMap<&str, BTreeMap<&str, usize>> = BTreeMap::new();
    for (_, c) in &rows {
        *summary.entry(c.claim.kind).or_default().entry(c.verdict.name()).or_default() += 1;
    }

    let mut r = String::new();
    writeln!(r, "# Claims checked\n")?;
    writeln!(
        r,
        "{} functions, {documented} with a doc comment, {} claims read from fixed phrases (complexity, recursion, \
         deprecation, and for Go the `error` and `panic` conventions). A claim is **contradicted** only when the \
         facts prove the opposite and **confirmed** only when they prove it; otherwise it is **unknown**, with the reason.\n",
        loaded.entities.len(),
        rows.len()
    )?;
    writeln!(r, "| Claim | Confirmed | Contradicted | Unknown | Info |\n|---|---:|---:|---:|---:|")?;
    for (kind, by) in &summary {
        let n = |v: &str| by.get(v).copied().unwrap_or(0);
        writeln!(r, "| {kind} | {} | {} | {} | {} |", n("confirmed"), n("contradicted"), n("unknown"), n("info"))?;
    }
    writeln!(r)?;
    for (title, verdict) in [("Contradicted", Verdict::Contradicted), ("Confirmed", Verdict::Confirmed), ("Unknown", Verdict::Unknown), ("Info", Verdict::Info)] {
        if verdict != Verdict::Contradicted && !all {
            continue;
        }
        let list: Vec<&(&Entity, Checked)> = rows.iter().filter(|(_, c)| c.verdict == verdict).collect();
        writeln!(r, "## {title} ({})\n", list.len())?;
        for (e, c) in list {
            writeln!(r, "- `{}` — {}:{} — *{}*: \"{}\" — {}", e.label, e.file, e.line, c.claim.kind, c.claim.sentence, c.evidence)?;
        }
        writeln!(r)?;
    }
    let out_path = out.unwrap_or_else(|| std::path::PathBuf::from("ontosys-claims.md"));
    std::fs::write(&out_path, &r)?;
    super::success(&format!("Report: {} ({} claims, {} contradicted)", out_path.display(), rows.len(), summary.values().filter_map(|b| b.get("contradicted")).sum::<usize>()));
    if let Some(jp) = json {
        let claims: Vec<serde_json::Value> = rows
            .iter()
            .map(|(e, c)| {
                serde_json::json!({
                    "iri": e.iri.trim_matches(|x| x == '<' || x == '>'), "label": e.label, "file": e.file, "line": e.line,
                    "kind": c.claim.kind, "said": c.claim.said, "sentence": c.claim.sentence,
                    "verdict": c.verdict.name(), "evidence": c.evidence,
                })
            })
            .collect();
        let doc = serde_json::json!({ "functions": loaded.entities.len(), "documented": documented, "summary": summary, "claims": claims });
        std::fs::write(&jp, serde_json::to_string_pretty(&doc)?)?;
        super::success(&format!("JSON: {}", jp.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(doc: &str) -> Vec<(&'static str, String)> {
        said_of("Find", doc)
    }

    fn said_of(label: &str, doc: &str) -> Vec<(&'static str, String)> {
        extract(doc, label).into_iter().map(|c| (c.kind, c.said)).collect()
    }

    #[test]
    fn a_complexity_phrase_is_a_claim_with_its_class_and_sentence() {
        let c = &extract("Find looks x up.\nIt runs in O(n) time,\nscanning once. Next.", "Find")[0];
        assert_eq!((c.kind, c.said.as_str(), c.bound), ("complexity", "O(n)", Some(Rank::ON)));
        assert_eq!(c.sentence, "It runs in O(n) time, scanning once.", "a wrapped line does not end a sentence");
        assert_eq!(said("Find is done in constant time."), vec![("complexity", "constant time".to_string())]);
        assert_eq!(extract("Find is quadratic.", "Find")[0].bound, Some(Rank::ON2));
        assert_eq!(extract("Find takes O(n²).", "Find")[0].bound, Some(Rank::ON2));
    }

    #[test]
    fn the_longest_phrase_wins_where_two_overlap() {
        let c = extract("Find is O(n log n).", "Find");
        assert_eq!(c.len(), 1, "{c:?}");
        assert_eq!(c[0].bound, Some(Rank::ONLOGN));
    }

    #[test]
    fn a_negated_phrase_is_not_a_claim() {
        assert!(said("Find is not O(1) because it scans.").is_empty());
        assert!(said("Find is a non-recursive walk.").is_empty());
        assert!(said("Find is not recursive.").is_empty());
        assert!(said("Find is never linear time.").is_empty());
    }

    #[test]
    fn other_claims_are_read_from_their_phrases() {
        assert_eq!(said("Find walks the tree recursively."), vec![("recursion", "recursively".to_string())]);
        assert_eq!(said("Find is old.\n\nDeprecated: use New instead."), vec![("deprecated", "Deprecated:".to_string())]);
        assert!(said("The old API is Deprecated: here, mid-sentence.").is_empty(), "only a line that begins with it");
        assert_eq!(said_of("Open", "Open returns an error if the file is missing."), vec![("returns-error", "returns an error".to_string())]);
        assert_eq!(said_of("Pop", "Pop panics if the stack is empty."), vec![("panics", "panics".to_string())]);
        assert_eq!(said_of("Len", "Len never panics."), vec![("never-panics", "never panics".to_string())]);
        assert!(said("Find sums the numbers.").is_empty());
    }

    /// Measured on six repositories: nearly every contradicted claim was a
    /// doc comment about something else than the function it sits on.
    #[test]
    fn a_sentence_that_is_not_about_the_function_is_not_its_claim() {
        // About the function a function returns.
        let own = said_of("ExactArgs", "ExactArgs returns an error if there are not exactly n args.");
        assert_eq!(own[0].0, "returns-error", "the claim is read; the facts decide it is not refuted");
        // About what a test tests.
        assert!(said_of("TestOpen", "TestOpen tests that Open returns an error.").is_empty());
        assert!(said_of("TestOpen", "TestOpen checks that Open runs in O(1) time.").is_empty(), "'that' hands the subject on");
        // About a part of the function.
        assert!(said_of("Dependants", "A match is O(1); a by-label match costs one selector test.").is_empty());
        assert!(said_of("Dependants", "Dependants lists them; match is O(1).").is_empty(), "a semicolon changes the subject");
        // About a noun, not about a result.
        assert!(said_of("Error", "Error returns an error string.").is_empty());
        // About something that returns or panics for the caller.
        assert!(said_of("produce", "The call returns an error.").is_empty());
        // The function itself, by name, by `It`, or in the imperative of a first sentence.
        assert_eq!(said_of("Sum", "It sums xs in O(n) time.")[0].0, "complexity");
        assert_eq!(said_of("Sum", "Sum xs in O(n) time.")[0].0, "complexity");
        assert!(said_of("Sum", "Callers sum xs in O(n) time.").is_empty(), "the subject is the callers");
    }

    fn facts() -> Facts {
        Facts { go: true, ..Facts::default() }
    }

    fn complexity(c: Rank) -> Claim {
        Claim { kind: "complexity", said: c.label().into(), sentence: String::new(), bound: Some(c) }
    }

    fn plain(kind: &'static str) -> Claim {
        Claim { kind, said: String::new(), sentence: String::new(), bound: None }
    }

    #[test]
    fn a_complexity_claim_is_contradicted_by_a_larger_lower_bound_and_confirmed_by_a_smaller_upper() {
        let nested = Facts { lower: Some(Rank::ON2), upper: Some(Rank::ON2), ..facts() };
        assert_eq!(check(&complexity(Rank::O1), &nested).0, Verdict::Contradicted);
        assert_eq!(check(&complexity(Rank::ON), &nested).0, Verdict::Contradicted);
        assert_eq!(check(&complexity(Rank::ON2), &nested).0, Verdict::Confirmed);
        let linear = Facts { lower: Some(Rank::ON), upper: Some(Rank::ON), ..facts() };
        assert_eq!(check(&complexity(Rank::ON), &linear).0, Verdict::Confirmed);
        assert_eq!(check(&complexity(Rank::ONLOGN), &linear).0, Verdict::Confirmed, "a bound the code stays under");
        let open = Facts { lower: Some(Rank::O1), upper: None, ..facts() };
        let (v, why) = check(&complexity(Rank::ON), &open);
        assert_eq!(v, Verdict::Unknown);
        assert!(why.contains("upper bound unknown"), "{why}");
        assert_eq!(check(&complexity(Rank::ON), &facts()).0, Verdict::Unknown);
    }

    #[test]
    fn recursion_is_confirmed_by_a_self_call_or_a_cycle_and_never_refuted() {
        assert_eq!(check(&plain("recursion"), &Facts { self_calls: 2, ..facts() }).0, Verdict::Confirmed);
        assert_eq!(check(&plain("recursion"), &Facts { in_cycle: true, ..facts() }).0, Verdict::Confirmed);
        assert_eq!(check(&plain("recursion"), &facts()).0, Verdict::Unknown);
    }

    #[test]
    fn go_conventions_are_checked_against_the_result_type_and_the_panic_call() {
        let fails = Facts { return_type: Some("(*File, error)".into()), ..facts() };
        assert_eq!(check(&plain("returns-error"), &fails).0, Verdict::Confirmed);
        let quiet = Facts { return_type: Some("int".into()), ..facts() };
        assert_eq!(check(&plain("returns-error"), &quiet).0, Verdict::Contradicted);
        let basics = Facts { return_type: Some("(int, bool)".into()), ..facts() };
        assert_eq!(check(&plain("returns-error"), &basics).0, Verdict::Contradicted, "none of them can carry an error");
        assert_eq!(check(&plain("returns-error"), &facts()).0, Verdict::Contradicted, "no result at all");
        // A named type may be, or may hold, an error: the facts cannot refute it.
        for t in ["cobra.PositionalArgs", "field.ErrorList", "*Result", "[]string", "errorCode", "any"] {
            let f = Facts { return_type: Some(t.into()), ..facts() };
            let (v, why) = check(&plain("returns-error"), &f);
            assert_eq!(v, Verdict::Unknown, "{t}: {why}");
        }
        let panics = Facts { calls_panic: true, ..facts() };
        assert_eq!(check(&plain("panics"), &panics).0, Verdict::Confirmed);
        assert_eq!(check(&plain("panics"), &facts()).0, Verdict::Unknown);
        assert_eq!(check(&plain("never-panics"), &panics).0, Verdict::Contradicted);
        assert_eq!(check(&plain("never-panics"), &facts()).0, Verdict::Unknown);
        let not_go = Facts { go: false, ..facts() };
        assert_eq!(check(&plain("returns-error"), &not_go).0, Verdict::Unknown);
    }

    #[test]
    fn a_deprecated_function_reports_who_still_calls_it() {
        assert_eq!(check(&plain("deprecated"), &Facts { callers: Some(3), ..facts() }), (Verdict::Info, "still called by 3 functions".to_string()));
        assert_eq!(check(&plain("deprecated"), &Facts { callers: Some(0), ..facts() }).1, "no function calls it");
        assert!(check(&plain("deprecated"), &facts()).1.contains("not stated"));
    }

    fn target(label: &str, file: &str, owner: Option<&str>) -> Target {
        Target { label: label.into(), file: file.into(), owner: owner.map(str::to_string) }
    }

    const ADR: &str = "# ADR 3: keep Sum linear\n\nWe keep `Sum` linear (see #12), not #123.\nDetails in pkg/calc/sum.go and pkg/calc/sum.go.bak.\n\n## Adding\n\nUse `Calc.Add` to add; bare `Add` is ambiguous. `(*Calc).Add(1, 2)` also.\nAn `other.Add` is somebody else's.\n";

    #[test]
    fn a_document_names_a_function_by_issue_number_code_name_or_path() {
        let index = DocIndex::from_texts(&[("docs/adr/0003.md", ADR)]);
        let got = mentions(&index, &target("Sum", "pkg/calc/sum.go", None), 1, &["#12".to_string()], 10);
        let kinds: Vec<(&str, usize)> = got.iter().map(|m| (m.via, m.line)).collect();
        assert_eq!(kinds, vec![("ref", 3), ("symbol", 3), ("path", 4)], "#123 is not #12; sum.go.bak is not sum.go");
        assert_eq!(got[0].heading.as_deref(), Some("ADR 3: keep Sum linear"));
        assert_eq!(got[0].doc, "docs/adr/0003.md");
    }

    #[test]
    fn a_bare_name_needs_to_be_the_only_function_of_that_name_and_a_qualified_one_the_right_qualifier() {
        let index = DocIndex::from_texts(&[("d.md", ADR)]);
        let add = |owner: Option<&str>, count: usize| {
            mentions(&index, &target("Add", "pkg/calc/calc.go", owner), count, &[], 10)
                .iter()
                .map(|m| m.line)
                .collect::<Vec<_>>()
        };
        // Two functions are called Add: the bare `Add` names neither; `Calc.Add` and
        // `(*Calc).Add(1, 2)` name the method of Calc; `other.Add` names no Add here.
        assert_eq!(add(Some("Calc"), 2), vec![8], "both spellings are on one line: one mention");
        assert_eq!(add(Some("Other"), 2), Vec::<usize>::new());
        // Alone, the bare name is the function; the qualifier `calc` is its directory.
        let only = mentions(&index, &target("Add", "pkg/calc/calc.go", None), 1, &[], 10);
        assert!(only.iter().any(|m| m.line == 8 && m.via == "symbol"));
    }

    #[test]
    fn mentions_are_capped_after_the_surest_first() {
        let index = DocIndex::from_texts(&[("a.md", "see pkg/x.go\nsee `F` and #5\n")]);
        let got = mentions(&index, &target("F", "pkg/x.go", None), 1, &["#5".to_string()], 2);
        assert_eq!(got.iter().map(|m| m.via).collect::<Vec<_>>(), vec!["ref", "symbol"]);
    }
}
