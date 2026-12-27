//! # Build Command
//!
//! Process source files and generate the knowledge graph.

use super::*;
use crate::parser::{MultiLanguageParser, AstNode};
use crate::parser::comment_extractor::extract_comments;
use crate::parser::markdown_parser::parse_markdown;
use crate::graph::GraphBuilder;
use crate::graph::docs_builder::{DocsBuilder, GraphEntities};
use crate::ontology::TripleSet;
use crate::complexity;
use crate::lang_c::{self, CFile};
use std::borrow::Cow;
use std::path::Path;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use rayon::prelude::*;

/// What a build reads beyond the graph.
#[derive(Debug, Clone, Default)]
#[non_exhaustive]
pub struct BuildOptions {
    /// Read the built commit's comments, docs and texts, checked against git
    /// and the graph, into `narratives.jsonl` beside the graph.
    pub narratives: bool,
    /// Write the triples to disk as they are made and sort them there (see
    /// [`from_files_to_dir`]): the same graph.nt, complexity.nt and build.nt,
    /// in the memory [`memory_budget_mb`](Self::memory_budget_mb) allows.
    /// The Turtle, the explorer's graph.json and docs.json are not written.
    pub spill: bool,
    /// With `spill`, the memory the build may let the process hold, in MiB;
    /// `None` takes 85% of the limit the process runs under.
    pub memory_budget_mb: Option<u64>,
}

/// How [`from_files`] builds: what a repository's `.ontosys/config.json` says,
/// as `ontosys init` writes it, and what git would say of the files.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct FilesOptions {
    /// The project's name in every IRI (default `project`).
    pub project: String,
    /// The languages read, by name: `c`, `go`, `rust`, `python`, `typescript`,
    /// `javascript`. `None` (the default) chooses as `ontosys init` does: all
    /// but C, and C when a `.c` file is among the files.
    pub languages: Option<Vec<String>>,
    /// Count Markdown files among the inputs, as the configuration's
    /// `extract_docs` does (default true).
    pub extract_docs: bool,
    /// Replace every email address in literals with `<email>` (default true).
    pub redact_emails: bool,
    /// The commit the files were taken from (default none).
    pub commit: Option<String>,
    /// Whether the files differ from that commit (default unknown).
    pub dirty: Option<bool>,
    /// For [`from_files_to_dir`]: the memory the build may let the process
    /// hold, in MiB; `None` (the default) takes 85% of the limit the process
    /// runs under (its cgroup's, else the machine's).
    pub memory_budget_mb: Option<u64>,
}

impl Default for FilesOptions {
    fn default() -> Self {
        FilesOptions {
            project: "project".to_string(),
            languages: None,
            extract_docs: true,
            redact_emails: true,
            commit: None,
            dirty: None,
            memory_budget_mb: None,
        }
    }
}

/// The files of a build that a query reads, as text.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Outputs {
    pub graph_nt: String,
    pub complexity_nt: String,
    pub build_nt: String,
}

