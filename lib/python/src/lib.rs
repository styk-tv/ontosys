//! Python bindings for ontosys: each call is carried into the library, which does the work. Built by maturin into
//! the module `ontosys._ontosys`; the package `ontosys` offers it to Python.

use ontosys::commands::build::{from_files, FilesOptions};
use ontosys::commands::hdt::{self, Opened};
use ontosys::commands::store::Loaded;
use ontosys::report::{Level, Sink};
use pyo3::exceptions::PyValueError;
use pyo3::prelude::*;
use pyo3::types::PyBytes;

/// The library's refusal, as Python's.
fn refused(e: anyhow::Error) -> PyErr {
    PyValueError::new_err(e.to_string())
}

/// Build the graph of a repository's files held in memory, `files` being `(path, bytes)` pairs with each path from
/// the root, and give the build's files as `(name, bytes)` pairs: `graph.nt`, `complexity.nt` and `build.nt`, the
/// bytes `ontosys build` writes for the same files. An option left out takes the library's default.
#[pyfunction]
#[pyo3(signature = (files, project = None, languages = None, extract_docs = None, redact_emails = None, commit = None, dirty = None))]
#[allow(clippy::too_many_arguments)]
fn build<'py>(
    py: Python<'py>,
    files: Vec<(String, Vec<u8>)>,
    project: Option<String>,
    languages: Option<Vec<String>>,
    extract_docs: Option<bool>,
    redact_emails: Option<bool>,
    commit: Option<String>,
    dirty: Option<bool>,
) -> PyResult<Vec<(&'static str, Bound<'py, PyBytes>)>> {
    let mut options = FilesOptions::default();
    if let Some(project) = project {
        options.project = project;
    }
    options.languages = languages;
    if let Some(extract_docs) = extract_docs {
        options.extract_docs = extract_docs;
    }
    if let Some(redact_emails) = redact_emails {
        options.redact_emails = redact_emails;
    }
    options.commit = commit;
    options.dirty = dirty;
    let out = py
        .detach(|| {
            let named: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
            from_files(&named, &options)
        })
        .map_err(refused)?;
    Ok(out.files().into_iter().map(|(name, text)| (name, PyBytes::new(py, text.as_bytes()))).collect())
}

/// The answer to a read-only SPARQL query over a build's files, as JSON text: `kind` (select, ask or graph), then
/// `vars` and `rows` (each IRI with its label) and `truncated`, or `boolean`. `files` is `(name, bytes)` pairs:
/// `graph.nt` and any of `complexity.nt`, `build.nt` and `narratives.jsonl`. Rows are capped at `limit` when it is
/// given.
#[pyfunction]
#[pyo3(signature = (files, sparql, limit = None))]
fn query(py: Python<'_>, files: Vec<(String, Vec<u8>)>, sparql: &str, limit: Option<usize>) -> PyResult<String> {
    py.detach(|| answer(&loaded(&files)?, sparql, limit)).map_err(refused)
}

/// A build's files loaded once into a store this value holds: it answers each question as `query` does, without
/// loading the files again. Its memory is given back when it is collected.
#[pyclass(frozen, module = "ontosys._ontosys", name = "Loaded")]
struct LoadedBuild(Loaded);

#[pymethods]
impl LoadedBuild {
    /// The answer to a read-only SPARQL query over the build, as `query` gives it.
    #[pyo3(signature = (sparql, limit = None))]
    fn query(&self, py: Python<'_>, sparql: &str, limit: Option<usize>) -> PyResult<String> {
        py.detach(|| answer(&self.0, sparql, limit)).map_err(refused)
    }
}

/// Load a build's files once, `files` as `query` takes them, to answer many questions.
#[pyfunction]
fn load(py: Python<'_>, files: Vec<(String, Vec<u8>)>) -> PyResult<LoadedBuild> {
    py.detach(|| loaded(&files)).map(LoadedBuild).map_err(refused)
}

/// The HDT bytes of a build's files, `files` as `query` takes them: every triple the build holds, the same triples in
/// any order giving the same bytes, the bytes `ontosys export --format hdt` writes.
#[pyfunction]
fn to_hdt<'py>(py: Python<'py>, files: Vec<(String, Vec<u8>)>) -> PyResult<Bound<'py, PyBytes>> {
    let out = py
        .detach(|| {
            let named: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
            hdt::write(&named)
        })
        .map_err(refused)?;
    Ok(PyBytes::new(py, &out))
}

/// A build's HDT file opened into memory this value holds: it answers each question as the build's files loaded do.
/// Its memory is given back when it is collected.
#[pyclass(frozen, module = "ontosys._ontosys", name = "OpenedHdt")]
struct OpenedHdt(Opened);

#[pymethods]
impl OpenedHdt {
    /// The answer to a read-only SPARQL query over the build, as `query` gives it.
    #[pyo3(signature = (sparql, limit = None))]
    fn query(&self, py: Python<'_>, sparql: &str, limit: Option<usize>) -> PyResult<String> {
        py.detach(|| Ok(self.0.answer(sparql, limit.unwrap_or(usize::MAX))?.to_string())).map_err(refused)
    }
}

/// Open a build's HDT file, given as its bytes, to answer many questions.
#[pyfunction]
fn load_hdt(py: Python<'_>, data: &[u8]) -> PyResult<OpenedHdt> {
    py.detach(|| Opened::from_bytes(data)).map(OpenedHdt).map_err(refused)
}

/// A build's files, `(name, bytes)` pairs, loaded into a store.
fn loaded(files: &[(String, Vec<u8>)]) -> anyhow::Result<Loaded> {
    let named: Vec<(&str, &[u8])> = files.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    Loaded::from_bytes(&named)
}

/// The answer to a read-only SPARQL query over `loaded`, as JSON text, its rows capped at `limit` when it is given.
fn answer(loaded: &Loaded, sparql: &str, limit: Option<usize>) -> anyhow::Result<String> {
    Ok(loaded.answer(sparql, limit.unwrap_or(usize::MAX))?.to_string())
}

/// Where the library's progress lines go from Python: nowhere. A call answers with its value or its refusal, and
/// writes nothing to the caller's stdout or stderr.
struct Silent;

impl Sink for Silent {
    fn message(&self, _level: Level, _text: &str) {}
}

#[pymodule]
fn _ontosys(m: &Bound<'_, PyModule>) -> PyResult<()> {
    ontosys::report::set_sink(Box::new(Silent));
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;
    m.add_function(wrap_pyfunction!(build, m)?)?;
    m.add_function(wrap_pyfunction!(query, m)?)?;
    m.add_function(wrap_pyfunction!(load, m)?)?;
    m.add_class::<LoadedBuild>()?;
    m.add_function(wrap_pyfunction!(to_hdt, m)?)?;
    m.add_function(wrap_pyfunction!(load_hdt, m)?)?;
    m.add_class::<OpenedHdt>()?;
    Ok(())
}
