# Output: what you get

## The folder

```
.ontosys/
├── config.json         # languages and options (see Reference)
├── cost-catalog.ttl    # optional: costs of your own functions, for growth estimates
├── claims/
│   └── complexity.ttl  # optional: your readings of functions' growth
├── cache/
│   └── build.log       # what the last build did, line by line (not committed)
└── data/
    ├── graph.nt        # the graph: canonical N-Triples, sorted, one fact per line
    ├── graph.ttl       # the same graph as Turtle
    ├── complexity.nt   # call graph measures, growth estimates, loops, findings
    ├── code.ttl        # the vocabulary: every term, with SHACL shapes
    ├── graph.json      # what the explorer draws
    ├── docs.json       # comments and Markdown documents
    ├── prepass.json    # C only: the macros the parser rewrote to read the code
    ├── inputs.sha256   # a checksum of every file the build read
    └── build-meta.json # which ontosys built it, from which commit, counts, timings
```

`graph.nt` is the file to keep and compare. The same source gives the same
bytes, so its SHA-256 identifies the graph.

## What is in the graph

For requests v2.34.2 (37 files, 27,873 triples):

| Entity | How many | What it is |
|---|---:|---|
| Function | 706 | every function and method, with its file, lines, docstring, parameters and return type |
| Parameter | 1,314 | each parameter with its type annotation, in order |
| Import | 590 | each name an import binds, with its path and alias |
| Struct | 95 | classes (structs in Go and Rust, classes in Python and TypeScript) |
| Variable, Constant | 73, 33 | module-level names |
| TypeParameter | 66 | generic type parameters |
| File | 36 | each source file, with its language |
| ExternalSymbol | 272 | something called that isn't a single function of the repository |

Go, Rust and TypeScript add their own kinds: traits and interfaces, enums,
impl blocks, fields, type aliases and modules.

### One function, as the graph states it

`_parse_content_type_header` in `src/requests/utils.py`:

| Fact | Value |
|---|---|
| file, lines | `src/requests/utils.py`, 547–566 |
| documentation | "Returns content type and parameters from given header. …" |
| calls | `*.find`, `*.lower`, `*.split`, `*.strip` (methods on values of unstated type) |
| called by | `get_encoding_from_headers`, `test__parse_content_type_header` |
| cyclomatic / cognitive | 4 / 4 |
| statements, loops, deepest nesting | 12, 1, 2 |
| definitionSha256 | `21e55128…`, a hash of the definition's text (moving it to another line doesn't change it) |

### Calls

A call edge (`oc:calls`) points at exactly one function, or it isn't drawn.
When the source doesn't settle which function a call reaches (a method on a
value of unstated type, two definitions a build flag chooses between), the
call points at an `ExternalSymbol` that lists the possible targets as
`oc:candidates`. In requests, 822 calls land on a repository function, and
1,142 land on a symbol: builtins, the standard library, other packages, and
calls that can't be settled. Each language resolves calls by its own rules;
see [Reference](reference.md#supported-languages).

### Fields and the types they name

A type's members are `co:Field` nodes:
- Go and Rust struct fields;
- Python class attributes;
- TypeScript interface properties and class fields;
- JavaScript class fields and a constructor's `this.x = …`;
- a JSDoc `@typedef`'s `@property` lines.

Each has its declared type as written (`code:typeAnnotation`), its doc comment,
its tags, attributes or decorators (`code:hasAttribute`), its value as written
(`oc:initializer`, e.g. a pydantic `Field(...)`), and its place in the file. A
TypeScript `name?:` is `oc:isOptional`. Constants and variables keep their
initializer too. Every named type keeps its doc comment as written, marker
lines included. Each import is one node per imported name, with the name it
takes from its module (`oc:importedName`).

A Go type written over several lines is stated on one line, as Go would write
it there: `interface{runtime.Object; Get(key string) *Thing}`,
``struct{Host string `json:"host"`; Port int}``, `Set(a int, b string) error`.
Members are separated by `; `, parameters by `, `, and comments are left out.

Every member with a declared type also states its wrappers and the name inside
them. The closed list of wrappers is optional, pointer, list and map; `code.ttl`
says what each language's forms give. For Go:

| Fact | `Replicas *int32` | `Address *Address` | `Other *common.Thing` |
|---|---|---|---|
| `oc:typeShape` | `pointer` | `pointer` | `pointer` |
| `oc:baseType` | `int32` | `Address` | `common.Thing` |
| `oc:typeRef` | (a basic type) | the `Address` struct, in its own file | (outside the repository) |
| `oc:typeVia` | | | the `common` import |

Names resolve by each language's own rules, with the call resolver's own
lookups:
- Go: the package, imports, dot imports, and the `go.mod` that owns an import
  path;
- Python: imports, aliases and re-exports;
- TypeScript and JavaScript: imports, re-exports, `export *` and
  `require`;
- Rust: `use`, modules and inline `mod`s.

A `cfg` or build-constraint choice, or a type parameter, links to nothing.

Every Go file links to its `go.mod` (`oc:inModule`). Go declarations keep the
comment groups above their doc (`oc:precededBy`), where controller-gen markers
such as `+genclient` sit, and state their doc's lines (`oc:docStartLine`,
`oc:docEndLine`).

