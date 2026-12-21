// build() through the packed package: a repository's files in memory give a build's files, which query() reads.
import { test } from "node:test";
import assert from "node:assert/strict";
import { build, query } from "ontosys";

const shop = {
  "orders.py": [
    "def contains(items, value):",
    "    for item in items:",
    "        if item == value:",
    "            return True",
    "    return False",
    "",
    "",
    "def common(a, b):",
    "    found = []",
    "    for x in a:",
    "        if contains(b, x):",
    "            found.append(x)",
    "    return found",
    "",
  ].join("\n"),
  "README.md": "# shop\n",
};

test("a build gives graph.nt, complexity.nt and build.nt as bytes", () => {
  const out = build(shop);
  assert.deepEqual(Object.keys(out), ["graph.nt", "complexity.nt", "build.nt"]);
  for (const bytes of Object.values(out)) assert.ok(bytes instanceof Uint8Array && bytes.length > 0);
});

test("query reads what build gives", () => {
  const r = query(build(shop), `
    PREFIX code: <https://ontosys.io/ns/code#>
    SELECT ?function ?depth WHERE {
      ?estimate code:estimates ?function ; code:upperClass code:ON2 .
      ?function code:transitiveLoopDepth ?depth .
    }`);
  assert.deepEqual(r.rows.map((row) => [row.function.label, row.depth.value]), [["common", "2"]]);
});

test("languages choose what is read", () => {
  const out = build({ "a.py": "def f():\n    pass\n", "b.go": "package b\n\nfunc G() {}\n" }, { languages: ["go"] });
  const graph = new TextDecoder().decode(out["graph.nt"]);
  assert.ok(graph.includes("b.go") && !graph.includes("a.py"));
});

test("refusals name what is wrong", () => {
  assert.throws(() => build({ "/a.py": "x = 1\n" }), /^Error: "\/a.py": not a path from the repository's root$/);
  assert.throws(() => build({ "notes.txt": "x" }), /^Error: no source file of the languages read/);
  assert.throws(() => build({ "a.py": "x" }, { languages: ["cobol"] }), /^Error: Unknown language: cobol$/);
  assert.throws(() => build({ "a.py": 5 }), TypeError);
});
