# Usage

This page runs every command on a real project:
[requests](https://github.com/psf/requests), the Python HTTP library
(Apache-2.0). Each output below is exactly what ontosys 0.10 printed; `…` marks
where lines were cut.

- [1. Build the graph](#1-build-the-graph)
- [2. Look at it](#2-look-at-it)
- [3. Ask it questions](#3-ask-it-questions)
- [4. See what a change reaches](#4-see-what-a-change-reaches)
- [5. Check what the comments promise](#5-check-what-the-comments-promise)
- [6. Keep it current, take it elsewhere](#6-keep-it-current-take-it-elsewhere)

## 1. Build the graph

```bash
git clone https://github.com/psf/requests
cd requests
git checkout v2.34.2
ontosys init
```

`init` creates a `.ontosys/` folder, picks the languages (C only when the
repository has `.c` files), and builds the graph straight away:

```
ℹ Languages: Rust, Python, TypeScript, JavaScript, Go
ℹ Discovering source files...
  Found 37 files to process
  ✓ Parsed: 37 files
ℹ Building knowledge graph...
ℹ Project: requests
  Generated 27745 RDF triples
ℹ Saving outputs...
  → graph.ttl (2125647 bytes)
  → graph.nt (5186779 bytes)
  → complexity.nt (3398505 bytes)
…
✓ Build complete!
```

That took 0.2 seconds. The graph is in `.ontosys/data/`. [Output](output.md)
says what each file holds. `.ontosys/` is meant to be committed: its own
`.gitignore` already leaves out the cache. If you'd rather not commit it, add
`.ontosys/` to your repository's `.gitignore`.

`ontosys stats` gives a summary of the last build.

## 2. Look at it

```bash
ontosys serve --open          # http://localhost:3000; --port to change it
```

![The explorer focused on Session.request](images/explorer-calls.png)

1. Type a name into the search box and click a result. The panel shows the
   entity's file, its properties, and its links grouped by kind.
2. Press **draw** beside a group, such as *calls* (what it calls) or the
   *calls* group under "who points here" (its callers). That puts those
   entities on the canvas.
3. Switch **View** to *focus* to see only the selection and its neighbours.

The picture above is `Session.request` after drawing both *calls* groups.
Seven methods call it (`get`, `post`, `put`, …). It calls `send`,
`prepare_request` and `merge_environment_settings`. The teal nodes are calls
that don't land on a single function of the repository: `isinstance` is a
builtin, and `*.upper` is a method on a value whose type the source doesn't
state. The **Browse**, **Stats** and
**SPARQL** tabs list everything by class, show the most-called and most
complex functions, and run any query.

Before you select anything, a small graph is drawn whole:

![The whole requests graph](images/explorer-graph.png)

A graph of more than 250,000 triples opens on a map of its classes instead.
Click a class to draw its members.

## 3. Ask it questions

`ontosys query` runs SPARQL against the graph. These are the prefixes
ontosys's output uses (see [Output](output.md#two-namespaces)).

Who calls `prepare_request`?

```bash
ontosys query 'PREFIX oc:   <https://ontosys.io/ns/code#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
PREFIX code: <http://example.org/code/>
SELECT ?caller ?file WHERE {
  ?f rdfs:label "prepare_request" .
  ?c oc:calls ?f ; rdfs:label ?caller ; code:filePath ?file .
}'
```

```
caller                                                   file
───────────────────────────────────────────────────────  ────────────────────────
test_unicode_method_name_with_request_object             tests/test_requests.py
…
request                                                  src/requests/sessions.py

13 rows · 0 ms
```

Which functions branch the most?

```bash
ontosys query 'PREFIX oc:   <https://ontosys.io/ns/code#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
PREFIX code: <http://example.org/code/>
SELECT ?function ?file ?cyclomatic WHERE {
  ?f oc:cyclomatic ?cyclomatic ; rdfs:label ?function ; code:filePath ?file .
  FILTER(STRSTARTS(?file, "src/"))
} ORDER BY DESC(?cyclomatic) LIMIT 5'
```

```
function               file                      cyclomatic
─────────────────────  ────────────────────────  ──────────
_encode_files          src/requests/models.py    21
should_bypass_proxies  src/requests/utils.py     19
prepare_body           src/requests/models.py    19
build_digest_header    src/requests/auth.py      19
send                   src/requests/adapters.py  19

5 rows · 0 ms
```

`--format csv` or `--format json` gives output for other programs.

## 4. See what a change reaches

Build two versions side by side. A git worktree is the easy way:

```bash
git worktree add ../requests-2.33.0 v2.33.0
git worktree add ../requests-2.33.1 v2.33.1
(cd ../requests-2.33.0 && ontosys init)
(cd ../requests-2.33.1 && ontosys init)
```

**`diff`** compares the two graphs entity by entity. Each changed function
gets a kind of change: *contract*, *role*, *dependencies*, *implementation* or
*docs*.

```bash
ontosys diff ../requests-2.33.0 ../requests-2.33.1 --out diff.md
```

```markdown
| Kind | Added | Removed | Changed |
|---|---:|---:|---:|
| Functions | 0 | 0 | 12 |
…
- **changed** `_parse_content_type_header` — *implementation* (`utils.py`)
  - oc:cognitive: `6` → `4`
  - code changed
  - oc:maxNesting: `3` → `2`
  - oc:statementCount: `15` → `12`
```

**`impact`** lists, for every function that changed, the functions that call
it, up to three calls away:

```bash
ontosys impact ../requests-2.33.0 ../requests-2.33.1 --out impact.md
```

```markdown
12 functions differ; 85 others call them (within 3 calls).
…
## `_parse_content_type_header` — changed (implementation)

In `src/requests/utils.py`.

**Callers** (6)

- `get_encoding_from_headers` — 1 call away, `src/requests/utils.py`
- `test__parse_content_type_header` — 1 call away, `tests/test_utils.py`, also changed
- `build_response` — 2 calls away, `src/requests/adapters.py`
- `get_unicode_from_response` — 2 calls away, `src/requests/utils.py`
- `test_get_encoding_from_headers` — 2 calls away, `tests/test_utils.py`, also changed
- `send` — 3 calls away, `src/requests/adapters.py`
```

So a rewrite of a header parser reaches `HTTPAdapter.send` through
`build_response`, and both tests that cover it changed too.

These options add more:

- `--hops N` sets how far to follow callers.
- `--history` adds the commits behind each changed function's lines. It reads
  `git blame` and never names a person.
- `--meaning` adds the doc-comment claims a change breaks or fixes, and the
  Markdown documents that mention each function.
- `--json` writes the same result for other programs.

Both commands take either two repositories or two `graph.nt` files.

## 5. Check what the comments promise

`ontosys claims` reads doc comments for a few fixed kinds of promise and checks
each against the graph:

- complexity (`O(n)`, `linear time`, …);
- recursion;
- deprecation;
- for Go, "returns an error" and "panics".

requests makes no such promises, so here is [helm](https://github.com/helm/helm)
(Apache-2.0):

```bash
ontosys claims --all
```

```markdown
| Claim | Confirmed | Contradicted | Unknown | Info |
|---|---:|---:|---:|---:|
| deprecated | 0 | 0 | 0 | 9 |
| panics | 4 | 0 | 1 | 0 |
| recursion | 5 | 0 | 0 | 0 |
| returns-error | 3 | 0 | 3 | 0 |
…
- `symwalk` — internal/sympath/walk.go:67 — *recursion*: "symwalk recursively descends path, calling walkFn." — calls itself 2 times
- `mustToYAML` — pkg/engine/funcs.go:122 — *panics*: "It will panic if there is an error." — calls panic
…
- `Render` — pkg/engine/engine.go:122 — *deprecated*: "Deprecated: Instantiate an Engine and call RenderWithContext instead." — still called by 21 functions
```

A claim is *contradicted* only when the facts prove the opposite. Without
`--all`, only the contradicted ones are listed.

## 6. Keep it current, take it elsewhere

```bash
ontosys build                                   # after you change code
ontosys export graph.ttl                        # Turtle (default)
ontosys export graph.nt --format ntriples       # or jsonld
```

The same source always gives a byte-identical `graph.nt`, so you can compare
builds by checksum and load the graph into any RDF store. See
[Reference](reference.md#loading-into-an-rdf-store).

Every command takes `--path <repo>` to work on another directory, and `--help`
to list its options.