Checked against each language's own tooling, with no wrong link in any:

| Language | Checked against | Links |
|---|---|---:|
| Go | `go/types` | 5,420 |
| Rust | rust-analyzer | 907 |
| TypeScript | the TypeScript compiler | 673 |
| Python | jedi | 331 |

### Complexity and growth

Every function gets structural measures: cyclomatic and cognitive complexity,
nesting, loops, and statements. Its place in the call graph is measured too:
fan-in, fan-out and call cycles.

`complexity.nt` also holds a growth estimate per function: an upper bound such
as O(n) or O(n²), and a lower bound. Each bound states the assumptions it rests
on. When there is no upper bound, the estimate lists every reason instead, such
as a call it can't cost or a loop whose bound depends on data. In requests, 131
of 706 functions have an upper bound. The estimates are read from the syntax,
not proved. See [Reference](reference.md#complexity).

## Two namespaces

ontosys writes two vocabularies, and its own output (diff reports, queries)
abbreviates them like this:

| Prefix | Namespace | Holds |
|---|---|---|
| `oc:` | `https://ontosys.io/ns/code#` | calls, candidates, complexity, growth estimates; declared in `code.ttl` |
| `code:` | `http://example.org/code/` | structure: `filePath`, `startLine`, `documentation`, `hasImport`, … |
| `co:` | `http://codeontology.org/ontology/` | `Function`, `Parameter`, `File`, `hasMethod`, `hasParameter` |
| `rdfs:` | `http://www.w3.org/2000/01/rdf-schema#` | `label`: every entity's name |
| `cx:` | `https://ontosys.io/ns/c#` | C constructs (macros, includes, the older C call edges) |

The [Reference](reference.md) and `code.ttl` write the first namespace as
`code:`. In a query, declare the prefixes as the examples in
[Usage](usage.md#ask-it-questions) do.

## How accurate is it

Each language's declarations and call edges were checked against that
language's own tooling, run on real open-source repositories:

| Language | Checked against | Call edges checked | Disagreements | Calls found |
|---|---|---:|---:|---|
| Go | `go/types` | 64,579 | 0 | 93–98% |
| Rust | rust-analyzer | 19,218 | 1¹ | 73–96% |
| Python | jedi | 5,731 | 0 | 71–93% |
| TypeScript, JavaScript | the TypeScript compiler | 2,316 | 0 | 95.7–100% |
| C | clang | 14,206 | 0 | 99.5–100% |

¹ The one edge is in a file rust-analyzer treats as disabled by `cfg`; the
edge follows the file's own `use`.

"Calls found" is the share of calls into the repository that became an edge.
Nearly every other one is listed among the candidates of the symbol the caller
points at. Declarations were checked the same way, against each language's own
parser (`syn`, TypeScript's parser, Python's `ast`, `go/parser`). The
[Reference](reference.md) says what was measured where, and what isn't
followed yet.
