//! # Build journal
//!
//! What a build is doing while it does it. [`open`] starts
//! `.ontosys/cache/build.log`; every line is written and flushed at once and
//! stamped with the seconds since the build began, so a build that is slow, or
//! stopped, shows the phase it was in and how far it got. Phase times and the
//! functions whose calls took longest to resolve are kept for build-meta, so
//! every build of a hard repository leaves what it learned.
//!
//! Nothing here touches the graph: without [`open`] (tests, library use) the
//! journal writes nothing.

use serde::Serialize;
use std::fs::File;
use std::io::Write;
use std::path::Path;
use std::sync::Mutex;
use crate::clock::Instant;
use std::time::Duration;

/// How many of the slowest functions build-meta keeps.
pub const SLOWEST_KEPT: usize = 20;
/// A function whose calls take at least this long is named in the journal the
/// moment it is done.
pub const SLOW: Duration = Duration::from_secs(1);
/// How often a long phase reports how far it got.
pub const EVERY: Duration = Duration::from_secs(10);

/// One phase of a build, how long it took, and the build's peak memory when it
/// ended.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct PhaseMs {
    pub phase: String,
    pub ms: u64,
    pub peak_mb: u64,
}

/// The most memory this process has held so far (resident set), in MiB; 0 where
/// the system does not say.
pub fn peak_mb() -> u64 {
    #[cfg(unix)]
    {
        let mut u: libc::rusage = unsafe { std::mem::zeroed() };
        if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut u) } == 0 {
            let max = u.ru_maxrss.max(0) as u64;
            // macOS reports bytes, Linux kibibytes.
            return if cfg!(target_os = "macos") { max / (1024 * 1024) } else { max / 1024 };
        }
    }
    0
}

/// A function and how long resolving its calls took.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct SlowFn {
    pub file: String,
    pub function: String,
    pub language: String,
    pub calls: usize,
    /// Microseconds.
    pub us: u64,
}

struct State {
    out: File,
    start: Instant,
    open: Vec<(String, Instant)>,
    phases: Vec<PhaseMs>,
    slowest: Vec<SlowFn>,
    /// What is being worked on now, since when, and how long it had run when
    /// the watchdog last named it.
    current: Option<(String, Instant, Option<Duration>)>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
static WATCHDOG: std::sync::Once = std::sync::Once::new();

/// The watchdog's line for a piece of work that has run `running` (named last
/// when it had run `last`): it is named once it has run an interval, then
/// once every interval.
pub fn stuck_line(what: &str, running: Duration, last: Option<Duration>) -> Option<String> {
    let due_now = match last {
        None => running >= EVERY,
        Some(l) => due(running, l),
    };
    due_now.then(|| format!("still resolving {what} after {}s", running.as_secs()))
}

/// Once a second, name what has been worked on too long. It runs beside the
/// build, so a step that never finishes is still named in the journal.
fn watch() {
    loop {
        std::thread::sleep(Duration::from_secs(1));
        with(|s| {
            let Some((what, since, last)) = s.current.as_mut() else { return };
            let running = since.elapsed();
            if let Some(l) = stuck_line(what, running, *last) {
                *last = Some(running);
                s.write(&l);
            }
        });
    }
}

/// Something is being worked on now (the watchdog names it if it takes long).
pub fn working_on(what: String) {
    with(|s| s.current = Some((what, Instant::now(), None)));
}

/// Nothing is being worked on.
pub fn done_with() {
    with(|s| s.current = None);
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.lock().ok()?.as_mut().map(f)
}

impl State {
    fn write(&mut self, msg: &str) {
        let _ = writeln!(self.out, "t={:.1}s {msg}", self.start.elapsed().as_secs_f64());
        let _ = self.out.flush();
    }
}

/// Start a journal at `path` (replacing an older one).
pub fn open(path: &Path) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let out = File::create(path)?;
    *STATE.lock().unwrap_or_else(|e| e.into_inner()) =
        Some(State { out, start: Instant::now(), open: Vec::new(), phases: Vec::new(), slowest: Vec::new(), current: None });
    WATCHDOG.call_once(|| {
        std::thread::spawn(watch);
    });
    Ok(())
}

/// One line of the journal.
pub fn line(msg: &str) {
    with(|s| s.write(msg));
}

/// A phase begins.
pub fn begin(phase: &str) {
    with(|s| {
        s.open.push((phase.to_string(), Instant::now()));
        s.write(&format!("begin {phase}"));
    });
}

/// A phase ends: its time is written and kept.
pub fn end(phase: &str) {
    with(|s| {
        let Some(at) = s.open.iter().rposition(|(p, _)| p == phase) else { return };
        let (p, started) = s.open.remove(at);
        let ms = started.elapsed().as_millis() as u64;
        let peak = peak_mb();
        s.write(&format!("end {p} ({:.1}s, {peak} MB peak)", ms as f64 / 1000.0));
        s.phases.push(PhaseMs { phase: p, ms, peak_mb: peak });
    });
}

