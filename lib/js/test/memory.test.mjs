// The WebAssembly's memory, read from the package's own instance: loading a small build to ask it a question takes a
// few MiB, never room for a million triples. A module's memory grows and never shrinks, so what one call reserves the
// page keeps. Each file is its own process, so each measures a fresh instance (memory-build.test.mjs builds first).
import assert from "node:assert/strict";
import { test } from "node:test";
import { query } from "ontosys";
import init from "../node_modules/ontosys/pkg/ontosys.js";

const wasm = await init();
const MiB = 1 << 20;
const grown = (before) => (wasm.memory.buffer.byteLength - before) / MiB;

test("asking a one-triple build grows the memory by less than 16 MiB", () => {
  const before = wasm.memory.buffer.byteLength;
  const r = query({ "graph.nt": '<http://e/f1> <http://www.w3.org/2000/01/rdf-schema#label> "one" .\n' }, "ASK { ?s ?p ?o }");
  assert.equal(r.boolean, true);
  assert.ok(grown(before) < 16, `grew ${grown(before).toFixed(1)} MiB`);
});
