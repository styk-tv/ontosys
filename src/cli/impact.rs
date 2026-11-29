//! # Impact Command
//!
//! What a change reaches. For every function two builds differ in (added,
//! removed, moved or changed), the functions that call it, nearest first, and
//! the ones that may call it; each caller says whether the change touched it
//! too. Read from the call edges the graph states: the callers of a function
//! are the functions with an edge to it, and a call the source does not settle
//! lists its possibilities as candidates, which make possible callers and no
//! more.
//!
//! The result is deterministic: the same two graphs give the same bytes.

use super::diff::{self, Analysis, Graph, CO_FUNCTION};
use super::history;
use super::meaning::{self, Loaded, Verdict};
use super::*;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

const FUNCTION_CLASSES: [&str; 2] = ["cx:Function", CO_FUNCTION];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Caller {
    pub iri: String,
    pub hops: usize,
    pub changed: bool,
}

#[derive(Debug, Clone)]
pub struct Seed {
    pub iri: String,
    /// `added`, `removed`, `moved` or `changed`.
    pub change: &'static str,
    /// For a changed function: `contract`, `role`, `dependencies`,
    /// `implementation`, `docs` or `other` (see `diff::change_kind`).
    pub kind: Option<&'static str>,
    pub callers: Vec<Caller>,
    pub possible_callers: Vec<Caller>,
    /// Callers beyond `max` that were not listed.
    pub truncated: usize,
}

/// callee → callers, over the calls a graph states.
fn callers_of(g: &Graph) -> BTreeMap<&str, BTreeSet<&str>> {
    let mut m: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (caller, callees) in &g.calls {
        for callee in callees {
            m.entry(callee.as_str()).or_default().insert(caller.as_str());
        }
    }
    m
}

/// The callers of `seed` up to `hops` calls away, nearest first (then by
/// file, name and IRI), at most `max`; and how many more there were.
fn reach(
    g: &Graph,
    index: &BTreeMap<&str, BTreeSet<&str>>,
    seed: &str,
    hops: usize,
    max: usize,
    touched: &dyn Fn(&str) -> bool,
) -> (Vec<Caller>, usize) {
    let mut seen: BTreeSet<&str> = BTreeSet::from([seed]);
    let mut queue: VecDeque<(&str, usize)> = VecDeque::from([(seed, 0)]);
    let mut found: Vec<Caller> = Vec::new();
    while let Some((node, depth)) = queue.pop_front() {
        if depth == hops {
            continue;
        }
        for &caller in index.get(node).into_iter().flatten() {
            if seen.insert(caller) {
                found.push(Caller { iri: caller.to_string(), hops: depth + 1, changed: touched(caller) });
                queue.push_back((caller, depth + 1));
            }
        }
    }
    found.sort_by_cached_key(|c| (c.hops, file_of(g, &c.iri), g.label(&c.iri), c.iri.clone()));
    let truncated = found.len().saturating_sub(max);
    found.truncate(max);
    (found, truncated)
}

fn file_of(g: &Graph, iri: &str) -> String {
    g.defined_in.get(iri).map(|f| g.label(f)).unwrap_or_default()
}

/// The impact of the difference between two canonical graphs.
pub fn analyze(old_text: &str, new_text: &str, hops: usize, max: usize) -> (Analysis, Vec<Seed>) {
    let an = diff::analyze(old_text, new_text);
    let old_index = callers_of(&an.a);
    let new_index = callers_of(&an.b);
    // A function the change touched: it differs, or it is new.
    let touched = |iri: &str| an.diffs.contains_key(iri);

    // A symbol that lists a function as a candidate makes the symbol's
    // callers possible callers of it.
    let possible = |g: &Graph, index: &BTreeMap<&str, BTreeSet<&str>>, f: &str| -> Vec<Caller> {
        let mut out: Vec<Caller> = Vec::new();
        for (sym, cands) in &g.candidates {
            if !cands.contains(f) {
                continue;
            }
            for &c in index.get(sym.as_str()).into_iter().flatten() {
                if c != f && !out.iter().any(|x| x.iri == c) {
                    out.push(Caller { iri: c.to_string(), hops: 1, changed: touched(c) });
                }
            }
        }
        out.sort_by_cached_key(|c| (file_of(g, &c.iri), g.label(&c.iri), c.iri.clone()));
        out
    };

    let mut seeds: Vec<Seed> = Vec::new();
    let mut add = |iri: &String, change: &'static str, kind: Option<&'static str>, g: &Graph, index: &BTreeMap<&str, BTreeSet<&str>>| {
        let (callers, truncated) = reach(g, index, iri, hops, max, &touched);
        let mut possible_callers = possible(g, index, iri);
        possible_callers.retain(|p| !callers.iter().any(|c| c.iri == p.iri));
        possible_callers.truncate(max);
        seeds.push(Seed { iri: iri.clone(), change, kind, callers, possible_callers, truncated });
    };
    for class in FUNCTION_CLASSES {
        for s in an.added.get(class).into_iter().flatten() {
            add(s, "added", None, &an.b, &new_index);
        }
        for s in an.removed.get(class).into_iter().flatten() {
            add(s, "removed", None, &an.a, &old_index);
        }
        for s in an.changed.get(class).into_iter().flatten() {
            add(s, "changed", Some(diff::change_kind(&an.diffs[s])), &an.b, &new_index);
        }
    }
    for (_, to) in &an.moves {
        add(to, "moved", None, &an.b, &new_index);
    }
    seeds.sort_by_cached_key(|s| {
        let g = if s.change == "removed" { &an.a } else { &an.b };
        (file_of(g, &s.iri), g.label(&s.iri), s.iri.clone())
    });
    (an, seeds)
}

