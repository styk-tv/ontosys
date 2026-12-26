//! # OntoSys - Code Knowledge Graph System
//!
//! A type-safe multi-language code knowledge graph system that extracts semantic
//! information from Git repositories using AST parsing, maps to formal ontologies
//! (BFO 2020 / CodeOntology), and stores in RDF format.
//!
//! ## Supported Languages
//!
//! - **Go** (.go)
//! - **Rust** (.rs)
//! - **Python** (.py)
//! - **TypeScript** (.ts, .tsx)
//! - **JavaScript** (.js, .jsx, .mjs, .cjs)
//! - **C** (.c, .h)
//!
//! ## Type-Level Safety Features
//!
//! This library demonstrates several advanced Rust patterns:
//!
//! - **Type-State Pattern**: Pipeline stages are encoded in types, preventing
//!   invalid transitions at compile time
//! - **Capability Tokens**: Zero-cost proofs that operations are authorized
//! - **Sealed Traits**: Closed hierarchies for ontology entities
//! - **Session Types**: Protocol-correct interactions with the graph store
//!
//! ## Architecture
//!
//! ```text
//! ┌─────────────┐     ┌──────────────┐     ┌─────────────┐     ┌──────────────┐
//! │ Git Repo    │────▶│ AST Parser   │────▶│ RDF Builder │────▶│ Graph Store  │
//! │ (Unchecked) │     │ (multi-lang) │     │ (ontology)  │     │ (validated)  │
//! └─────────────┘     └──────────────┘     └─────────────┘     └──────────────┘
//!       │                    │                    │                    │
//!       ▼                    ▼                    ▼                    ▼
//!   Pipeline::           Pipeline::          Pipeline::           Pipeline::
//!   Discovered           Parsed              Built                Ready
//! ```
//!
//! ## Commands
//!
//! Everything the `ontosys` command line does is here, in [`commands`]: the
//! command line only reads its arguments and calls these functions. What a
//! command reports while it runs goes through [`report`].

pub mod capabilities;
mod clock;
pub mod closure;
pub mod commands;
pub mod complexity;
pub mod graph;
pub mod journal;
pub mod lang_c;
/// How much memory a build may use, and how much the process holds.
pub mod memory;
/// Not yet a stable API: narratives are being built, and this module may change
/// in any release until 0.20.
#[doc(hidden)]
pub mod narratives;
pub mod ontology;
pub mod parser;
pub mod pipeline;
pub mod report;
/// SHACL shapes checked inside ontosys, on fastwsp.
pub mod shapes;

pub use capabilities::{CanParse, CanQuery, CanStore, CanValidate};
pub use graph::{CodeGraph, GraphBuilder};
pub use ontology::{CodeEntity, Iri, Namespace, Triple};
pub use parser::{AstNode, RustParser, PythonParser, TypeScriptParser, MultiLanguageParser};
pub use pipeline::{Pipeline, PipelineBuilder};

/// Re-export commonly used types
pub mod prelude {
    pub use crate::capabilities::*;
    pub use crate::graph::*;
    pub use crate::ontology::*;
    pub use crate::parser::*;
    pub use crate::pipeline::*;
    // Both modules define a Visibility; the prelude gives the parser's, which
    // AstNode carries. The other stays at ontology::Visibility.
    pub use crate::parser::Visibility;
}
