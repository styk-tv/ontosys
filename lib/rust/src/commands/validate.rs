//! `ontosys validate`: a build's graph, or any N-Triples, checked against
//! SHACL shapes inside ontosys ([`crate::shapes`]).

use std::path::{Path, PathBuf};

use oxigraph::model::NamedNode;

use crate::shapes::{validate, validate_disallowing, Data, Shapes, Verdict, SH};

/// The files a validation reads: the ones named, or the build's `graph.nt`
/// and, when it is there, `complexity.nt` beside it.
pub fn data_files(repo: &Path, files: &[PathBuf]) -> anyhow::Result<Vec<PathBuf>> {
    if !files.is_empty() {
        return Ok(files.to_vec());
    }
    let graph = super::diff::resolve_graph(repo)?;
    let mut out = vec![graph.clone()];
    let complexity = graph.with_file_name("complexity.nt");
    if complexity.is_file() {
        out.push(complexity);
    }
    Ok(out)
}

/// A severity as the command line names it: `sh:Warning` or `Warning` for
/// SHACL's own, or a full IRI.
pub fn severity(text: &str) -> anyhow::Result<String> {
    let iri = match text.strip_prefix("sh:") {
        Some(local) => format!("{SH}{local}"),
        None if !text.contains(':') => format!("{SH}{text}"),
        None => text.to_string(),
    };
    NamedNode::new(&iri).map(NamedNode::into_string).map_err(|e| anyhow::anyhow!("--disallow {text}: not an IRI: {e}"))
}

/// Check `files` (N-Triples; by default the build's) against `shapes`
/// (Turtle; by default the shapes ontosys ships), the severities `disallow`
/// breaking conformance (by default SHACL 1.2's). Prints a summary, writes
/// the W3C report to `out` and JSON to `json` when asked, and is an error
/// unless the data conforms.
pub fn run(repo: &Path, shapes: &[PathBuf], files: &[PathBuf], out: Option<PathBuf>, json: Option<PathBuf>, disallow: &[String]) -> anyhow::Result<()> {
    let disallow = disallow.iter().map(|d| severity(d)).collect::<anyhow::Result<Vec<String>>>()?;
    let read = |p: &PathBuf| std::fs::read_to_string(p).map_err(|e| anyhow::anyhow!("{}: {e}", p.display()));
    let shape_texts = shapes.iter().map(read).collect::<anyhow::Result<Vec<String>>>()?;
    let shapes = if shape_texts.is_empty() {
        Shapes::shipped()
    } else {
        Shapes::read_turtle(&shape_texts.iter().map(String::as_str).collect::<Vec<_>>())?
    };
    let files = data_files(repo, files)?;
    let texts = files.iter().map(read).collect::<anyhow::Result<Vec<String>>>()?;
    let data = Data::read_ntriples(&texts.iter().map(String::as_str).collect::<Vec<_>>())?;
    let report = if disallow.is_empty() { validate(&shapes, &data) } else { validate_disallowing(&shapes, &data, &disallow.iter().map(String::as_str).collect::<Vec<_>>())? };
    for line in report.text(20).lines() {
        crate::report::line(line);
    }
    crate::report::line(&format!("  digest {} (fastwsp SHA-256 of the W3C report)", report.digest()));
    if let Some(p) = out {
        std::fs::write(&p, report.turtle())?;
        super::success(&format!("Report: {}", p.display()));
    }
    if let Some(p) = json {
        std::fs::write(&p, serde_json::to_string_pretty(&report.json())?)?;
        super::success(&format!("JSON: {}", p.display()));
    }
    match report.verdict() {
        Verdict::Conforms => {
            super::success(&format!("Conforms: {} focus nodes checked", report.checks));
            Ok(())
        }
        Verdict::Violated => Err(anyhow::anyhow!("Does not conform: {} results, {} unevaluated", report.results().len(), report.unevaluated().len())),
        Verdict::Unevaluated => Err(anyhow::anyhow!("Not shown to conform: {} checks unevaluated", report.unevaluated().len())),
    }
}
