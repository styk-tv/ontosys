# ontosys

A repository's code as an RDF graph, and SPARQL over it, in WebAssembly for browsers and Node. This package is
the [ontosys](https://github.com/styk-tv/ontosys) library compiled to WebAssembly: each call is carried into the
library, which does the work, so an answer here is the same bytes the `ontosys` command line gives for the same
files.

## Query a build

A build is the files `ontosys build` writes to `.ontosys/data/`: `graph.nt`, and beside it `complexity.nt`,
`build.nt` and, with `--narratives`, `narratives.jsonl`. Hold them in memory, as bytes or text, and ask:

```js
import { query, version } from "ontosys";

const files = {
  "graph.nt": await (await fetch("/data/graph.nt")).text(),
  "complexity.nt": await (await fetch("/data/complexity.nt")).text(),
};

const r = query(files, `
  PREFIX code: <https://ontosys.io/ns/code#>
  SELECT ?f ?depth WHERE { ?f code:transitiveLoopDepth ?depth } ORDER BY DESC(?depth) LIMIT 10`);

for (const row of r.rows) console.log(row.f.label, row.depth.value);
```

- `query(files, sparql, { limit })` loads the files into an in-memory store and runs a read-only query.
  - `files` is an object or a `Map` of names to a `Uint8Array`, an `ArrayBuffer` or text.
  - A line that is not valid N-Triples is left out.
  - A name that is not one of a build's files, or files without `graph.nt`, are refused with an `Error` naming it.
- It gives `{ kind: "select", vars, rows, truncated }`, `{ kind: "graph", vars, rows, truncated }` (for
  `CONSTRUCT` and `DESCRIBE`), or `{ kind: "ask", boolean }`.
  - Each IRI in a row carries its `label` from the graph and its `short` form.
  - `limit` caps the rows; `truncated` says when it did.
- `version` is the version of ontosys this package carries.

In Node the entry reads the WebAssembly module from disk. In browsers and bundlers it is loaded from beside the
module. Node 20 or later.

## The same answer everywhere

Every release is tested from its packed tarball, as a user installs it. The same queries over the same build run
through the command line (`ontosys query --format json`) and through this package, and the answers are compared by
their SHA-256; any difference fails the release.

MIT, by Peter Styk (https://styk.tv).