impl Outputs {
    /// Each output under its file name, in the order a build writes them.
    pub fn files(&self) -> [(&'static str, &str); 3] {
        [("graph.nt", &self.graph_nt), ("complexity.nt", &self.complexity_nt), ("build.nt", &self.build_nt)]
    }
}

/// Build the graph of files held in memory, each named by its path from the
/// repository's root. It needs no folder, no git, no clock and no thread of
/// its own, so it runs in a browser's WebAssembly; the same files and options
/// give the bytes `ontosys build` writes. The files are the repository's
/// boundary as given (no `.gitignore` is read), less what a build passes over
/// on disk: dependency and output directories and a Go vendor directory.
/// `.ontosys/cost-catalog.ttl` and `.ontosys/claims/complexity.ttl` among them
/// are read as the command line reads them.
pub fn from_files(files: &[(&str, &[u8])], options: &FilesOptions) -> anyhow::Result<Outputs> {
    let languages = languages_of(files, options)?;
    let tree = Files::memory(files);
    let plan = memory_plan(&tree, &languages, options);
    let built = build_files(&tree, &plan)?.ok_or_else(|| no_source(&languages))?;
    Ok(Outputs { graph_nt: built.graph_nt, complexity_nt: built.complexity_nt, build_nt: built.build_nt })
}

/// What [`from_files_to_dir`] wrote, and the memory it worked in.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Written {
    /// `graph.nt`, `complexity.nt` and `build.nt`, each with the path it was
    /// written to, in the order a build writes them.
    pub files: Vec<(&'static str, std::path::PathBuf)>,
    /// The lines of `graph.nt` and of `complexity.nt`.
    pub graph_triples: usize,
    pub complexity_triples: usize,
    /// The budget the build worked in.
    pub budget: crate::memory::Budget,
    /// The most memory the process held (resident) by the build's end, in MiB;
    /// 0 where the system does not say.
    pub peak_mb: u64,
}

/// The build [`from_files`] makes, written into `dir` as `graph.nt`,
/// `complexity.nt` and `build.nt`: the same bytes, made in the memory
/// `options.memory_budget_mb` allows. The files are parsed and built a batch
/// at a time, each batch's triples written to disk as they are made, and the
/// files sorted on disk at the end; what stays in memory is what links the
/// files (the call model, each file's scope, the triples the member links
/// read). The build works in a folder of its own inside `dir`, removed when it
/// ends, so `dir` needs room for about twice the graph. After each batch and
/// each step the process is held to the budget: over it, the build stops with
/// an error naming the step and writes nothing.
pub fn from_files_to_dir(files: &[(&str, &[u8])], options: &FilesOptions, dir: &Path) -> anyhow::Result<Written> {
    let budget = crate::memory::Budget::new(options.memory_budget_mb);
    files_to_dir(files, options, dir, budget, Tuning::of(&budget))
}

fn files_to_dir(files: &[(&str, &[u8])], options: &FilesOptions, dir: &Path, budget: crate::memory::Budget, tuning: Tuning) -> anyhow::Result<Written> {
    let languages = languages_of(files, options)?;
    let tree = Files::memory(files);
    let plan = memory_plan(&tree, &languages, options);
    let work = WorkDir::create(&dir.join(".ontosys-build"))?;
    let built = build_files_spilled(&tree, &plan, &Spill { work: &work.0, budget, tuning })?.ok_or_else(|| no_source(&languages))?;
    let mut written = Vec::new();
    for name in ["graph.nt", "complexity.nt", "build.nt"] {
        let to = dir.join(name);
        fs::rename(work.0.join(name), &to)?;
        written.push((name, to));
    }
    Ok(Written {
        files: written,
        graph_triples: built.graph.lines,
        complexity_triples: built.complexity.lines,
        budget,
        peak_mb: crate::journal::peak_mb(),
    })
}

/// A build's own folder, made empty and removed with all it holds when the
/// build ends, whether it ends well or not.
struct WorkDir(std::path::PathBuf);

impl WorkDir {
    fn create(path: &Path) -> anyhow::Result<WorkDir> {
        if path.exists() {
            fs::remove_dir_all(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        }
        fs::create_dir_all(path).map_err(|e| anyhow::anyhow!("{}: {e}", path.display()))?;
        Ok(WorkDir(path.to_path_buf()))
    }
}

impl Drop for WorkDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The languages `options` names, checking `files` are each named once, by a
/// path from the root; with none named, as `ontosys init` chooses.
fn languages_of(files: &[(&str, &[u8])], options: &FilesOptions) -> anyhow::Result<Vec<Language>> {
    let mut seen = std::collections::HashSet::new();
    for (name, _) in files {
        if name.starts_with('/') || name.contains('\\') || name.split('/').any(|s| matches!(s, "" | "." | "..")) {
            anyhow::bail!("{name:?}: not a path from the repository's root");
        }
        if !seen.insert(*name) {
            anyhow::bail!("{name} is given twice");
        }
    }
    Ok(match &options.languages {
        Some(names) => names.iter().map(|n| n.parse().map_err(|e: String| anyhow::anyhow!(e))).collect::<anyhow::Result<_>>()?,
        None => {
            let has_c = files.iter().any(|(n, _)| Path::new(n).extension().is_some_and(|x| x == "c") && !n.split('/').any(|s| matches!(s, ".git" | "target" | "node_modules" | ".ontosys")));
            init::languages_for(has_c).iter().filter_map(|l| l.parse().ok()).collect()
        }
    })
}

/// The plan of a build of files held in memory.
fn memory_plan<'a>(tree: &Files, languages: &'a [Language], options: &'a FilesOptions) -> Plan<'a> {
    Plan {
        languages,
        project_id: &options.project,
        extract_docs: options.extract_docs,
        redact_emails: options.redact_emails,
        overlay: tree.text(".ontosys/cost-catalog.ttl"),
        claims: tree.text(".ontosys/claims/complexity.ttl"),
        commit: options.commit.clone(),
        dirty: options.dirty,
        jobs: None,
    }
}

fn no_source(languages: &[Language]) -> anyhow::Error {
    anyhow::anyhow!("no source file of the languages read ({})", languages.iter().map(|l| l.name()).collect::<Vec<_>>().join(", "))
}

pub fn run(
    repo_path: &Path,
    languages: Option<Vec<String>>,
    jobs: usize,
) -> anyhow::Result<()> {
    run_with(repo_path, languages, jobs, &BuildOptions::default())
}

pub fn run_with(
    repo_path: &Path,
    languages: Option<Vec<String>>,
    jobs: usize,
    options: &BuildOptions,
) -> anyhow::Result<()> {
    crate::report::heading("OntoSys Build");

    // Find git root and .ontosys
    let git_root = find_git_root(repo_path).ok_or_else(|| {
        anyhow::anyhow!("Not a git repository. Run 'ontosys init' first.")
    })?;

    let ontosys_path = ontosys_dir(&git_root);
    if !ontosys_path.exists() {
        error("Not initialized. Run 'ontosys init' first.");
        return Err(anyhow::anyhow!("Not initialized"));
    }
    // What the build is doing, line by line as it does it (cache/, never data/).
    if let Err(e) = crate::journal::open(&ontosys_path.join("cache").join("build.log")) {
        warn(&format!("No build journal: {e}"));
    }
    crate::journal::line(&format!("ontosys {} build of {}", env!("CARGO_PKG_VERSION"), git_root.display()));

    // Load config
    let config: init::Config = serde_json::from_str(
        &fs::read_to_string(ontosys_path.join("config.json"))?
    )?;

    // Which tree this build reads, taken before reading it.
    let (git_head, git_dirty) = git_state(&git_root);

    // Determine which languages to process
    let target_languages: Vec<Language> = match languages {
        Some(langs) => langs.iter()
            .filter_map(|l| l.parse().ok())
            .collect(),
        None => config.languages.iter()
            .filter_map(|l| l.parse().ok())
            .collect(),
    };

    info(&format!("Languages: {}",
        target_languages.iter()
            .map(|l| l.name())
            .collect::<Vec<_>>()
            .join(", ")
    ));
    info(&format!("Parallel workers: {}", jobs));
    crate::report::blank();

    // Collect files to process
    info("Discovering source files...");
    let files = Files::disk(&git_root);
    let project_name = project_name(&git_root, config.project.as_deref());
    let project_id = project_name.as_str();
    // The repository's own cost catalog overlay and complexity claims are
    // inputs of this build: their hashes go into build-meta, so a change to
    // either is told apart from a tool change.
    let plan = Plan {
        languages: &target_languages,
        project_id,
        extract_docs: config.extract_docs,
        redact_emails: config.redact_emails,
        overlay: fs::read_to_string(ontosys_path.join("cost-catalog.ttl")).ok(),
        claims: fs::read_to_string(ontosys_path.join("claims").join("complexity.ttl")).ok(),
        commit: git_head.clone(),
        dirty: git_dirty,
        jobs: Some(jobs),
    };
    if options.spill {
        anyhow::ensure!(!options.narratives, "--narratives reads the graph in memory; it cannot be given with --spill");
        let budget = crate::memory::Budget::new(options.memory_budget_mb);
        info(&format!(
            "Writing to disk as it builds, budget {}",
            budget.bytes.map_or("none (no limit found)".to_string(), |b| format!("{} MiB", b >> 20))
        ));
        let work = WorkDir::create(&ontosys_path.join("cache").join("build"))?;
        let Some(built) = build_files_spilled(&files, &plan, &Spill { work: &work.0, budget, tuning: Tuning::of(&budget) })? else {
            return Ok(());
        };
        return write_build_spilled(&ontosys_path.join("data"), &work.0, built, budget);
    }
    let Some(built) = build_files(&files, &plan)? else {
        return Ok(());
    };

    write_build(&git_root, &ontosys_path.join("data"), &plan, options, &files, built)
}

/// Write a build that wrote to disk into `data_path`: its three files moved
/// from `work`, the inputs, build-meta, the vocabulary and the C prepass. The
/// files only the build in memory writes (the Turtle, graph.json, docs.json,
/// the narratives) are removed, as they would describe another build.
fn write_build_spilled(data_path: &Path, work: &Path, built: BuiltOnDisk, budget: crate::memory::Budget) -> anyhow::Result<()> {
    info("Saving outputs...");
    for name in ["graph.nt", "complexity.nt", "build.nt"] {
        let to = data_path.join(name);
        fs::rename(work.join(name), &to)?;
        crate::report::line(&format!("  → {name} ({} bytes)", fs::metadata(&to)?.len()));
    }
    fs::write(data_path.join("inputs.sha256"), &built.inputs_manifest)?;
    crate::report::line(&format!("  → inputs.sha256 ({} files)", built.inputs_manifest.lines().count()));
    let mut removed = Vec::new();
    for name in ["graph.ttl", "graph.json", "docs.json", "narratives.jsonl", "narratives.context.jsonld"] {
        if fs::remove_file(data_path.join(name)).is_ok() {
            removed.push(name);
        }
    }
    crate::report::line("  graph.ttl, graph.json and docs.json are written by the build in memory only");
    if !removed.is_empty() {
        crate::report::line(&format!("  removed from an earlier build: {}", removed.join(", ")));
    }
    warn_islands(&built.meta.closure);
    let (phases_ms, slowest_functions) = crate::journal::summary();
    let has_c = built.meta.c_files > 0;
    let metadata = BuildMetadata {
        phases_ms,
        slowest_functions,
        timestamp: jiff::Timestamp::now().display_with_offset(jiff::tz::Offset::UTC).to_string(),
        memory: Some(MemoryMeta { budget, peak_mb: crate::journal::peak_mb() }),
        ..built.meta
    };
    fs::write(data_path.join("build-meta.json"), serde_json::to_string_pretty(&metadata)?)?;
    write_vocabulary_and_prepass(data_path, has_c, &built.macro_lists)?;
    crate::report::blank();
    crate::journal::line("build complete");
    success("Build complete!");
    crate::report::blank();
    Ok(())
}

/// The vocabulary every term in a build's output is declared in, and the C
/// parse input in full (none when the build read no C).
/// A warning when part of the graph is not connected to the project.
fn warn_islands(closure: &ClosureMeta) {
    if closure.island_nodes > 0 {
        warn(&format!("{} nodes are not connected to the project (build-meta.json: closure)", closure.island_nodes));
    }
}

fn write_vocabulary_and_prepass(data_path: &Path, has_c: bool, macro_lists: &lang_c::prepass::MacroLists) -> anyhow::Result<()> {
    for (file, text) in crate::ontology::ONTOLOGY_FILES {
        fs::write(data_path.join(file), text)?;
    }
    let prepass_path = data_path.join("prepass.json");
    if !has_c {
        let _ = fs::remove_file(&prepass_path);
    } else {
        let text = serde_json::to_string_pretty(&serde_json::json!({
            "loop_macros": macro_lists.loop_macros,
            "short_loop_macros": macro_lists.short_loop_macros,
            "erased_macros": macro_lists.erased,
        }))?;
        fs::write(&prepass_path, text)?;
    }
    Ok(())
}

/// What a build reads besides its files, and the names it gives.
struct Plan<'a> {
    languages: &'a [Language],
    project_id: &'a str,
    /// Markdown files are inputs too.
    extract_docs: bool,
    redact_emails: bool,
    /// The repository's cost catalog overlay, as text.
    overlay: Option<String>,
    /// The repository's complexity claims, as text.
    claims: Option<String>,
    /// The commit the files are, and whether they differ from it.
    commit: Option<String>,
    dirty: Option<bool>,
    /// Workers for the process-wide pool; `None` leaves the pool as it is.
    jobs: Option<usize>,
}

/// A build's three outputs as text, and what the command writes beside them.
struct Built {
    /// The graph as written (emails redacted when asked).
    triples: TripleSet,
    graph_nt: String,
    complexity_nt: String,
    build_nt: String,
    inputs_manifest: String,
    /// The definitions docs.json links comments to, read before redaction
    /// so each file is found under the path it was read from.
    graph_entities: GraphEntities,
    /// The files the line parsers read that gave entities, in order.
    parsed: Vec<String>,
    /// The Markdown files among the inputs.
    md_files: Vec<String>,
    macro_lists: lang_c::prepass::MacroLists,
    build_facts: crate::graph::build_node::BuildFacts,
    /// build-meta as far as the build decides it; the command fills in the
    /// journal, the time, the docs and the narratives.
    meta: BuildMetadata,
}

/// Each file the line parsers read, with what they found in it.
type ParsedFiles = Arc<std::sync::Mutex<Vec<(String, Vec<AstNode>)>>>;

/// The build of `files` by `plan`: parsed, linked, costed and checked, with
/// nothing written. `None` when no file is of a language read.
fn build_files(files: &Files, plan: &Plan) -> anyhow::Result<Option<Built>> {
    let target_languages = plan.languages;
    let read_extensions: std::collections::HashSet<&str> =
        target_languages.iter().flat_map(|l| l.extensions()).copied().collect();
    let sources = files.with_extension(|ext| read_extensions.contains(ext));

    if sources.is_empty() {
        warn("No source files found.");
        return Ok(None);
    }

    crate::report::line(&format!("  Found {} files to process\n", sources.len()));
    crate::journal::line(&format!("found {} files to parse", sources.len()));

    // C goes through tree-sitter; the other languages through their own parsers.
    let (c_paths, sources): (Vec<String>, Vec<String>) = sources.into_iter().partition(|p| {
        matches!(Path::new(p).extension().and_then(|e| e.to_str()), Some("c" | "h"))
    });
    // A `.h` that only C++, CUDA or HIP sources include is C++: it is not read
    // as C (that gives only error nodes) and is counted as not read.
    let (cpp_headers, c_paths): (Vec<_>, Vec<_>) = {
        let skip = cpp_header_paths(files, &c_paths);
        c_paths.into_iter().partition(|p| skip.contains(p))
    };
    let h_files = cpp_headers.len() + c_paths.iter().filter(|p| Path::new(p).extension().is_some_and(|e| e == "h")).count();
    if h_files > 0 {
        crate::journal::line(&format!(
            "not read as C: {} of {} .h files",
            crate::journal::count(cpp_headers.len(), "C++ header"),
            h_files
        ));
    }

    // §7's cost budget: each phase is timed into build-meta. C's Tier A
    // runs inside its parse (the engine walks each body as it is extracted).
    let parse_started = crate::clock::Instant::now();
    crate::journal::begin("parse");
    // Progress: one step per source file (the front end decides how it looks)
    let overall_pb = crate::report::bar((sources.len() + c_paths.len()) as u64, "files");

    // Process files in parallel
    let parser = Arc::new(MultiLanguageParser::new()?);
    let all_nodes: ParsedFiles = Arc::new(std::sync::Mutex::new(Vec::new()));
    let error_count = Arc::new(AtomicUsize::new(0));
    let success_count = Arc::new(AtomicUsize::new(0));

    // Configure rayon thread pool
    if let Some(jobs) = plan.jobs {
        rayon::ThreadPoolBuilder::new()
            .num_threads(jobs)
            .build_global()
            .ok();
    }

    // Process files
    sources.par_iter().for_each(|rel| {
        let parser = Arc::clone(&parser);
        let all_nodes = Arc::clone(&all_nodes);
        let error_count = Arc::clone(&error_count);
        let success_count = Arc::clone(&success_count);

        match process_file(&parser, files, rel) {
            Ok(nodes) => {
                if !nodes.is_empty() {
                    all_nodes.lock().unwrap().push((rel.clone(), nodes));
                }
                success_count.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => {
                crate::report::warn(&format!("Failed to parse {}: {}", rel, e));
                error_count.fetch_add(1, Ordering::Relaxed);
            }
        }

        overall_pb.inc(1);
    });

    let (c_files, macro_lists, unresolved_macro_statements) = parse_c(files, &c_paths, &overall_pb);

    overall_pb.finish("Parsing complete");
    crate::report::blank();

    let mut nodes = Arc::try_unwrap(all_nodes)
        .unwrap()
        .into_inner()
        .unwrap();
    // Parallel collection order is arbitrary; sort so output does not depend
    // on it (by path, as a walk of the folder orders them).
    nodes.sort_by(|a, b| Path::new(&a.0).cmp(Path::new(&b.0)));

    let parsed_count = success_count.load(Ordering::Relaxed);
    let errors = error_count.load(Ordering::Relaxed);

    let Inputs { md_files, go_modules, js_packages, rs_crates, inputs_manifest_text, unparsed } =
        inputs_of(files, plan, &sources, &c_paths, &cpp_headers, &read_extensions)?;

    crate::report::line(&format!("  ✓ Parsed: {} files", parsed_count + c_files.len()));
    let c_functions: usize = c_files.iter().map(|f| f.functions.len()).sum();
    let c_errors: usize = c_files.iter().map(|f| f.parse_errors).sum();
    // Where the error nodes are: the files that gave the most.
    let c_error_files: Vec<CErrorFile> = {
        let mut v: Vec<CErrorFile> = c_files
            .iter()
            .filter(|f| f.parse_errors > 0)
            .map(|f| CErrorFile { file: f.path.clone(), error_nodes: f.parse_errors })
            .collect();
        v.sort_by(|a, b| b.error_nodes.cmp(&a.error_nodes).then_with(|| a.file.cmp(&b.file)));
        v.truncate(10);
        v
    };
    if !c_error_files.is_empty() {
        crate::journal::line(&format!(
            "most C error nodes: {}",
            c_error_files.iter().take(5).map(|f| format!("{} ({})", f.file, f.error_nodes)).collect::<Vec<_>>().join(", ")
        ));
    }
    let c_clean = c_files.iter().filter(|f| f.parse_errors == 0).count();
    if !c_files.is_empty() {
        crate::report::line(&format!("  ✓ C (tree-sitter): {} files, {} functions; {} files parse cleanly, {} error nodes in the rest", c_files.len(), c_functions, c_clean, c_errors));
    }
    if errors > 0 {
        crate::report::line(&format!("  ⚠ Errors: {} files", errors));
    }
    crate::report::blank();

    // Build the knowledge graph
    info("Building knowledge graph...");
    let build_pb = crate::report::spinner("Generating RDF triples...");

    let project_id = plan.project_id;
    info(&format!("Project: {}", project_id));

    let builder = GraphBuilder::new(project_id);

    // Flatten all nodes (clone to retain `nodes` for docs extraction)
    let all_ast_nodes: Vec<AstNode> = nodes.iter()
        .flat_map(|(_, n)| n.clone())
        .collect();

    let mut triples = builder.build_from_ast(&all_ast_nodes)?;

    let parse_ms = parse_started.elapsed().as_millis() as u64;
    crate::journal::end("parse");
    let tier_a_started = crate::clock::Instant::now();
    crate::journal::begin("tier a");
    // Tier A for the line-parsed languages: a tree-sitter scan of each file,
    // attached to its declarations by the line of each function's name.
    let scanned: Vec<(String, complexity::scan::ScanOut, complexity::Grammar)> = sources
        .par_iter()
        .filter_map(|rel| {
            let grammar = complexity::Grammar::for_path(rel).filter(|g| *g != complexity::Grammar::C)?;
            let bytes = files.read(rel).ok()?;
            let scan = complexity::scan::scan_file_full(rel, &bytes, grammar);
            Some((rel.clone(), scan, grammar))
        })
        .collect();
    let mut per_file = std::collections::BTreeMap::new();
    let mut scan_errors: std::collections::BTreeMap<complexity::Grammar, usize> = std::collections::BTreeMap::new();
    let mut go_scopes = Vec::new();
    let mut py_scopes = Vec::new();
    let mut js_scopes = Vec::new();
    let mut rs_scopes = Vec::new();
    for (rel, out, grammar) in scanned {
        *scan_errors.entry(grammar).or_default() += out.errors;
        go_scopes.extend(out.scope.map(|s| (rel.clone(), s)));
        py_scopes.extend(out.py_scope.map(|s| (rel.clone(), s)));
        js_scopes.extend(out.js_scope.map(|s| (rel.clone(), s)));
        rs_scopes.extend(out.rs_scope.map(|s| (rel.clone(), s)));
        per_file.insert(rel, out.facts);
    }
    // What every Go file declares, a file of types included.
    let go_modules = go_modules.with_scopes(go_scopes);
    let py_files = complexity::py_calls::PyFiles(py_scopes);
    let js_files = complexity::js_calls::JsFiles { scopes: js_scopes, packages: js_packages };
    let rs_files = complexity::rs_calls::RsFiles { scopes: rs_scopes, crates: rs_crates };
    let (attached, mut tier_a_stats) = complexity::join::attach(&triples, &per_file);
    // Names the scan defined but could not attach: a call to one is not
    // costed by a catalog entry of the same name.
    let unattached_names: std::collections::BTreeSet<(complexity::Grammar, String)> = {
        let seen: std::collections::BTreeSet<(&str, usize, &str)> = attached
            .iter()
            .map(|(_, f)| (f.file.as_str(), f.name_line, f.name.as_str()))
            .collect();
        per_file
            .values()
            .flatten()
            .filter(|f: &&complexity::scan::FunctionFacts| !seen.contains(&(f.file.as_str(), f.name_line, f.name.as_str())))
            .map(|f| (f.grammar, f.name.clone()))
            .collect()
    };
    for (grammar, errors) in scan_errors {
        tier_a_stats.entry(grammar).or_default().error_nodes += errors;
    }
    for (iri, facts) in &attached {
        complexity::rdf::tier_a_triples(iri, &facts.tier_a, facts.definition_sha256.as_deref(), &mut triples);
    }
    let tier_a_ms = tier_a_started.elapsed().as_millis() as u64;
    crate::journal::end("tier a");

    let c_index = (!c_files.is_empty()).then(|| lang_c::rdf::index(project_id, &c_files));
    if let Some(ix) = &c_index {
        lang_c::rdf::to_triples(project_id, &c_files, ix, &mut triples);
        // the shared call predicate, beside cx:calls: one query across languages
        lang_c::rdf::oc_call_triples(project_id, &c_files, ix, &mut triples);
    }
    // The call model: what each call resolves to. Languages with a resolver of
    // their own state their calls in the graph; tiers B and C read the same
    // answer.
    let mut complexity_triples = TripleSet::new();
    let tier_b_started = crate::clock::Instant::now();
    let mut model = match &c_index {
        Some(ix) => {
            crate::journal::begin("c model");
            complexity::rdf::macro_links(project_id, &c_files, ix, &mut complexity_triples);
            let m = complexity::model::model_from_c(project_id, &c_files, ix);
            crate::journal::end("c model");
            m
        }
        None => complexity::model::Model::default(),
    };
    complexity::model::model_add_scanned_all(&mut model, attached, &unattached_names, &go_modules, &py_files, &js_files, &rs_files);
    crate::journal::begin("links and members");
    complexity::go_calls::call_triples(project_id, &model, &mut triples);
    // Go: what each struct field's type names, and each file's go.mod
    crate::graph::go_members::member_triples(project_id, &go_modules, &mut triples);
    // Python: what each class attribute's annotation names
    crate::graph::py_members::member_triples(&py_files, &mut triples);
    // TypeScript and JavaScript: what each member's type names
    crate::graph::js_members::member_triples(&js_files, &mut triples);
    // Rust: what each struct field's type names
    crate::graph::rs_members::member_triples(&rs_files, &mut triples);
    crate::journal::end("links and members");
    crate::journal::begin("sort graph");
    triples.canonicalize();
    crate::journal::end("sort graph");
    crate::journal::line(&format!("graph: {} triples", triples.len()));

    build_pb.finish("Graph built");
    crate::report::blank();

    crate::report::line(&format!("  Generated {} RDF triples", triples.len()));
    crate::report::blank();
    if !c_files.is_empty() {
        crate::report::line(&format!("  C prepass (derived from the tree's own #defines): {} loop macros, {} erased macros, {} statement macros with no definition", macro_lists.loop_macros.len(), macro_lists.erased.len(), unresolved_macro_statements));
        crate::report::blank();
    }

    // The graph as text: what graph.nt holds.
    crate::journal::begin("write graph");
    // The definitions docs.json links comments to, read before redaction
    // so each file is found under the path it was read from.
    let graph_entities = if plan.extract_docs { GraphEntities::from_triples(&triples) } else { GraphEntities::default() };
    if plan.redact_emails {
        triples = redact_triples(triples);
    }

    // A graph a strict loader would refuse is not written at all.
    let nt_text = triples.to_ntriples();
    require_strict(&nt_text)?;
    let graph_sha256 = sha256_hex(nt_text.as_bytes());
    crate::journal::end("write graph");
    crate::journal::begin("complexity");

    // complexity.nt: facts that change when *other* code changes (links,
    // call graph, estimates), kept apart so graph.nt's sha stays about the code.
    // Cost catalog: the shipped one plus this repository's own overlay.
    let mut catalog = complexity::catalog::shipped();
    let mut overlay_sha256 = None;
    if let Some(overlay) = &plan.overlay {
        overlay_sha256 = Some(sha256_hex(overlay.as_bytes()));
        catalog = catalog
            .with_repository_overlay(overlay)
            .map_err(|e| anyhow::anyhow!(".ontosys/cost-catalog.ttl: {e}"))?;
    }
    let (tier_b, call_cycles) = complexity::tier_b::tier_b(&model);
    let tier_b_ms = tier_b_started.elapsed().as_millis() as u64;
    let call_edges: usize = (0..model.fns.len()).map(|i| model.defs(i).iter().map(|d| d.targets.len()).sum::<usize>()).sum();
    let tier_c_started = crate::clock::Instant::now();
    let mut loops_by_class: std::collections::BTreeMap<complexity::loops::BoundClass, usize> = std::collections::BTreeMap::new();
    for i in 0..model.fns.len() {
        for d in model.defs(i).iter() {
            for l in &d.loops {
                *loops_by_class.entry(l.class).or_default() += 1;
            }
        }
    }
    complexity::rdf::tier_b_triples(project_id, &model, &tier_b, &call_cycles, &mut complexity_triples);
    let macro_bodies = complexity::estimate::macro_bodies(project_id, &c_files);
    let estimates = complexity::estimate::estimate_all(&model, &call_cycles, &catalog, &macro_bodies);
    let findings: Vec<Vec<complexity::findings::Finding>> = model
        .fns
        .iter()
        .enumerate()
        .map(|(i, f)| model.defs(i).iter().flat_map(|d| complexity::findings::findings(d, &d.evidence, &catalog, f.grammar, &f.name)).collect())
        .collect();
    complexity::rdf::tier_c_triples(&model, &estimates, &findings, &catalog.version, &mut complexity_triples);
    let tier_c_ms = tier_c_started.elapsed().as_millis() as u64;
    // Tier D: claims this repository keeps about its functions.
    let mut claims_sha256 = None;
    let claims = match &plan.claims {
        Some(ttl) => {
            claims_sha256 = Some(sha256_hex(ttl.as_bytes()));
            complexity::claims::parse_claims(ttl).map_err(|e| anyhow::anyhow!(".ontosys/claims/complexity.ttl: {e}"))?
        }
        None => Vec::new(),
    };
    let claim_stats = complexity::claims::claim_triples(&claims, &model, &mut complexity_triples);
    let mut by_assumption: std::collections::BTreeMap<complexity::loops::Assumption, usize> = std::collections::BTreeMap::new();
    for e in &estimates {
        for k in e.assumptions.keys() {
            *by_assumption.entry(*k).or_default() += 1;
        }
    }
    let mut findings_by_kind: std::collections::BTreeMap<complexity::findings::FindingKind, usize> = std::collections::BTreeMap::new();
    for fd in findings.iter().flatten() {
        *findings_by_kind.entry(fd.kind).or_default() += 1;
    }
    let unlock: Vec<UnlockEntry> = complexity::estimate::unlock(&model, &estimates, 50)
        .into_iter()
        .map(|(name, functions)| UnlockEntry { name, functions })
        .collect();
    let mut by_basis: std::collections::BTreeMap<complexity::estimate::Basis, usize> = std::collections::BTreeMap::new();
    let mut by_reason: std::collections::BTreeMap<complexity::estimate::Reason, usize> = std::collections::BTreeMap::new();
    for e in &estimates {
        *by_basis.entry(e.basis).or_default() += 1;
        let reasons: std::collections::BTreeSet<_> = e.blockers.iter().map(|b| b.reason).collect();
        for r in reasons {
            *by_reason.entry(r).or_default() += 1;
        }
    }
    if plan.redact_emails {
        complexity_triples = redact_triples(complexity_triples);
    }
    let complexity_text = complexity::output::canonical("complexity.nt", complexity_triples)?;
    let complexity_sha256 = sha256_hex(complexity_text.as_bytes());
    crate::journal::end("complexity");

    // The build as a node of its own: only what the inputs decide.
    let (ontosys_commit, ontosys_dirty) = tool_commit();
    let build_facts = crate::graph::build_node::BuildFacts {
        commit: plan.commit.clone(),
        working_tree_dirty: plan.dirty,
        ontosys_version: env!("CARGO_PKG_VERSION").to_string(),
        ontosys_commit: ontosys_commit.to_string(),
        ontosys_dirty,
        languages: target_languages.iter().map(|l| l.name().to_string()).collect(),
        files_read: inputs_manifest_text.lines().count(),
        files_parsed: parsed_count + c_files.len(),
        files_failed: errors,
        not_read: unparsed.clone(),
        c_parse_error_nodes: (!c_files.is_empty()).then_some(c_errors),
        inputs_sha256: sha256_hex(inputs_manifest_text.as_bytes()),
        graph_sha256: graph_sha256.clone(),
        complexity_sha256: complexity_sha256.clone(),
        catalog_version: catalog.version.clone(),
        redact_emails: plan.redact_emails,
    };
    let build_text = complexity::output::canonical("build.nt", build_facts.to_triples(project_id))?;
    // Whether the three are one connected whole: every node reaches the project.
    crate::journal::begin("closure");
    let closure = ClosureMeta::from(crate::closure::check(&[&nt_text, &complexity_text, &build_text]));
    crate::journal::end("closure");
    let meta = BuildMetadata {
        phases_ms: Vec::new(),
        slowest_functions: Vec::new(),
        ontosys_version: env!("CARGO_PKG_VERSION"),
        ontosys_commit,
        ontosys_dirty,
        redact_emails: plan.redact_emails,
        timestamp: String::new(),
        git_head: plan.commit.clone(),
        git_dirty: plan.dirty,
        project: project_id.to_string(),
        c_files: c_files.len(),
        c_functions,
        c_parse_error_nodes: c_errors,
        c_error_files,
        complexity: ComplexityMeta {
            hash_skipped_invalid_utf8: c_files.iter().filter(|f| f.hash_skipped).count(),
            catalog_version: catalog.version.clone(),
            overlay_version: catalog.overlay_version.clone(),
            overlay_sha256,
            claims_sha256,
            timings_ms: std::collections::BTreeMap::from([
                ("parse", parse_ms),
                ("tier_a", tier_a_ms),
                ("tier_b", tier_b_ms),
                ("tier_c", tier_c_ms),
            ]),
            call_edges,
            by_basis,
            by_reason,
            by_assumption,
            claims: claim_stats,
            findings_by_kind,
            unlock,
            loops_by_class,
            tier_a: {
                let mut m: std::collections::BTreeMap<&'static str, complexity::join::AttachStats> =
                    tier_a_stats.into_iter().map(|(g, st)| (g.name(), st)).collect();
                if !c_files.is_empty() {
                    m.insert(
                        complexity::Grammar::C.name(),
                        complexity::join::AttachStats { analysed: c_functions, attached: c_functions, error_nodes: c_errors, ..Default::default() },
                    );
                }
                m
            },
        },
        prepass: (!c_files.is_empty()).then(|| PrepassMeta {
            loop_macros: macro_lists.loop_macros.iter().cloned().collect(),
            short_loop_macros: macro_lists.short_loop_macros.iter().cloned().collect(),
            erased_macro_count: macro_lists.erased.len(),
            defined_macro_count: macro_lists.defined.len(),
            unresolved_macro_statements,
        }),
        files_processed: parsed_count,
        files_failed: errors,
        triples_generated: triples.len(),
        closure,
        ntriples_checked: true,
        graph_sha256,
        complexity_method: "ontosys-complexity/v1",
        complexity_sha256,
        inputs_sha256: sha256_hex(inputs_manifest_text.as_bytes()),
        languages: target_languages.iter().map(|l| l.name().to_string()).collect(),
        unparsed_by_extension: unparsed,
        docs_extracted: None,
        doc_comments_count: None,
        regular_comments_count: None,
        todo_count: None,
        narratives: None,
        narratives_sha256: None,
        memory: None,
    };
    Ok(Some(Built {
        triples,
        graph_nt: nt_text,
        complexity_nt: complexity_text,
        build_nt: build_text,
        inputs_manifest: inputs_manifest_text,
        graph_entities,
        parsed: nodes.into_iter().map(|(rel, _)| rel).collect(),
        md_files,
        macro_lists,
        build_facts,
        meta,
    }))
}

/// The sizes a build that writes to disk works in.
#[derive(Debug, Clone, Copy)]
struct Tuning {
    /// Source bytes parsed and built at once.
    batch_bytes: usize,
    /// Record bytes a sort holds at once.
    sort_buffer: usize,
    /// Functions whose growth estimates are written at once.
    functions_per_batch: usize,
}

impl Tuning {
    fn of(budget: &crate::memory::Budget) -> Tuning {
        Tuning { batch_bytes: budget.batch_bytes(), sort_buffer: budget.sort_buffer(), functions_per_batch: budget.functions_per_batch() }
    }
}

/// Where and in how much memory a build that writes to disk works.
struct Spill<'a> {
    /// A folder of the build's own, for its records and sorted runs; its
    /// graph.nt, complexity.nt and build.nt are written here.
    work: &'a Path,
    budget: crate::memory::Budget,
    tuning: Tuning,
}

/// A build written to disk: its three files in the work folder, and what the
/// command writes beside them.
struct BuiltOnDisk {
    graph: super::spill::Sorted,
    complexity: super::spill::Sorted,
    inputs_manifest: String,
    macro_lists: lang_c::prepass::MacroLists,
    meta: BuildMetadata,
}

/// The sources cut into batches in order, each of about `bytes` source bytes,
/// at least one file each.
fn batches<'s>(files: &Files, sources: &'s [String], bytes: usize) -> Vec<&'s [String]> {
    let mut out = Vec::new();
    let (mut start, mut held) = (0, 0usize);
    for (i, rel) in sources.iter().enumerate() {
        held = held.saturating_add(files.size(rel) as usize);
        if held >= bytes {
            out.push(&sources[start..=i]);
            (start, held) = (i + 1, 0);
        }
    }
    if start < sources.len() {
        out.push(&sources[start..]);
    }
    out
}

