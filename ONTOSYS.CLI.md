# ONTOSYS.CLI — ontosys from the command line

One of three pages: [the library](ONTOSYS.LIB.md) · **the command line** · [the explorer](ONTOSYS.SERVE.md) ·
back to the [README](README.md).

Every example below was run with ontosys 0.17 on a public project. The outputs are copied from those runs. Where
an output is long, `…` marks what was cut.

- [Build a graph](#build-a-graph)
- [Graph any folder](#graph-any-folder)
- [Look at what it holds](#look-at-what-it-holds)
- [Ask it questions](#ask-it-questions)
- [Compare two versions](#compare-two-versions)
- [See what a change reaches](#see-what-a-change-reaches)
- [Check what doc comments promise](#check-what-doc-comments-promise)
- [Export it](#export-it)
- [Keep it current](#keep-it-current)
- [Browse it](#browse-it)
- [Follow repositories over time](#follow-repositories-over-time)
- [Reference](#reference)

## Build a graph

Run `ontosys init` at the top of a git repository. It creates `.ontosys/` and builds the graph. On the Python
`requests` library, release 2.33.1:

```bash
git clone -q --depth 1 --branch v2.33.1 https://github.com/psf/requests.git requests-2.33.1
cd requests-2.33.1
ontosys init
```

```
ontosys init: Creating .ontosys directory...
  ✓ Created .ontosys/
…
ℹ Discovering source files...
  Found 36 files to process

  ✓ Parsed: 36 files

ℹ Building knowledge graph...

  Generated 25511 RDF triples

ℹ Saving outputs...
  → graph.ttl (2069027 bytes)
  → graph.nt (5103337 bytes)
  → complexity.nt (3850184 bytes)
  → inputs.sha256 (48 files)
  → graph.json (2891819 bytes)
ℹ Extracting documentation metadata...
  → docs.json (205215 bytes)

✓ Build complete!
```

What lands in `.ontosys/data/`:

| File | What it holds |
|---|---|
| `graph.nt` | The graph as canonical N-Triples: sorted, no duplicates, the same bytes for the same input |
| `graph.ttl` | The same graph as Turtle |
| `complexity.nt` | Fan-in and fan-out, loop depth through calls, and growth estimates |
| `build.nt` | The build as a node the project links: its commit, the ontosys that built it, the files it read and did not read, and the sha256 of each output; the same bytes for the same inputs |
| `inputs.sha256` | One line per file read, with its sha256 |
| `build-meta.json` | What was built, from which commit, by which ontosys, and the time and memory of each phase |
| `graph.json`, `docs.json` | The explorer's view, and the extracted docs |
| `code.ttl`, `c.ttl`, `structure.ttl`, `narratives.ttl` | The ontology: every term the graph, `complexity.nt` and `narratives.jsonl` use is declared in one of them |
| `narratives.jsonl`, `narratives.context.jsonld` | With `build --narratives`: every comment, doc and text of the built commit as one JSON-LD line, linked to the graph by fixed rules and checked against git and the graph before it is written; and the context the lines name |

After the code changes, `ontosys build` builds again.

`ontosys build --spill` builds in a memory budget. It writes the triples to disk as it makes them, a batch of files
at a time, sorts them there, and holds in memory only what links the files. `graph.nt`, `complexity.nt` and
`build.nt` are the same bytes the build in memory writes. The budget is `--memory-budget MIB`, by default 85% of the
cgroup's limit (else the machine's): over it, the build stops with an error that names the step and writes no graph,
where a build in memory would be killed. `build-meta.json` records the budget and the peak. It writes no
`graph.ttl`, `graph.json` or `docs.json`, removes those of an earlier build, and does not take `--narratives`. On
vLLM (5.3 M graph triples) it peaks at 1.4 GiB with a 1.5 GiB budget, against 9.3 GiB in memory.

With `ontosys build --narratives`, a docstring of `total` in `orders.py` is one line of `narratives.jsonl`:

```json
{"@context":"https://ontosys.io/ns/narratives.jsonld","type":"Comment","id":"https://ontosys.io/id/shop/narrative/orders.py/e5cff0d911ec","text":"The sum of prices, taxed.","position":"Doc","blob":"fee3207723726417fcd42bd6c43fe11c0f31333b","startLine":8,"endLine":8,"startByte":103,"endByte":134,"inFile":"http://example.org/data/project/shop/file/orders.py","documents":"http://example.org/data/project/shop/file/orders.py/fn/total"}
```

`position` says where a comment sits: `Doc`, `Trailing`, `InsideBody`, `AboveDeclaration`, `FileHeader` or
`Elsewhere`. `documents`, `precedes` and `commentsInside` link it to the graph; a doc above a declaration of several
names (`const a = 1, b = 2;`) `documents` each, as a list. A comment the rules link to nothing says why in
`unlinkedBecause`. `kind` marks a `TODO`, a `SAFETY:`, a deprecation, a licence or generated code. Names and
addresses in a text are replaced by ids, never stored. The last line counts what was read and checked.

A name a comment writes in backticks is a `Mention` line after the comment's, at its bytes in the text. A bare name
(`` `total` ``) links (`mentions`) only when exactly one thing in the comment's own file has it; a qualified one
(`` `Order.total` ``, `` `shop.orders.total` ``) when exactly one thing anywhere does, as an owner's member or, written
with dots alone, a Python module path (`` `shop::orders` `` is none). In a function's doc or body, a bare name that is
one of its parameters names that parameter and nothing else, as the language reads it; `` `self.total` `` still names
the member. A path, in backticks or plain text (`orders/total.py:12`), links the built commit's file with that path
from the root, and `:12` or `:12-20` after it is `mentionsLine` and `mentionsEndLine`; a URL is no path. More than one
is `AmbiguousMention`, with `candidateCount`; none is `NoMatch`.

Documents are read by section: each heading starts a `DocumentSection` line, with its `heading`, `level`, lines and
bytes, and a document with no heading is one section. A README's second section, and the name it writes:

```json
{"@context":"https://ontosys.io/ns/narratives.jsonld","type":"DocumentSection","id":"https://ontosys.io/id/shop/narrative/README.md/1f70d827c644","text":"## Totals\n\nCall `orders.total` with the prices of an order.\n","heading":"Totals","level":2,"blob":"350e57cf67c89a3d553044e42233b18c7cb8a3d8","startLine":3,"endLine":5,"startByte":8,"endByte":68,"inFile":"https://ontosys.io/id/shop/file/README.md"}
{"@context":"https://ontosys.io/ns/narratives.jsonld","type":"Mention","id":"https://ontosys.io/id/shop/narrative/README.md/1f70d827c644/mention/1","text":"orders.total","startOffset":17,"endOffset":29,"mentionIn":"https://ontosys.io/id/shop/narrative/README.md/1f70d827c644","mentions":"http://example.org/data/project/shop/file/orders.py/fn/total"}
```

Documents and commit messages have mentions too. In a document a bare name has no scope (`NoScope`), a qualified one
links as in a comment, and a path is read from the root and from the document's folder (`./setup.md`, `../README.md`).
A commit message's names and paths are looked up among the files it touched that the built commit still holds, and
each of its mentions says where it was resolved (`resolvedAt`, the built commit): what a commit names may have moved
or gone since, and when a commit removed or renamed what it names, a namesake left in another file it touched is
what links. A commit whose touched files were not read (a shallow clone's boundary) has no scope.

The history is in the same file. A commit, by one person with another as co-author, is one line:

```json
{"@context":"https://ontosys.io/ns/narratives.jsonld","type":"Commit","id":"https://ontosys.io/id/shop/commit/cd73db0aee5b044c305672e9bc8415a95188ecc7","text":"Add the order total (#12)\n\nTaxes are added once, at the end.\n\nCo-authored-by: [person:840e8c624802087c]\n","subject":"Add the order total (#12)","committedAt":"2026-12-01T10:00:00+00:00","authoredBy":"https://ontosys.io/id/shop/person/abf2417cc9a47ff8","committedBy":"https://ontosys.io/id/shop/person/abf2417cc9a47ff8","coAuthoredBy":["https://ontosys.io/id/shop/person/840e8c624802087c"],"touched":["http://example.org/data/project/shop/file/orders.py"],"mentionsPerson":["https://ontosys.io/id/shop/person/840e8c624802087c"],"builtAs":"https://ontosys.io/id/shop/build/b7f1499b9fcb1fe8"}
```

The message is kept whole, with each name and address replaced by an id. A person's id is a hash of the name and
address with a salt the repository's root commit gives, so the same person has the same id across commits and no
text holds who it is. `touched` links the files the commit changed that the built commit still holds. Refs, merge
requests (`mr/12` here, from the subject's `(#12)`), annotated tags and notes are lines of their own.

From Rust: [build a graph](ONTOSYS.LIB.md#21-build-a-graph).

## Graph any folder

A folder does not have to be a repository yet. `git init` is enough, with no commit and no remote. The graph is
then named after the folder.

```bash
cd some-folder
git init -q
ontosys init
```

## Look at what it holds

```bash
ontosys stats
```

```
OntoSys Statistics
══════════════════════════════════════════════════
…
Processing:
  Files processed: 36
  Files failed: 0

Graph:
  RDF triples: 25511
  Nodes: 2925
  Edges: 5857

Closure:
  Nodes: 5233 in 1 component(s)
  Islands: 0

Output Files:
  • graph.ttl (2.07 MB)
  • graph.nt (5.10 MB)
  • complexity.nt (3.85 MB)
  • build.nt (16.43 KB)
  • graph.json (2.89 MB)
  • docs.json (205.22 KB)
…
```

## Ask it questions

`ontosys query` runs SPARQL over the graph, in process, with no database or server. The five functions with the
highest cyclomatic complexity in `requests`:

```bash
ontosys query 'PREFIX oc: <https://ontosys.io/ns/code#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
SELECT ?name ?cyclomatic WHERE { ?f oc:cyclomatic ?cyclomatic ; rdfs:label ?name }
ORDER BY DESC(?cyclomatic) LIMIT 5'
```

```
name                   cyclomatic
─────────────────────  ──────────
_encode_files          21
build_digest_header    19
send                   19
should_bypass_proxies  17
prepare_url            17

5 rows · 0 ms
```

`--format json` or `--format csv` gives the same rows for a script. The vocabulary is described by the
[ontology](lib/rust/ontology/).

From Rust: [ask it questions](ONTOSYS.LIB.md#22-ask-it-questions).

## Compare two versions

`ontosys diff OLD NEW` compares two builds function by function. It matches functions by what they are and
compares what they call and how complex they are. Line numbers are ignored, so code that only moved does not
show up.

Each side is a folder with its own build. Two releases of `requests`:

```bash
git clone -q --depth 1 --branch v2.33.0 https://github.com/psf/requests.git requests-2.33.0
(cd requests-2.33.0 && ontosys init)
ontosys diff requests-2.33.0 requests-2.33.1
```

```
ℹ Old: requests-2.33.0/.ontosys/data/graph.nt
ℹ New: requests-2.33.1/.ontosys/data/graph.nt
✓ Report: ontosys-diff-old-new.md (11 entities differ)
```

The report, in Markdown:

```
| Kind | Added | Removed | Changed |
|---|---:|---:|---:|
| Functions | 0 | 0 | 5 |
| Constants | 0 | 0 | 4 |
| Variables | 0 | 0 | 2 |
…
- **changed** `_parse_content_type_header` — *implementation* (`utils.py`)
  - code:documentation: `Returns content type and parameters from given header …` → `… header. …`
  - oc:cognitive: `6` → `4`
  - code changed
  - oc:maxNesting: `3` → `2`
  - oc:statementCount: `15` → `12`
```

**Two branches of your own repository.** Clone the other branch beside it, from the repository's full path, and
build the clone. The repository itself is only read.

```bash
git clone -q --branch feature "$PWD" ../shop-feature
(cd ../shop-feature && ontosys init)
ontosys diff . ../shop-feature
```

Here `common` was rewritten on `feature` to use a set:

```
- **changed** `common` — *dependencies* (`orders.py`)
  - + calls: `__contains__`
  - + calls: `set`
  - − calls: `contains`
  - − calls: `*.append`
  - oc:cognitive: `3` → `0`
  - code changed
  - oc:maxNesting: `2` → `0`
  - oc:statementCount: `5` → `2`
```

Clone from `"$PWD"`, not from `.`: a clone of `.` is named `.`, and nothing would line up.

`-o FILE` picks the report's path, and `--json FILE` also writes the changes as JSON.

From Rust: [compare two branches](ONTOSYS.LIB.md#23-compare-two-branches).

## See what a change reaches

`ontosys impact OLD NEW` takes the same two builds and lists, for each changed function, the functions that call
it, nearest first.

```bash
ontosys impact requests-2.33.0 requests-2.33.1
```

```
ℹ Old: requests-2.33.0/.ontosys/data/graph.nt
ℹ New: requests-2.33.1/.ontosys/data/graph.nt
✓ Report: ontosys-impact-old-new.md (5 functions differ)
```

The report:

```
5 functions differ; 6 others call them (within 3 calls).

## `_parse_content_type_header` — changed (implementation)

In `src/requests/utils.py`.

**Callers** (6)

- `get_encoding_from_headers` — 1 call away, `src/requests/utils.py`
- `test__parse_content_type_header` — 1 call away, `tests/test_utils.py`, also changed
- `build_response` — 2 calls away, `src/requests/adapters.py`
- `get_unicode_from_response` — 2 calls away, `src/requests/utils.py`
- `test_get_encoding_from_headers` — 2 calls away, `tests/test_utils.py`, also changed
- `send` — 3 calls away, `src/requests/adapters.py`
…
```

`--hops N` sets how far to follow callers. `--history` adds the commits behind each changed function, from
`git blame`. Only commit messages are listed; nobody is named. `--meaning` adds the doc-comment claims each change
breaks or fixes, and the documents that name the function.

## Check what doc comments promise

`ontosys claims` reads fixed phrases in doc comments and checks each against the graph. The phrases are about
complexity, recursion and deprecation, and for Go the `error` and `panic` conventions. A function said to recurse
should call itself; a deprecated one may still have callers.

On Helm (commit `c2ea120`):

```bash
ontosys claims --all
```

The report, `ontosys-claims.md`:

```
3556 functions, 1270 with a doc comment, 26 claims read from fixed phrases …

| Claim | Confirmed | Contradicted | Unknown | Info |
|---|---:|---:|---:|---:|
| deprecated | 0 | 0 | 0 | 10 |
| panics | 4 | 0 | 1 | 0 |
| recursion | 5 | 0 | 0 | 0 |
| returns-error | 3 | 0 | 3 | 0 |
…
- `symwalk` — internal/sympath/walk.go:67 — *recursion*: "symwalk recursively descends path, calling walkFn." — calls itself 2 times
…
- `Render` — pkg/engine/engine.go:122 — *deprecated*: "Deprecated: Instantiate an Engine and call RenderWithContext instead." — still called by 21 functions
```

A claim is *contradicted* only when the graph proves the opposite, and *confirmed* only when it proves it.
Otherwise it is *unknown*, with the reason. Without `--all`, the report lists the contradicted claims only.

## Check it against its shapes

A build's graph says what it is: `ontology/code.ttl` ships SHACL shapes for it, such as one fan-in per analysed
function, a growth class from a closed list, or a definition hash of 64 hex digits. `ontosys validate` checks a build
against them inside ontosys, with no database. The exact work is done by [fastwsp](https://crates.io/crates/fastwsp):
patterns by its derivative automata, numeric bounds by its exact integers and fractions at any size, classes by its
Horn closure, each closure held to its own separate check.

On ontosys itself (commit `c16ea33`):

```bash
ontosys validate
```

```
conforms: 86 shapes on 332849 triples, 28747 focus nodes checked, 0 results, 0 unevaluated
  digest 36738a3e863cadc31a124e61f527adf0214fb3bd673affeb366434b98abf3b87 (fastwsp SHA-256 of the W3C report)
✓ Conforms: 28747 focus nodes checked
```

The same build with a second `fanIn` added to one function:

```
violated: 86 shapes on 332850 triples, 28747 focus nodes checked, 1 results, 0 unevaluated
  result <…/lib/rust/src/pipeline/mod.rs/fn/validate> sh:MaxCountConstraintComponent path <https://ontosys.io/ns/code#fanIn> (shape <https://ontosys.io/ns/code#AnalysedFunctionShape> sh:property <https://ontosys.io/ns/code#fanIn>)
Error: Does not conform: 1 results, 0 unevaluated
```

There are three answers, and they are never folded into one. SHACL reads the data as closed, so a checker that
skipped what it cannot read would pass what it never checked. A constraint, path, target, flag or datatype that
`validate` does not evaluate is listed as **unevaluated**, with the reason, and the build is not shown to conform.
The W3C report then says `sh:conforms false` and lists the unevaluated checks apart from its results. `validate`
reads SHACL Core's targets, every SHACL path, and the components `class`, `datatype`, `nodeKind`,
`minCount`, `maxCount`, the four ranges, `minLength`, `maxLength`, `pattern`, `in`, `hasValue`, `node`, `property`,
`and`, `or`, `not`, `xone`, `equals`, `disjoint`, `lessThan`, `lessThanOrEquals`, `languageIn`, `uniqueLang`, `closed`
(with `ignoredProperties`, and SHACL 1.2's `sh:ByTypes`) and `qualifiedValueShape` (its counts, and disjoint from its
siblings), and SHACL 1.2's `singleLine`, `subsetOf`, `someValue`, `rootClass`, `uniqueValuesFor` (compared with the
shape's own target nodes, however the node was reached), and the list components `memberShape`, `minListLength`,
`maxListLength` and `uniqueMembers` (a value node that is not a SHACL list in the data, such as one whose `rdf:rest`
never ends or that has two `rdf:first`, is a result). `lessThan` and the ranges order integers and decimals exactly, strings by code point, booleans, and
XSD's nine date and time types by XSD's partial order, each against its own kind (oxsdatatypes, oxigraph's own): a time without a timezone within 14 hours of one with a
timezone has no order, so it is a result, as W3C's tests have it. Values of two datatypes no SPARQL operator
compares, such as a date and a number, are a result too. An `xsd:double` or `xsd:float` text is read exactly and
rounded to its nearest double by fastwsp, as XSD 1.1 maps it, and numbers of two types are compared as XPath
promotes them (a decimal compared with a double becomes a double); `NaN` has no order. A float whose nearest double
lies halfway between two floats is unevaluated: the double cannot say which float it is. A pair of durations or of
language-tagged strings is not ordered yet, so it is unevaluated. `datatype` checks the texts of the integer
types, `xsd:decimal`, `xsd:double`, `xsd:float`, `xsd:boolean`, the strings, `rdf:HTML` and XSD's nine date and time types (by XSD 1.1's patterns, and the days of
each month). A switch such as `sh:closed` is on only for
the term `true`, as the W3C tests read it. From SHACL 1.2 it reads `sh:shape` in the data, `sh:ShapeClass`, `sh:targetWhere`
(every node of the data that conforms to its shape), lists of classes, datatypes or node kinds (any one will do),
and node expressions.

SHACL 1.2's node expressions are evaluated wherever it takes one: `sh:values` and `sh:defaultValue`, `sh:targetNode`,
`sh:deactivated` (on each focus node, where it must give `true` or `false` alone), and the components `sh:expression`
(each value node must give `true` alone) and `sh:nodeByExpression`. Every function of the `shnex:` library is read,
and so are the custom functions a shapes graph declares, by named or by listed parameters. Nodes are ordered as
SPARQL's `ORDER BY` orders them; where SPARQL leaves the order open (blank nodes, literals `<` does not compare) by
one fixed order: blank nodes by label, literals by datatype, language and text. An expression that breaks a rule of
the syntax is an evaluation failure. One `validate` cannot finish is unevaluated: SPARQL's functions (`sparql:`), a
sum with a double or a float, the values of a predicate a property shape derives by `sh:values` or
`sh:defaultValue`, and an order that a float halfway between two others leaves open.

A path of more than one step (a sequence, an alternative, an inverse of either, or `*`, `+` and `?`) is compiled
into one of fastwsp's automata and walked over the data, so a cycle in the data ends the walk, never loops it. A
result names its path in SPARQL property-path syntax (`(^<p>)/(<q>+)`), and the W3C report writes it back as
SHACL's own path triples. A path nested past 64 levels, one that holds itself, or one larger than fastwsp's
automaton takes is unevaluated.

`sh:pattern` is read as XPath's `fn:matches` reads it, into one of fastwsp's automata: `\d` is Unicode 17.0's decimal
digits (`Nd`), a class may subtract another (`[a-z-[aeiou]]`), and the flags `s`, `x`, `q` and `i` are read (`i`
by Unicode's full case mappings, as Rust's standard library has them). `\w`, `\p{..}`, `\i`, `\c`, back-references
and an anchor under the flag `m` are unevaluated.

A shape with `sh:condition` applies only to the focus nodes that conform to each condition (and, for a condition
that is a node shape and a class, to its superclasses that are both); a condition that cannot be evaluated on a node
leaves the shape unevaluated there. Nested checks (`sh:node`, `sh:not`, conditions and the rest) are broken only by
results of a severity that breaks conformance, as the report is: a `sh:Debug` result inside `sh:not` is no failure.
Shape checks and node expressions nested past 64 levels, counted together, are unevaluated: a shape that reaches
itself along a chain of nodes nests two levels a node, and a custom function that calls itself one a call.
A term that is not one more constraint, and could change any result, leaves its whole shape unevaluated: an `sh:`
term `validate` does not know. It is never read as a constraint, and never skipped.
An `sh:entailment` it does not support leaves every shape unevaluated, as SHACL requires. On the W3C test suites
(`w3c/data-shapes` at commit `81ce3541`) it never shows a pass where W3C expects a violation. It agrees on all 98 SHACL 1.0 Core tests. On SHACL 1.2 Core it agrees on 163 of 173, and leaves none unevaluated. The other 10
are written in RDF 1.2 syntax, which it does not read yet. On SHACL 1.2's node expression tests it agrees on 158, and
gives no wrong answer: 115 call SPARQL's functions, which it does not evaluate yet, and 9 files are written in RDF
1.2 syntax. Results of `sh:Debug`, `sh:Trace` or a shapes graph's own severity are reported, and do not break
conformance, as SHACL 1.2 has it.

Any N-Triples can be checked against any shapes: `ontosys validate data.nt --shapes shapes.ttl`.

## Export it

```bash
ontosys export ../requests.ttl
```

```
…
✓ Exported to ../requests.ttl (1.99 MB)
```

`--format ntriples` and `--format jsonld` are the other formats. Any RDF tool can load the result.

`--format hdt` writes every triple `ontosys query` reads, the graph and the files beside it, as one
[HDT](https://www.rdfhdt.org/) file: compressed RDF that opens without being parsed. This repository's build, 65 MB of
N-Triples, is a 2.6 MB HDT file. The npm and PyPI packages open it with `loadHdt` and `load_hdt`.

## Keep it current

```bash
ontosys watch       # build again whenever a file changes
ontosys clean       # remove the generated files, keep the configuration
ontosys clean --all # remove .ontosys/ entirely
```

## Browse it

```bash
ontosys serve --open
ontosys serve --compare ../requests-2.33.0     # with the difference from another build
```

`serve` opens an explorer in the browser: a graph you walk by clicking, a delta view, SPARQL and statistics. It is
in the release binaries; a build from source needs `--features web`. What it shows is on its own page:
[the explorer](ONTOSYS.SERVE.md).

## Follow repositories over time

`ontosys survey` finds every `.ontosys/` under the folders you give it and appends one line per repository to a
ledger kept outside the repositories. The default ledger is `~/.ontosys/survey/ledger.jsonl`.

From the folder holding the two `requests` checkouts (spacing shortened):

```bash
ontosys survey .
```

```
./requests-2.33.0      folder   current      670 functions  0.17.0
./requests-2.33.1      folder   current      670 functions  0.17.0
2 snapshot(s) appended to ~/.ontosys/survey/ledger.jsonl
```

`ontosys survey --report` prints how each repository progressed between snapshots made by the same ontosys
build. `--rebuild REPO` builds the repository's latest commit in a temporary clone and records that.

## Reference

Every command also takes `-p, --path PATH`, the repository to work on (default: the current folder), and
`-v, --verbose`. `ontosys <command> --help` prints the same flags.

**`ontosys init`**: create `.ontosys/` and build the graph.

| Flag | What it does |
|---|---|
| `-f, --force` | Start again even if `.ontosys/` exists |

**`ontosys build`**: build the graph again after the code changes.

| Flag | What it does |
|---|---|
| `-l, --languages LIST` | Only these languages, comma-separated: `c`, `go`, `rust`, `python`, `typescript`, `javascript` |
| `-j, --jobs N` | Parallel workers (default 4) |
| `--spill` | Write the triples to disk as they are made and sort them there: the same `graph.nt`, `complexity.nt` and `build.nt`, in the memory the budget allows. No `graph.ttl`, `graph.json` or `docs.json`; not with `--narratives` |
| `--memory-budget MIB` | With `--spill`: the memory the build may let the process hold (default 85% of the cgroup's limit, else the machine's): on Linux `RssAnon + RssShmem - LazyFree`, on macOS the physical footprint, and the high-water mark once it rises during the build. Over it, the build stops with an error naming the step and the parts counted, and writes no graph |
| `--narratives` | Off by default. Also read the commit's comments, docs and texts, its documents by section (markdown, reStructuredText, AsciiDoc, plain text, README, LICENSE and the like, whatever `--languages` says), the code names and paths its comments, documents and commit messages write, linked when exactly one thing in scope has the name, and the history of HEAD, every local and remote branch and every tag (commits with their whole messages, parents and hashed people, the people their trailers name, the refs, the merge requests the messages name, annotated tags' messages, notes, and the files each commit touched), into `narratives.jsonl`, from the local repository only (nothing is fetched, nothing in `.git` is written). A link that fails its checks is not written; `build-meta.json` counts it. A build without the flag removes an earlier `narratives.jsonl` |

**`ontosys query SPARQL`**: ask the graph a question.

| Flag | What it does |
|---|---|
| `-f, --format FORMAT` | `table` (default), `json` or `csv` |
| `-v, --verbose` | Also print how long loading took and how each file was read |

`complexity.nt`, `build.nt` and `narratives.jsonl`, when beside the graph, load with it into one store. A file whose
bytes are the ones its build checked and hashed (`build-meta.json`) is read without being checked again.
A file changed since its build is read checked, and named on stderr.

**`ontosys validate [FILE]…`**: check N-Triples against SHACL shapes, inside ontosys. With no file, the build's
`graph.nt` and `complexity.nt`, as one graph. The exit status is 0 only when it conforms: a result, or a check not
made, is an error.

| Flag | What it does |
|---|---|
| `--shapes FILE` | Turtle shapes to check against, repeatable (default: the shapes ontosys ships) |
| `-o, --out FILE` | Write the W3C validation report (N-Triples, also Turtle); checks not made are `code:UnevaluatedCheck` |
| `--json FILE` | Also write the report as JSON |
| `--disallow SEVERITY` | A severity whose results break conformance, repeatable, in place of SHACL 1.2's default set (`sh:Violation`, `sh:Warning`, `sh:Info`); `sh:Warning`, `Warning` or a full IRI. It holds for nested checks too, and the report names it by `sh:conformanceDisallows` |

**`ontosys diff OLD NEW`**: what changed between two builds. `OLD` and `NEW` are each a repository built with
ontosys, or a `graph.nt` file.

| Flag | What it does |
|---|---|
| `-o, --out FILE` | Where to write the Markdown report (default: `ontosys-diff-<old>-<new>.md` in the current folder) |
| `--json FILE` | Also write the changes as JSON |

**`ontosys impact OLD NEW`**: which callers each change reaches.

| Flag | What it does |
|---|---|
| `--hops N` | How many calls away a caller may be (default 3) |
| `--max N` | Most callers listed per changed function, nearest first (default 200) |
| `--history` | Add the commits behind each changed function, from `git blame` (messages only, nobody named) |
| `--history-commits N` | Most commits listed per function with `--history` (default 5) |
| `--meaning` | Add which doc-comment claims each change breaks or fixes, and the documents that name the function |
| `-o, --out FILE` | Where to write the Markdown report (default: `ontosys-impact-<old>-<new>.md`) |
| `--json FILE` | Also write the result as JSON |

**`ontosys claims`**: check what doc comments promise against the graph.

| Flag | What it does |
|---|---|
| `-o, --out FILE` | Where to write the Markdown report (default: `ontosys-claims.md`) |
| `--json FILE` | Also write every claim and its verdict as JSON |
| `--all` | Also list the confirmed, unknown and informational claims |

**`ontosys stats`**: count what the graph holds. No flags of its own.

**`ontosys export FILE`**: write the graph to a file.

| Flag | What it does |
|---|---|
| `-f, --format FORMAT` | `turtle` (default), `ntriples`, `jsonld` or `hdt` |

**`ontosys watch`**: build again whenever a file changes.

| Flag | What it does |
|---|---|
| `-d, --debounce MS` | Wait this long after the last change before building (default 500) |

**`ontosys serve`**: browse the graph at `http://localhost:3000` ([the explorer](ONTOSYS.SERVE.md)).

| Flag | What it does |
|---|---|
| `--port N` | Port to listen on (default 3000) |
| `-o, --open` | Open the browser |
| `-c, --compare OLD` | Also load another build, to explore the difference |
| `--overview-above N` | Above this many triples, open on an overview instead of the whole graph (default 250000) |

**`ontosys survey [ROOTS]...`**: record every `.ontosys/` found under the roots in a ledger kept outside the
repositories, to follow progress over time.

| Flag | What it does |
|---|---|
| `--depth N` | How many folder levels below each root to search (default 4) |
| `--report` | Print the progression from the ledger |
| `--rebuild REPO` | Build that repository's latest commit in a temporary clone and record it |
| `--ledger FILE` | Ledger path (default: `~/.ontosys/survey/ledger.jsonl`) |

**`ontosys clean`**: remove the generated files and keep the configuration.

| Flag | What it does |
|---|---|
| `--all` | Remove the whole `.ontosys/` folder |
