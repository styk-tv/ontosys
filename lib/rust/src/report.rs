//! # Report
//!
//! What the library tells whoever runs it, while it works. The library never
//! styles text or draws on a terminal: a front end installs a [`Sink`] once
//! (the command line adds colour and progress bars), and the Python and
//! JavaScript bindings can install their own or a silent one. Without a sink,
//! messages are written as plain lines (errors to stderr) and progress is not
//! shown.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;

/// What kind of message a line is; a sink decides how each looks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    /// A command's title, printed once at its start.
    Heading,
    Success,
    Info,
    Warn,
    Error,
    /// A line of a command's output, already laid out (may be empty).
    Line,
    /// A line beside the output (a count, a timing), kept off stdout so the
    /// output itself can be piped.
    Note,
    /// Detail for `--verbose`; sent only when [`set_verbose`] turned it on.
    Debug,
}

/// Progress of one long step. At most one is open at a time.
#[derive(Debug, Clone, Copy)]
pub enum Progress<'a> {
    /// `total` is `None` for a step whose length is not known (a spinner).
    Start { total: Option<u64>, label: &'a str },
    Advance(u64),
    Finish(&'a str),
}

pub trait Sink: Send + Sync {
    fn message(&self, level: Level, text: &str);
    fn progress(&self, _event: Progress<'_>) {}
}

/// Plain text, no progress: what a caller gets without installing a sink.
struct Plain;

impl Sink for Plain {
    fn message(&self, level: Level, text: &str) {
        match level {
            Level::Heading => println!("\n{}\n{}\n", text, "═".repeat(50)),
            Level::Success => println!("✓ {}", text),
            Level::Info => println!("ℹ {}", text),
            Level::Warn => println!("⚠ {}", text),
            Level::Error => eprintln!("✗ {}", text),
            Level::Line => println!("{}", text),
            Level::Note => eprintln!("{}", text),
            Level::Debug => eprintln!("· {}", text),
        }
    }
}

static SINK: OnceLock<Box<dyn Sink>> = OnceLock::new();
static VERBOSE: AtomicBool = AtomicBool::new(false);

/// Turn `--verbose` detail on or off (off by default).
pub fn set_verbose(on: bool) {
    VERBOSE.store(on, Ordering::Relaxed);
}

/// Whether detail is wanted; check it before formatting an expensive message.
pub fn verbose() -> bool {
    VERBOSE.load(Ordering::Relaxed)
}

/// Install the sink for the life of the process. Returns false if one was
/// already installed (the first one stays).
pub fn set_sink(sink: Box<dyn Sink>) -> bool {
    SINK.set(sink).is_ok()
}

fn sink() -> &'static dyn Sink {
    SINK.get_or_init(|| Box::new(Plain)).as_ref()
}

pub fn heading(text: &str) {
    sink().message(Level::Heading, text);
}

pub fn success(text: &str) {
    sink().message(Level::Success, text);
}

pub fn info(text: &str) {
    sink().message(Level::Info, text);
}

pub fn warn(text: &str) {
    sink().message(Level::Warn, text);
}

pub fn error(text: &str) {
    sink().message(Level::Error, text);
}

/// One line of output, laid out by the caller.
pub fn line(text: &str) {
    sink().message(Level::Line, text);
}

/// Detail for `--verbose` only.
pub fn debug(text: &str) {
    if verbose() {
        sink().message(Level::Debug, text);
    }
}

/// A line for stderr, beside the output.
pub fn note(text: &str) {
    sink().message(Level::Note, text);
}

/// An empty line.
pub fn blank() {
    sink().message(Level::Line, "");
}

/// A step with a known number of parts.
pub fn bar(total: u64, label: &str) -> Step {
    sink().progress(Progress::Start { total: Some(total), label });
    Step { open: true }
}

/// A step of unknown length.
pub fn spinner(label: &str) -> Step {
    sink().progress(Progress::Start { total: None, label });
    Step { open: true }
}

/// An open progress step; finishing it (or dropping it) closes it.
pub struct Step {
    open: bool,
}

impl Step {
    pub fn inc(&self, n: u64) {
        sink().progress(Progress::Advance(n));
    }

    pub fn finish(mut self, message: &str) {
        self.open = false;
        sink().progress(Progress::Finish(message));
    }
}

impl Drop for Step {
    fn drop(&mut self) {
        if self.open {
            sink().progress(Progress::Finish(""));
        }
    }
}