/// `total` with `more` added to it.
fn add_stats(total: &mut std::collections::BTreeMap<complexity::Grammar, complexity::join::AttachStats>, more: std::collections::BTreeMap<complexity::Grammar, complexity::join::AttachStats>) {
    for (grammar, st) in more {
        let t = total.entry(grammar).or_default();
        t.analysed += st.analysed;
        t.attached += st.attached;
        t.error_nodes += st.error_nodes;
        for (why, n) in st.not_attached {
            *t.not_attached.entry(why).or_insert(0) += n;
        }
    }
}

/// The build of `files` by `plan` as [`build_files`] makes it, the same three
/// files, made with the triples sent to disk as they are made: the files are
/// parsed, built and attached a batch at a time, the graph's and the
/// complexity's triples written to records files, and the records sorted on
/// disk at the end. What stays in memory is what links the files: the call
/// model and each file's scope, and the triples the member links read. After
/// each batch and each step the process is held to the budget. `None` when no
/// file is of a language read.
fn build_files_spilled(files: &Files, plan: &Plan, spill: &Spill) -> anyhow::Result<Option<BuiltOnDisk>> {
    use super::spill as sp;
    let target_languages = plan.languages;
    let read_extensions: std::collections::HashSet<&str> =
        target_languages.iter().flat_map(|l| l.extensions()).copied().collect();
    let sources = files.with_extension(|ext| read_extensions.contains(ext));

    if sources.is_empty() {
        warn("No source files found.");
        return Ok(None);
    }

    crate::report::line(&format!("  Found {} files to process\n", sources.len()));
    crate::journal::line(&format!("found {} files to parse", sources.len()));
    let budget = &spill.budget;
    let tuning = spill.tuning;
    crate::journal::line(&format!(
        "writing to disk as it builds: budget {}, batches of {} KiB of source, sort buffer {} MiB",
        budget.bytes.map_or("none".to_string(), |b| format!("{} MiB", b >> 20)),
        tuning.batch_bytes >> 10,
        tuning.sort_buffer >> 20
    ));

    let (c_paths, sources): (Vec<String>, Vec<String>) = sources.into_iter().partition(|p| {
        matches!(Path::new(p).extension().and_then(|e| e.to_str()), Some("c" | "h"))
    });
    let (cpp_headers, c_paths): (Vec<_>, Vec<_>) = {
        let skip = cpp_header_paths(files, &c_paths);
        c_paths.into_iter().partition(|p| skip.contains(p))
    };
    let h_files = cpp_headers.len() + c_paths.iter().filter(|p| Path::new(p).extension().is_some_and(|e| e == "h")).count();
    if h_files > 0 {
        crate::journal::line(&format!(
            "not read as C: {} of {} .h files",
            crate::journal::count(cpp_headers.len(), "C++ header"),
            h_files
        ));
    }
    let Inputs { md_files: _, go_modules, js_packages, rs_crates, inputs_manifest_text, unparsed } =
        inputs_of(files, plan, &sources, &c_paths, &cpp_headers, &read_extensions)?;

    let parse_started = crate::clock::Instant::now();
    crate::journal::begin("parse");
    let overall_pb = crate::report::bar((sources.len() + c_paths.len()) as u64, "files");
    let parser = MultiLanguageParser::new()?;
    if let Some(jobs) = plan.jobs {
        rayon::ThreadPoolBuilder::new().num_threads(jobs).build_global().ok();
    }
    let project_id = plan.project_id;
    let redact = plan.redact_emails;
    let mut gsink = sp::Records::create(spill.work.join("graph.records"))?;
    let mut csink = sp::Records::create(spill.work.join("complexity.records"))?;
    // What the member links read of the graph built so far, in its order, on disk.
    let mut view = sp::ViewRecords::create(spill.work.join("view.records"))?;
    let mut builder = GraphBuilder::new(project_id);
    let apart = builder.plan_batches(sources.iter().map(String::as_str));
    let (mut parsed_count, mut errors) = (0usize, 0usize);
    let mut scan_errors: std::collections::BTreeMap<complexity::Grammar, usize> = std::collections::BTreeMap::new();
    let (mut go_scopes, mut py_scopes, mut js_scopes, mut rs_scopes) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    // Each attached function's definition goes to disk with its batch; what the resolvers read of the function stays.
    let mut facts = complexity::store::Writer::create(spill.work.join("facts.records"))?;
    let mut attached: Vec<complexity::model::Attached> = Vec::new();
    let mut tier_a_stats = std::collections::BTreeMap::new();
    let mut unattached_names: std::collections::BTreeSet<(complexity::Grammar, String)> = std::collections::BTreeSet::new();
    let mut tier_a_ms = 0u64;
    let all = batches(files, &sources, tuning.batch_bytes);
    for (b, batch) in all.iter().enumerate() {
        let read: Vec<(String, anyhow::Result<Vec<AstNode>>)> = batch
            .par_iter()
            .map(|rel| {
                let r = process_file(&parser, files, rel);
                overall_pb.inc(1);
                (rel.clone(), r)
            })
            .collect();
        let mut nodes: Vec<(String, Vec<AstNode>)> = Vec::new();
        for (rel, r) in read {
            match r {
                Ok(n) => {
                    parsed_count += 1;
                    if !n.is_empty() {
                        nodes.push((rel, n));
                    }
                }
                Err(e) => {
                    crate::report::warn(&format!("Failed to parse {}: {}", rel, e));
                    errors += 1;
                }
            }
        }
        nodes.sort_by(|a, b| Path::new(&a.0).cmp(Path::new(&b.0)));
        let ast: Vec<AstNode> = nodes.into_iter().flat_map(|(_, n)| n).collect();
        let triples = builder.build_batch(&ast, b == 0)?;
        drop(ast);
        // Tier A of the batch: each file scanned, attached to its declarations.
        let started = crate::clock::Instant::now();
        let scanned: Vec<(String, complexity::scan::ScanOut, complexity::Grammar)> = batch
            .par_iter()
            .filter_map(|rel| {
                let grammar = complexity::Grammar::for_path(rel).filter(|g| *g != complexity::Grammar::C)?;
                let bytes = files.read(rel).ok()?;
                Some((rel.clone(), complexity::scan::scan_file_full(rel, &bytes, grammar), grammar))
            })
            .collect();
        let mut per_file = std::collections::BTreeMap::new();
        for (rel, out, grammar) in scanned {
            *scan_errors.entry(grammar).or_default() += out.errors;
            go_scopes.extend(out.scope.map(|s| (rel.clone(), s)));
            py_scopes.extend(out.py_scope.map(|s| (rel.clone(), s)));
            js_scopes.extend(out.js_scope.map(|s| (rel.clone(), s)));
            rs_scopes.extend(out.rs_scope.map(|s| (rel.clone(), s)));
            per_file.insert(rel, out.facts);
        }
        let (here, stats) = complexity::join::attach(&triples, &per_file);
        add_stats(&mut tier_a_stats, stats);
        {
            let seen: std::collections::BTreeSet<(&str, usize, &str)> = here.iter().map(|(_, f)| (f.file.as_str(), f.name_line, f.name.as_str())).collect();
            unattached_names.extend(
                per_file
                    .values()
                    .flatten()
                    .filter(|f: &&complexity::scan::FunctionFacts| !seen.contains(&(f.file.as_str(), f.name_line, f.name.as_str())))
                    .map(|f| (f.grammar, f.name.clone())),
            );
        }
        drop(per_file);
        sp::graph(triples, &mut gsink, redact, Some(&mut view))?;
        // Tier A's facts name no term the member links read.
        let mut tier_a = TripleSet::new();
        for (iri, facts) in &here {
            complexity::rdf::tier_a_triples(iri, &facts.tier_a, facts.definition_sha256.as_deref(), &mut tier_a);
        }
        sp::graph(tier_a, &mut gsink, redact, None)?;
        for (iri, f) in here {
            attached.push(complexity::model::Attached::written(iri, f, &mut facts)?);
        }
        tier_a_ms += started.elapsed().as_millis() as u64;
        budget.check(&format!("batch {} of {} ({} files)", b + 1, all.len(), batch.len()))?;
    }
    // A repository of C files alone has no batch: its project node is written as a first batch writes it.
    if all.is_empty() {
        sp::graph(builder.build_batch(&[], true)?, &mut gsink, redact, Some(&mut view))?;
    }
    drop(builder);
    crate::journal::line(&format!(
        "held across batches: {} attached functions (their definitions on disk), {} scopes, {} unattached names, and {} rows of the member view on disk; the IRIs definitions claimed {}",
        attached.len(),
        go_scopes.len() + py_scopes.len() + js_scopes.len() + rs_scopes.len(),
        unattached_names.len(),
        view.len(),
        if apart { "were forgotten after each batch" } else { "were kept: two files read as one name, or one as another's folder" }
    ));
    // As `attach` orders what it attached, over all files.
    attached.sort_by(|a, b| a.iri().cmp(b.iri()));
    let facts = facts.finish()?;
    for (grammar, errors) in scan_errors {
        tier_a_stats.entry(grammar).or_default().error_nodes += errors;
    }

    let (c_files, macro_lists, unresolved_macro_statements) = parse_c(files, &c_paths, &overall_pb);
    overall_pb.finish("Parsing complete");
    crate::report::blank();
    let parse_ms = parse_started.elapsed().as_millis() as u64;
    crate::journal::end("parse");
    budget.check("the C files")?;

    crate::report::line(&format!("  ✓ Parsed: {} files", parsed_count + c_files.len()));
    let c_functions: usize = c_files.iter().map(|f| f.functions.len()).sum();
    let c_errors: usize = c_files.iter().map(|f| f.parse_errors).sum();
    let c_error_files: Vec<CErrorFile> = {
        let mut v: Vec<CErrorFile> = c_files
            .iter()
            .filter(|f| f.parse_errors > 0)
            .map(|f| CErrorFile { file: f.path.clone(), error_nodes: f.parse_errors })
            .collect();
        v.sort_by(|a, b| b.error_nodes.cmp(&a.error_nodes).then_with(|| a.file.cmp(&b.file)));
        v.truncate(10);
        v
    };
    if errors > 0 {
        crate::report::line(&format!("  ⚠ Errors: {} files", errors));
    }
    crate::report::blank();

    let c_index = (!c_files.is_empty()).then(|| lang_c::rdf::index(project_id, &c_files));
    // One resolution of C's calls, for `code:calls` and the model.
    let c_calls = c_index.as_ref().map(|ix| std::sync::Arc::new(lang_c::rdf::CCalls::new(project_id, &c_files, ix)));
    if let (Some(ix), Some(calls)) = (&c_index, &c_calls) {
        // One file at a time, each triple in the order the build in memory adds it.
        let headers = lang_c::rdf::headers(&c_files);
        for f in &c_files {
            let mut c_triples = TripleSet::new();
            lang_c::rdf::file_triples(project_id, f, &headers, ix, &mut c_triples);
            sp::graph(c_triples, &mut gsink, redact, Some(&mut view))?;
        }
        for f in &c_files {
            let mut c_triples = TripleSet::new();
            lang_c::rdf::file_call_triples(project_id, f, calls, &mut c_triples);
            sp::graph(c_triples, &mut gsink, redact, Some(&mut view))?;
        }
        budget.check("the C graph")?;
    }
    let go_modules = go_modules.with_scopes(go_scopes);
    let py_files = complexity::py_calls::PyFiles(py_scopes);
    let js_files = complexity::js_calls::JsFiles { scopes: js_scopes, packages: js_packages };
    let rs_files = complexity::rs_calls::RsFiles { scopes: rs_scopes, crates: rs_crates };
    let tier_b_started = crate::clock::Instant::now();
    let mut disk = complexity::model::OnDisk::create(spill.work.join("model.records"))?;
    let mut model = match (&c_index, c_calls) {
        (Some(ix), Some(calls)) => {
            crate::journal::begin("c model");
            let mut links = TripleSet::new();
            complexity::rdf::macro_links(project_id, &c_files, ix, &mut links);
            sp::complexity(links, &mut csink, redact)?;
            let m = complexity::model::model_from_c_on_disk(project_id, &c_files, calls, &mut disk);
            crate::journal::end("c model");
            m
        }
        _ => complexity::model::Model::default(),
    };
    // What the rest of the build reads of the C files; the files and their index are let go.
    let macro_bodies = complexity::estimate::macro_bodies(project_id, &c_files);
    let hash_skipped = c_files.iter().filter(|f| f.hash_skipped).count();
    let c_count = c_files.len();
    drop((c_index, c_files));
    complexity::model::model_add_scanned_on_disk(&mut model, attached, facts, disk, &unattached_names, &go_modules, &py_files, &js_files, &rs_files)?;
    drop(unattached_names);
    budget.check("the call model")?;
    crate::journal::begin("links and members");
    let mut from = 0;
    while from < model.fns.len() {
        let range = from..(from + tuning.functions_per_batch).min(model.fns.len());
        let mut calls = TripleSet::new();
        complexity::go_calls::call_triples_of(project_id, &model, range.clone(), &mut calls);
        sp::graph(calls, &mut gsink, redact, Some(&mut view))?;
        from = range.end;
    }
    // The member links read the graph built so far and what each before them added.
    let on_disk = view.len();
    // Sorted while the call model is held, so in an eighth of the sort's buffer, or less when the room is less.
    let mut view = sp::project(view, &spill.work, budget.room_for(tuning.sort_buffer / 8))?;
    crate::journal::line(&format!("member view: {} of the {on_disk} rows on disk are read by the member links", view.len()));
    budget.check("the member view")?;
    crate::journal::begin("go members");
    let go = crate::graph::go_members::member_triples_of(project_id, &go_modules, view.iter());
    crate::journal::end("go members");
    view.extend(&go)?;
    crate::journal::begin("python members");
    let py = crate::graph::py_members::member_triples_of(&py_files, view.iter());
    crate::journal::end("python members");
    view.extend(&py)?;
    crate::journal::begin("javascript members");
    let js = crate::graph::js_members::member_triples_of(&js_files, view.iter());
    crate::journal::end("javascript members");
    view.extend(&js)?;
    crate::journal::begin("rust members");
    let rs = crate::graph::rs_members::member_triples_of(&rs_files, view.iter());
    crate::journal::end("rust members");
    drop(view);
    for links in [go, py, js, rs] {
        sp::graph(links.into_iter().collect(), &mut gsink, redact, None)?;
    }
    drop((go_modules, py_files, js_files, rs_files));
    crate::journal::end("links and members");
    budget.check("the member links")?;

    crate::journal::begin("complexity");
    let mut catalog = complexity::catalog::shipped();
    let mut overlay_sha256 = None;
    if let Some(overlay) = &plan.overlay {
        overlay_sha256 = Some(sha256_hex(overlay.as_bytes()));
        catalog = catalog
            .with_repository_overlay(overlay)
            .map_err(|e| anyhow::anyhow!(".ontosys/cost-catalog.ttl: {e}"))?;
    }
    let (tier_b, call_cycles) = complexity::tier_b::tier_b(&model);
    let tier_b_ms = tier_b_started.elapsed().as_millis() as u64;
    let call_edges: usize = (0..model.fns.len()).map(|i| model.defs(i).iter().map(|d| d.targets.len()).sum::<usize>()).sum();
    let tier_c_started = crate::clock::Instant::now();
    let mut loops_by_class: std::collections::BTreeMap<complexity::loops::BoundClass, usize> = std::collections::BTreeMap::new();
    for i in 0..model.fns.len() {
        for d in model.defs(i).iter() {
            for l in &d.loops {
                *loops_by_class.entry(l.class).or_default() += 1;
            }
        }
    }
    let mut tb = TripleSet::new();
    complexity::rdf::tier_b_triples(project_id, &model, &tier_b, &call_cycles, &mut tb);
    sp::complexity(tb, &mut csink, redact)?;
    drop(tier_b);
    let estimates = complexity::estimate::estimate_all(&model, &call_cycles, &catalog, &macro_bodies);
    drop(macro_bodies);
    let mut findings_by_kind: std::collections::BTreeMap<complexity::findings::FindingKind, usize> = std::collections::BTreeMap::new();
    let n = model.fns.len();
    let mut from = 0;
    while from < n {
        let range = from..(from + tuning.functions_per_batch).min(n);
        let findings: Vec<Vec<complexity::findings::Finding>> = range
            .clone()
            .map(|i| {
                let f = &model.fns[i];
                model.defs(i).iter().flat_map(|d| complexity::findings::findings(d, &d.evidence, &catalog, f.grammar, &f.name)).collect()
            })
            .collect();
        for fd in findings.iter().flatten() {
            *findings_by_kind.entry(fd.kind).or_default() += 1;
        }
        let mut tc = TripleSet::new();
        complexity::rdf::tier_c_triples_of(&model, &estimates, range.clone(), &findings, &catalog.version, &mut tc);
        sp::complexity(tc, &mut csink, redact)?;
        from = range.end;
    }
    let tier_c_ms = tier_c_started.elapsed().as_millis() as u64;
    budget.check("the growth estimates")?;
    let mut claims_sha256 = None;
    let claims = match &plan.claims {
        Some(ttl) => {
            claims_sha256 = Some(sha256_hex(ttl.as_bytes()));
            complexity::claims::parse_claims(ttl).map_err(|e| anyhow::anyhow!(".ontosys/claims/complexity.ttl: {e}"))?
        }
        None => Vec::new(),
    };
    let mut ct = TripleSet::new();
    let claim_stats = complexity::claims::claim_triples(&claims, &model, &mut ct);
    sp::complexity(ct, &mut csink, redact)?;
    let mut by_assumption: std::collections::BTreeMap<complexity::loops::Assumption, usize> = std::collections::BTreeMap::new();
    for e in &estimates {
        for k in e.assumptions.keys() {
            *by_assumption.entry(*k).or_default() += 1;
        }
    }
    let unlock: Vec<UnlockEntry> = complexity::estimate::unlock(&model, &estimates, 50)
        .into_iter()
        .map(|(name, functions)| UnlockEntry { name, functions })
        .collect();
    let mut by_basis: std::collections::BTreeMap<complexity::estimate::Basis, usize> = std::collections::BTreeMap::new();
    let mut by_reason: std::collections::BTreeMap<complexity::estimate::Reason, usize> = std::collections::BTreeMap::new();
    for e in &estimates {
        *by_basis.entry(e.basis).or_default() += 1;
        let reasons: std::collections::BTreeSet<_> = e.blockers.iter().map(|b| b.reason).collect();
        for r in reasons {
            *by_reason.entry(r).or_default() += 1;
        }
    }
    // A definition that could not be read was read as none: nothing made from the model is the build's.
    model.disk_error()?;
    drop((estimates, model, call_cycles));
    crate::journal::end("complexity");

    // What links the files is gone: the records are sorted into the files.
    let buffer = budget.room_for(tuning.sort_buffer);
    crate::journal::line(&format!("sort buffer: {} KiB", buffer >> 10));
    crate::journal::begin("sort graph");
    let graph = sp::sort(gsink, &spill.work.join("graph.nt"), spill.work, buffer, "graph")?;
    crate::journal::end("sort graph");
    budget.check("the sorted graph")?;
    crate::journal::line(&format!("graph: {} triples", graph.lines));
    crate::report::line(&format!("  Generated {} RDF triples", graph.lines));
    crate::report::blank();
    if c_count > 0 {
        crate::report::line(&format!("  C prepass (derived from the tree's own #defines): {} loop macros, {} erased macros, {} statement macros with no definition", macro_lists.loop_macros.len(), macro_lists.erased.len(), unresolved_macro_statements));
        crate::report::blank();
    }
    crate::journal::begin("sort complexity");
    let complexity = sp::sort(csink, &spill.work.join("complexity.nt"), spill.work, buffer, "complexity.nt")?;
    crate::journal::end("sort complexity");
    budget.check("the sorted complexity")?;

    let (ontosys_commit, ontosys_dirty) = tool_commit();
    let build_facts = crate::graph::build_node::BuildFacts {
        commit: plan.commit.clone(),
        working_tree_dirty: plan.dirty,
        ontosys_version: env!("CARGO_PKG_VERSION").to_string(),
        ontosys_commit: ontosys_commit.to_string(),
        ontosys_dirty,
        languages: target_languages.iter().map(|l| l.name().to_string()).collect(),
        files_read: inputs_manifest_text.lines().count(),
        files_parsed: parsed_count + c_count,
        files_failed: errors,
        not_read: unparsed.clone(),
        c_parse_error_nodes: (c_count > 0).then_some(c_errors),
        inputs_sha256: sha256_hex(inputs_manifest_text.as_bytes()),
        graph_sha256: graph.sha256.clone(),
        complexity_sha256: complexity.sha256.clone(),
        catalog_version: catalog.version.clone(),
        redact_emails: plan.redact_emails,
    };
    let build_text = complexity::output::canonical("build.nt", build_facts.to_triples(project_id))?;
    fs::write(spill.work.join("build.nt"), &build_text)?;
    crate::journal::begin("closure");
    let closure = ClosureMeta::from(crate::closure::check_files(&[&spill.work.join("graph.nt"), &spill.work.join("complexity.nt"), &spill.work.join("build.nt")])?);
    crate::journal::end("closure");
    // The last check: it judges the most held since the build began, so a build that returns stayed in its budget.
    budget.check("the closure check")?;
    let meta = BuildMetadata {
        phases_ms: Vec::new(),
        slowest_functions: Vec::new(),
        ontosys_version: env!("CARGO_PKG_VERSION"),
        ontosys_commit,
        ontosys_dirty,
        redact_emails: plan.redact_emails,
        timestamp: String::new(),
        git_head: plan.commit.clone(),
        git_dirty: plan.dirty,
        project: project_id.to_string(),
        c_files: c_count,
        c_functions,
        c_parse_error_nodes: c_errors,
        c_error_files,
        complexity: ComplexityMeta {
            hash_skipped_invalid_utf8: hash_skipped,
            catalog_version: catalog.version.clone(),
            overlay_version: catalog.overlay_version.clone(),
            overlay_sha256,
            claims_sha256,
            timings_ms: std::collections::BTreeMap::from([
                ("parse", parse_ms),
                ("tier_a", tier_a_ms),
                ("tier_b", tier_b_ms),
                ("tier_c", tier_c_ms),
            ]),
            call_edges,
            by_basis,
            by_reason,
            by_assumption,
            claims: claim_stats,
            findings_by_kind,
            unlock,
            loops_by_class,
            tier_a: {
                let mut m: std::collections::BTreeMap<&'static str, complexity::join::AttachStats> =
                    tier_a_stats.into_iter().map(|(g, st)| (g.name(), st)).collect();
                if c_count > 0 {
                    m.insert(
                        complexity::Grammar::C.name(),
                        complexity::join::AttachStats { analysed: c_functions, attached: c_functions, error_nodes: c_errors, ..Default::default() },
                    );
                }
                m
            },
        },
        prepass: (c_count > 0).then(|| PrepassMeta {
            loop_macros: macro_lists.loop_macros.iter().cloned().collect(),
            short_loop_macros: macro_lists.short_loop_macros.iter().cloned().collect(),
            erased_macro_count: macro_lists.erased.len(),
            defined_macro_count: macro_lists.defined.len(),
            unresolved_macro_statements,
        }),
        files_processed: parsed_count,
        files_failed: errors,
        triples_generated: graph.lines,
        closure,
        ntriples_checked: true,
        graph_sha256: graph.sha256.clone(),
        complexity_method: "ontosys-complexity/v1",
        complexity_sha256: complexity.sha256.clone(),
        inputs_sha256: sha256_hex(inputs_manifest_text.as_bytes()),
        languages: target_languages.iter().map(|l| l.name().to_string()).collect(),
        unparsed_by_extension: unparsed,
        docs_extracted: None,
        doc_comments_count: None,
        regular_comments_count: None,
        todo_count: None,
        narratives: None,
        narratives_sha256: None,
        memory: None,
    };
    Ok(Some(BuiltOnDisk { graph, complexity, inputs_manifest: inputs_manifest_text, macro_lists, meta }))
}

