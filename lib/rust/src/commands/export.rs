//! # Export Command
//!
//! Export the graph to various formats.

use super::*;
use std::path::Path;
use std::fs;

/// The formats `run` takes, as its refusal names them.
#[cfg(all(feature = "hdt", not(target_arch = "wasm32")))]
const FORMATS: &str = "turtle, ntriples, jsonld, or hdt";
#[cfg(not(all(feature = "hdt", not(target_arch = "wasm32"))))]
const FORMATS: &str = "turtle, ntriples, or jsonld";

pub fn run(repo_path: &Path, output: &Path, format: &str) -> anyhow::Result<()> {
    crate::report::heading("OntoSys Export");

    let git_root = find_git_root(repo_path).ok_or_else(|| {
        anyhow::anyhow!("Not a git repository")
    })?;

    let ontosys_path = ontosys_dir(&git_root);
    if !ontosys_path.exists() {
        error("Not initialized. Run 'ontosys init' first.");
        return Err(anyhow::anyhow!("Not initialized"));
    }

    let data_path = ontosys_path.join("data");

    let source_file = match format {
        "turtle" | "ttl" => "graph.ttl",
        "ntriples" | "nt" => "graph.nt",
        "json" | "jsonld" => "graph.json",
        #[cfg(all(feature = "hdt", not(target_arch = "wasm32")))]
        "hdt" => "graph.nt",
        _ => {
            error(&format!("Unsupported format: {}. Use {}", format, FORMATS));
            return Err(anyhow::anyhow!("Unsupported format"));
        }
    };

    let source_path = data_path.join(source_file);
    if !source_path.exists() {
        error("No graph data found. Run 'ontosys build' first.");
        return Err(anyhow::anyhow!("No graph data"));
    }

    info(&format!("Exporting to {} format...", format));

    match format {
        // Every triple `ontosys query` reads: the graph and each file beside it.
        #[cfg(all(feature = "hdt", not(target_arch = "wasm32")))]
        "hdt" => fs::write(output, hdt(&data_path)?)?,
        _ => {
            fs::copy(&source_path, output)?;
        }
    }

    let size = fs::metadata(output)?.len();
    let size_str = if size > 1_000_000 {
        format!("{:.2} MB", size as f64 / 1_000_000.0)
    } else if size > 1_000 {
        format!("{:.2} KB", size as f64 / 1_000.0)
    } else {
        format!("{} bytes", size)
    };

    crate::report::blank();
    success(&format!("Exported to {} ({})", output.display(), size_str));
    crate::report::blank();

    Ok(())
}

/// The HDT bytes of the build in `data`: its `graph.nt` and each of [`super::store::BESIDE_GRAPH`] that is there.
#[cfg(all(feature = "hdt", not(target_arch = "wasm32")))]
fn hdt(data: &Path) -> anyhow::Result<Vec<u8>> {
    let mut files = Vec::new();
    for name in std::iter::once("graph.nt").chain(super::store::BESIDE_GRAPH) {
        let path = data.join(name);
        if path.is_file() {
            files.push((name, fs::read(path)?));
        }
    }
    let files: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (*n, b.as_slice())).collect();
    super::hdt::write(&files)
}
