// What both entries offer, over the module the entry loaded. The wasm module takes [name, bytes] pairs and
// gives JSON text; these functions take what a JavaScript caller holds and give values.
import { query as queryText } from "../pkg/ontosys.js";

const encoder = new TextEncoder();

/** A build's files as [name, Uint8Array] pairs, from an object or a Map of names to bytes or text. */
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