/// Write `built` to `data_path`, with what only a repository on disk gives:
/// the Turtle, the explorer's view, the docs, the narratives and build-meta.
fn write_build(git_root: &Path, data_path: &Path, plan: &Plan, options: &BuildOptions, files: &Files, built: Built) -> anyhow::Result<()> {
    let project_id = plan.project_id;
    // Save outputs
    info("Saving outputs...");

    // Save as Turtle
    let turtle_path = data_path.join("graph.ttl");
    fs::write(&turtle_path, built.triples.to_turtle())?;
    crate::report::line(&format!("  → graph.ttl ({} bytes)", fs::metadata(&turtle_path)?.len()));

    // Save as N-Triples
    let nt_path = data_path.join("graph.nt");
    fs::write(&nt_path, &built.graph_nt)?;
    crate::report::line(&format!("  → graph.nt ({} bytes)", fs::metadata(&nt_path)?.len()));

    let complexity_nt = data_path.join("complexity.nt");
    fs::write(&complexity_nt, &built.complexity_nt)?;
    crate::report::line(&format!("  → complexity.nt ({} bytes)", fs::metadata(&complexity_nt)?.len()));

    // `sha256sum -c .ontosys/data/inputs.sha256` from the repository root names
    // every input that changed since this build.
    fs::write(data_path.join("inputs.sha256"), &built.inputs_manifest)?;
    crate::report::line(&format!("  → inputs.sha256 ({} files)", built.inputs_manifest.lines().count()));

    // Save as JSON-LD (for visualization). The browser view cannot usefully
    // render millions of edges, so very large graphs skip it rather than ship a
    // file nobody can open; a stale one from an earlier build is removed.
    let triples = &built.triples;
    let json_path = data_path.join("graph.json");
    if triples.len() <= MAX_VIZ_TRIPLES {
        let jsonld = triples_to_jsonld(triples, project_id);
        fs::write(&json_path, serde_json::to_string_pretty(&jsonld)?)?;
        crate::report::line(&format!("  → graph.json ({} bytes)", fs::metadata(&json_path)?.len()));
    } else {
        let _ = fs::remove_file(&json_path);
        crate::report::line(&format!("  → graph.json skipped ({} triples > {} visualization limit)", triples.len(), MAX_VIZ_TRIPLES));
    }

    // Extract docs metadata if enabled
    let extract_docs = plan.extract_docs;
    let mut docs_extracted_fields: (Option<bool>, Option<usize>, Option<usize>, Option<usize>) =
        (None, None, None, None);

    if extract_docs {
        info("Extracting documentation metadata...");
        crate::journal::begin("docs");

        let mut docs_builder = DocsBuilder::new();

        // Extract comments from all parsed source files
        for relative_path in &built.parsed {
            let ext = Path::new(relative_path).extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");

            let language = match ext.to_lowercase().as_str() {
                "rs" => "rust",
                "py" => "python",
                "ts" | "tsx" => "typescript",
                "js" | "jsx" | "mjs" | "cjs" => "javascript",
                _ => continue,
            };

            if let Some(source) = files.text(relative_path) {
                let file_comments = extract_comments(&source, language);
                docs_builder.add_source_file_from(relative_path, file_comments, &built.graph_entities);
            }
        }

        // Parse the markdown files discovered with the other inputs
        for relative_path in &built.md_files {
            if let Some(source) = files.text(relative_path) {
                let md = parse_markdown(&source);
                docs_builder.add_markdown_file(relative_path, md);
            }
        }

        let docs_metadata = docs_builder.build();

        // Save docs.json
        let docs_path = data_path.join("docs.json");
        let mut docs_json = serde_json::to_value(&docs_metadata)?;
        if plan.redact_emails {
            redact_json(&mut docs_json);
        }
        fs::write(&docs_path, serde_json::to_string_pretty(&docs_json)?)?;
        crate::report::line(&format!("  → docs.json ({} bytes)", fs::metadata(&docs_path)?.len()));

        docs_extracted_fields = (
            Some(true),
            Some(docs_metadata.summary.total_doc_comments),
            Some(docs_metadata.summary.total_regular_comments),
            Some(docs_metadata.summary.total_todos + docs_metadata.summary.total_fixmes),
        );
        crate::journal::end("docs");
    }

    // The build as a node of its own: only what the inputs decide.
    fs::write(data_path.join("build.nt"), &built.build_nt)?;
    warn_islands(&built.meta.closure);
    // The commit's narratives, beside the graph; a build that reads none
    // leaves none from an earlier build, which would describe another graph.
    let narratives_path = data_path.join("narratives.jsonl");
    let context_path = data_path.join("narratives.context.jsonld");
    let mut narratives = None;
    if options.narratives {
        crate::journal::begin("narratives");
        let build_iri = built.build_facts.iri(project_id);
        let input = crate::narratives::Input {
            repo: git_root,
            project_id,
            build_iri: build_iri.as_str(),
            languages: plan.languages,
            graph_nt: &built.graph_nt,
            complexity_nt: &built.complexity_nt,
            build_nt: &built.build_nt,
            redact_emails: plan.redact_emails,
            c_macros: Some(&built.macro_lists),
        };
        narratives = crate::narratives::read(&input)?;
        crate::journal::end("narratives");
    }
    let narratives_sha256 = match &narratives {
        Some(out) => {
            fs::write(&narratives_path, &out.jsonl)?;
            fs::write(&context_path, crate::narratives::CONTEXT)?;
            let failed: usize = out.meta.failed.values().sum();
            crate::report::line(&format!("  → narratives.jsonl ({} narratives, {} links failed)", out.meta.kept.values().sum::<usize>(), failed));
            if failed > 0 {
                warn(&format!("{failed} narrative links failed their checks and were not written (build-meta.json: narratives)"));
            }
            Some(sha256_hex(out.jsonl.as_bytes()))
        }
        None => {
            if options.narratives {
                crate::report::line("narratives: the repository has no commit yet; none read");
            }
            let _ = fs::remove_file(&narratives_path);
            let _ = fs::remove_file(&context_path);
            None
        }
    };
    let (phases_ms, slowest_functions) = crate::journal::summary();
    let has_c = built.meta.c_files > 0;
    let metadata = BuildMetadata {
        phases_ms,
        slowest_functions,
        timestamp: jiff::Timestamp::now().display_with_offset(jiff::tz::Offset::UTC).to_string(),
        docs_extracted: docs_extracted_fields.0,
        doc_comments_count: docs_extracted_fields.1,
        regular_comments_count: docs_extracted_fields.2,
        todo_count: docs_extracted_fields.3,
        narratives: narratives.map(|out| out.meta),
        narratives_sha256,
        ..built.meta
    };
    fs::write(
        data_path.join("build-meta.json"),
        serde_json::to_string_pretty(&metadata)?
    )?;
    // The vocabulary every term in this build's output is declared in: the
    // language-neutral terms, C's, the structure terms of the rest, and the
    // narratives' terms. The C parse input in full: which macros the tree's
    // own #defines made loop headers or erased (mostly include guards, hence
    // not in build-meta).
    write_vocabulary_and_prepass(data_path, has_c, &built.macro_lists)?;

    crate::report::blank();
    crate::journal::line("build complete");
    success("Build complete!");
    crate::report::blank();

    Ok(())
}

