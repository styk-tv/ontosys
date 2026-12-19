//! How the library's reports look on a terminal: coloured markers and progress
//! bars. Colour is dropped by `console` when the output is not a terminal, so
//! piped output is the library's plain text.

use console::style;
use indicatif::{ProgressBar, ProgressStyle};
use ontosys::report::{Level, Progress, Sink};
use std::sync::Mutex;

pub struct Terminal {
    bar: Mutex<Option<ProgressBar>>,
}

impl Terminal {
    pub fn new() -> Self {
        Terminal { bar: Mutex::new(None) }
    }
}

impl Sink for Terminal {
    fn message(&self, level: Level, text: &str) {
        let line = match level {
            Level::Heading => format!("\n{}\n{}\n", style(text).cyan().bold(), style("═".repeat(50)).dim()),
            Level::Success => format!("{} {}", style("✓").green().bold(), text),
            Level::Info => format!("{} {}", style("ℹ").blue().bold(), text),
            Level::Warn => format!("{} {}", style("⚠").yellow().bold(), text),
            Level::Line => marked(text),
            Level::Error => return eprintln!("{} {}", style("✗").red().bold(), text),
            Level::Note => return eprintln!("{}", text),
            Level::Debug => return eprintln!("{} {}", style("·").dim(), style(text).dim()),
        };
        // Above an open progress bar, so the bar is not torn.
        match self.bar.lock().unwrap().as_ref() {
            Some(pb) => pb.println(line),
            None => println!("{}", line),
        }
    }

    fn progress(&self, event: Progress<'_>) {
        let mut bar = self.bar.lock().unwrap();
        match event {
            Progress::Start { total: Some(n), label } => {
                let pb = ProgressBar::new(n);
                pb.set_style(
                    ProgressStyle::default_bar()
                        .template(&format!("{{spinner:.green}} [{{bar:40.cyan/blue}}] {{pos}}/{{len}} {} ({{eta}})", label))
                        .unwrap()
                        .progress_chars("█▓░"),
                );
                *bar = Some(pb);
            }
            Progress::Start { total: None, label } => {
                let pb = ProgressBar::new_spinner();
                pb.set_style(ProgressStyle::default_spinner().template("{spinner:.green} {msg}").unwrap());
                pb.set_message(label.to_string());
                *bar = Some(pb);
            }
            Progress::Advance(n) => {
                if let Some(pb) = bar.as_ref() {
                    pb.inc(n);
                }
            }
            Progress::Finish(msg) => {
                if let Some(pb) = bar.take() {
                    pb.finish_with_message(msg.to_string());
                }
            }
        }
    }
}

/// A laid-out line keeps its text; a leading ✓ ⚠ ✗ or → gets its colour.
fn marked(text: &str) -> String {
    let body = text.trim_start();
    let indent = &text[..text.len() - body.len()];
    let Some(glyph) = body.chars().next() else { return text.to_string() };
    let rest = &body[glyph.len_utf8()..];
    if !rest.starts_with(' ') {
        return text.to_string();
    }
    let glyph = match glyph {
        '✓' => style(glyph).green(),
        '⚠' => style(glyph).yellow(),
        '✗' => style(glyph).red(),
        '→' => style(glyph).dim(),
        _ => return text.to_string(),
    };
    format!("{}{}{}", indent, glyph, rest)
}