/// The phases so far, in the order they ended, and the slowest functions.
pub fn summary() -> (Vec<PhaseMs>, Vec<SlowFn>) {
    with(|s| (s.phases.clone(), s.slowest.clone())).unwrap_or_default()
}

/// Keep `f` among the `cap` slowest of `kept` (slowest first; equal times by
/// file, then function, so the list does not depend on arrival order).
pub fn keep_slowest(kept: &mut Vec<SlowFn>, f: SlowFn, cap: usize) {
    if kept.len() >= cap && kept.last().is_some_and(|l| l.us >= f.us) {
        return;
    }
    kept.push(f);
    kept.sort_by(|a, b| b.us.cmp(&a.us).then_with(|| a.file.cmp(&b.file)).then_with(|| a.function.cmp(&b.function)));
    kept.truncate(cap);
}

/// Whether a phase that last reported at `last` should report again at `now`
/// (both measured from the phase's start).
pub fn due(now: Duration, last: Duration) -> bool {
    now >= last + EVERY
}

/// The progress of resolving calls, function by function.
pub struct Progress {
    total: usize,
    done: usize,
    start: Instant,
    last: Duration,
    slowest: Vec<SlowFn>,
}

impl Progress {
    pub fn new(total: usize) -> Self {
        Progress { total, done: 0, start: Instant::now(), last: Duration::ZERO, slowest: Vec::new() }
    }

    /// One function's calls are about to be resolved.
    pub fn start(&self, file: &str, function: &str, language: &str, calls: usize) {
        working_on(format!("{language} {function} in {file} ({})", count(calls, "call")));
    }

    /// One function's calls are resolved, in `took`.
    pub fn step(&mut self, file: &str, function: &str, language: &str, calls: usize, took: Duration) {
        self.done += 1;
        let us = took.as_micros() as u64;
        if took >= SLOW {
            line(&format!("slow: {:.1}s resolving {calls} calls of {language} {function} in {file}", took.as_secs_f64()));
        }
        if self.slowest.len() < SLOWEST_KEPT || self.slowest.last().is_some_and(|l| l.us < us) {
            let f = SlowFn { file: file.to_string(), function: function.to_string(), language: language.to_string(), calls, us };
            keep_slowest(&mut self.slowest, f, SLOWEST_KEPT);
        }
        let now = self.start.elapsed();
        if due(now, self.last) {
            self.last = now;
            line(&format!(
                "resolve calls: {} of {} functions ({:.0}%), now {language} {function} in {file}",
                self.done,
                self.total,
                100.0 * self.done as f64 / self.total.max(1) as f64
            ));
        }
    }

    /// The slowest functions go to the journal's summary.
    pub fn finish(self) {
        done_with();
        with(|s| {
            for f in self.slowest {
                keep_slowest(&mut s.slowest, f, SLOWEST_KEPT);
            }
        });
    }
}

/// `n thing` or `n things`.
pub fn count(n: usize, thing: &str) -> String {
    if n == 1 {
        format!("{n} {thing}")
    } else {
        format!("{n} {thing}s")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(file: &str, us: u64) -> SlowFn {
        SlowFn { file: file.into(), function: "f".into(), language: "rust".into(), calls: 1, us }
    }

    #[test]
    fn the_slowest_are_kept_slowest_first_and_ties_by_file() {
        let mut kept = Vec::new();
        for (file, us) in [("c", 5), ("a", 9), ("b", 5), ("d", 1), ("e", 7)] {
            keep_slowest(&mut kept, f(file, us), 3);
        }
        let got: Vec<(&str, u64)> = kept.iter().map(|k| (k.file.as_str(), k.us)).collect();
        assert_eq!(got, vec![("a", 9), ("e", 7), ("b", 5)]);
    }

    #[test]
    fn a_long_phase_reports_once_every_interval() {
        let s = Duration::from_secs;
        assert!(!due(s(0), s(0)));
        assert!(!due(s(9), s(0)));
        assert!(due(s(10), s(0)));
        assert!(!due(s(15), s(10)));
        assert!(due(s(21), s(10)));
    }

    /// A function still being resolved is named once it has run an interval,
    /// and again every interval after, so a build that never finishes one
    /// function says which.
    #[test]
    fn a_function_still_running_is_named_every_interval() {
        let s = Duration::from_secs;
        let d = "rust f in a.rs (3 calls)";
        assert_eq!(stuck_line(d, s(5), None), None);
        assert_eq!(stuck_line(d, s(10), None).as_deref(), Some("still resolving rust f in a.rs (3 calls) after 10s"));
        assert_eq!(stuck_line(d, s(15), Some(s(10))), None);
        assert_eq!(stuck_line(d, s(20), Some(s(10))).as_deref(), Some("still resolving rust f in a.rs (3 calls) after 20s"));
    }

    #[test]
    fn counts_are_singular_for_one() {
        assert_eq!(count(1, "call"), "1 call");
        assert_eq!(count(0, "call"), "0 calls");
        assert_eq!(count(3, "function"), "3 functions");
    }
}