/// The files a build reads, each named by its path from the root
/// (`/`-separated), in the order a walk of the folder gives them.
struct Files<'a> {
    all: Vec<String>,
    source: Source<'a>,
}

/// Where a build's files are.
enum Source<'a> {
    /// A folder on disk, read as the build goes.
    Disk(&'a Path),
    /// Files held in memory, by path.
    Memory(std::collections::HashMap<&'a str, &'a [u8]>),
}

impl<'a> Files<'a> {
    /// Every file inside `root`'s repository boundary (see `walk_files`).
    fn disk(root: &'a Path) -> Self {
        let all = walk_files(root).iter().map(|p| p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/")).collect();
        Files { all, source: Source::Disk(root) }
    }

    /// `files`, less what a walk of a folder passes over (see `walk_files`):
    /// any path through a directory it skips, or a file of that name, and a
    /// Go vendor directory, one holding `modules.txt`.
    fn memory(files: &[(&'a str, &'a [u8])]) -> Self {
        let names: std::collections::HashSet<&str> = files.iter().map(|(n, _)| *n).collect();
        let skipped = |name: &str| {
            let parts: Vec<&str> = name.split('/').collect();
            parts.iter().any(|p| SKIP_DIRS.contains(p))
                || (0..parts.len() - 1).any(|i| parts[i] == "vendor" && names.contains(format!("{}/modules.txt", parts[..=i].join("/")).as_str()))
        };
        let mut all: Vec<String> = files.iter().map(|(n, _)| *n).filter(|n| !skipped(n)).map(String::from).collect();
        all.sort_by(|a, b| Path::new(a).cmp(Path::new(b)));
        Files { all, source: Source::Memory(files.iter().copied().collect()) }
    }

    /// One file's bytes.
    fn read(&self, rel: &str) -> std::io::Result<Cow<'a, [u8]>> {
        match &self.source {
            Source::Disk(root) => fs::read(root.join(rel)).map(Cow::Owned),
            Source::Memory(files) => files
                .get(rel)
                .map(|b| Cow::Borrowed(*b))
                .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, format!("{rel}: not among the files"))),
        }
    }

    /// One file's size in bytes; 0 when it cannot be read.
    fn size(&self, rel: &str) -> u64 {
        match &self.source {
            Source::Disk(root) => fs::metadata(root.join(rel)).map_or(0, |m| m.len()),
            Source::Memory(files) => files.get(rel).map_or(0, |b| b.len() as u64),
        }
    }

    /// One file as text, when it is there and valid UTF-8.
    fn text(&self, rel: &str) -> Option<String> {
        String::from_utf8(self.read(rel).ok()?.into_owned()).ok()
    }

    /// The files whose extension `keep` accepts.
    fn with_extension(&self, keep: impl Fn(&str) -> bool) -> Vec<String> {
        self.all.iter().filter(|r| Path::new(r).extension().and_then(|x| x.to_str()).is_some_and(&keep)).cloned().collect()
    }

    /// The files called `name`, in any folder.
    fn named(&self, name: &str) -> Vec<String> {
        self.all.iter().filter(|r| Path::new(r).file_name().is_some_and(|n| n == name)).cloned().collect()
    }
}

/// Dependency and output directories: never part of the project, even where
/// nothing ignores them.
const SKIP_DIRS: &[&str] = &["node_modules", "target", "__pycache__", "venv", ".venv", "dist", "build", ".git", ".ontosys"];

/// The directory `go mod vendor` writes: named `vendor` and holding
/// `modules.txt`. Any other directory called `vendor` is the project's own.
fn is_go_vendor_dir(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "vendor") && path.join("modules.txt").is_file()
}

/// Every file under `root` inside the repository boundary, sorted. The
/// boundary is git's: `.gitignore`, `.git/info/exclude` and the global
/// excludes apply (a virtualenv or build output is not part of the project);
/// hidden but tracked directories such as `.github/` are kept. Dependency and
/// output directories are skipped even where nothing ignores them.
fn walk_files(root: &Path) -> Vec<std::path::PathBuf> {
    let mut files: Vec<std::path::PathBuf> = ignore::WalkBuilder::new(root)
        .hidden(false)
        .filter_entry(|e| !SKIP_DIRS.contains(&e.file_name().to_string_lossy().as_ref()) && !is_go_vendor_dir(e.path()))
        .build()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().map_or(false, |t| t.is_file()))
        .map(|e| e.into_path())
        .collect();
    files.sort();
    files
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{:02x}", b)).collect()
}

/// `sha256sum` lines (`<hex>  <repo-relative path>`) for `read`, sorted by
/// path. A file that cannot be read fails the build rather than being left
/// out of the record of what was read.
fn inputs_manifest(files: &Files, read: &[String]) -> anyhow::Result<String> {
    let mut lines = read
        .iter()
        .map(|rel| {
            let bytes = files.read(rel).map_err(|e| anyhow::anyhow!("cannot read input {}: {}", rel, e))?;
            Ok((rel.clone(), sha256_hex(&bytes)))
        })
        .collect::<anyhow::Result<Vec<(String, String)>>>()?;
    lines.sort();
    lines.dedup();
    Ok(lines.into_iter().map(|(rel, hex)| format!("{}  {}\n", hex, rel)).collect())
}

