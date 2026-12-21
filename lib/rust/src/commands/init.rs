//! # Init Command
//!
//! Initialize .ontosys/ folder and run initial build.

use super::*;
use std::path::Path;
use std::fs;

/// Directory structure for .ontosys/
const DIRS: &[&str] = &[
    "data",           // RDF data files
    "data/graphs",    // Named graphs
    "cache",          // Parsed AST cache
    "exports",        // Exported files
    "viz",            // Visualization assets
];

pub fn run(repo_path: &Path, force: bool) -> anyhow::Result<()> {
    // Find git root
    let git_root = find_git_root(repo_path).ok_or_else(|| {
        anyhow::anyhow!("Not a git repository. Run 'git init' first.")
    })?;

    let ontosys_path = ontosys_dir(&git_root);

    // Check if already initialized
    if ontosys_path.exists() && !force {
        crate::report::line("  ⚠ Already initialized. Use --force to reinitialize.");
        return Ok(());
    }

    // Remove existing if force
    if ontosys_path.exists() && force {
        crate::report::line("ontosys clean: Removing existing .ontosys...");
        fs::remove_dir_all(&ontosys_path)?;
        crate::report::line("  ✓ Removed");
    }

    crate::report::blank();

    // Create directory structure
    crate::report::line("ontosys init: Creating .ontosys directory...");
    for dir in DIRS {
        let path = ontosys_path.join(dir);
        fs::create_dir_all(&path)?;
    }
    create_config(&ontosys_path, &git_root)?;
    create_gitignore(&ontosys_path)?;
    crate::report::line("  ✓ Created .ontosys/");

    crate::report::blank();

    // Run build to process the repository
    let num_cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);

    super::build::run(&git_root, None, num_cpus)?;

    Ok(())
}

fn create_config(ontosys_path: &Path, git_root: &Path) -> anyhow::Result<()> {
    let languages = languages_for(has_c_sources(git_root));
    let config = Config {
        version: "0.1.0".to_string(),
        created: jiff::Timestamp::now().display_with_offset(jiff::tz::Offset::UTC).to_string(),
        project: None,
        languages,
        exclude_patterns: vec![
            "**/node_modules/**".to_string(),
            "**/target/**".to_string(),
            "**/__pycache__/**".to_string(),
        ],
        include_private: true,
        extract_docs: true,
        extract_calls: true,
        redact_emails: true,
    };

    let config_path = ontosys_path.join("config.json");
    fs::write(&config_path, serde_json::to_string_pretty(&config)?)?;
    Ok(())
}

fn create_gitignore(ontosys_path: &Path) -> anyhow::Result<()> {
    let content = r#"# OntoSys generated files
cache/
*.log

# Keep data and config
!data/
!config.json
"#;
    fs::write(ontosys_path.join(".gitignore"), content)?;
    Ok(())
}

/// The languages a new configuration reads: all but C, and C when the
/// repository holds a `.c` file.
pub(crate) fn languages_for(has_c: bool) -> Vec<String> {
    let mut languages: Vec<String> = ["rust", "python", "typescript", "javascript", "go"].map(String::from).to_vec();
    if has_c {
        languages.push("c".to_string());
    }
    languages
}

/// True when the repository contains at least one `.c` file.
fn has_c_sources(root: &Path) -> bool {
    // Every file on disk (no .gitignore or hidden-file rules), as before.
    ignore::WalkBuilder::new(root)
        .standard_filters(false)
        .filter_entry(|e| !matches!(e.file_name().to_str(), Some(".git" | "target" | "node_modules" | ".ontosys")))
        .build()
        .filter_map(|e| e.ok())
        .any(|e| e.file_type().is_some_and(|t| t.is_file()) && e.path().extension().map_or(false, |x| x == "c"))
}

#[derive(serde::Serialize, serde::Deserialize)]
pub struct Config {
    pub version: String,
    pub created: String,
    /// Stable project name for instance IRIs (see `project_name`)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    pub languages: Vec<String>,
    pub exclude_patterns: Vec<String>,
    pub include_private: bool,
    pub extract_docs: bool,
    pub extract_calls: bool,
    /// Replace every email address in literals and docs.json with `<email>`
    #[serde(default)]
    pub redact_emails: bool,
}
