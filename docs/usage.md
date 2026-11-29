# Usage

Each command run on [requests](https://github.com/psf/requests), the Python
HTTP library. The output is real; `…` marks cuts.

## Build the graph

```bash
git clone https://github.com/psf/requests && cd requests
git checkout v2.34.2
ontosys init
```

```
ℹ Languages: Rust, Python, TypeScript, JavaScript, Go
  Found 37 files to process
  ✓ Parsed: 37 files
ℹ Project: requests
  Generated 27873 RDF triples
…
✓ Build complete!
```

`init` creates `.ontosys/`, picks the languages (C only when the repository has
`.c` files) and builds the graph, here in 0.2 seconds. After you change code,
run `ontosys build`. `ontosys stats` summarizes the last build.

`.ontosys/` is meant to be committed; its own `.gitignore` leaves out the cache.

## Ask it questions

`ontosys query` runs SPARQL. Who calls `prepare_request`?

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

The functions that branch most:

```bash
ontosys query 'PREFIX oc: <https://ontosys.io/ns/code#> PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
SELECT ?function ?n WHERE { ?f oc:cyclomatic ?n ; rdfs:label ?function } ORDER BY DESC(?n) LIMIT 5'
```

```
function               n
─────────────────────  ──
_encode_files          21
should_bypass_proxies  19
…
```

Add `--format csv` or `--format json` to read the result from another program.
[Output](output.md) lists what you can ask about.

## Compare two versions

Build each version in its own checkout. A git worktree is the quick way:

```bash
git worktree add ../requests-2.33.0 v2.33.0
git worktree add ../requests-2.33.1 v2.33.1
(cd ../requests-2.33.0 && ontosys init)
(cd ../requests-2.33.1 && ontosys init)
```

`diff` lists what changed, entity by entity, and what kind of change it was:

```bash
ontosys diff ../requests-2.33.0 ../requests-2.33.1 --out diff.md
```

```
| Functions | 0 | 0 | 5 |
| Constants | 0 | 0 | 4 |
| Variables | 0 | 0 | 2 |
…
- **changed** `_parse_content_type_header` — *implementation* (`utils.py`)
  - oc:cognitive: `6` → `4`
  - code changed
  - oc:maxNesting: `3` → `2`
  - oc:statementCount: `15` → `12`
…
- `_VALID_HEADER_NAME_RE_STR` (`src/requests/_internal_utils.py`)
  - oc:initializer: `re.compile(r"^[^:\s][^:\r\n]*$")` → `re.compile(r"^[^:\s][^:\r\n]*\Z")`
```

The release rewrote a parser, and it tightened header validation: `$` became
`\Z`, so a header ending in a newline no longer passes.

`impact` lists each changed function with the functions that call it, up to
three calls away:

```bash
ontosys impact ../requests-2.33.0 ../requests-2.33.1 --out impact.md
```

```
5 functions differ; 6 others call them (within 3 calls).
…
## `_parse_content_type_header` — changed (implementation)
- `get_encoding_from_headers` — 1 call away, `src/requests/utils.py`
- `test__parse_content_type_header` — 1 call away, `tests/test_utils.py`, also changed
- `build_response` — 2 calls away, `src/requests/adapters.py`
- `get_unicode_from_response` — 2 calls away, `src/requests/utils.py`
- `test_get_encoding_from_headers` — 2 calls away, `tests/test_utils.py`, also changed
- `send` — 3 calls away, `src/requests/adapters.py`
```

Options for `impact`:

- `--hops N`: how far to follow callers.
- `--history`: the commits behind each changed function's lines, read from
  `git blame`, with no names.
- `--meaning`: the doc-comment claims a change breaks or fixes, and the
  Markdown documents that mention each function.
- `--json FILE`: the same result, for another program.

Both commands also accept two `graph.nt` files.

## Browse it

```bash
ontosys serve --open                          # http://localhost:3000
ontosys serve --open --compare ../requests-2.33.0  # also show what changed
```

Search for a function, then press **draw** beside a group in the panel to put
those entities on the canvas. In *calls* under "who points here" are its
callers; in *calls* under "travel from here" are what it calls.

![Session.request: its callers on the left, what it calls on the right](images/callers-callees.png)

*`Session.request` in requests 2.33.1: seven HTTP-verb methods and three tests call it. It calls
four functions of requests. The teal nodes are calls ontosys could not settle
to one function, such as a method on a value whose type the source doesn't
state.*

With `--compare`, changed entities are ringed (see the picture in the
[README](../README.md)). The panel shows what changed in the selected one:

<img src="images/change-panel.png" alt="The panel for a changed function: its metrics before and after" width="360">

A graph with more than 250,000 triples opens on a map of its classes. Click a
class to draw its members. The **Browse**, **Stats** and **SPARQL** tabs list
entities by class, show the most-called and most complex functions, and run
queries.

## Check what doc comments promise

`claims` reads fixed phrases in doc comments and checks each against the graph:
complexity (`O(n)`, …), recursion, deprecation, and for Go "returns an error"
and "panics". On [helm](https://github.com/helm/helm):

```bash
ontosys claims --all
```

```
| deprecated | 0 | 0 | 0 | 9 |
| panics | 4 | 0 | 1 | 0 |
| recursion | 5 | 0 | 0 | 0 |
| returns-error | 3 | 0 | 3 | 0 |
…
- `symwalk` — internal/sympath/walk.go:67 — *recursion*: "symwalk recursively descends path, calling walkFn." — calls itself 2 times
- `Render` — pkg/engine/engine.go:122 — *deprecated*: "Deprecated: Instantiate an Engine and call RenderWithContext instead." — still called by 21 functions
```

A claim is *contradicted* only when the graph proves the opposite. Without
`--all`, only contradicted claims are listed.

## Export

```bash
ontosys export graph.ttl                     # Turtle
ontosys export graph.nt --format ntriples    # or jsonld
```

The same source always gives a byte-identical `graph.nt`.
[Reference](reference.md#loading-into-an-rdf-store) shows how to load it into
an RDF store. Every command takes `--path <repo>` and `--help`.