/// The `.h` files among `c_paths` that are C++ (see `lang_c::headers`): read
/// from every C, cgo, C++, CUDA and HIP source of the tree and what it includes.
fn cpp_header_paths(files: &Files, c_paths: &[String]) -> std::collections::HashSet<String> {
    use crate::lang_c::headers::{cpp_headers, includes, Includer, CPP_EXTENSIONS};
    let is_h = |p: &str| Path::new(p).extension().is_some_and(|e| e == "h");
    let headers: std::collections::BTreeSet<String> = c_paths.iter().filter(|p| is_h(p)).cloned().collect();
    if headers.is_empty() {
        return Default::default();
    }
    let mut found = Vec::new();
    for rel in &files.all {
        let ext = Path::new(rel).extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
        let kind = match ext.as_str() {
            "c" | "go" => Includer::C,
            "h" => Includer::Header,
            e if CPP_EXTENSIONS.contains(&e) => Includer::Cpp,
            _ => continue,
        };
        let Ok(bytes) = files.read(rel) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        // Only a Go file with a cgo preamble includes C.
        if ext == "go" && !text.contains("import \"C\"") {
            continue;
        }
        found.push((rel.clone(), kind, includes(&text, ext == "go")));
    }
    let cpp = cpp_headers(&found, &headers);
    c_paths.iter().filter(|p| cpp.contains(*p)).cloned().collect()
}

/// Files inside the repository boundary that the build does not read, counted
/// by lower-cased extension (`(none)` for files without one).
fn unparsed_by_extension(files: &Files, reads: impl Fn(&str) -> bool) -> std::collections::BTreeMap<String, usize> {
    let mut counts = std::collections::BTreeMap::new();
    for rel in &files.all {
        let key = match Path::new(rel).extension().and_then(|e| e.to_str()) {
            Some(ext) if reads(ext) => continue,
            Some(ext) => format!(".{}", ext.to_lowercase()),
            None => "(none)".to_string(),
        };
        *counts.entry(key).or_insert(0) += 1;
    }
    counts
}

/// HEAD's commit and whether the working tree differs from it (tracked
/// changes or untracked, unignored files; `.ontosys/` excluded). `(None, None)`
/// when `root` is not the top of a git repository with a commit.
fn git_state(root: &Path) -> (Option<String>, Option<bool>) {
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("--no-optional-locks")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
    };
    // Only `root`'s own repository counts, never one that merely contains it.
    if git(&["rev-parse", "--show-cdup"]).as_deref() != Some("") {
        return (None, None);
    }
    let Some(head) = git(&["rev-parse", "--verify", "-q", "HEAD"]) else {
        return (None, None);
    };
    let dirty = git(&["status", "--porcelain", "--untracked-files=normal", "--", ".", ":(exclude).ontosys"])
        .map(|out| !out.is_empty());
    (Some(head), dirty)
}

/// The C files read and parsed, sorted by path, the macros the tree's own
/// `#define`s make loop headers or erase, and how many statement macros have
/// no definition. Every file is read once, the macros derived from all of them
/// (never from a shipped list), then each file parsed with them. A file that is
/// not valid UTF-8 is parsed from a lossy decode, which is not its bytes: such
/// files get no definition hashes.
fn parse_c(files: &Files, c_paths: &[String], bar: &crate::report::Step) -> (Vec<CFile>, lang_c::prepass::MacroLists, usize) {
    let (c_sources, c_exact): (Vec<(String, String)>, Vec<bool>) = c_paths
        .par_iter()
        .map(|rel| {
            let bytes = files.read(rel).unwrap_or_default();
            let exact = std::str::from_utf8(&bytes).is_ok();
            let raw = String::from_utf8_lossy(&bytes).into_owned();
            ((rel.clone(), raw), exact)
        })
        .unzip();
    let macro_lists = lang_c::prepass::derive_macros(&c_sources);
    let unresolved_macro_statements: usize = c_sources
        .par_iter()
        .map(|(_, raw)| lang_c::prepass::unresolved_macro_statements(raw, &macro_lists.defined))
        .sum();
    let mut c_files: Vec<CFile> = c_sources
        .par_iter()
        .zip(c_exact.par_iter())
        .map_init(lang_c::new_parser, |parser, ((rel, raw), exact)| {
            let f = lang_c::extract_with(parser, rel, raw, Some(&macro_lists), *exact);
            bar.inc(1);
            f
        })
        .collect();
    c_files.sort_by(|a, b| a.path.cmp(&b.path));
    (c_files, macro_lists, unresolved_macro_statements)
}

/// What a build reads besides the sources it parses, and what it passes over.
struct Inputs {
    /// The Markdown files among the inputs.
    md_files: Vec<String>,
    go_modules: complexity::go_calls::GoModules,
    js_packages: Vec<complexity::js_calls::JsPackage>,
    rs_crates: Vec<complexity::rs_calls::RsCrate>,
    /// Every file read, hashed (`inputs.sha256`).
    inputs_manifest_text: String,
    /// The files passed over, counted by extension.
    unparsed: std::collections::BTreeMap<String, usize>,
}

/// Every file this build reads, and every file it passes over by extension.
fn inputs_of(
    files: &Files,
    plan: &Plan,
    sources: &[String],
    c_paths: &[String],
    cpp_headers: &[String],
    read_extensions: &std::collections::HashSet<&str>,
) -> anyhow::Result<Inputs> {
    let md_files = if plan.extract_docs { files.with_extension(|ext| ext.eq_ignore_ascii_case("md")) } else { Vec::new() };
    let has_extension = |exts: &[&str]| sources.iter().any(|f| Path::new(f).extension().and_then(|x| x.to_str()).is_some_and(|x| exts.contains(&x)));
    // The folder a file is in, from the root ("" at the root).
    let dir_of = |rel: &str| rel.rsplit_once('/').map_or("", |(d, _)| d).to_string();
    // Go: what an import path means comes from the repository's go.mod files,
    // so they are inputs of the build like the sources.
    let go_mod_paths: Vec<String> = if has_extension(&["go"]) { files.named("go.mod") } else { Vec::new() };
    let go_modules = complexity::go_calls::GoModules::new(
        go_mod_paths
            .iter()
            .filter_map(|rel| complexity::go_calls::GoModules::from_go_mod(&dir_of(rel), &files.text(rel)?))
            .collect(),
    );
    // JavaScript and TypeScript: a bare import names a package the repository
    // holds through its package.json, so those are inputs too.
    let package_json_paths: Vec<String> = if has_extension(&["js", "jsx", "mjs", "cjs", "ts", "tsx", "mts", "cts"]) {
        files.named("package.json")
    } else {
        Vec::new()
    };
    let js_packages: Vec<complexity::js_calls::JsPackage> = {
        let mut v: Vec<complexity::js_calls::JsPackage> = package_json_paths
            .iter()
            .filter_map(|rel| complexity::js_calls::JsPackage::from_json(&dir_of(rel), &files.text(rel)?))
            .collect();
        // Two packages of one name are no name to import by.
        let names: Vec<String> = v.iter().map(|p| p.name.clone()).collect();
        v.retain(|p| names.iter().filter(|n| **n == p.name).count() == 1);
        v
    };
    // Rust: a crate's name and roots come from its Cargo.toml, so those are inputs too.
    let rust_rel: Vec<String> = sources.iter().filter(|f| Path::new(f).extension().is_some_and(|x| x == "rs")).cloned().collect();
    let cargo_toml_paths: Vec<String> = if rust_rel.is_empty() { Vec::new() } else { files.named("Cargo.toml") };
    let rs_crates: Vec<complexity::rs_calls::RsCrate> = cargo_toml_paths
        .iter()
        .filter_map(|rel| complexity::rs_calls::RsCrate::from_cargo_toml(&dir_of(rel), &files.text(rel)?, &rust_rel))
        .collect();
    let read_inputs: Vec<String> = sources
        .iter()
        .chain(c_paths)
        .chain(&md_files)
        .chain(&go_mod_paths)
        .chain(&package_json_paths)
        .chain(&cargo_toml_paths)
        .cloned()
        .collect();
    let inputs_manifest_text = inputs_manifest(files, &read_inputs)?;
    let mut unparsed = unparsed_by_extension(files, |ext| {
        read_extensions.contains(ext) || (plan.extract_docs && ext.eq_ignore_ascii_case("md"))
    });
    if !cpp_headers.is_empty() {
        unparsed.insert(".h (c++)".to_string(), cpp_headers.len());
    }

    Ok(Inputs { md_files, go_modules, js_packages, rs_crates, inputs_manifest_text, unparsed })
}

fn process_file(
    parser: &MultiLanguageParser,
    files: &Files,
    rel: &str,
) -> anyhow::Result<Vec<AstNode>> {
    let source = String::from_utf8(files.read(rel)?.into_owned())?;
    // Locations are recorded relative to the repository, so they are the same
    // in every checkout and do not leak where it lives.
    parser.parse_file(Path::new(rel), &source).map_err(|e| anyhow::anyhow!("{}", e))
}

/// Above this many triples the full graph.json (browser visualization) is not written.
const MAX_VIZ_TRIPLES: usize = 250_000;

/// A C file and how many error nodes its parse gave.
#[derive(serde::Serialize)]
struct CErrorFile {
    file: String,
    error_nodes: usize,
}

#[derive(serde::Serialize)]
struct BuildMetadata {
    /// Each phase of this build and how long it took, in the order they ended
    /// (the same lines as `.ontosys/cache/build.log`).
    phases_ms: Vec<crate::journal::PhaseMs>,
    /// The functions whose calls took longest to resolve, slowest first: where
    /// to look when a build is slow.
    slowest_functions: Vec<crate::journal::SlowFn>,
    ontosys_version: &'static str,
    /// The ontosys commit this binary was built from ("unknown" outside git).
    ontosys_commit: &'static str,
    /// Whether that ontosys tree had uncommitted changes when built.
    ontosys_dirty: bool,
    redact_emails: bool,
    timestamp: String,
    /// HEAD's commit when the build started; absent outside a git repository.
    #[serde(skip_serializing_if = "Option::is_none")]
    git_head: Option<String>,
    /// Whether the working tree differed from HEAD (`.ontosys/` excluded).
    #[serde(skip_serializing_if = "Option::is_none")]
    git_dirty: Option<bool>,
    project: String,
    c_files: usize,
    c_functions: usize,
    c_parse_error_nodes: usize,
    /// The C files that gave the most error nodes (up to 10, most first).
    c_error_files: Vec<CErrorFile>,
    complexity: ComplexityMeta,
    /// What the C prepass derived from the tree's own #defines (full lists in prepass.json).
    #[serde(skip_serializing_if = "Option::is_none")]
    prepass: Option<PrepassMeta>,
    files_processed: usize,
    files_failed: usize,
    triples_generated: usize,
    /// Whether graph.nt, complexity.nt and build.nt are one connected whole.
    closure: ClosureMeta,
    /// graph.nt, complexity.nt and build.nt each passed a checked N-Triples
    /// parse before they were written: a reader whose bytes match
    /// `graph_sha256` and `complexity_sha256` may load them unchecked.
    ntriples_checked: bool,
    /// sha256 of graph.nt's bytes as written.
    graph_sha256: String,
    /// The complexity model that wrote complexity.nt.
    complexity_method: &'static str,
    /// sha256 of complexity.nt's bytes as written.
    complexity_sha256: String,
    /// sha256 of inputs.sha256's bytes (every file this build read).
    inputs_sha256: String,
    languages: Vec<String>,
    /// Files inside the repository boundary this build did not read, by extension.
    unparsed_by_extension: std::collections::BTreeMap<String, usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    docs_extracted: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    doc_comments_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    regular_comments_count: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    todo_count: Option<usize>,
    /// What narratives read and proved, when the build read them.
    #[serde(skip_serializing_if = "Option::is_none")]
    narratives: Option<crate::narratives::Meta>,
    /// sha256 of narratives.jsonl's bytes as written: every line was parsed
    /// and V1–V4 completed before it was.
    #[serde(skip_serializing_if = "Option::is_none")]
    narratives_sha256: Option<String>,
    /// A build that wrote to disk as it built: its budget, the limit found and
    /// the most memory the process held.
    #[serde(skip_serializing_if = "Option::is_none")]
    memory: Option<MemoryMeta>,
}

/// The memory a build that wrote to disk worked in.
#[derive(serde::Serialize)]
struct MemoryMeta {
    budget: crate::memory::Budget,
    /// The most the process held (resident), in MiB.
    peak_mb: u64,
}

#[derive(serde::Serialize)]
struct ComplexityMeta {
    /// C files parsed from a lossy UTF-8 decode, whose functions carry no definition hash.
    hash_skipped_invalid_utf8: usize,
    /// The shipped cost catalog's version (an overlay never replaces it).
    catalog_version: String,
    /// The repository overlay's own `owl:versionInfo`, when it states one.
    #[serde(skip_serializing_if = "Option::is_none")]
    overlay_version: Option<String>,
    /// sha256 of .ontosys/cost-catalog.ttl's bytes, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    overlay_sha256: Option<String>,
    /// sha256 of .ontosys/claims/complexity.ttl's bytes, when present.
    #[serde(skip_serializing_if = "Option::is_none")]
    claims_sha256: Option<String>,
    /// Wall time of each phase, for §7's budget (Tier A + C within 50% of
    /// parse; Tier B within 1 s per 200,000 call edges). C's Tier A is
    /// inside `parse`; `tier_b` includes building the call model.
    timings_ms: std::collections::BTreeMap<&'static str, u64>,
    /// Call sites in the model: Tier B's budget is per edge.
    call_edges: usize,
    /// Functions by estimate basis (exact-shape, partial, unknown).
    by_basis: std::collections::BTreeMap<complexity::estimate::Basis, usize>,
    /// Functions by each reason their upper bound is missing.
    by_reason: std::collections::BTreeMap<complexity::estimate::Reason, usize>,
    /// Claims read from .ontosys/claims/complexity.ttl, by status.
    claims: complexity::claims::ClaimStats,
    /// Estimates by each assumption kind they rest on.
    by_assumption: std::collections::BTreeMap<complexity::loops::Assumption, usize>,
    findings_by_kind: std::collections::BTreeMap<complexity::findings::FindingKind, usize>,
    /// Uncatalogued names by how many functions each alone keeps without an
    /// upper bound (following blocked callees to their roots); top 50.
    unlock: Vec<UnlockEntry>,
    /// Loops of every analysed function, by bound class.
    loops_by_class: std::collections::BTreeMap<complexity::loops::BoundClass, usize>,
    /// Per grammar: functions analysed, attached to a declaration, and why not.
    tier_a: std::collections::BTreeMap<&'static str, complexity::join::AttachStats>,
}

#[derive(serde::Serialize)]
struct UnlockEntry {
    name: String,
    functions: usize,
}

/// The ontosys commit this binary was built from, and whether its tree was dirty.
fn tool_commit() -> (&'static str, bool) {
    (env!("ONTOSYS_COMMIT"), env!("ONTOSYS_DIRTY") == "true")
}

/// [`crate::closure::Closure`] as build-meta.json records it.
#[derive(serde::Serialize)]
struct ClosureMeta {
    nodes: usize,
    components: usize,
    with_project: usize,
    /// Nodes not connected to the project; 0 when the graph is closed.
    island_nodes: usize,
    /// Those nodes by type: how many, and one IRI as an example.
    islands: std::collections::BTreeMap<String, IslandMeta>,
}

#[derive(serde::Serialize)]
struct IslandMeta {
    count: usize,
    example: String,
}

impl From<crate::closure::Closure> for ClosureMeta {
    fn from(c: crate::closure::Closure) -> Self {
        ClosureMeta {
            nodes: c.nodes,
            components: c.components,
            with_project: c.with_project,
            island_nodes: c.island_nodes(),
            islands: c.islands.into_iter().map(|(t, (count, example))| (t, IslandMeta { count, example })).collect(),
        }
    }
}

