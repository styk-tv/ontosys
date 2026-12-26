//! # Commands
//!
//! What each `ontosys` command does. The command line parses its arguments and
//! calls `run` here; nothing it shows is decided anywhere else.

pub mod init;
pub mod build;
pub mod stats;
pub mod query;
pub mod export;
pub mod watch;
pub mod clean;
pub mod diff;
pub mod history;
pub mod meaning;
pub mod impact;
pub mod survey;
pub mod validate;
pub mod store;
mod spill;
#[cfg(feature = "hdt")]
pub mod hdt;

use std::path::Path;

/// The .ontosys folder name
pub const ONTOSYS_DIR: &str = ".ontosys";

/// Check if we're in a git repository
pub fn find_git_root(start: &Path) -> Option<std::path::PathBuf> {
    let mut current = start.to_path_buf();
    loop {
        if current.join(".git").exists() {
            return Some(current);
        }
        if !current.pop() {
            return None;
        }
    }
}

/// Stable project name used in every instance IRI.
///
/// Order: `project` in config.json → the basename of `remote.origin.url` → the
/// checkout directory name. Two worktrees of one repository share a remote, so
/// they share IRIs; the directory name is only a last resort.
pub fn project_name(git_root: &Path, configured: Option<&str>) -> String {
    if let Some(p) = configured.filter(|p| !p.is_empty()) {
        return p.to_string();
    }
    let remote = std::process::Command::new("git")
        .args(["config", "--get", "remote.origin.url"])
        .current_dir(git_root)
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let from_remote = remote
        .trim_end_matches('/')
        .rsplit(|c| c == '/' || c == ':')
        .next()
        .unwrap_or("")
        .trim_end_matches(".git")
        .to_string();
    if !from_remote.is_empty() {
        return from_remote;
    }
    git_root
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("project")
        .to_string()
}

/// Get the .ontosys directory path
pub fn ontosys_dir(repo_root: &Path) -> std::path::PathBuf {
    repo_root.join(ONTOSYS_DIR)
}

pub use crate::report::{error, info, success, warn};

/// Supported languages
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Language {
    Rust,
    Python,
    TypeScript,
    JavaScript,
    C,
    Go,
}

impl Language {
    pub fn from_extension(ext: &str) -> Option<Self> {
        match ext.to_lowercase().as_str() {
            "rs" => Some(Language::Rust),
            "py" => Some(Language::Python),
            "ts" | "tsx" => Some(Language::TypeScript),
            "js" | "jsx" | "mjs" | "cjs" => Some(Language::JavaScript),
            "c" | "h" => Some(Language::C),
            "go" => Some(Language::Go),
            _ => None,
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Language::Rust => "Rust",
            Language::Python => "Python",
            Language::TypeScript => "TypeScript",
            Language::JavaScript => "JavaScript",
            Language::C => "C",
            Language::Go => "Go",
        }
    }

    pub fn extensions(&self) -> &'static [&'static str] {
        match self {
            Language::Rust => &["rs"],
            Language::Python => &["py"],
            Language::TypeScript => &["ts", "tsx"],
            Language::JavaScript => &["js", "jsx", "mjs", "cjs"],
            Language::C => &["c", "h"],
            Language::Go => &["go"],
        }
    }

    pub fn all() -> &'static [Language] {
        &[Language::Rust, Language::Python, Language::TypeScript, Language::JavaScript, Language::C, Language::Go]
    }
}

impl std::str::FromStr for Language {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        match s.to_lowercase().as_str() {
            "rust" | "rs" => Ok(Language::Rust),
            "python" | "py" => Ok(Language::Python),
            "typescript" | "ts" => Ok(Language::TypeScript),
            "javascript" | "js" => Ok(Language::JavaScript),
            "c" => Ok(Language::C),
            "go" | "golang" => Ok(Language::Go),
            _ => Err(format!("Unknown language: {}", s)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// crates.io shows these: the site, then the repository.
    #[test]
    fn the_crates_homepage_is_the_site_and_its_repository_is_github() {
        assert_eq!(env!("CARGO_PKG_HOMEPAGE"), "https://ontosys.io");
        assert_eq!(env!("CARGO_PKG_REPOSITORY"), "https://github.com/styk-tv/ontosys");
    }

    #[test]
    fn go_is_a_language_by_extension_and_by_name() {
        assert_eq!(Language::from_extension("go"), Some(Language::Go));
        assert_eq!("go".parse::<Language>(), Ok(Language::Go));
        assert_eq!("golang".parse::<Language>(), Ok(Language::Go));
        assert_eq!(Language::Go.name(), "Go");
        assert_eq!(Language::Go.extensions(), &["go"]);
        assert!(Language::all().contains(&Language::Go));
    }
}
