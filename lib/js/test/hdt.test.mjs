// A build as one HDT file (`ontosys export --format hdt`), opened from Node: it answers each question as the build's
// own files loaded do, and refuses what is not HDT. fixtures/build.hdt is written from fixtures/graph.nt and
// fixtures/complexity.nt, and a test of the command line keeps it the bytes the library writes.
import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { load, loadHdt } from "ontosys";

const at = (name) => readFileSync(new URL(`fixtures/${name}`, import.meta.url));
const files = { "graph.nt": at("graph.nt"), "complexity.nt": at("complexity.nt") };

const LABEL = "http://www.w3.org/2000/01/rdf-schema#label";
const COMMENT = "http://www.w3.org/2000/01/rdf-schema#comment";
const CALLS = "https://ontosys.io/ns/code#calls";
const DEPTH = "https://ontosys.io/ns/code#transitiveLoopDepth";
const LANG_STRING = "http://www.w3.org/1999/02/22-rdf-syntax-ns#langString";

const QUESTIONS = [
  "SELECT ?s ?p ?o WHERE { ?s ?p ?o } ORDER BY ?s ?p ?o",
  `SELECT ?f ?d WHERE { ?f <${DEPTH}> ?d }`,
  `SELECT ?c (LANG(?c) AS ?l) WHERE { ?f <${COMMENT}> ?c }`,
  `SELECT ?f WHERE { ?f <${CALLS}> <${CALLS}> }`,
  `SELECT ?p WHERE { <${CALLS}> ?p ?o }`,
  `ASK { <http://e/f2> <${CALLS}> <http://e/f1> }`,
  `ASK { <http://e/f1> <${CALLS}> <http://e/f2> }`,
  `CONSTRUCT { ?s <urn:named> ?l } WHERE { ?s <${LABEL}> ?l } ORDER BY ?l`,
  `SELECT ?f WHERE { ?f <${LABEL}> "two" }`,
  `SELECT ?f WHERE { ?f <${LABEL}> "nobody" }`,
];

test("an HDT file answers each question as the build it was written from", () => {
  const hdt = loadHdt(at("build.hdt"));
  const build = load(files);
  for (const q of QUESTIONS) assert.deepEqual(hdt.query(q), build.query(q), q);
  const quoted = hdt.query(`SELECT ?c WHERE { ?f <${COMMENT}> ?c }`);
  assert.deepEqual(quoted.rows, [{ c: { type: "literal", value: 'says "hi" \\ then\nleaves', datatype: LANG_STRING, lang: "en" } }]);
  const capped = hdt.query("SELECT * WHERE { ?s ?p ?o }", { limit: 2 });
  assert.equal(capped.rows.length, 2);
  assert.equal(capped.truncated, true);
  hdt.free();
  build.free();
});

test("an HDT file is taken as a Uint8Array or an ArrayBuffer, and held as its own copy", () => {
  const bytes = new Uint8Array(at("build.hdt"));
  const hdt = loadHdt(bytes.buffer);
  const before = hdt.query(QUESTIONS[0]);
  bytes.fill(0);
  assert.deepEqual(hdt.query(QUESTIONS[0]), before);
  assert.equal(before.rows.length, 6);
  hdt.free();
});

test("what is not HDT is refused; a freed file refuses every question", () => {
  assert.throws(() => loadHdt(new TextEncoder().encode("not an HDT file")), /^Error: not an HDT file: /);
  assert.throws(() => loadHdt(at("graph.nt")), /^Error: not an HDT file: /);
  assert.throws(() => loadHdt("$HDT"), { name: "TypeError", message: "give the HDT file's bytes (Uint8Array or ArrayBuffer)" });
  const hdt = loadHdt(at("build.hdt"));
  assert.throws(() => hdt.query("SELECT nonsense"), /^Error: syntax: /);
  hdt.free();
  assert.throws(() => hdt.query("ASK {}"), { message: "this build was freed: load it again to ask it" });
});