#[derive(serde::Serialize)]
struct PrepassMeta {
    loop_macros: Vec<String>,
    /// Loop macros whose names are under five characters: derived, not
    /// rewritten, so their uses stay parse errors.
    short_loop_macros: Vec<String>,
    erased_macro_count: usize,
    defined_macro_count: usize,
    /// Indented `NAME(args)` lines whose NAME no scanned file defines.
    unresolved_macro_statements: usize,
}

/// Convert triples to JSON-LD format for visualization
fn triples_to_jsonld(triples: &TripleSet, project_id: &str) -> serde_json::Value {
    use std::collections::HashMap;
    use crate::ontology::{Term, Literal};

    // Collect unique nodes and edges
    let mut nodes: HashMap<String, serde_json::Value> = HashMap::new();
    let mut edges: Vec<serde_json::Value> = Vec::new();

    for triple in triples.iter() {
        let subject_id = match &triple.subject {
            Term::Iri(iri) => iri.as_str().to_string(),
            Term::BlankNode(id) => format!("_:{}", id),
            _ => continue,
        };

        let predicate = triple.predicate.as_str();

        // Add node for subject if not exists
        if !nodes.contains_key(&subject_id) {
            nodes.insert(subject_id.clone(), serde_json::json!({
                "id": subject_id.clone(),
                "label": extract_label(&subject_id),
                "type": "unknown",
                "properties": {}
            }));
        }

        // Handle different predicates
        if predicate.contains("type") {
            if let Term::Iri(type_iri) = &triple.object {
                if let Some(node) = nodes.get_mut(&subject_id) {
                    node["type"] = serde_json::json!(extract_label(type_iri.as_str()));
                }
            }
        } else if predicate.contains("label") {
            if let Term::Literal(Literal::String(label)) = &triple.object {
                if let Some(node) = nodes.get_mut(&subject_id) {
                    node["label"] = serde_json::json!(label);
                }
            }
        } else if let Term::Iri(obj_iri) = &triple.object {
            // This is a relationship
            let obj_id = obj_iri.as_str().to_string();

            // Add node for object if not exists
            if !nodes.contains_key(&obj_id) {
                nodes.insert(obj_id.clone(), serde_json::json!({
                    "id": obj_id.clone(),
                    "label": extract_label(&obj_id),
                    "type": "unknown",
                    "properties": {}
                }));
            }

            edges.push(serde_json::json!({
                "source": subject_id,
                "target": obj_id,
                "label": extract_label(predicate),
                "type": extract_label(predicate)
            }));
        } else if let Term::Literal(lit) = &triple.object {
            // This is a property
            let value = match lit {
                Literal::String(s) => serde_json::json!(s),
                Literal::Typed { value, .. } => serde_json::json!(value),
                Literal::LangString { value, .. } => serde_json::json!(value),
            };

            if let Some(node) = nodes.get_mut(&subject_id) {
                let prop_name = extract_label(predicate);
                node["properties"][prop_name] = value;
            }
        }
    }

    serde_json::json!({
        "@context": {
            "rdf": "http://www.w3.org/1999/02/22-rdf-syntax-ns#",
            "rdfs": "http://www.w3.org/2000/01/rdf-schema#",
            "code": "http://example.org/code/",
            "co": "http://codeontology.org/ontology/"
        },
        "projectId": project_id,
        "stats": {
            "nodeCount": nodes.len(),
            "edgeCount": edges.len()
        },
        "nodes": nodes.into_values().collect::<Vec<_>>(),
        "edges": edges
    })
}

fn extract_label(uri: &str) -> String {
    uri.rsplit(|c| c == '/' || c == '#')
        .next()
        .unwrap_or(uri)
        .to_string()
}

/// `triples` with every email address in a literal replaced by `<email>`.
fn redact_triples(triples: TripleSet) -> TripleSet {
    triples.into_iter().map(redact_triple).collect()
}

#[cfg(test)]
pub(crate) fn redact_triples_for_test(triples: TripleSet) -> TripleSet {
    redact_triples(triples)
}

/// `t` with every email address in its literal replaced by `<email>`.
pub(crate) fn redact_triple(mut t: crate::ontology::Triple) -> crate::ontology::Triple {
    use crate::ontology::redact::emails;
    use crate::ontology::{Literal, Term};
    if let Term::Literal(l) = &mut t.object {
        *l = match std::mem::replace(l, Literal::string("")) {
            Literal::String(v) => Literal::String(emails(&v)),
            Literal::LangString { value, lang } => Literal::LangString { value: emails(&value), lang },
            Literal::Typed { value, datatype } => Literal::Typed { value: emails(&value), datatype },
        };
    }
    t
}

/// `v` with every email address in any string replaced by `<email>`, but
/// for an `entity_iri`: an IRI is left alone, as in the graph it names.
fn redact_json(v: &mut serde_json::Value) {
    use serde_json::Value;
    match v {
        Value::String(s) => *s = crate::ontology::redact::emails(s),
        Value::Array(a) => a.iter_mut().for_each(redact_json),
        Value::Object(o) => o.iter_mut().filter(|(k, _)| *k != "entity_iri").for_each(|(_, v)| redact_json(v)),
        _ => {}
    }
}

