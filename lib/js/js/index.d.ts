/** The version of ontosys this package carries: the crate's, the package's and the release tag's. */
export const version: string;

/** A build's files, by name: `graph.nt`, and any of `complexity.nt`, `build.nt` and `narratives.jsonl`. */
export type BuildFiles =
  | Record<string, Uint8Array | ArrayBuffer | string>
  | Map<string, Uint8Array | ArrayBuffer | string>;

/** One term of an answer; an IRI carries its label (from the graph) and its short form. */
export type Term =
  | { type: "iri"; value: string; label: string | null; short: string }
  | { type: "literal"; value: string; datatype: string; lang: string | null }
  | { type: "bnode"; value: string };

export type Answer =
  | { kind: "select"; vars: string[]; rows: Record<string, Term>[]; truncated: boolean }
  | { kind: "graph"; vars: ["s", "p", "o"]; rows: { s: Term; p: Term; o: Term }[]; truncated: boolean }
  | { kind: "ask"; boolean: boolean };

/** Run a read-only SPARQL query over a build's files, held in memory. `limit` caps the rows. */
export function query(files: BuildFiles, sparql: string, options?: { limit?: number }): Answer;