/// The commits behind a changed function's lines, read from the old build's
/// repository. `Err` says why there are none to show.
fn history_of(old: &Path, an: &Analysis, seed: &Seed, max_commits: usize) -> Result<history::History, String> {
    let old_iri = match seed.change {
        "added" => return Err("added: it has no history".to_string()),
        "moved" => an.moves.iter().find(|(_, to)| *to == seed.iri).map(|(from, _)| from.clone()).unwrap_or_else(|| seed.iri.clone()),
        _ => seed.iri.clone(),
    };
    if !old.is_dir() {
        return Err("the old build is a graph file, not a repository".to_string());
    }
    let file = file_of(&an.a, &old_iri);
    let Some((start, end)) = an.a.lines.get(&old_iri).copied() else {
        return Err("the old build states no lines for it".to_string());
    };
    if file.is_empty() {
        return Err("the old build states no file for it".to_string());
    }
    history::of_span(old, &file, start, end, max_commits)
}

/// What a change does to what a function's doc comment says, and what the
/// documents say about it.
#[derive(Debug, Clone)]
pub struct SeedMeaning {
    pub claims: Vec<ClaimChange>,
    pub decisions: Vec<meaning::Mention>,
}

#[derive(Debug, Clone)]
pub struct ClaimChange {
    pub kind: &'static str,
    pub said: String,
    pub sentence: String,
    pub before: Option<Verdict>,
    pub after: Option<Verdict>,
    /// `broken` (now contradicted), `fixed`, `holds` (confirmed), `new`,
    /// `gone` or `unchanged`.
    pub status: &'static str,
    pub evidence: String,
}

fn seed_meaning(
    an: &Analysis,
    seed: &Seed,
    old: (&Loaded, &meaning::DocIndex),
    new: (&Loaded, &meaning::DocIndex),
    refs: &[String],
) -> SeedMeaning {
    let old_iri = match seed.change {
        "added" => None,
        "moved" => an.moves.iter().find(|(_, to)| *to == seed.iri).map(|(from, _)| from.clone()),
        _ => Some(seed.iri.clone()),
    };
    let new_iri = (seed.change != "removed").then(|| seed.iri.clone());
    let before = old_iri.as_ref().and_then(|i| old.0.entities.get(i)).map(meaning::check_entity).unwrap_or_default();
    let after = new_iri.as_ref().and_then(|i| new.0.entities.get(i)).map(meaning::check_entity).unwrap_or_default();
    let key = |c: &meaning::Checked| (c.claim.kind, c.claim.bound);
    let mut claims: Vec<ClaimChange> = Vec::new();
    for a in &after {
        let b = before.iter().find(|b| key(b) == key(a));
        let status = match (b.map(|b| b.verdict), a.verdict) {
            (None, _) => "new",
            (Some(bv), Verdict::Contradicted) if bv != Verdict::Contradicted => "broken",
            (Some(Verdict::Contradicted), av) if av != Verdict::Contradicted => "fixed",
            (_, Verdict::Confirmed) => "holds",
            _ => "unchanged",
        };
        claims.push(ClaimChange {
            kind: a.claim.kind,
            said: a.claim.said.clone(),
            sentence: a.claim.sentence.clone(),
            before: b.map(|b| b.verdict),
            after: Some(a.verdict),
            status,
            evidence: a.evidence.clone(),
        });
    }
    for b in before.iter().filter(|b| !after.iter().any(|a| key(a) == key(b))) {
        claims.push(ClaimChange {
            kind: b.claim.kind,
            said: b.claim.said.clone(),
            sentence: b.claim.sentence.clone(),
            before: Some(b.verdict),
            after: None,
            status: "gone",
            evidence: b.evidence.clone(),
        });
    }
    // Documents are read from the build the function is in: the new one, or the old for a removed function.
    let (loaded, docs, iri) = match &new_iri {
        Some(i) => (new.0, new.1, i),
        None => (old.0, old.1, old_iri.as_ref().unwrap_or(&seed.iri)),
    };
    let decisions = loaded
        .entities
        .get(iri)
        .map(|e| meaning::mentions(docs, &e.target(), loaded.label_count(&e.label), refs, 10))
        .unwrap_or_default();
    SeedMeaning { claims, decisions }
}

