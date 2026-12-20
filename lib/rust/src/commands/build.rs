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
    let files = discover_files(&git_root, &target_languages, &config.exclude_patterns)?;

    if files.is_empty() {
        warn("No source files found.");
        return Ok(());
    }

    crate::report::line(&format!("  Found {} files to process\n", files.len()));
    crate::journal::line(&format!("found {} files to parse", files.len()));

    // C goes through tree-sitter; the other languages through their own parsers.
    let (c_paths, files): (Vec<_>, Vec<_>) = files.into_iter().partition(|p| {
        matches!(p.extension().and_then(|e| e.to_str()), Some("c" | "h"))
    });
    // A `.h` that only C++, CUDA or HIP sources include is C++: it is not read
    // as C (that gives only error nodes) and is counted as not read.
    let (cpp_headers, c_paths): (Vec<_>, Vec<_>) = {
        let skip = cpp_header_paths(&git_root, &c_paths);
        c_paths.into_iter().partition(|p| skip.contains(p))
    };
    let h_files = cpp_headers.len() + c_paths.iter().filter(|p| p.extension().is_some_and(|e| e == "h")).count();
    if h_files > 0 {
        crate::journal::line(&format!(
            "not read as C: {} of {} .h files",
            crate::journal::count(cpp_headers.len(), "C++ header"),
            h_files
        ));
    }

    // §7's cost budget: each phase is timed into build-meta. C's Tier A
    // runs inside its parse (the engine walks each body as it is extracted).
    let parse_started = std::time::Instant::now();
    crate::journal::begin("parse");
    // Progress: one step per source file (the front end decides how it looks)
    let overall_pb = crate::report::bar((files.len() + c_paths.len()) as u64, "files");

    // Process files in parallel
    let parser = Arc::new(MultiLanguageParser::new()?);
    let all_nodes: Arc<std::sync::Mutex<Vec<(std::path::PathBuf, Vec<AstNode>)>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let error_count = Arc::new(AtomicUsize::new(0));
    let success_count = Arc::new(AtomicUsize::new(0));

    // Configure rayon thread pool
    rayon::ThreadPoolBuilder::new()
        .num_threads(jobs)
        .build_global()
        .ok();

    // Process files
    files.par_iter().for_each(|file_path| {
        let parser = Arc::clone(&parser);
        let all_nodes = Arc::clone(&all_nodes);
        let error_count = Arc::clone(&error_count);
        let success_count = Arc::clone(&success_count);

        match process_file(&parser, file_path, &git_root) {
            Ok(nodes) => {
                if !nodes.is_empty() {
                    all_nodes.lock().unwrap().push((file_path.clone(), nodes));
                }
                success_count.fetch_add(1, Ordering::Relaxed);
            }
            Err(e) => {
                crate::report::warn(&format!("Failed to parse {}: {}", file_path.display(), e));
                error_count.fetch_add(1, Ordering::Relaxed);
            }
        }

        overall_pb.inc(1);
    });

    // C: read every file once, derive the loop and erased macros from the
    // tree's own #defines (never from a shipped list), then parse with them.
    // A file that is not valid UTF-8 is parsed from a lossy decode, which is
    // not its bytes: such files get no definition hashes.
    let (c_sources, c_exact): (Vec<(String, String)>, Vec<bool>) = c_paths
        .par_iter()
        .map(|path| {
            let bytes = fs::read(path).unwrap_or_default();
            let exact = std::str::from_utf8(&bytes).is_ok();
            let raw = String::from_utf8_lossy(&bytes).into_owned();
            let rel = path.strip_prefix(&git_root).unwrap_or(path).to_string_lossy().replace('\\', "/");
            ((rel, raw), exact)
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
            overall_pb.inc(1);
            f
        })
        .collect();
    c_files.sort_by(|a, b| a.path.cmp(&b.path));

    overall_pb.finish("Parsing complete");
    crate::report::blank();

    let mut nodes = Arc::try_unwrap(all_nodes)
        .unwrap()
        .into_inner()
        .unwrap();
    // Parallel collection order is arbitrary; sort so output does not depend on it.
    nodes.sort_by(|a, b| a.0.cmp(&b.0));

    let parsed_count = success_count.load(Ordering::Relaxed);
    let errors = error_count.load(Ordering::Relaxed);

    // Every file this build reads, and every file it passes over by extension.
    let md_files = if config.extract_docs { discover_markdown_files(&git_root)? } else { Vec::new() };
    // Go: what an import path means comes from the repository's go.mod files,
    // so they are inputs of the build like the sources.
    let go_mod_paths: Vec<std::path::PathBuf> = if files.iter().any(|f| f.extension().is_some_and(|x| x == "go")) {
        walk_files(&git_root).into_iter().filter(|p| p.file_name().is_some_and(|n| n == "go.mod")).collect()
    } else {
        Vec::new()
    };
    let go_modules = complexity::go_calls::GoModules::new(
        go_mod_paths
            .iter()
            .filter_map(|p| {
                let rel = p.strip_prefix(&git_root).unwrap_or(p).to_string_lossy().replace('\\', "/");
                let dir = rel.rsplit_once('/').map_or("", |(d, _)| d).to_string();
                complexity::go_calls::GoModules::from_go_mod(&dir, &fs::read_to_string(p).ok()?)
            })
            .collect(),
    );
    // JavaScript and TypeScript: a bare import names a package the repository
    // holds through its package.json, so those are inputs too.
    let package_json_paths: Vec<std::path::PathBuf> = if files.iter().any(|f| {
        f.extension().and_then(|x| x.to_str()).is_some_and(|x| matches!(x, "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts"))
    }) {
        walk_files(&git_root).into_iter().filter(|p| p.file_name().is_some_and(|n| n == "package.json")).collect()
    } else {
        Vec::new()
    };
    let js_packages: Vec<complexity::js_calls::JsPackage> = {
        let mut v: Vec<complexity::js_calls::JsPackage> = package_json_paths
            .iter()
            .filter_map(|p| {
                let rel = p.strip_prefix(&git_root).unwrap_or(p).to_string_lossy().replace('\\', "/");
                let dir = rel.rsplit_once('/').map_or("", |(d, _)| d).to_string();
                complexity::js_calls::JsPackage::from_json(&dir, &fs::read_to_string(p).ok()?)
            })
            .collect();
        // Two packages of one name are no name to import by.
        let names: Vec<String> = v.iter().map(|p| p.name.clone()).collect();
        v.retain(|p| names.iter().filter(|n| **n == p.name).count() == 1);
        v
    };
    // Rust: a crate's name and roots come from its Cargo.toml, so those are inputs too.
    let rust_rel: Vec<String> = files
        .iter()
        .filter(|f| f.extension().is_some_and(|x| x == "rs"))
        .map(|p| p.strip_prefix(&git_root).unwrap_or(p).to_string_lossy().replace('\\', "/"))
        .collect();
    let cargo_toml_paths: Vec<std::path::PathBuf> = if rust_rel.is_empty() {
        Vec::new()
    } else {
        walk_files(&git_root).into_iter().filter(|p| p.file_name().is_some_and(|n| n == "Cargo.toml")).collect()
    };
    let rs_crates: Vec<complexity::rs_calls::RsCrate> = cargo_toml_paths
        .iter()
        .filter_map(|p| {
            let rel = p.strip_prefix(&git_root).unwrap_or(p).to_string_lossy().replace('\\', "/");
            let dir = rel.rsplit_once('/').map_or("", |(d, _)| d).to_string();
            complexity::rs_calls::RsCrate::from_cargo_toml(&dir, &fs::read_to_string(p).ok()?, &rust_rel)
        })
        .collect();
    let read_inputs: Vec<std::path::PathBuf> = files
        .iter()
        .chain(&c_paths)
        .chain(&md_files)
        .chain(&go_mod_paths)
        .chain(&package_json_paths)
        .chain(&cargo_toml_paths)
        .cloned()
        .collect();
    let inputs_manifest_text = inputs_manifest(&git_root, &read_inputs)?;
    let read_extensions: std::collections::HashSet<&str> =
        target_languages.iter().flat_map(|l| l.extensions()).copied().collect();
    let mut unparsed = unparsed_by_extension(&git_root, |ext| {
        read_extensions.contains(ext) || (config.extract_docs && ext.eq_ignore_ascii_case("md"))
    });
    if !cpp_headers.is_empty() {
        unparsed.insert(".h (c++)".to_string(), cpp_headers.len());
    }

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

    let project_name = project_name(&git_root, config.project.as_deref());
    let project_id = project_name.as_str();
    info(&format!("Project: {}", project_id));

    let builder = GraphBuilder::new(project_id);

    // Flatten all nodes (clone to retain `nodes` for docs extraction)
    let all_ast_nodes: Vec<AstNode> = nodes.iter()
        .flat_map(|(_, n)| n.clone())
        .collect();

    let mut triples = builder.build_from_ast(&all_ast_nodes)?;

    let parse_ms = parse_started.elapsed().as_millis() as u64;
    crate::journal::end("parse");
    let tier_a_started = std::time::Instant::now();
    crate::journal::begin("tier a");
    // Tier A for the line-parsed languages: a tree-sitter scan of each file,
    // attached to its declarations by the line of each function's name.
    let scanned: Vec<(String, complexity::scan::ScanOut, complexity::Grammar)> = files
        .par_iter()
        .filter_map(|path| {
            let rel = path.strip_prefix(&git_root).unwrap_or(path).to_string_lossy().replace('\\', "/");
            let grammar = complexity::Grammar::for_path(&rel).filter(|g| *g != complexity::Grammar::C)?;
            let bytes = fs::read(path).ok()?;
            let scan = complexity::scan::scan_file_full(&rel, &bytes, grammar);
            Some((rel, scan, grammar))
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
    let tier_b_started = std::time::Instant::now();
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

    // Save outputs
    info("Saving outputs...");
    crate::journal::begin("write graph");
    let data_path = ontosys_path.join("data");

    // The definitions docs.json links comments to, read before redaction
    // so each file is found under the path it was read from.
    let graph_entities = if config.extract_docs { GraphEntities::from_triples(&triples) } else { GraphEntities::default() };
    if config.redact_emails {
        triples = redact_triples(triples);
    }

    // A graph a strict loader would refuse is not written at all.
    let nt_text = triples.to_ntriples();
    require_strict(&nt_text)?;

    // Save as Turtle
    let turtle_path = data_path.join("graph.ttl");
    fs::write(&turtle_path, triples.to_turtle())?;
    crate::report::line(&format!("  → graph.ttl ({} bytes)", fs::metadata(&turtle_path)?.len()));

    // Save as N-Triples
    let nt_path = data_path.join("graph.nt");
    fs::write(&nt_path, &nt_text)?;
    crate::report::line(&format!("  → graph.nt ({} bytes)", fs::metadata(&nt_path)?.len()));
    let graph_sha256 = sha256_hex(nt_text.as_bytes());
    crate::journal::end("write graph");
    crate::journal::begin("complexity");

    // complexity.nt: facts that change when *other* code changes (links,
    // call graph, estimates), kept apart so graph.nt's sha stays about the code.
    // Cost catalog: the shipped one plus this repository's own overlay.
    // The overlay and the claims are inputs of this build: their hashes go
    // into build-meta, so a change to either is told apart from a tool change.
    let mut catalog = complexity::catalog::shipped();
    let mut overlay_sha256 = None;
    if let Ok(overlay) = fs::read_to_string(ontosys_path.join("cost-catalog.ttl")) {
        overlay_sha256 = Some(sha256_hex(overlay.as_bytes()));
        catalog = catalog
            .with_repository_overlay(&overlay)
            .map_err(|e| anyhow::anyhow!(".ontosys/cost-catalog.ttl: {e}"))?;
    }
    let (tier_b, call_cycles) = complexity::tier_b::tier_b(&model);
    let tier_b_ms = tier_b_started.elapsed().as_millis() as u64;
    let call_edges: usize = model.fns.iter().flat_map(|f| &f.defs).map(|d| d.targets.len()).sum();
    let tier_c_started = std::time::Instant::now();
    let mut loops_by_class: std::collections::BTreeMap<complexity::loops::BoundClass, usize> = std::collections::BTreeMap::new();
    for f in &model.fns {
        for d in &f.defs {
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
        .map(|f| f.defs.iter().flat_map(|d| complexity::findings::findings(d, &d.evidence, &catalog, f.grammar, &f.name)).collect())
        .collect();
    complexity::rdf::tier_c_triples(&model, &estimates, &findings, &catalog.version, &mut complexity_triples);
    let tier_c_ms = tier_c_started.elapsed().as_millis() as u64;
    // Tier D: claims this repository keeps about its functions.
    let claims_path = ontosys_path.join("claims").join("complexity.ttl");
    let mut claims_sha256 = None;
    let claims = match fs::read_to_string(&claims_path) {
        Ok(ttl) => {
            claims_sha256 = Some(sha256_hex(ttl.as_bytes()));
            complexity::claims::parse_claims(&ttl).map_err(|e| anyhow::anyhow!(".ontosys/claims/complexity.ttl: {e}"))?
        }
        Err(_) => Vec::new(),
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
    if config.redact_emails {
        complexity_triples = redact_triples(complexity_triples);
    }
    let complexity_nt = data_path.join("complexity.nt");
    let complexity_sha256 = complexity::output::write_complexity(&complexity_nt, complexity_triples)?;
    crate::report::line(&format!("  → complexity.nt ({} bytes)", fs::metadata(&complexity_nt)?.len()));
    crate::journal::end("complexity");

    // `sha256sum -c .ontosys/data/inputs.sha256` from the repository root names
    // every input that changed since this build.
    fs::write(data_path.join("inputs.sha256"), &inputs_manifest_text)?;
    crate::report::line(&format!("  → inputs.sha256 ({} files)", inputs_manifest_text.lines().count()));

    // Save as JSON-LD (for visualization). The browser view cannot usefully
    // render millions of edges, so very large graphs skip it rather than ship a
    // file nobody can open; a stale one from an earlier build is removed.
    let json_path = data_path.join("graph.json");
    if triples.len() <= MAX_VIZ_TRIPLES {
        let jsonld = triples_to_jsonld(&triples, project_id);
        fs::write(&json_path, serde_json::to_string_pretty(&jsonld)?)?;
        crate::report::line(&format!("  → graph.json ({} bytes)", fs::metadata(&json_path)?.len()));
    } else {
        let _ = fs::remove_file(&json_path);
        crate::report::line(&format!("  → graph.json skipped ({} triples > {} visualization limit)", triples.len(), MAX_VIZ_TRIPLES));
    }

    // Extract docs metadata if enabled
    let extract_docs = config.extract_docs;
    let mut docs_extracted_fields: (Option<bool>, Option<usize>, Option<usize>, Option<usize>) =
        (None, None, None, None);

    if extract_docs {
        info("Extracting documentation metadata...");
        crate::journal::begin("docs");

        let mut docs_builder = DocsBuilder::new();

        // Extract comments from all parsed source files
        for (file_path, _) in &nodes {
            let relative_path = file_path.strip_prefix(&git_root)
                .unwrap_or(file_path)
                .to_string_lossy()
                .to_string();

            let ext = file_path.extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");

            let language = match ext.to_lowercase().as_str() {
                "rs" => "rust",
                "py" => "python",
                "ts" | "tsx" => "typescript",
                "js" | "jsx" | "mjs" | "cjs" => "javascript",
                _ => continue,
            };

            if let Ok(source) = fs::read_to_string(file_path) {
                let file_comments = extract_comments(&source, language);
                docs_builder.add_source_file_from(&relative_path, file_comments, &graph_entities);
            }
        }

        // Parse the markdown files discovered with the other inputs
        for md_path in &md_files {
            if let Ok(source) = fs::read_to_string(md_path) {
                let relative_path = md_path.strip_prefix(&git_root)
                    .unwrap_or(md_path)
                    .to_string_lossy()
                    .to_string();
                let md = parse_markdown(&source);
                docs_builder.add_markdown_file(&relative_path, md);
            }
        }

        let docs_metadata = docs_builder.build();

        // Save docs.json
        let docs_path = data_path.join("docs.json");
        let mut docs_json = serde_json::to_value(&docs_metadata)?;
        if config.redact_emails {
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

    // Save build metadata
    let (ontosys_commit, ontosys_dirty) = tool_commit();
    // The build as a node of its own: only what the inputs decide.
    let build_facts = crate::graph::build_node::BuildFacts {
        commit: git_head.clone(),
        working_tree_dirty: git_dirty,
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
        redact_emails: config.redact_emails,
    };
    complexity::output::write_canonical(&data_path.join("build.nt"), build_facts.to_triples(project_id))?;
    // Whether the three are one connected whole: every node reaches the project.
    crate::journal::begin("closure");
    let complexity_text = fs::read_to_string(&complexity_nt)?;
    let build_text = fs::read_to_string(data_path.join("build.nt"))?;
    let closure = ClosureMeta::from(crate::closure::check(&[&nt_text, &complexity_text, &build_text]));
    crate::journal::end("closure");
    if closure.island_nodes > 0 {
        warn(&format!("{} nodes are not connected to the project (build-meta.json: closure)", closure.island_nodes));
    }
    // The commit's narratives, beside the graph; a build that reads none
    // leaves none from an earlier build, which would describe another graph.
    let narratives_path = data_path.join("narratives.jsonl");
    let context_path = data_path.join("narratives.context.jsonld");
    let mut narratives = None;
    if options.narratives {
        crate::journal::begin("narratives");
        let build_iri = build_facts.iri(project_id);
        let input = crate::narratives::Input {
            repo: &git_root,
            project_id,
            build_iri: build_iri.as_str(),
            languages: &target_languages,
            graph_nt: &nt_text,
            complexity_nt: &complexity_text,
            build_nt: &build_text,
            redact_emails: config.redact_emails,
            c_macros: Some(&macro_lists),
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
    let metadata = BuildMetadata {
        phases_ms,
        slowest_functions,
        ontosys_version: env!("CARGO_PKG_VERSION"),
        ontosys_commit,
        ontosys_dirty,
        redact_emails: config.redact_emails,
        timestamp: jiff::Timestamp::now().display_with_offset(jiff::tz::Offset::UTC).to_string(),
        git_head,
        git_dirty,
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
        docs_extracted: docs_extracted_fields.0,
        doc_comments_count: docs_extracted_fields.1,
        regular_comments_count: docs_extracted_fields.2,
        todo_count: docs_extracted_fields.3,
        narratives: narratives.map(|out| out.meta),
        narratives_sha256,
    };
    fs::write(
        data_path.join("build-meta.json"),
        serde_json::to_string_pretty(&metadata)?
    )?;
    // The vocabulary every term in this build's output is declared in: the
    // language-neutral terms, C's, the structure terms of the rest, and the
    // narratives' terms.
    for (file, text) in crate::ontology::ONTOLOGY_FILES {
        fs::write(data_path.join(file), text)?;
    }
    // The C parse input in full: which macros the tree's own #defines made
    // loop headers or erased (mostly include guards, hence not in build-meta).
    let prepass_path = data_path.join("prepass.json");
    if c_files.is_empty() {
        let _ = fs::remove_file(&prepass_path);
    } else {
        fs::write(
            &prepass_path,
            serde_json::to_string_pretty(&serde_json::json!({
                "loop_macros": macro_lists.loop_macros,
                "short_loop_macros": macro_lists.short_loop_macros,
                "erased_macros": macro_lists.erased,
            }))?,
        )?;
    }

    crate::report::blank();
    crate::journal::line("build complete");
    success("Build complete!");
    crate::report::blank();

    Ok(())
}

fn discover_files(
    root: &Path,
    languages: &[Language],
    exclude_patterns: &[String],
) -> anyhow::Result<Vec<std::path::PathBuf>> {
    let _ = exclude_patterns; // TODO: config exclude patterns are not applied yet
    let extensions: std::collections::HashSet<&str> = languages
        .iter()
        .flat_map(|l| l.extensions())
        .copied()
        .collect();
    Ok(walk_sources(root, |ext| extensions.contains(ext)))
}

fn discover_markdown_files(root: &Path) -> anyhow::Result<Vec<std::path::PathBuf>> {
    Ok(walk_sources(root, |ext| ext.eq_ignore_ascii_case("md")))
}

/// Files under `root` whose extension `keep` accepts. The repository boundary
/// is git's: `.gitignore`, `.git/info/exclude` and the global excludes apply
/// (a virtualenv or build output is not part of the project); hidden but
/// tracked directories such as `.github/` are kept. Dependency and output
/// directories are skipped even where nothing ignores them.
fn walk_sources(root: &Path, keep: impl Fn(&str) -> bool) -> Vec<std::path::PathBuf> {
    walk_files(root)
        .into_iter()
        .filter(|p| p.extension().and_then(|x| x.to_str()).map_or(false, &keep))
        .collect()
}

/// The directory `go mod vendor` writes: named `vendor` and holding
/// `modules.txt`. Any other directory called `vendor` is the project's own.
fn is_go_vendor_dir(path: &Path) -> bool {
    path.file_name().is_some_and(|n| n == "vendor") && path.join("modules.txt").is_file()
}

/// Every file inside the repository boundary (see `walk_sources`), sorted.
fn walk_files(root: &Path) -> Vec<std::path::PathBuf> {
    const SKIP_DIRS: &[&str] = &["node_modules", "target", "__pycache__", "venv", ".venv", "dist", "build", ".git", ".ontosys"];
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

/// `sha256sum` lines (`<hex>  <repo-relative path>`) for `files`, sorted by
/// path. A file that cannot be read fails the build rather than being left
/// out of the record of what was read.
fn inputs_manifest(root: &Path, files: &[std::path::PathBuf]) -> anyhow::Result<String> {
    let mut lines = files
        .iter()
        .map(|p| {
            let rel = p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/");
            let bytes = fs::read(p).map_err(|e| anyhow::anyhow!("cannot read input {}: {}", rel, e))?;
            Ok((rel, sha256_hex(&bytes)))
        })
        .collect::<anyhow::Result<Vec<(String, String)>>>()?;
    lines.sort();
    lines.dedup();
    Ok(lines.into_iter().map(|(rel, hex)| format!("{}  {}\n", hex, rel)).collect())
}

/// The `.h` files among `c_paths` that are C++ (see `lang_c::headers`): read
/// from every C, cgo, C++, CUDA and HIP source of the tree and what it includes.
fn cpp_header_paths(root: &Path, c_paths: &[std::path::PathBuf]) -> std::collections::HashSet<std::path::PathBuf> {
    use crate::lang_c::headers::{cpp_headers, includes, Includer, CPP_EXTENSIONS};
    let rel = |p: &Path| p.strip_prefix(root).unwrap_or(p).to_string_lossy().replace('\\', "/");
    let is_h = |p: &Path| p.extension().is_some_and(|e| e == "h");
    let headers: std::collections::BTreeSet<String> = c_paths.iter().filter(|p| is_h(p)).map(|p| rel(p)).collect();
    if headers.is_empty() {
        return Default::default();
    }
    let mut files = Vec::new();
    for p in walk_files(root) {
        let ext = p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).unwrap_or_default();
        let kind = match ext.as_str() {
            "c" | "go" => Includer::C,
            "h" => Includer::Header,
            e if CPP_EXTENSIONS.contains(&e) => Includer::Cpp,
            _ => continue,
        };
        let Ok(bytes) = fs::read(&p) else { continue };
        let text = String::from_utf8_lossy(&bytes);
        // Only a Go file with a cgo preamble includes C.
        if ext == "go" && !text.contains("import \"C\"") {
            continue;
        }
        files.push((rel(&p), kind, includes(&text, ext == "go")));
    }
    let cpp = cpp_headers(&files, &headers);
    c_paths.iter().filter(|p| cpp.contains(&rel(p))).cloned().collect()
}

/// Files inside the repository boundary that the build does not read, counted
/// by lower-cased extension (`(none)` for files without one).
fn unparsed_by_extension(root: &Path, reads: impl Fn(&str) -> bool) -> std::collections::BTreeMap<String, usize> {
    let mut counts = std::collections::BTreeMap::new();
    for path in walk_files(root) {
        let key = match path.extension().and_then(|e| e.to_str()) {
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

fn process_file(
    parser: &MultiLanguageParser,
    path: &Path,
    root: &Path,
) -> anyhow::Result<Vec<AstNode>> {
    let source = fs::read_to_string(path)?;
    // Locations are recorded relative to the repository, so they are the same
    // in every checkout and do not leak where it lives.
    let relative_path = path.strip_prefix(root).unwrap_or(path);
    parser.parse_file(relative_path, &source).map_err(|e| anyhow::anyhow!("{}", e))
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
    use crate::ontology::redact::emails;
    use crate::ontology::{Literal, Term};
    triples
        .into_iter()
        .map(|mut t| {
            if let Term::Literal(l) = &mut t.object {
                *l = match std::mem::replace(l, Literal::string("")) {
                    Literal::String(v) => Literal::String(emails(&v)),
                    Literal::LangString { value, lang } => Literal::LangString { value: emails(&value), lang },
                    Literal::Typed { value, datatype } => Literal::Typed { value: emails(&value), datatype },
                };
            }
            t
        })
        .collect()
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
        let rel = |v: Vec<std::path::PathBuf>| -> Vec<String> {
            let mut v: Vec<String> = v.iter().map(|p| p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/")).collect();
            v.sort();
            v
        };
        assert_eq!(rel(discover_files(root, &[Language::Python], &[]).unwrap()), vec![".github/scripts/ci.py", "src/app.py"]);
        assert_eq!(rel(discover_markdown_files(root).unwrap()), vec!["README.md"]);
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
        let mut got: Vec<String> = discover_files(root, &[Language::Go, Language::Python], &[])
            .unwrap()
            .iter()
            .map(|p| p.strip_prefix(root).unwrap().to_string_lossy().replace('\\', "/"))
            .collect();
        got.sort();
        assert_eq!(
            got,
            vec!["legacy/vendor/lib.py", "main.go", "sub/own.go", "third_party/vendor/own.go"]
        );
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
        let manifest = inputs_manifest(root, &[root.join("b/x.py"), root.join("a.py")]).unwrap();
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
        let counts = unparsed_by_extension(root, |ext| ext == "py");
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
