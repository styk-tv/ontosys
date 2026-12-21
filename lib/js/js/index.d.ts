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

/** A build's files loaded once: it answers each question as `query` does, without loading the files again. */
export interface LoadedBuild {
  /** Run a read-only SPARQL query over the build. `limit` caps the rows. */
  query(sparql: string, options?: { limit?: number }): Answer;
  /** Give the build's memory back at once; a freed build refuses every question. */
  free(): void;
}

/** Load a build's files once, to ask them many questions. Its memory is held until `free()`, or until it is collected. */
export function load(files: BuildFiles): LoadedBuild;

/**
 * Open a build's HDT file (`ontosys export --format hdt`): the same answers as the build's own files, opened without
 * parsing them. The bytes are copied in and held until `free()`, or until the build is collected.
 */
export function loadHdt(bytes: Uint8Array | ArrayBuffer): LoadedBuild;

/** A repository's files, by path from the root. */
export type SourceFiles =
  | Record<string, Uint8Array | ArrayBuffer | string>
  | Map<string, Uint8Array | ArrayBuffer | string>;

export type BuildOptions = {
  /** The project's name in every IRI (default "project"). */
  project?: string;
  /** The languages read: c, go, rust, python, typescript, javascript (default as `ontosys init` chooses). */
  languages?: string[];
  /** Count Markdown files among the inputs (default true). */
  extractDocs?: boolean;
  /** Replace every email address in literals with <email> (default true). */
  redactEmails?: boolean;
  /** The commit the files were taken from, and whether they differ from it. */
  commit?: string;
  dirty?: boolean;
};

/** Build the graph of a repository's files held in memory: the bytes `ontosys build` writes for the same files. */
export function build(
  files: SourceFiles,
  options?: BuildOptions,
): { "graph.nt": Uint8Array; "complexity.nt": Uint8Array; "build.nt": Uint8Array };