pub async fn run(
    old: &Path,
    new: &Path,
    hops: usize,
    max: usize,
    history_commits: Option<usize>,
    meaning: bool,
    out: Option<PathBuf>,
    json: Option<PathBuf>,
) -> anyhow::Result<()> {
    let old_nt = diff::resolve_graph(old)?;
    let new_nt = diff::resolve_graph(new)?;
    info(&format!("Old: {}", old_nt.display()));
    info(&format!("New: {}", new_nt.display()));
    let old_text = fs::read_to_string(&old_nt)?;
    let new_text = fs::read_to_string(&new_nt)?;
    let (an, seeds) = analyze(&old_text, &new_text, hops, max);
    // The references a function's history cites are how a document is tied to
    // it, so `--meaning` reads history even when it does not print it.
    let read_commits = history_commits.or(meaning.then_some(5));
    let all_histories: Vec<Option<Result<history::History, String>>> =
        seeds.iter().map(|s| read_commits.map(|n| history_of(old, &an, s, n))).collect();
    let histories: Vec<Option<Result<history::History, String>>> =
        all_histories.iter().map(|h| h.clone().filter(|_| history_commits.is_some())).collect();
    let meanings: Vec<Option<SeedMeaning>> = if meaning {
        let (old_build, old_docs) = meaning::read_build(&old_nt)?;
        let (new_build, new_docs) = meaning::read_build(&new_nt)?;
        seeds
            .iter()
            .zip(&all_histories)
            .map(|(s, h)| {
                let refs: Vec<String> = match h {
                    Some(Ok(h)) => {
                        let mut r: Vec<String> = Vec::new();
                        for c in &h.commits {
                            for x in &c.refs {
                                if !r.contains(x) {
                                    r.push(x.clone());
                                }
                            }
                        }
                        r
                    }
                    _ => Vec::new(),
                };
                Some(seed_meaning(&an, s, (&old_build, &old_docs), (&new_build, &new_docs), &refs))
            })
            .collect()
    } else {
        seeds.iter().map(|_| None).collect()
    };

    let name = |s: &Seed| if s.change == "removed" { an.a.label(&s.iri) } else { an.b.label(&s.iri) };
    let graph = |s: &Seed| if s.change == "removed" { &an.a } else { &an.b };
    let mut r = String::new();
    writeln!(r, "# Impact: old → new\n")?;
    writeln!(
        r,
        "Generated by `ontosys impact`. A caller is a function with a call edge to the changed \
         function; a *possible* caller calls through a value whose type the call does not write, \
         and the changed function is one of the methods it may be. Calls up to {hops} away, nearest first.\n"
    )?;
    let affected: BTreeSet<&str> = seeds.iter().flat_map(|s| s.callers.iter().map(|c| c.iri.as_str())).collect();
    let calls_stated = !an.a.calls.is_empty() || !an.b.calls.is_empty();
    writeln!(r, "{} functions differ; {} others call them (within {hops} calls).\n", seeds.len(), affected.len())?;
    if !calls_stated {
        writeln!(r, "> Neither build states call edges (only C, Go, Python, JavaScript and TypeScript do), so no caller is listed.\n")?;
    }
    for ((s, h), m) in seeds.iter().zip(&histories).zip(&meanings) {
        let g = graph(s);
        writeln!(r, "## `{}` — {}{}\n", name(s), s.change, s.kind.map(|k| format!(" ({k})")).unwrap_or_default())?;
        let f = file_of(g, &s.iri);
        if !f.is_empty() {
            writeln!(r, "In `{f}`.\n")?;
        }
        for (title, list) in [("Callers", &s.callers), ("Possible callers", &s.possible_callers)] {
            if list.is_empty() {
                continue;
            }
            writeln!(r, "**{title}** ({}{})\n", list.len(), if title == "Callers" && s.truncated > 0 { format!(" of {}", list.len() + s.truncated) } else { String::new() })?;
            for c in list {
                let file = file_of(g, &c.iri);
                writeln!(
                    r,
                    "- `{}` — {} call{} away{}{}",
                    g.label(&c.iri),
                    c.hops,
                    if c.hops == 1 { "" } else { "s" },
                    if file.is_empty() { String::new() } else { format!(", `{file}`") },
                    if c.changed { ", also changed" } else { "" }
                )?;
            }
            writeln!(r)?;
        }
        if let Some(m) = m {
            if !m.claims.is_empty() {
                writeln!(r, "**Doc claims**\n")?;
                for c in &m.claims {
                    writeln!(
                        r,
                        "- {} — *{}*: \"{}\" — {} → {} ({})",
                        c.status.to_uppercase(),
                        c.kind,
                        c.sentence,
                        c.before.map_or("—", |v| v.name()),
                        c.after.map_or("—", |v| v.name()),
                        c.evidence
                    )?;
                }
                writeln!(r)?;
            }
            if !m.decisions.is_empty() {
                writeln!(r, "**Documents that name it**\n")?;
                for d in &m.decisions {
                    writeln!(r, "- `{}`:{} ({}){} — {}", d.doc, d.line, d.via, d.heading.as_ref().map(|h| format!(" under \"{h}\"")).unwrap_or_default(), d.text)?;
                }
                writeln!(r)?;
            }
        }
        if let Some(Ok(h)) = h {
            writeln!(r, "**History** (lines {}-{} of the old build, newest first)\n", h.start, h.end)?;
            for c in &h.commits {
                writeln!(
                    r,
                    "- {} `{}` {}{} — {} line{}",
                    c.date,
                    c.sha,
                    c.subject,
                    if c.refs.is_empty() { String::new() } else { format!(" ({})", c.refs.join(", ")) },
                    c.lines,
                    if c.lines == 1 { "" } else { "s" }
                )?;
            }
            if h.commits_not_listed > 0 {
                writeln!(r, "- … and {} more commits", h.commits_not_listed)?;
            }
            writeln!(r)?;
        }
    }
    let out_path = out.unwrap_or_else(|| PathBuf::from("ontosys-impact-old-new.md"));
    fs::write(&out_path, &r)?;
    success(&format!("Report: {} ({} functions differ)", out_path.display(), seeds.len()));

    if let Some(jp) = json {
        let caller_json = |g: &Graph, c: &Caller| {
            serde_json::json!({
                "iri": c.iri.trim_matches(|x| x == '<' || x == '>'),
                "label": g.label(&c.iri),
                "file": file_of(g, &c.iri),
                "hops": c.hops,
                "changed": c.changed,
            })
        };
        let history_json = |h: &Option<Result<history::History, String>>| -> Option<serde_json::Value> {
            Some(match h.as_ref()? {
                Ok(h) => serde_json::json!({
                    "span": { "start": h.start, "end": h.end },
                    "commits": h.commits.iter().map(|c| serde_json::json!({
                        "sha": c.sha, "date": c.date, "subject": c.subject, "body": c.body,
                        "refs": c.refs, "lines": c.lines,
                    })).collect::<Vec<_>>(),
                    "commits_not_listed": h.commits_not_listed,
                    "uncommitted_lines": h.uncommitted,
                }),
                Err(why) => serde_json::json!({ "unavailable": why }),
            })
        };
        let seeds_json: Vec<serde_json::Value> = seeds
            .iter()
            .zip(&histories)
            .zip(&meanings)
            .map(|((s, h), m)| {
                let g = graph(s);
                let mut v = serde_json::json!({
                    "iri": s.iri.trim_matches(|x| x == '<' || x == '>'),
                    "label": g.label(&s.iri),
                    "file": file_of(g, &s.iri),
                    "change": s.change,
                    "kind": s.kind,
                    "visibility": g.visibility.get(&s.iri),
                    "callers": s.callers.iter().map(|c| caller_json(g, c)).collect::<Vec<_>>(),
                    "possible_callers": s.possible_callers.iter().map(|c| caller_json(g, c)).collect::<Vec<_>>(),
                    "callers_not_listed": s.truncated,
                });
                if let Some(h) = history_json(h) {
                    v["history"] = h;
                }
                if let Some(m) = m {
                    v["meaning"] = serde_json::json!({
                        "claims": m.claims.iter().map(|c| serde_json::json!({
                            "kind": c.kind, "said": c.said, "sentence": c.sentence,
                            "before": c.before.map(|x| x.name()), "after": c.after.map(|x| x.name()),
                            "status": c.status, "evidence": c.evidence,
                        })).collect::<Vec<_>>(),
                        "decisions": m.decisions.iter().map(|d| serde_json::json!({
                            "doc": d.doc, "line": d.line, "heading": d.heading, "via": d.via, "text": d.text,
                        })).collect::<Vec<_>>(),
                    });
                }
                v
            })
            .collect();
        let doc = serde_json::json!({
            "hops": hops,
            "max_callers": max,
            "calls_stated": calls_stated,
            "seeds": seeds_json,
        });
        fs::write(&jp, serde_json::to_string_pretty(&doc)?)?;
        success(&format!("JSON: {}", jp.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nt(lines: &[&str]) -> String {
        let mut v: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
        v.sort();
        v.join("\n") + "\n"
    }

    const TYPE: &str = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
    const FN: &str = "<http://codeontology.org/ontology/Function>";
    const CALLS: &str = "<https://ontosys.io/ns/code#calls>";
    const SHA: &str = "<https://ontosys.io/ns/code#definitionSha256>";

    fn f(n: &str) -> String {
        format!("<u:{n}>")
    }

    fn graph(bodies: &[(&str, &str)], calls: &[(&str, &str)]) -> String {
        let mut v: Vec<String> = Vec::new();
        for (n, h) in bodies {
            v.push(format!("{} {TYPE} {FN} .", f(n)));
            v.push(format!("{} {SHA} \"{h}\" .", f(n)));
            v.push(format!("{} <http://www.w3.org/2000/01/rdf-schema#label> \"{n}\" .", f(n)));
        }
        for (a, b) in calls {
            v.push(format!("{} {CALLS} {} .", f(a), f(b)));
        }
        let refs: Vec<&str> = v.iter().map(|s| s.as_str()).collect();
        nt(&refs)
    }

    /// A cycle must not loop, and a caller is listed once, at its nearest.
    #[test]
    fn callers_are_found_once_at_their_nearest_distance_through_a_cycle() {
        let old = graph(&[("a", "1"), ("b", "1"), ("c", "1")], &[("b", "a"), ("c", "b"), ("a", "c"), ("c", "a")]);
        let new = graph(&[("a", "2"), ("b", "1"), ("c", "1")], &[("b", "a"), ("c", "b"), ("a", "c"), ("c", "a")]);
        let (_, seeds) = analyze(&old, &new, 5, 100);
        let a = &seeds[0];
        let got: Vec<(String, usize)> = a.callers.iter().map(|c| (c.iri.clone(), c.hops)).collect();
        assert_eq!(got, vec![("<u:b>".to_string(), 1), ("<u:c>".to_string(), 1)]);
    }

    #[test]
    fn a_cap_keeps_the_nearest_and_counts_the_rest() {
        let calls: Vec<(String, String)> = (0..10).map(|i| (format!("c{i}"), "a".to_string())).collect();
        let c: Vec<(&str, &str)> = calls.iter().map(|(x, y)| (x.as_str(), y.as_str())).collect();
        let names: Vec<String> = (0..10).map(|i| format!("c{i}")).collect();
        let mut bodies: Vec<(&str, &str)> = names.iter().map(|n| (n.as_str(), "1")).collect();
        bodies.push(("a", "1"));
        let old = graph(&bodies, &c);
        bodies.pop();
        bodies.push(("a", "2"));
        let new = graph(&bodies, &c);
        let (_, seeds) = analyze(&old, &new, 3, 4);
        assert_eq!((seeds[0].callers.len(), seeds[0].truncated), (4, 6));
        let got: Vec<&str> = seeds[0].callers.iter().map(|c| c.iri.as_str()).collect();
        assert_eq!(got, vec!["<u:c0>", "<u:c1>", "<u:c2>", "<u:c3>"], "ties break by name, so the cut is stable");
    }
}
