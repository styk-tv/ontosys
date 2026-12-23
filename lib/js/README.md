# ontosys

[![site: ontosys.io](https://img.shields.io/badge/site-ontosys.io-0b7285.svg)](https://ontosys.io)
[![npm](https://img.shields.io/npm/v/ontosys.svg?logo=npm)](https://www.npmjs.com/package/ontosys)
[![PyPI](https://img.shields.io/pypi/v/ontosys.svg?logo=pypi&logoColor=white)](https://pypi.org/project/ontosys/)
[![crates.io](https://img.shields.io/crates/v/ontosys.svg?logo=rust)](https://crates.io/crates/ontosys)
[![docs.rs](https://img.shields.io/docsrs/ontosys?logo=docsdotrs)](https://docs.rs/ontosys)
[![ci](https://github.com/styk-tv/ontosys/actions/workflows/ci.yml/badge.svg)](https://github.com/styk-tv/ontosys/actions/workflows/ci.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/styk-tv/ontosys/blob/main/LICENSE)
[![status: before 1.0](https://img.shields.io/badge/status-before%201.0-lightgrey.svg)](https://github.com/styk-tv/ontosys/blob/main/lib/rust/CHANGELOG.md)

**A repository's code as a graph of what it does**: what each function calls, what a change to it reaches, how its
work grows with its input, and what the comments, documents and commit messages say about it. This package builds
that graph from a repository's files and asks it questions in SPARQL, in a browser or in Node, with nothing written to
disk. It is the [ontosys](https://github.com/styk-tv/ontosys) library compiled to WebAssembly.

> **Before 1.0.** Until 1.0.0, a release may rename or remove a term of the graph or a part of this API. The
> [changelog](https://github.com/styk-tv/ontosys/blob/main/lib/rust/CHANGELOG.md) says what changed.

[What the graph holds](#what-the-graph-holds) · [Questions it answers](#questions-it-answers) ·
[From JavaScript](#from-javascript) · [The same answer everywhere](#the-same-answer-everywhere)

## What the graph holds

A syntax tree says what is written. ontosys also follows what runs, and links what people wrote to the code they
wrote about. Take a small repository: one Python file, a README and one commit.

`orders.py`:

```python
def contains(items, value):
    for item in items:
        if item == value:
            return True
    return False


def common(a, b):
    found = []
    for x in a:
        if contains(b, x):
            found.append(x)
    return found


def restock(orders, stock):
    """Return the ordered items that are in stock."""
    return common(orders, stock)
```

`README.md`:

```markdown
## Matching orders

`orders.restock` lists the ordered items that are in stock. It calls
`orders.common`, which checks each order with `orders.contains`.
```

The commit's message:

```text
Match orders against stock

`restock` now calls `common`, which asks `contains` for each order.
```

`ontosys build --narratives` reads the code with Python's own grammar and writes the graph to `.ontosys/data/`.
`common` has one loop and nothing nested in it, but that loop calls `contains`, which loops too. Part of what was
written about `common`:

```turtle
<…/orders.py/fn/common>
    code:calls <…/orders.py/fn/contains> ;
    code:loopCount 1 ;
    code:maxLoopNesting 1 ;
    code:transitiveLoopDepth 2 ;
    code:cyclomatic 3 .

<…/orders.py/fn/common/estimate>
    code:estimates <…/orders.py/fn/common> ;
    code:lowerClass code:ON ;
    code:upperClass code:ON2 ;
    code:assumptionText "via contains", "each loop runs at most its bound" .
```

Its loops run two deep, so its work grows as O(n) on every path and as O(n²) at worst, and the estimate names what it
assumed. Beside the graph, `narratives.jsonl` holds the texts, one JSON-LD line each, linked to the code they name:

```json
{"type":"Mention","text":"orders.common","mentionIn":"…/narrative/README.md/a3da1a852836","mentions":"…/orders.py/fn/common"}
```

For every function, the graph holds:

- **Where it is:** file, lines, parameters, and a hash of its definition, so two builds compare function by function.
- **What it calls:** each call resolved to the function it reaches, across files and imports. When the source does not
  settle which function that is, the graph lists the candidates instead of guessing.
- **Who calls it**, and how many of its calls leave the repository.
- **How complex it is:** cyclomatic and cognitive complexity, nesting, loops and statements.
- **How its work grows:** loop depth through its calls, and a growth class from O(1) to exponential, with the
  assumptions it rests on. When something in the body is unknown, no bound is stated.
- **Types and docs:** the class it belongs to, the types its parameters name, and its doc comment.

Go, Rust, Python, TypeScript, JavaScript and C are each read with the language's own grammar. Call edges are
[checked](https://github.com/styk-tv/ontosys#how-accurate) against each language's own tooling on real projects.

With `--narratives`, every text the repository holds is read too:

- **Comments**, each linked to the code it documents or sits in.
- **Documents**, section by section: Markdown, reStructuredText, AsciiDoc, plain text.
- **History**: every commit's whole message, its parents and the files it touched; branches, tags and notes; the merge
  requests the messages name. People appear only as hashed ids, never by name or address.
- **Mentions**: a name or a path written in any of them, linked when exactly one thing in its scope has it. A
  comment's scope is its file, and a commit's is the files it touched. A document links paths, `Owner.member` and
  module paths, never a bare name. A link that fails its checks is not written, and the mention says why
  (`unlinkedBecause`).

Everything is read from the local git repository. Nothing is fetched.

## Questions it answers

Each answer below is this package's own output over the repository above, built by the command line with
`--narratives`. Load the build once:

```js
import { readFile } from "node:fs/promises";
import { query } from "ontosys";

const data = "shop/.ontosys/data";
const build = {};
for (const name of ["graph.nt", "complexity.nt", "narratives.jsonl"]) {
  build[name] = await readFile(`${data}/${name}`);
}

const PREFIXES = `
  PREFIX code: <https://ontosys.io/ns/code#>
  PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>`;
```

### What will get slow as the input grows?

Before a review, before a release, or when a page is slow on real data: the functions whose work grows faster than
their input, and the call that makes it so.

```js
const slow = query(build, PREFIXES + `
  SELECT ?function ?growth ?why WHERE {
    ?estimate code:estimates ?function ; code:upperClass ?worst .
    FILTER(?worst NOT IN (code:O1, code:OLogN, code:ON))
    BIND(STRAFTER(STR(?worst), "#") AS ?growth)
    OPTIONAL { ?estimate code:assumptionText ?why FILTER(STRSTARTS(?why, "via ")) }
  } ORDER BY ?function`);

for (const r of slow.rows) console.log(r.function.label, r.growth.value, r.why?.value);
```

```text
common ON2 via contains
restock ON2 via common
```

`restock` has no loop of its own. It is quadratic because of what it calls.

### What does a change to this function reach?

Before changing `contains`: everything that calls it, directly or through other calls.

```js
const reach = query(build, PREFIXES + `
  SELECT ?caller WHERE {
    ?changed rdfs:label "contains" .
    ?caller code:calls+ ?changed .
  } ORDER BY ?caller`);

for (const r of reach.rows) console.log(r.caller.label);
```

```text
common
restock
```

In a larger repository many functions share a name. Each row's `value` is the function's IRI, which is unique; use
it in place of the label to ask about one function.

### Where is this function written about?

Before changing or reviewing a function: the documents that describe it and the commits that changed it, so you read
what was promised and why it changed.

```js
const written = query(build, PREFIXES + `
  SELECT ?function ?kind ?where WHERE {
    ?mention code:mentions ?function ; code:mentionIn ?text .
    ?text a ?type .
    BIND(STRAFTER(STR(?type), "#") AS ?kind)
    OPTIONAL { ?text code:heading ?where }
    OPTIONAL { ?text code:subject ?where }
  } ORDER BY ?function ?kind`);

for (const r of written.rows) console.log(r.function.label, r.kind.value, r.where.value);
```

```text
common Commit Match orders against stock
common DocumentSection Matching orders
contains Commit Match orders against stock
contains DocumentSection Matching orders
restock Commit Match orders against stock
restock DocumentSection Matching orders
```

Every term is defined in the [ontology](https://github.com/styk-tv/ontosys/tree/main/lib/rust/ontology).

## From JavaScript

```js
import { build, query, version } from "ontosys";

const files = {};
for (const path of ["orders.py", "README.md"]) {
  files[path] = await (await fetch(`/shop/${path}`)).text();
}

const shop = build(files);
const slow = query(shop, `
  PREFIX code: <https://ontosys.io/ns/code#>
  SELECT ?function WHERE { ?estimate code:estimates ?function ; code:upperClass code:ON2 }`);
```

- `build(files, options)` builds the graph of a repository's files held in memory.
  - `files` is an object or a `Map` of paths from the repository's root to a `Uint8Array`, an `ArrayBuffer` or text.
  - It gives `{ "graph.nt", "complexity.nt", "build.nt" }` as `Uint8Array`s: the bytes `ontosys build` writes for
    the same files and options. `query` takes them as they are.
  - `options`: `project` (the name in every IRI), `languages` (by name; by default as `ontosys init` chooses: all
    but C, and C when a `.c` file is among the files), `extractDocs` and `redactEmails` (both true by default), and
    `commit` and `dirty`, what git says of the files.
  - The files are the repository's boundary as given (no `.gitignore` is read), less what a build passes over on
    disk: dependency and output folders and a Go vendor folder.
  - Comments, documents and history (`--narratives`) are not read in memory; the command line reads them.
  - A path that is not from the root, a path given twice, an unknown language, or no file of a language read is
    refused with an `Error` naming it.
- `query(build, sparql, { limit })` loads a build into an in-memory store and runs a read-only query.
  - `build` is an object or a `Map` of file names to a `Uint8Array`, an `ArrayBuffer` or text: `graph.nt`, and
    beside it `complexity.nt`, `build.nt` and `narratives.jsonl`. Any other name, or a build without `graph.nt`, is
    refused with an `Error` naming it.
  - A line that is not valid N-Triples (or, in `narratives.jsonl`, valid JSON-LD) is left out.
  - It returns `{ kind: "select", vars, rows, truncated }`, `{ kind: "graph", vars, rows, truncated }` for
    `CONSTRUCT` and `DESCRIBE`, or `{ kind: "ask", boolean }`. Each IRI in a row carries its `label` from the
    graph; `limit` caps the rows, and `truncated` says when it did.
- `load(build)` loads a build once, as `query` takes it, to ask it many questions: its `query(sparql, { limit })`
  answers as `query` does, without loading the files again. It holds its store in the module's memory until
  `free()` gives it back, or until it is collected; a freed build refuses every question. Over this repository's
  own library (47 MiB of build), each question through `query` took about 0.7 s in a browser, and 3 to 21 ms once
  loaded.
- `loadHdt(bytes)` opens a build's HDT file (`ontosys export --format hdt`), a `Uint8Array` or an `ArrayBuffer`, and
  gives a build like `load`'s, with the same answers; rows a question leaves unordered may come in another order.
  The bytes are copied into the module's memory. Over this repository's build (65 MB of N-Triples, 2.6 MB as HDT),
  `load` took 1.0 s and 283 MiB in Node, `loadHdt` 94 ms and 32 MiB; its questions took 4 to 340 ms, up to 4 times
  as long. What is not HDT is refused with an `Error` naming it.
- `version` is the version of ontosys this package carries.

In Node the module reads its WebAssembly from disk. In browsers and bundlers it is loaded from beside the module.
The WebAssembly is 11 MB, 3.1 MB gzipped: it carries the six languages' grammars. Node 20 or later.

## The same answer everywhere

Every release is tested from its packed tarball, as a user installs it. The package builds a repository's files in
memory, and each output must have the bytes the command line wrote for the same repository. Then the same queries
over that build run through the command line (`ontosys query --format json`) and through this package, and the
answers are compared by their SHA-256. Any difference fails the release.

MIT, by Peter Styk ([styk.tv](https://styk.tv)).
