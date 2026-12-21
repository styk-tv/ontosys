// The WebAssembly's memory, read from a fresh instance of the package's own (each test file is its own process):
// building a small repository, then asking the build a question, takes a few MiB, as memory.test.mjs measures for a
// question alone.
import assert from "node:assert/strict";
import { test } from "node:test";
import { build, query } from "ontosys";
import init from "../node_modules/ontosys/pkg/ontosys.js";

const wasm = await init();
const MiB = 1 << 20;
const grown = (before) => (wasm.memory.buffer.byteLength - before) / MiB;

test("building a small repository and asking it grows the memory by less than 16 MiB", () => {
  const before = wasm.memory.buffer.byteLength;
  const files = build({ "orders.py": "def common(a, b):\n    return [x for x in a if x in b]\n", "README.md": "# shop\n" });
  const r = query(files, "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }");
  assert.ok(Number(r.rows[0].n.value) > 0);
  assert.ok(grown(before) < 16, `grew ${grown(before).toFixed(1)} MiB`);
});
