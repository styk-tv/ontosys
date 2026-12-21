//! JavaScript bindings for ontosys: each call is carried into the library, which does the work. Built for
//! wasm32-unknown-unknown by wasm-pack; `js/web.js` and `js/node.js` load it and offer it to JavaScript.

use ontosys::commands::build::{from_files, FilesOptions};
use ontosys::commands::hdt::Opened;
use ontosys::commands::store::Loaded;
use wasm_bindgen::prelude::*;

/// The version of ontosys these bindings carry: the crate's, the npm package's and the release tag's.
#[wasm_bindgen]
pub fn version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

/// The answer to a read-only SPARQL query over a build's files, as JSON text: `kind` (select, ask or graph), then
/// `vars` and `rows` (each IRI with its label) and `truncated`, or `boolean`. `files` is an array of
/// `[name, bytes]` pairs: `graph.nt` and any of `complexity.nt`, `build.nt` and `narratives.jsonl`. Rows are capped
/// at `limit` when it is given.
#[wasm_bindgen]
pub fn query(files: js_sys::Array, sparql: &str, limit: Option<u32>) -> Result<String, JsError> {
    answer(&loaded(files)?, sparql, limit)
}

/// A build's files loaded once into a store this value holds in the module's memory: it answers each question as
/// [`query`] does, without loading the files again. `free()` gives its memory back.
#[wasm_bindgen(js_name = Loaded)]
pub struct LoadedBuild(Loaded);

/// Load a build's files once, `files` as [`query`] takes them, to answer many questions.
#[wasm_bindgen]
pub fn load(files: js_sys::Array) -> Result<LoadedBuild, JsError> {
    Ok(LoadedBuild(loaded(files)?))
}

#[wasm_bindgen(js_class = Loaded)]
impl LoadedBuild {
    /// The answer to a read-only SPARQL query over the build, as [`query`] gives it.
    pub fn query(&self, sparql: &str, limit: Option<u32>) -> Result<String, JsError> {
        answer(&self.0, sparql, limit)
    }
}

/// A build's HDT file (`ontosys export --format hdt`) opened in the module's memory: it answers each question as
/// the build's files loaded do. `free()` gives its memory back.
#[wasm_bindgen]
pub struct OpenedHdt(Opened);

/// Open a build's HDT file, given as its bytes, to answer many questions.
#[wasm_bindgen(js_name = openHdt)]
pub fn open_hdt(bytes: &[u8]) -> Result<OpenedHdt, JsError> {
    Opened::from_bytes(bytes).map(OpenedHdt).map_err(|e| JsError::new(&e.to_string()))
}

#[wasm_bindgen]
impl OpenedHdt {
    /// The answer to a read-only SPARQL query over the build, as [`query`] gives it.
    pub fn query(&self, sparql: &str, limit: Option<u32>) -> Result<String, JsError> {
        let limit = limit.map_or(usize::MAX, |l| l as usize);
        let answer = self.0.answer(sparql, limit).map_err(|e| JsError::new(&e.to_string()))?;
        Ok(answer.to_string())
    }
}

/// A build's files, `[name, bytes]` pairs, loaded into a store.
fn loaded(files: js_sys::Array) -> Result<Loaded, JsError> {
    let owned = owned(files)?;
    let named: Vec<(&str, &[u8])> = owned.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    Loaded::from_bytes(&named).map_err(|e| JsError::new(&e.to_string()))
}

/// The answer to a read-only SPARQL query over `loaded`, as JSON text, its rows capped at `limit` when it is given.
fn answer(loaded: &Loaded, sparql: &str, limit: Option<u32>) -> Result<String, JsError> {
    let limit = limit.map_or(usize::MAX, |l| l as usize);
    let answer = loaded.answer(sparql, limit).map_err(|e| JsError::new(&e.to_string()))?;
    Ok(answer.to_string())
}

/// Build the graph of a repository's files held in memory, `files` being `[path, bytes]` pairs with each path from
/// the root, and give the build's files as `[name, bytes]` pairs: `graph.nt`, `complexity.nt` and `build.nt`, the
/// bytes `ontosys build` writes for the same files. An option left out takes the library's default; `languages` is
/// a comma-separated list of names.
#[wasm_bindgen]
pub fn build(
    files: js_sys::Array,
    project: Option<String>,
    languages: Option<String>,
    extract_docs: Option<bool>,
    redact_emails: Option<bool>,
    commit: Option<String>,
    dirty: Option<bool>,
) -> Result<js_sys::Array, JsError> {
    let owned = owned(files)?;
    let named: Vec<(&str, &[u8])> = owned.iter().map(|(n, b)| (n.as_str(), b.as_slice())).collect();
    let mut options = FilesOptions::default();
    if let Some(project) = project {
        options.project = project;
    }
    options.languages = languages.map(|l| l.split(',').map(|n| n.trim().to_string()).filter(|n| !n.is_empty()).collect());
    if let Some(extract_docs) = extract_docs {
        options.extract_docs = extract_docs;
    }
    if let Some(redact_emails) = redact_emails {
        options.redact_emails = redact_emails;
    }
    options.commit = commit;
    options.dirty = dirty;
    let out = from_files(&named, &options).map_err(|e| JsError::new(&e.to_string()))?;
    let built = js_sys::Array::new();
    for (name, text) in out.files() {
        built.push(&js_sys::Array::of2(&name.into(), &js_sys::Uint8Array::from(text.as_bytes())));
    }
    Ok(built)
}

/// `[name, bytes]` pairs, as Rust holds them.
fn owned(files: js_sys::Array) -> Result<Vec<(String, Vec<u8>)>, JsError> {
    let mut owned = Vec::new();
    for pair in files.iter() {
        let pair: js_sys::Array = pair.dyn_into().map_err(|_| JsError::new("each file is a [name, bytes] pair"))?;
        let name = pair.get(0).as_string().ok_or_else(|| JsError::new("a file's name is a string"))?;
        let bytes: js_sys::Uint8Array =
            pair.get(1).dyn_into().map_err(|_| JsError::new(&format!("{name}: its bytes are a Uint8Array")))?;
        owned.push((name, bytes.to_vec()));
    }
    Ok(owned)
}
