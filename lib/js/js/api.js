// What both entries offer, over the module the entry loaded. The wasm module takes [name, bytes] pairs and
// gives pairs or JSON text; these functions take what a JavaScript caller holds and give values.
import { build as buildPairs, load as loadPairs, openHdt, query as queryText } from "../pkg/ontosys.js";

const encoder = new TextEncoder();

/** Files as [name, Uint8Array] pairs, from an object or a Map of names to bytes or text. */
function pairs(files) {
  const entries = files instanceof Map ? [...files.entries()] : Object.entries(files ?? {});
  return entries.map(([name, value]) => {
    if (typeof value === "string") return [name, encoder.encode(value)];
    if (value instanceof Uint8Array) return [name, value];
    if (value instanceof ArrayBuffer) return [name, new Uint8Array(value)];
    throw new TypeError(`${name}: give its bytes (Uint8Array or ArrayBuffer) or its text`);
  });
}

/**
 * Run a read-only SPARQL query over a build's files, held in memory: `graph.nt`, and any of `complexity.nt`,
 * `build.nt` and `narratives.jsonl`, as an object or a Map of names to bytes or text.
 * Gives `{ kind, vars, rows, truncated }` (select and graph) or `{ kind, boolean }` (ask); each IRI carries its
 * label. `limit` caps the rows.
 */
export function query(files, sparql, { limit } = {}) {
  return JSON.parse(queryText(pairs(files), sparql, limit));
}

/**
 * Load a build's files once, as `query` takes them, and give a build that answers many questions without loading
 * them again: its `query(sparql, { limit })` answers as `query` does. The build holds its store in the module's
 * memory until `free()` gives it back, or until the build is collected.
 */
export function load(files) {
  return new LoadedBuild(loadPairs(pairs(files)));
}

/**
 * Open a build's HDT file (`ontosys export --format hdt`), given as a Uint8Array or an ArrayBuffer, and give a build
 * that answers as `load` gives it: the same answers as the build's own files, opened without parsing them. The file
 * is copied into the module's memory, where it stays until `free()` or until the build is collected.
 */
export function loadHdt(bytes) {
  if (bytes instanceof ArrayBuffer) bytes = new Uint8Array(bytes);
  if (!(bytes instanceof Uint8Array)) throw new TypeError("give the HDT file's bytes (Uint8Array or ArrayBuffer)");
  return new LoadedBuild(openHdt(bytes));
}

class LoadedBuild {
  #held;

  constructor(held) {
    this.#held = held;
  }

  /** Run a read-only SPARQL query over the build; `limit` caps the rows. */
  query(sparql, { limit } = {}) {
    if (this.#held === null) throw new Error("this build was freed: load it again to ask it");
    return JSON.parse(this.#held.query(sparql, limit));
  }

  /** Gives the build's memory back at once; a freed build refuses every question. */
  free() {
    this.#held?.free();
    this.#held = null;
  }
}

/**
 * Build the graph of a repository's files held in memory, as an object or a Map of paths from the root to bytes or
 * text. Gives the build's files by name, as bytes: `graph.nt`, `complexity.nt` and `build.nt`, the bytes
 * `ontosys build` writes for the same files, ready for `query`.
 * Options: `project` (the name in every IRI, default "project"), `languages` (names, default as `ontosys init`
 * chooses), `extractDocs` and `redactEmails` (default true), `commit` and `dirty` (what git says of the files).
 */
export function build(files, { project, languages, extractDocs, redactEmails, commit, dirty } = {}) {
  return Object.fromEntries(buildPairs(pairs(files), project, languages?.join(","), extractDocs, redactEmails, commit, dirty));
}
