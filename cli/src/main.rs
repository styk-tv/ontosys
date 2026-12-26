//! # OntoSys CLI
//!
//! Multi-language code knowledge graph system. This binary only reads its
//! arguments and calls the library (`ontosys::commands`); what each command
//! does, and what it reports, lives there.
//!
//! ## Usage
//!
//! ```bash
//! # Initialize in current repo (creates .ontosys/ folder)
//! ontosys init
//!
//! # Process all files and generate RDF
//! ontosys build
//!
//! # Start visualization server
//! ontosys serve
//!
//! # Query the graph
//! ontosys query "SELECT ?name WHERE { ?f a code:Function ; rdfs:label ?name }"
//! ```

mod term;

use clap::{Parser, Subcommand};
use ontosys::commands as cmd;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "ontosys")]
#[command(author = "Peter Styk")]
#[command(version = env!("CARGO_PKG_VERSION"))]
#[command(about = "Multi-language code knowledge graph system", long_about = None)]
#[command(propagate_version = true)]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    /// Path to repository (defaults to current directory)
    #[arg(short, long, global = true)]
    path: Option<PathBuf>,

    /// Verbose output
    #[arg(short, long, global = true)]
    verbose: bool,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize .ontosys/ folder in a git repository
    Init {
        /// Force re-initialization even if .ontosys exists
        #[arg(short, long)]
        force: bool,
    },

    /// Build/rebuild the knowledge graph from source files
    Build {
        /// Accepted so older scripts keep working; every build reads the
        /// whole repository.
        #[arg(short, long, hide = true)]
        incremental: bool,

        /// Languages to process (c, go, rust, python, typescript, javascript)
        #[arg(short, long, value_delimiter = ',')]
        languages: Option<Vec<String>>,

        /// Number of parallel workers
        #[arg(short, long, default_value = "4")]
        jobs: usize,

        /// Also read the commit's comments, docs and texts, checked against
        /// git and the graph, into narratives.jsonl beside the graph
        #[arg(long)]
        narratives: bool,

        /// Write the triples to disk as they are made and sort them there: the
        /// same graph.nt, complexity.nt and build.nt in far less memory (no
        /// graph.ttl, graph.json or docs.json)
        #[arg(long)]
        spill: bool,

        /// With --spill, the memory the build may hold, in MiB (default 85% of
        /// the container's or the machine's limit); over it, the build stops
        #[arg(long, value_name = "MIB", requires = "spill")]
        memory_budget: Option<u64>,
    },

    /// Show statistics about the knowledge graph
    Stats,

    /// Start the visualization web server
    #[cfg(feature = "web")]
    Serve {
        /// Port to listen on (`-p` is `--path`, in every command)
        #[arg(long, default_value = "3000")]
        port: u16,

        /// Open browser automatically
        #[arg(short, long)]
        open: bool,

        /// Also load another build (repository with .ontosys/, or a graph.nt)
        /// as the baseline, to explore the delta
        #[arg(short, long)]
        compare: Option<PathBuf>,

        /// Above this many triples, open on an overview (grounded structure, or
        /// a map of classes) instead of drawing the whole graph
        #[arg(long, default_value_t = ontosys_web::MAX_FULL_VIEW)]
        overview_above: usize,
    },

    /// Run a SPARQL query against the built graph
    Query {
        /// SPARQL query string
        query: String,

        /// Output format (json, table, csv)
        #[arg(short, long, default_value = "table")]
        format: String,
    },

    /// Export the graph to a file
    Export {
        /// Output file path
        output: PathBuf,

        /// Format (turtle, ntriples, jsonld, hdt)
        #[arg(short, long, default_value = "turtle")]
        format: String,
    },

    /// Watch for file changes and rebuild automatically
    Watch {
        /// Debounce time in milliseconds
        #[arg(short, long, default_value = "500")]
        debounce: u64,
    },

    /// Semantic diff of two builds (repository paths or graph.nt files)
    Diff {
        /// Old build: a repository with .ontosys/, or a graph.nt file
        old: PathBuf,

        /// New build: a repository with .ontosys/, or a graph.nt file
        new: PathBuf,

        /// Markdown report path (default: ontosys-diff-<old>-<new>.md)
        #[arg(short, long)]
        out: Option<PathBuf>,

        /// Also write the entity-level changes as JSON
        #[arg(long)]
        json: Option<PathBuf>,
    },

    /// What a change reaches: the callers of every function two builds differ in
    Impact {
        /// Old build: a repository with .ontosys/, or a graph.nt file
        old: PathBuf,

        /// New build: a repository with .ontosys/, or a graph.nt file
        new: PathBuf,

        /// How many calls away a caller may be
        #[arg(long, default_value_t = 3)]
        hops: usize,

        /// Most callers listed per changed function (nearest first)
        #[arg(long, default_value_t = 200)]
        max: usize,

        /// Add the commits behind each changed function's lines in the old
        /// build (git blame; subjects and bodies only, nobody named)
        #[arg(long)]
        history: bool,

        /// Most commits listed per function with --history
        #[arg(long, default_value_t = 5)]
        history_commits: usize,

        /// Add, for each changed function, which claims its doc comment makes
        /// the change breaks or fixes, and the documents that name it
        #[arg(long)]
        meaning: bool,

        /// Markdown report path (default: ontosys-impact-<old>-<new>.md)
        #[arg(short, long)]
        out: Option<PathBuf>,

        /// Also write the result as JSON
        #[arg(long)]
        json: Option<PathBuf>,
    },

    /// What doc comments say, checked against what the graph states
    Claims {
        /// Markdown report path (default: ontosys-claims.md)
        #[arg(short, long)]
        out: Option<PathBuf>,

        /// Also write every claim and its verdict as JSON
        #[arg(long)]
        json: Option<PathBuf>,

        /// List the confirmed, unknown and informational claims too
        #[arg(long)]
        all: bool,
    },

    /// Check a build's graph against SHACL shapes: conforms, violated, or
    /// unevaluated (never counted as a pass)
    Validate {
        /// N-Triples files to check (default: the build's graph.nt and complexity.nt)
        files: Vec<PathBuf>,

        /// Turtle shapes to check against, repeatable (default: the shapes ontosys ships)
        #[arg(long)]
        shapes: Vec<PathBuf>,

        /// Write the W3C validation report (N-Triples, also Turtle)
        #[arg(short, long)]
        out: Option<PathBuf>,

        /// Also write the report as JSON
        #[arg(long)]
        json: Option<PathBuf>,

        /// A severity whose results break conformance, repeatable, in place of
        /// SHACL 1.2's default set (sh:Violation, sh:Warning, sh:Info):
        /// `sh:Violation`, `Violation` or a full IRI
        #[arg(long, value_name = "SEVERITY")]
        disallow: Vec<String>,
    },

    /// Read every .ontosys/ under the roots into a private ledger, read-only;
    /// report progression
    Survey {
        /// Directories to search for repositories with a .ontosys/ folder
        roots: Vec<PathBuf>,

        /// How many directory levels below each root to search
        #[arg(long, default_value = "4")]
        depth: usize,

        /// Print progression from the ledger
        #[arg(long)]
        report: bool,

        /// Build this repository's HEAD in a temporary clone and record that
        #[arg(long)]
        rebuild: Option<PathBuf>,

        /// Ledger path (default: ~/.ontosys/survey/ledger.jsonl)
        #[arg(long)]
        ledger: Option<PathBuf>,
    },

    /// Clean the .ontosys folder
    Clean {
        /// Remove everything including configuration
        #[arg(long)]
        all: bool,
    },
}

fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();

    ontosys::report::set_verbose(cli.verbose);
    ontosys::report::set_sink(Box::new(term::Terminal::new()));

    // Determine repository path
    let repo_path = cli.path.unwrap_or_else(|| std::env::current_dir().unwrap());

    match cli.command {
        Commands::Init { force } => {
            cmd::init::run(&repo_path, force)?;
            explore_hint("  → Next: run 'ontosys serve' to explore the graph");
            Ok(())
        }
        Commands::Build { incremental: _, languages, jobs, narratives, spill, memory_budget } => {
            let mut options = cmd::build::BuildOptions::default();
            options.narratives = narratives;
            options.spill = spill;
            options.memory_budget_mb = memory_budget;
            cmd::build::run_with(&repo_path, languages, jobs, &options)?;
            explore_hint("  Run ontosys serve to visualize the graph");
            Ok(())
        }
        Commands::Stats => cmd::stats::run(&repo_path),
        #[cfg(feature = "web")]
        Commands::Serve { port, open, compare, overview_above } => {
            ontosys_web::run(&repo_path, port, open, compare, overview_above)
        }
        Commands::Query { query, format } => cmd::query::run(&repo_path, &query, &format),
        Commands::Export { output, format } => cmd::export::run(&repo_path, &output, &format),
        Commands::Watch { debounce } => cmd::watch::run(&repo_path, debounce),
        Commands::Diff { old, new, out, json } => cmd::diff::run(&old, &new, out, json),
        Commands::Impact { old, new, hops, max, history, history_commits, meaning, out, json } => {
            cmd::impact::run(&old, &new, hops, max, history.then_some(history_commits), meaning, out, json)
        }
        Commands::Claims { out, json, all } => cmd::meaning::run_claims(&repo_path, json, out, all),
        Commands::Validate { files, shapes, out, json, disallow } => cmd::validate::run(&repo_path, &shapes, &files, out, json, &disallow),
        Commands::Survey { roots, depth, report, rebuild, ledger } => {
            cmd::survey::run(roots, depth, report, rebuild, ledger)
        }
        Commands::Clean { all } => cmd::clean::run(&repo_path, all),
    }
}

/// After a build, how to look at it, when this binary has the explorer.
fn explore_hint(_text: &str) {
    #[cfg(feature = "web")]
    {
        ontosys::report::line(_text);
        ontosys::report::blank();
    }
}

#[cfg(test)]
mod tests {
    use super::Cli;
    use clap::CommandFactory;

    // clap checks a definition only in debug builds, when it is used: a clash
    // (one short flag on two arguments) panics there and is silent in release.
    #[test]
    fn the_command_line_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