/// Refuse to write a graph a strict N-Triples loader would refuse.
fn require_strict(nt: &str) -> anyhow::Result<()> {
    let bad = crate::ontology::strict_violations(nt);
    if bad.is_empty() {
        return Ok(());
    }
    let shown: Vec<String> = bad.iter().take(5).map(|v| format!("line {}: {}", v.line, v.reason)).collect();
    anyhow::bail!(
        "graph is not strict N-Triples: {} line(s) refused, e.g. {}",
        bad.len(),
        shown.join("; ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_graph_with_an_invalid_iri_fails_the_build_and_names_the_lines() {
        let nt = "<http://e/s> <http://e/p> <http://e/o> .\n<http://e/fn/a b> <http://e/p> <http://e/o> .\n";
        let err = require_strict(nt).expect_err("an invalid IRI must fail the build").to_string();
        assert!(err.contains("line 2"), "{}", err);
    }

    #[test]
    fn redaction_covers_every_literal_kind_and_leaves_iris_alone() {
        use crate::ontology::{Iri, Literal, Term, Triple};
        let s = Iri::new("http://e/mail-me");
        let p = Iri::new("http://e/p");
        let mut set = TripleSet::new();
        set.add(Triple::new(s.clone(), p.clone(), Literal::string("ask a@b.io")));
        set.add(Triple::new(s.clone(), p.clone(), Literal::LangString { value: "c@d.org".into(), lang: "en".into() }));
        set.add(Triple::new(s.clone(), p.clone(), Literal::Typed { value: "e@f.com".into(), datatype: Iri::new("http://e/t") }));
        let out = redact_triples(set).to_ntriples();
        assert!(!out.contains('@') || out.contains("@en"), "{}", out);
        assert!(!out.contains("a@b.io") && !out.contains("d.org") && !out.contains("f.com"), "{}", out);
        assert!(out.contains("<http://e/mail-me>"), "the IRI is left alone: {}", out);
        assert!(out.contains("&lt;email&gt;") || out.contains("<email>"), "{}", out);
        let _ = Term::iri("x");
    }

    #[test]
    fn json_redaction_reaches_nested_strings_and_keys_stay() {
        let mut v = serde_json::json!({"files": [{"path": "a.md", "text": "mail x@y.io now", "n": 3}]});
        redact_json(&mut v);
        assert_eq!(v["files"][0]["text"], "mail <email> now");
        assert_eq!(v["files"][0]["n"], 3);
        assert_eq!(v["files"][0]["path"], "a.md");
    }

    #[test]
    fn json_redaction_leaves_an_entity_iri_as_the_graph_has_it() {
        let iri = "http://example.org/data/project/p/file/x@y.io/a.ts/fn/f";
        let mut v = serde_json::json!({"comments": [{"text": "x@y.io", "entity_iri": iri}]});
        redact_json(&mut v);
        assert_eq!(v["comments"][0]["text"], "<email>");
        assert_eq!(v["comments"][0]["entity_iri"], iri);
    }

    #[test]
    fn a_valid_graph_passes_the_strict_check() {
        require_strict("<http://e/s> <http://e/p> \"x y {z}\" .\n").unwrap();
    }

    /// The repository boundary is git's: ignored files (a virtualenv, build
    /// output) are not part of the project, hidden but tracked ones are.
    #[test]
    fn discovery_respects_gitignore_and_keeps_hidden_tracked_dirs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join(".git")).unwrap();
        std::fs::write(root.join(".gitignore"), ".venv-agent/\n*.gen.py\n").unwrap();
        for f in ["src/app.py", ".venv-agent/lib/site.py", "src/skip.gen.py", ".github/scripts/ci.py", "README.md", ".venv-agent/NOTES.md"] {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x = 1\n").unwrap();
        }
        let files = Files::disk(root);
        assert_eq!(files.with_extension(|ext| ext == "py"), vec![".github/scripts/ci.py", "src/app.py"]);
        assert_eq!(files.with_extension(|ext| ext.eq_ignore_ascii_case("md")), vec!["README.md"]);
    }

    /// A Go module's vendored dependencies are not the project: the directory
    /// `go mod vendor` writes is marked by `modules.txt`. A directory that is
    /// only named `vendor` (any other language's) is the project's own code.
    #[test]
    fn a_go_vendor_directory_is_skipped_and_any_other_vendor_directory_is_not() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join(".git")).unwrap();
        for (f, body) in [
            ("main.go", "package main\n"),
            ("vendor/modules.txt", "# github.com/x/y v1.0.0\n"),
            ("vendor/github.com/x/y/y.go", "package y\n"),
            ("sub/vendor/modules.txt", "# a b\n"),
            ("sub/vendor/a/a.go", "package a\n"),
            ("sub/own.go", "package sub\n"),
            ("third_party/vendor/own.go", "package own\n"),
            ("legacy/vendor/lib.py", "x = 1\n"),
        ] {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, body).unwrap();
        }
        let got = Files::disk(root).with_extension(|ext| ext == "go" || ext == "py");
        assert_eq!(
            got,
            vec!["legacy/vendor/lib.py", "main.go", "sub/own.go", "third_party/vendor/own.go"]
        );
    }

    /// A small repository of every language, with what a walk passes over
    /// (dependencies, a Go vendor directory), a header only C++ includes, a
    /// file that is not UTF-8, and files no language reads.
    const TREE: &[(&str, &[u8])] = &[
        ("orders.py", b"def contains(items, value):\n    for item in items:\n        if item == value:\n            return True\n    return False\n\n\ndef common(a, b):\n    return [x for x in a if contains(b, x)]\n"),
        ("pkg/util.py", b"from orders import common\n\n\ndef both(a, b):\n    return common(a, b)\n"),
        ("broken.py", b"\xff\xfe not text\n"),
        ("go.mod", b"module example.org/shop\n\ngo 1.22\n"),
        ("main.go", b"package main\n\nfunc sum(xs []int) int {\n\tt := 0\n\tfor _, x := range xs {\n\t\tt += x\n\t}\n\treturn t\n}\n\nfunc main() { sum(nil) }\n"),
        ("vendor/modules.txt", b"# example.org/dep v1.0.0\n"),
        ("vendor/example.org/dep/dep.go", b"package dep\n\nfunc Dep() {}\n"),
        ("Cargo.toml", b"[package]\nname = \"shop\"\nversion = \"0.1.0\"\n"),
        ("src/lib.rs", b"pub fn total(xs: &[u32]) -> u32 {\n    let mut t = 0;\n    for x in xs {\n        t += x;\n    }\n    t\n}\n"),
        ("package.json", b"{\"name\": \"shop\"}\n"),
        ("web/app.ts", b"export function twice(n: number): number {\n  return n * 2;\n}\n"),
        ("web/index.js", b"import { twice } from './app';\nexport function four() { return twice(2); }\n"),
        ("node_modules/dep/index.js", b"export function dep() {}\n"),
        ("c/sum.c", b"#include \"sum.h\"\nint sum(int *xs, int n) {\n  int t = 0;\n  for (int i = 0; i < n; i++) t += xs[i];\n  return t;\n}\n"),
        ("c/sum.h", b"int sum(int *xs, int n);\n"),
        ("cpp/only.h", b"class Only {};\n"),
        ("cpp/use.cpp", b"#include \"only.h\"\n"),
        ("README.md", b"# shop\n\n`orders.common` finds what two lists share.\n"),
        ("notes.txt", b"notes\n"),
        ("Makefile", b"all:\n"),
    ];

    /// The same files in memory give the bytes the command line writes from a
    /// folder: the same files read, passed over, parsed and linked.
    #[test]
    fn from_files_gives_the_bytes_the_command_line_writes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join(".git")).unwrap();
        for (name, bytes) in TREE {
            let p = root.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        super::super::init::run(root, false).unwrap();
        assert_eq!(Files::memory(TREE).all, Files::disk(root).all, "the same files, in the same order");
        let options = FilesOptions { project: root.file_name().unwrap().to_string_lossy().into_owned(), ..FilesOptions::default() };
        let out = from_files(TREE, &options).unwrap();
        for (name, text) in out.files() {
            assert_eq!(text, std::fs::read_to_string(root.join(".ontosys/data").join(name)).unwrap(), "{name}");
        }
        for f in ["orders.py/fn/common>", "main.go/fn/sum>", "src/lib.rs/fn/total>", "web/app.ts/fn/twice>", "fn/c/sum.c/sum>"] {
            assert!(out.graph_nt.contains(f), "{f}");
        }
        for f in ["node_modules", "vendor/example.org", "only.h"] {
            assert!(!out.graph_nt.contains(f), "{f}");
        }
    }

    /// A small repository with no C, its own cost catalog overlay and
    /// complexity claims, and addresses in its texts.
    /// Fields typed by the repository's own types, in each language the member links read: through an import, an
    /// alias, a nested module, a type parameter.
    const MEMBERS: &[(&str, &[u8])] = &[
        ("go.mod", b"module example.org/m\n\ngo 1.22\n"),
        ("a/a.go", b"package a\n\ntype Addr struct{ Line string }\n"),
        ("b/b.go", b"package b\n\nimport \"example.org/m/a\"\n\ntype Mode int\n\ntype Box[T any] struct {\n\tItem T\n\tMode Mode\n\tAt   *a.Addr\n\tAll  []a.Addr\n}\n"),
        ("common.py", b"class Address:\n    line: str = ''\n"),
        ("spec.py", b"from common import Address as Addr\n\n\nclass Spec:\n    home: Addr\n    many: list[Addr] = []\n    again: 'Spec'\n"),
        ("web/common.ts", b"export interface Address {\n  line: string;\n}\n"),
        ("web/spec.ts", b"import { Address as Addr } from './common';\n\nexport interface Spec<T> {\n  home: Addr;\n  item: T;\n  again?: Spec<T>;\n}\n"),
        ("Cargo.toml", b"[package]\nname = \"m\"\nversion = \"0.1.0\"\n"),
        ("src/lib.rs", b"pub mod common;\npub mod spec;\n"),
        ("src/common.rs", b"pub struct Address {\n    pub line: String,\n}\n"),
        ("src/spec.rs", b"use crate::common::Address as Addr;\n\npub struct Spec<T> {\n    pub home: Addr,\n    pub all: Vec<Addr>,\n    pub item: T,\n}\n\nmod inner {\n    pub struct Deep;\n    pub struct Holder {\n        pub d: Deep,\n    }\n}\n"),
    ];

    const OWN: &[(&str, &[u8])] = &[
        ("orders.py", b"def contains(items, value):\n    \"\"\"Ask a@b.io.\"\"\"\n    for item in items:\n        if item == value:\n            return True\n    return False\n\n\ndef common(a, b):\n    return [x for x in a if contains(b, x)]\n"),
        ("mail.py", b"def mail():\n    return 'c@d.io'\n\n\nclass Box:\n    size: int = 0\n"),
        ("web/app.ts", b"export function twice(n: number): number {\n  return n * 2;\n}\n"),
        // a finding, and two functions on one line the graph declares once
        ("seen.py", b"def f(xs):\n    seen = []\n    for x in xs:\n        if x in seen:\n            pass\n"),
        ("web/min.js", b"function f(){return 1}function f(){return 2}\n"),
        // an estimate with a blocker (a call through a value it cannot follow)
        ("go.mod", b"module example.com/m\n\ngo 1.22\n"),
        ("main.go", b"package main\n\nimport \"strings\"\n\nfunc f(xs []string) {\n\tfor _, x := range xs {\n\t\tstrings.ToUpper(x)\n\t}\n}\n"),
        (".ontosys/cost-catalog.ttl", b"@prefix code: <https://ontosys.io/ns/code#> .\n@prefix owl: <http://www.w3.org/2002/07/owl#> .\n<urn:x> owl:versionInfo \"mine 1\" .\n[] a code:CostEntry ; code:language \"python\" ; code:operation \"contains\" ; code:worstClass code:ON ; code:sizeOf \"arg1\" ; code:source \"read\" .\n"),
        (".ontosys/claims/complexity.ttl", b"@prefix code: <https://ontosys.io/ns/code#> .\n[] a code:Claim ; code:about <http://example.org/data/project/project/file/orders.py/fn/contains> ; code:madeAgainst \"0000000000000000000000000000000000000000000000000000000000000000\" ;\n  code:upperClass code:ON ; code:lowerClass code:O1 ; code:sizeMeaning \"n = len(items)\" ;\n  code:madeBy \"a reader\" ; code:madeAt \"2026-12-26\" .\n"),
    ];

    /// A graph with nodes the project does not reach is warned of; a closed one is not.
    #[test]
    fn islands_are_warned_of() {
        let open = ClosureMeta::from(crate::closure::check(&["<http://e/a> <http://e/b> <http://e/c> .\n"]));
        assert!(open.island_nodes > 0);
        warn_islands(&open);
        warn_islands(&ClosureMeta::from(crate::closure::check(&[""])));
    }

    /// C alone, so no batch: a header's struct and static inline, calls from
    /// one file to another and to a macro, a callback, and two `#ifdef`
    /// alternatives of one function.
    const C_ONLY: &[(&str, &[u8])] = &[
        ("src/list.h", b"#ifndef LIST_H\n#define LIST_H\nstruct node { int value; struct node *next; };\nstatic inline int head(struct node *n) { return n->value; }\nint length(struct node *n);\n#define TWICE(x) ((x) * 2)\n#endif\n"),
        ("src/list.c", b"#include \"list.h\"\nint length(struct node *n) {\n  int k = 0;\n  while (n) { k++; n = n->next; }\n  return k;\n}\n"),
        ("src/main.c", b"#include \"list.h\"\n#ifdef FAST\nint run(struct node *n, int (*cb)(int)) { return length(n) + cb(head(n)); }\n#else\nint run(struct node *n, int (*cb)(int)) { return TWICE(length(n)) + missing(); }\n#endif\n"),
    ];

    /// The sizes that make every step go a piece at a time: one file a batch,
    /// one record a sorted run, one function a batch of estimates.
    const SMALLEST: Tuning = Tuning { batch_bytes: 1, sort_buffer: 1, functions_per_batch: 1 };

    fn no_budget() -> crate::memory::Budget {
        crate::memory::Budget { bytes: None, limit: None, given: false, high_water_at_start: None }
    }

    /// Written to disk as it builds, a build gives the bytes the build in
    /// memory gives, however small its batches and its sort, the member links
    /// of every language included.
    #[test]
    fn a_build_written_to_disk_is_the_build_in_memory() {
        let members = from_files(MEMBERS, &FilesOptions::default()).unwrap().graph_nt;
        for file in ["b/b.go", "spec.py", "web/spec.ts", "src/spec.rs"] {
            for link in ["typeRef", "typeVia"] {
                let n = members.lines().filter(|l| l.contains(&format!("/file/{file}/")) && l.contains(&format!("#{link}>"))).count();
                assert!(n > 0, "{file} has a field with a {link}");
            }
        }
        let c_only = from_files(C_ONLY, &FilesOptions::default()).unwrap().graph_nt;
        assert!(c_only.contains("doap#Project>") && c_only.contains("code#calls>"), "{c_only}");
        for tree in [TREE, OWN, MEMBERS, C_ONLY] {
            let options = FilesOptions::default();
            let in_memory = from_files(tree, &options).unwrap();
            for tuning in [SMALLEST, Tuning::of(&no_budget())] {
                let dir = tempfile::tempdir().unwrap();
                let written = files_to_dir(tree, &options, dir.path(), no_budget(), tuning).unwrap();
                for ((name, text), (written_name, path)) in in_memory.files().into_iter().zip(&written.files) {
                    assert_eq!(name, *written_name);
                    assert_eq!(std::fs::read_to_string(path).unwrap(), text, "{name} with {tuning:?}");
                }
                assert_eq!((written.graph_triples, written.complexity_triples), (in_memory.graph_nt.lines().count(), in_memory.complexity_nt.lines().count()));
                let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
                assert_eq!(left.len(), 3, "the build's own folder is gone: {left:?}");
            }
        }
        assert!(from_files(OWN, &FilesOptions::default()).unwrap().graph_nt.contains("Ask <email>."), "a line redaction changes");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join(".ontosys-build")).unwrap();
        std::fs::write(dir.path().join(".ontosys-build/graph.records"), "left by a build that was killed").unwrap();
        let written = from_files_to_dir(TREE, &FilesOptions::default(), dir.path()).unwrap();
        assert!(!dir.path().join(".ontosys-build").exists(), "a work folder left behind is replaced, then removed");
        assert_eq!(std::fs::read_to_string(&written.files[0].1).unwrap(), from_files(TREE, &FilesOptions::default()).unwrap().graph_nt);
        assert!(written.budget.bytes.is_some() && written.peak_mb > 0, "{written:?}");
    }

    /// Over its budget a build stops after the step that went over, says so,
    /// and leaves nothing behind; a tree with nothing to read is refused as
    /// `from_files` refuses it.
    #[test]
    fn over_its_budget_a_build_stops_and_leaves_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let one_byte = crate::memory::Budget { bytes: Some(1), limit: None, given: true, high_water_at_start: None };
        let err = files_to_dir(TREE, &FilesOptions::default(), dir.path(), one_byte, SMALLEST).unwrap_err().to_string();
        assert!(err.starts_with("memory budget exceeded after batch 1 of "), "{err}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0, "no file and no work folder left");
        let given = FilesOptions { memory_budget_mb: Some(0), ..FilesOptions::default() };
        assert!(from_files_to_dir(TREE, &given, dir.path()).unwrap_err().to_string().contains("(given)"));
        let err = files_to_dir(&[("notes.txt", b"x")], &FilesOptions::default(), dir.path(), no_budget(), SMALLEST).unwrap_err().to_string();
        assert_eq!(err, "no source file of the languages read (Rust, Python, TypeScript, JavaScript, Go)");
        let in_file = dir.path().join("a-file");
        std::fs::write(&in_file, "").unwrap();
        assert!(files_to_dir(TREE, &FilesOptions::default(), &in_file, no_budget(), SMALLEST).is_err(), "no folder to work in");
    }

    /// `ontosys build --spill` writes the files the build in memory writes,
    /// the same bytes, removes what only that build writes, and says the
    /// memory it worked in.
    #[test]
    fn build_with_spill_writes_the_files_the_build_in_memory_writes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join(".git")).unwrap();
        for (name, bytes) in TREE {
            let p = root.join(name);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, bytes).unwrap();
        }
        super::super::init::run(root, false).unwrap();
        let data = root.join(".ontosys/data");
        let read = |name: &str| std::fs::read_to_string(data.join(name)).unwrap();
        let in_memory: Vec<String> = ["graph.nt", "complexity.nt", "build.nt", "inputs.sha256"].iter().map(|n| read(n)).collect();
        assert!(data.join("graph.ttl").exists() && data.join("docs.json").exists());
        let mut options = BuildOptions::default();
        options.spill = true;
        options.memory_budget_mb = Some(1 << 20);
        run_with(root, None, 2, &options).unwrap();
        for (name, before) in ["graph.nt", "complexity.nt", "build.nt", "inputs.sha256"].iter().zip(&in_memory) {
            assert_eq!(&read(name), before, "{name}");
        }
        for gone in ["graph.ttl", "graph.json", "docs.json"] {
            assert!(!data.join(gone).exists(), "{gone}");
        }
        let meta: serde_json::Value = serde_json::from_str(&read("build-meta.json")).unwrap();
        assert_eq!(meta["memory"]["budget"]["bytes"], 1u64 << 40);
        assert_eq!(meta["memory"]["budget"]["given"], true);
        assert!(meta["closure"].is_object() && data.join("prepass.json").exists());
        assert!(!root.join(".ontosys/cache/build").exists(), "the work folder is gone");
        // Again, with nothing to remove from an earlier build.
        run_with(root, None, 2, &options).unwrap();
        options.narratives = true;
        let err = run_with(root, None, 2, &options).unwrap_err().to_string();
        assert!(err.contains("cannot be given with --spill"), "{err}");
        // A repository with no source file builds nothing, spilled or not.
        let empty = tempfile::tempdir().unwrap();
        std::fs::create_dir(empty.path().join(".git")).unwrap();
        std::fs::write(empty.path().join("notes.txt"), "notes\n").unwrap();
        super::super::init::run(empty.path(), false).unwrap();
        options.narratives = false;
        run_with(empty.path(), None, 2, &options).unwrap();
        assert!(!empty.path().join(".ontosys/data/graph.nt").exists());
    }

    /// A repository with no file of a language read builds nothing and
    /// writes no graph: it is no error.
    #[test]
    fn a_repository_with_no_source_file_builds_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join(".git")).unwrap();
        std::fs::write(root.join("notes.txt"), "notes\n").unwrap();
        super::super::init::run(root, false).unwrap();
        assert!(root.join(".ontosys/config.json").is_file());
        assert!(!root.join(".ontosys/data/graph.nt").exists());
    }

    /// Each file is named once, by a path from the root; the languages are
    /// named as the command line names them; a build reads at least one file.
    #[test]
    fn from_files_refuses_what_it_cannot_read_as_a_repository() {
        let err = |files: &[(&str, &[u8])], options: &FilesOptions| from_files(files, options).unwrap_err().to_string();
        let o = FilesOptions::default();
        for name in ["", "/a.py", "./a.py", "a/../b.py", "a//b.py", "a\\b.py"] {
            assert_eq!(err(&[(name, b"x = 1\n")], &o), format!("{name:?}: not a path from the repository's root"));
        }
        assert_eq!(err(&[("a.py", b""), ("a.py", b"")], &o), "a.py is given twice");
        let cobol = FilesOptions { languages: Some(vec!["python".into(), "cobol".into()]), ..FilesOptions::default() };
        assert_eq!(err(&[("a.py", b"")], &cobol), "Unknown language: cobol");
        assert_eq!(err(&[("notes.txt", b"x")], &o), "no source file of the languages read (Rust, Python, TypeScript, JavaScript, Go)");
    }

    #[test]
    fn build_meta_names_the_tool_commit() {
        let (commit, _dirty) = tool_commit();
        assert!(
            commit == "unknown" || (commit.len() == 40 && commit.chars().all(|c| c.is_ascii_hexdigit())),
            "{commit}"
        );
    }

    #[test]
    fn sha256_hex_matches_the_standard_vector() {
        assert_eq!(sha256_hex(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
    }

    /// The inputs manifest is `sha256sum` format sorted by repo-relative path,
    /// so `sha256sum -c .ontosys/data/inputs.sha256` from the repository root
    /// names every input that changed since the build.
    #[test]
    fn inputs_manifest_is_sha256sum_format_sorted_by_path() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::fs::write(root.join("b/x.py"), "x = 1\n").unwrap();
        std::fs::write(root.join("a.py"), "").unwrap();
        let manifest = inputs_manifest(&Files::disk(root), &["b/x.py".to_string(), "a.py".to_string()]).unwrap();
        assert_eq!(manifest, concat!(
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  a.py\n",
            "9e26bf369911c45c243c684147b23fc9e1dcfcf257d299a1c632016a6fcd33f4  b/x.py\n",
        ));
    }

    /// Files the build does not read are counted per extension, so silence is
    /// never read as coverage (a consumer's report, 2026-10-07). The repository
    /// boundary is the same as discovery's.
    #[test]
    fn unparsed_files_are_counted_per_extension() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        std::fs::create_dir(root.join(".git")).unwrap();
        std::fs::write(root.join(".gitignore"), ".venv-agent/\n").unwrap();
        for f in ["src/app.py", "run.sh", "deploy/main.tf", "deploy/vars.tf", "Makefile", ".venv-agent/tool.sh", ".ontosys/data/graph.nt"] {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "x\n").unwrap();
        }
        let counts = unparsed_by_extension(&Files::disk(root), |ext| ext == "py");
        let expected: std::collections::BTreeMap<String, usize> =
            [(".sh", 1), (".tf", 2), ("(none)", 2)].into_iter().map(|(k, v)| (k.to_string(), v)).collect();
        assert_eq!(counts, expected, ".gitignore and Makefile have no extension; ignored and .ontosys files are not counted");
    }

    /// The build names the tree it read: HEAD's commit, and whether the
    /// working tree differed from it. `.ontosys/` is output, never input.
    #[test]
    fn git_state_names_head_and_whether_the_tree_differs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        assert_eq!(git_state(root), (None, None), "not a repository");
        let git = |args: &[&str]| -> String {
            let out = std::process::Command::new("git").arg("-C").arg(root)
                .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid", "-c", "commit.gpgsign=false"])
                .args(args).output().unwrap();
            assert!(out.status.success(), "git {:?}: {}", args, String::from_utf8_lossy(&out.stderr));
            String::from_utf8(out.stdout).unwrap()
        };
        git(&["init", "-q"]);
        std::fs::write(root.join("app.py"), "x = 1\n").unwrap();
        git(&["add", "app.py"]);
        git(&["commit", "-q", "--no-verify", "-m", "one"]);
        let head = git(&["rev-parse", "HEAD"]).trim().to_string();
        std::fs::create_dir_all(root.join(".ontosys/data")).unwrap();
        std::fs::write(root.join(".ontosys/data/graph.nt"), "").unwrap();
        assert_eq!(git_state(root), (Some(head.clone()), Some(false)), ".ontosys/ does not make the tree differ");
        std::fs::write(root.join("new.py"), "y = 1\n").unwrap();
        assert_eq!(git_state(root), (Some(head.clone()), Some(true)), "an untracked file the build would read");
        std::fs::remove_file(root.join("new.py")).unwrap();
        std::fs::write(root.join("app.py"), "x = 2\n").unwrap();
        assert_eq!(git_state(root), (Some(head), Some(true)), "a modified tracked file");
    }
}
