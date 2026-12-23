// The npm package from Node, installed from its packed tarball (lib/js/npm.sh): its version is the package's, and a
// build's files held in memory answer SPARQL with each IRI's label, refusing what is not a build; a build loaded once
// answers each question as `query` does, until it is freed.
import assert from "node:assert/strict";
import { createRequire } from "node:module";
import { test } from "node:test";
import { load, query, version } from "ontosys";

const LABEL = "http://www.w3.org/2000/01/rdf-schema#label";
const CALLS = "https://ontosys.io/ns/code#calls";
const DEPTH = "https://ontosys.io/ns/code#transitiveLoopDepth";
const INT = "http://www.w3.org/2001/XMLSchema#integer";

const graph = [
  `<http://e/f1> <${LABEL}> "one" .`,
  `<http://e/f2> <${CALLS}> <http://e/f1> .`,
  `<http://e/f2> <${LABEL}> "two" .`,
  "",
].join("\n");
const complexity = `<http://e/f1> <${DEPTH}> "2"^^<${INT}> .\n`;

test("the version is the package's", () => {
  assert.equal(version, createRequire(import.meta.url)("ontosys/package.json").version);
});

test("the package's homepage is the site, beside its repository and issues", () => {
  const meta = createRequire(import.meta.url)("ontosys/package.json");
  assert.equal(meta.homepage, "https://ontosys.io");
  assert.equal(meta.repository.url, "git+https://github.com/styk-tv/ontosys.git");
  assert.equal(meta.bugs, "https://github.com/styk-tv/ontosys/issues");
});

test("a select names its rows' IRIs by their labels, across the build's files", () => {
  const r = query({ "graph.nt": graph, "complexity.nt": complexity },
    `SELECT ?f ?d WHERE { ?f <${DEPTH}> ?d }`);
  assert.equal(r.kind, "select");
  assert.deepEqual(r.vars, ["f", "d"]);
  assert.equal(r.truncated, false);
  assert.equal(r.rows.length, 1);
  assert.deepEqual(r.rows[0].f, { type: "iri", value: "http://e/f1", label: "one", short: "http://e/f1" });
  assert.deepEqual(r.rows[0].d, { type: "literal", value: "2", datatype: INT, lang: null });
});

test("ask and construct answer too, and limit caps the rows", () => {
  const files = new Map([["graph.nt", new TextEncoder().encode(graph)]]);
  assert.deepEqual(query(files, `ASK { <http://e/f2> <${CALLS}> <http://e/f1> }`), { kind: "ask", boolean: true });
  const g = query(files, `CONSTRUCT { ?s <urn:named> ?l } WHERE { ?s <${LABEL}> ?l }`);
  assert.equal(g.kind, "graph");
  assert.equal(g.rows.length, 2);
  const capped = query(files, "SELECT * WHERE { ?s ?p ?o }", { limit: 1 });
  assert.equal(capped.rows.length, 1);
  assert.equal(capped.truncated, true);
});

test("a line that is not N-Triples is left out", () => {
  const r = query({ "graph.nt": graph + `<http://e/a b> <${LABEL}> "bad" .\n` }, `SELECT ?s WHERE { ?s <${LABEL}> ?l }`);
  assert.equal(r.rows.length, 2);
});

test("what is not a build's file, or a build without its graph, is refused by name", () => {
  assert.throws(() => query({ "graph.nt": graph, "docs.json": "{}" }, "ASK {}"),
    { message: "docs.json: not a file of a build (graph.nt, complexity.nt, build.nt, narratives.jsonl)" });
  assert.throws(() => query({ "complexity.nt": complexity }, "ASK {}"), { message: "graph.nt is missing" });
  assert.throws(() => query({ "graph.nt": 7 }, "ASK {}"), TypeError);
  assert.throws(() => query({ "graph.nt": graph }, "SELECT nonsense"), /^Error: syntax: /);
});

const QUESTIONS = [
  [`SELECT ?f ?d WHERE { ?f <${DEPTH}> ?d }`],
  [`ASK { <http://e/f2> <${CALLS}> <http://e/f1> }`],
  [`CONSTRUCT { ?s <urn:named> ?l } WHERE { ?s <${LABEL}> ?l }`],
  ["SELECT * WHERE { ?s ?p ?o }", { limit: 1 }],
];

test("a build loaded once answers each question as query does", () => {
  const files = { "graph.nt": graph, "complexity.nt": complexity };
  const loaded = load(files);
  for (const [sparql, options] of QUESTIONS) {
    assert.deepEqual(loaded.query(sparql, options), query(files, sparql, options), sparql);
    assert.deepEqual(loaded.query(sparql, options), query(files, sparql, options), `${sparql}, asked again`);
  }
  loaded.free();
});

test("a loaded build holds its own copy: bytes changed after load change no answer", () => {
  const bytes = new TextEncoder().encode(graph);
  const loaded = load({ "graph.nt": bytes });
  bytes.fill(32);
  assert.equal(loaded.query(`SELECT ?s WHERE { ?s <${LABEL}> ?l }`).rows.length, 2);
  loaded.free();
});

test("load refuses what query refuses; a freed build refuses every question", () => {
  assert.throws(() => load({ "graph.nt": graph, "docs.json": "{}" }),
    { message: "docs.json: not a file of a build (graph.nt, complexity.nt, build.nt, narratives.jsonl)" });
  assert.throws(() => load({ "complexity.nt": complexity }), { message: "graph.nt is missing" });
  assert.throws(() => load({ "graph.nt": 7 }), TypeError);
  const loaded = load({ "graph.nt": graph });
  assert.throws(() => loaded.query("SELECT nonsense"), /^Error: syntax: /);
  loaded.free();
  assert.throws(() => loaded.query("ASK {}"), { message: "this build was freed: load it again to ask it" });
  loaded.free();
});
