//! # History of a span
//!
//! The commits behind a declaration's lines: for each distinct commit that
//! wrote any line of the span, when, what it said (subject and body, with
//! trailers removed and addresses redacted), the issue or pull-request numbers
//! it names, and how many of the lines are its. It is read from `git blame` at
//! the time it is asked, never written into a graph: a graph is the same for
//! the same commit, and history is not (a shallow clone has less of it).
//!
//! Nobody is named: no author, committer or address is read or kept.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Commit {
    /// The first 12 hex digits of the commit id.
    pub sha: String,
    /// The committer date, `YYYY-MM-DD` (UTC).
    pub date: String,
    pub subject: String,
    pub body: String,
    /// `#123` as the subject or body writes it, in order of appearance.
    pub refs: Vec<String>,
    /// How many lines of the span this commit wrote.
    pub lines: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct History {
    pub start: usize,
    pub end: usize,
    /// Newest first, then by id; at most the cap asked for.
    pub commits: Vec<Commit>,
    /// Commits beyond the cap.
    pub commits_not_listed: usize,
    /// Lines of the span not committed yet.
    pub uncommitted: usize,
}

const TRAILERS: &[&str] = &[
    "signed-off-by:",
    "co-authored-by:",
    "reviewed-by:",
    "acked-by:",
    "tested-by:",
    "reported-by:",
    "suggested-by:",
    "helped-by:",
    "cc:",
];

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git").arg("-C").arg(repo).args(args).output().map_err(|e| format!("git: {e}"))?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `#123` references in `text`, in order of first appearance.
pub fn refs(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let b = text.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'#' && (i == 0 || !b[i - 1].is_ascii_alphanumeric()) {
            let digits = b[i + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            if digits > 0 {
                let r = format!("#{}", &text[i + 1..i + 1 + digits]);
                if !out.contains(&r) {
                    out.push(r);
                }
                i += digits;
            }
        }
        i += 1;
    }
    out
}

/// A commit message without its trailers or addresses, as (subject, body).
pub fn clean_message(message: &str) -> (String, String) {
    let redacted = crate::ontology::redact::emails(message);
    let mut lines = redacted.lines();
    let subject = lines.next().unwrap_or("").trim().to_string();
    let body: Vec<&str> = lines
        .filter(|l| {
            let low = l.trim_start().to_ascii_lowercase();
            !TRAILERS.iter().any(|t| low.starts_with(t))
        })
        .collect();
    let mut body = body.join("\n").trim().to_string();
    if body.chars().count() > 600 {
        body = format!("{}…", body.chars().take(600).collect::<String>());
    }
    (subject, body)
}

/// The history of lines `start..=end` of `file` (`end` defaults to `start`:
/// a parser that does not know where a declaration ends reads its first line).
pub fn of_span(repo: &Path, file: &str, start: usize, end: Option<usize>, max: usize) -> Result<History, String> {
    let end = end.unwrap_or(start).max(start);
    let range = format!("{start},{end}");
    let blame = git(repo, &["blame", "--line-porcelain", "-L", &range, "--", file])?;
    struct Seen {
        time: i64,
        lines: usize,
    }
    let mut by_sha: BTreeMap<String, Seen> = BTreeMap::new();
    let mut uncommitted = 0;
    let mut current: Option<String> = None;
    for line in blame.lines() {
        if line.starts_with('\t') {
            if let Some(sha) = current.take() {
                if sha.bytes().all(|c| c == b'0') {
                    uncommitted += 1;
                } else {
                    by_sha.entry(sha).or_insert(Seen { time: 0, lines: 0 }).lines += 1;
                }
            }
        } else if let Some((first, _)) = line.split_once(' ') {
            if first.len() == 40 && first.bytes().all(|c| c.is_ascii_hexdigit()) {
                current = Some(first.to_string());
            } else if first == "committer-time" {
                if let (Some(sha), Some(t)) = (&current, line.split(' ').nth(1).and_then(|t| t.parse::<i64>().ok())) {
                    if !sha.bytes().all(|c| c == b'0') {
                        by_sha.entry(sha.clone()).or_insert(Seen { time: 0, lines: 0 }).time = t;
                    }
                }
            }
        }
    }
    let mut order: Vec<(&String, &Seen)> = by_sha.iter().collect();
    order.sort_by(|a, b| b.1.time.cmp(&a.1.time).then_with(|| a.0.cmp(b.0)));
    let total = order.len();
    let mut commits = Vec::new();
    for (sha, seen) in order.into_iter().take(max) {
        let message = git(repo, &["show", "-s", "--format=%B", sha])?;
        let (subject, body) = clean_message(&message);
        let date = chrono::DateTime::from_timestamp(seen.time, 0).map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default();
        let mut r = refs(&subject);
        for x in refs(&body) {
            if !r.contains(&x) {
                r.push(x);
            }
        }
        commits.push(Commit { sha: sha.chars().take(12).collect(), date, subject, body, refs: r, lines: seen.lines });
    }
    Ok(History { start, end, commits, commits_not_listed: total.saturating_sub(max), uncommitted })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn references_are_numbers_after_a_hash_not_inside_a_word() {
        assert_eq!(refs("fix (#12), see #34 and #12; C#5 and foo#7 are not; #x no"), vec!["#12", "#34"]);
        assert_eq!(refs("#9 first"), vec!["#9"]);
        assert!(refs("no numbers # here").is_empty());
    }

    #[test]
    fn a_message_loses_its_trailers_and_addresses() {
        let (subject, body) = clean_message(
            "feat: x (#1)\n\nWhy: because.\nContact me at a.b@example.org\n\nSigned-off-by: A <a@x.org>\nCo-authored-by: B <b@x.org>\n",
        );
        assert_eq!(subject, "feat: x (#1)");
        assert_eq!(body, "Why: because.\nContact me at <email>");
    }
}
