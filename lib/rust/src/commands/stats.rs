//! # Stats Command
//!
//! Show statistics about the knowledge graph.

use super::*;
use std::path::Path;
use std::fs;

pub fn run(repo_path: &Path) -> anyhow::Result<()> {
    crate::report::heading("OntoSys Statistics");

    let git_root = find_git_root(repo_path).ok_or_else(|| {
        anyhow::anyhow!("Not a git repository")
    })?;

    let ontosys_path = ontosys_dir(&git_root);
    if !ontosys_path.exists() {
        error("Not initialized. Run 'ontosys init' first.");
        return Err(anyhow::anyhow!("Not initialized"));
    }

    let data_path = ontosys_path.join("data");
    let meta_path = data_path.join("build-meta.json");

    if !meta_path.exists() {
        warn("No build data found. Run 'ontosys build' first.");
        return Ok(());
    }

    // Load metadata
    #[derive(serde::Deserialize)]
    struct BuildMeta {
        timestamp: String,
        files_processed: usize,
        files_failed: usize,
        triples_generated: usize,
        languages: Vec<String>,
        /// Absent in a build before 0.19.
        #[serde(default)]
        closure: Option<ClosureMeta>,
    }

    #[derive(serde::Deserialize)]
    struct ClosureMeta {
        nodes: usize,
        components: usize,
        island_nodes: usize,
        islands: std::collections::BTreeMap<String, IslandMeta>,
    }

    #[derive(serde::Deserialize)]
    struct IslandMeta {
        count: usize,
        example: String,
    }

    let meta: BuildMeta = serde_json::from_str(&fs::read_to_string(&meta_path)?)?;

    // Load graph data for detailed stats
    let graph_path = data_path.join("graph.json");
    let graph_stats = if graph_path.exists() {
        let data: serde_json::Value = serde_json::from_str(&fs::read_to_string(&graph_path)?)?;
        Some((
            data["stats"]["nodeCount"].as_u64().unwrap_or(0),
            data["stats"]["edgeCount"].as_u64().unwrap_or(0),
        ))
    } else {
        None
    };

    // Print stats
    crate::report::line("Last Build:");
    crate::report::line(&format!("  Timestamp: {}", meta.timestamp));
    crate::report::line(&format!("  Languages: {:?}", meta.languages));
    crate::report::blank();

    crate::report::line("Processing:");
    crate::report::line(&format!("  Files processed: {}", meta.files_processed));
    crate::report::line(&format!("  Files failed: {}", if meta.files_failed > 0 {
            meta.files_failed
        } else {
            meta.files_failed
        }));
    crate::report::blank();

    crate::report::line("Graph:");
    crate::report::line(&format!("  RDF triples: {}", meta.triples_generated));

    if let Some((nodes, edges)) = graph_stats {
        crate::report::line(&format!("  Nodes: {}", nodes));
        crate::report::line(&format!("  Edges: {}", edges));
    }
    crate::report::blank();

    // Whether every node reaches the project, through graph.nt, complexity.nt and build.nt
    if let Some(c) = &meta.closure {
        crate::report::line("Closure:");
        crate::report::line(&format!("  Nodes: {} in {} component(s)", c.nodes, c.components));
        crate::report::line(&format!("  Islands: {}", c.island_nodes));
        for (class, island) in &c.islands {
            crate::report::line(&format!("    {} {} (e.g. {})", island.count, class, island.example));
        }
        crate::report::blank();
    }

    // File sizes
    crate::report::line("Output Files:");
    for name in &["graph.ttl", "graph.nt", "complexity.nt", "build.nt", "graph.json", "docs.json"] {
        let path = data_path.join(name);
        if path.exists() {
            let size = fs::metadata(&path)?.len();
            let size_str = if size > 1_000_000 {
                format!("{:.2} MB", size as f64 / 1_000_000.0)
            } else if size > 1_000 {
                format!("{:.2} KB", size as f64 / 1_000.0)
            } else {
                format!("{} bytes", size)
            };
            crate::report::line(&format!("  • {} ({})", name, size_str));
        }
    }

    // Show docs summary if docs.json exists
    let docs_path = data_path.join("docs.json");
    if docs_path.exists() {
        if let Ok(docs_str) = fs::read_to_string(&docs_path) {
            if let Ok(docs) = serde_json::from_str::<serde_json::Value>(&docs_str) {
                if let Some(summary) = docs.get("summary") {
                    crate::report::blank();
                    crate::report::line("Documentation:");
                    if let Some(v) = summary.get("total_doc_comments").and_then(|v| v.as_u64()) {
                        crate::report::line(&format!("  Doc comments: {}", v));
                    }
                    if let Some(v) = summary.get("total_regular_comments").and_then(|v| v.as_u64()) {
                        crate::report::line(&format!("  Regular comments: {}", v));
                    }
                    if let Some(v) = summary.get("total_todos").and_then(|v| v.as_u64()) {
                        crate::report::line(&format!("  TODOs: {}", v));
                    }
                    if let Some(v) = summary.get("total_fixmes").and_then(|v| v.as_u64()) {
                        crate::report::line(&format!("  FIXMEs: {}", v));
                    }
                    if let Some(v) = summary.get("markdown_files").and_then(|v| v.as_u64()) {
                        crate::report::line(&format!("  Markdown files: {}", v));
                    }
                }
            }
        }
    }

    crate::report::blank();
    Ok(())
}
