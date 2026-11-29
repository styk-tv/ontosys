# OntoSys

A multi-language code knowledge graph system that extracts semantic information from Git repositories, maps to formal ontologies (BFO 2020 / CodeOntology), and provides interactive visualization.

## Features

- **Multi-Language Support**: C, Go, Python, TypeScript and JavaScript (tree-sitter syntax trees), Rust, plus a Markdown docs layer
- **Generic C**: macros that defeat a syntax tree (loop headers, annotations) are derived from the scanned tree's own `#define`s — no project-specific code, any repository or any carved-out part of one
- **Function Complexity**: structure (cyclomatic, cognitive, nesting, loops), call-graph relationships, growth estimates (O, Ω) read from the syntax, each with the assumptions it rests on and every unknown counted by its reason, and readings tied to a definition's hash — see [Complexity](#complexity) and [Known Limitations](#known-limitations)
- **Survey**: `ontosys survey` reads every `.ontosys/` folder on a machine into a private ledger and reports progression
- **Semantic Diff**: `ontosys diff` compares two builds entity by entity, in ontology terms
- **Deterministic Output**: version-independent IRIs and canonical triple order — identical sources give byte-identical graphs
- **Formal Ontologies**: Based on CodeOntology with BFO 2020 foundations
- **Type-Safe Pipeline**: Compile-time guarantees via type-state pattern
- **Interactive Visualization**: Full-screen graph browser with filtering
- **RDF Export**: Turtle, N-Triples, JSON-LD formats

## Quick Start

```bash
# Build the CLI
cargo build --release

# Navigate to any git repository
cd /path/to/your/project

# Initialize .ontosys/ folder
ontosys init

# Build the knowledge graph
ontosys build

# Start the visualization server
ontosys serve --open
```

## CLI Commands

```
USAGE:
    ontosys [OPTIONS] <COMMAND>

COMMANDS:
    init      Initialize .ontosys/ folder in a git repository
    build     Build/rebuild the knowledge graph from source files
    stats     Show statistics about the knowledge graph
    serve     Explore the graph in the browser (SPARQL-backed; --compare for a delta)
    query     Run a SPARQL query against the built graph
    export    Export the graph to a file
    watch     Watch for file changes and rebuild automatically
    diff      Semantic diff of two builds (repositories or graph.nt files)
    survey    Read every .ontosys/ under some roots into a ledger; report progression
    clean     Clean the .ontosys folder

OPTIONS:
    -p, --path <PATH>    Path to repository (defaults to current directory)
    -v, --verbose        Verbose output
```

### Examples

```bash
# Initialize with verbose output
ontosys init -v

# Build only specific languages
ontosys build --languages rust,python

# Build with 8 parallel workers
ontosys build --jobs 8

# Start server on custom port
ontosys serve --port 8080 --open

# SPARQL over the built graph (table, csv or json)
ontosys query 'PREFIX cx: <https://ontosys.io/ns/c#>
  SELECT ?f ?c WHERE { ?f cx:complexity ?c } ORDER BY DESC(?c) LIMIT 10'

# Explore a build, with another build of the same project as the baseline
ontosys serve --open --compare ../project-v1

# Compare two builds of the same project semantically
ontosys diff ../project-v1 ../project-v2 --out report.md --json report.json

# Export as Turtle
ontosys export ./graph.ttl --format turtle

# Show stats
ontosys stats
```

## .ontosys/ Folder Structure

```
.ontosys/
├── config.json       # Configuration
├── cost-catalog.ttl  # Optional: this repository's own costs and size caps
├── claims/
│   └── complexity.ttl # Optional: readings of functions' growth
├── data/
│   ├── graph.ttl     # RDF in Turtle format
│   ├── graph.nt      # RDF in N-Triples format
│   ├── complexity.nt # Call graph, growth estimates, loops, blockers, findings, claims
│   ├── code.ttl      # The vocabulary (and SHACL shapes) of every code# term
│   ├── prepass.json  # C: the loop and erased macros derived from the tree
│   ├── graph.json    # JSON-LD for visualization (an overview above 250k triples)
│   ├── docs.json     # Comments + markdown docs metadata
│   ├── inputs.sha256 # sha256sum list of every file the build read
│   └── build-meta.json
├── cache/            # Parsed AST cache
├── exports/          # Exported files
└── viz/              # Visualization assets
```

## Supported Languages

| Language | Extensions | Extraction |
|----------|-----------|------------|
| C | `.c`, `.h` | tree-sitter syntax tree: functions (signature, header comment, calls, identifiers, diagnostic messages, body hash), prototypes, structs/fields, enums, typedefs, macros, globals, includes |
| Go | `.go` | tree-sitter syntax tree: package clause, imports, functions, methods grouped by receiver type, structs with fields (embedded fields, tags), interfaces (embedded interfaces), defined types and aliases, constants and variables, generics — each with its real span |
| Rust | `.rs` | tree-sitter syntax tree: structs with their fields, enums with their variants, traits, impl blocks, functions and methods (generics, parameters, return type, `async`/`const`/`unsafe`/`extern`), every `use`, `mod`, `const`, `static`, type alias and `macro_rules!`, doc comments and attributes — each with its real span; items a macro declares are read too |
| Python | `.py` | tree-sitter syntax tree: classes, functions and methods (decorators, parameters, return type, docstring), every name an import binds, module-level assignments: `UPPER_CASE` names as constants, others as variables |
| TypeScript | `.ts`, `.tsx` | tree-sitter syntax tree: classes, interfaces, type aliases, enums; functions, methods, accessors, constructors and the functions that variables, object properties and class fields hold; imports, re-exports and `require`; module-level constants and variables |
| JavaScript | `.js`, `.jsx`, `.mjs`, `.cjs` | the same, from the JavaScript grammar (JSX included) |
| Markdown | `.md` | Docs layer: ATX-heading outline + verbatim content into `docs.json` |

C, Go, Rust, Python, TypeScript and JavaScript are parsed into real syntax trees
(tree-sitter-c, -go, -rust, -python, -typescript, -javascript). Every declaration
carries its location: `filePath` relative to the repository, its start line and its
end line (a parser that does not know where a declaration ends writes no end, and
never guesses a one-line span).

Rust follows `syn`, the parser Rust's own tooling uses. A declaration starts on the
line of its name and ends where its tree ends. A `fn` is a function wherever it is
(a free function, a method, a trait method, one nested in another); an impl block is
named for its trait and its type (`Display-for-Point`, `inherent-for-Point`,
generics left out); a `use` is one statement however many lines it spans; a
struct's fields (a tuple's by position) and an enum's variants are declared, with
their types, visibility and docs. A macro invoked where an item stands
(`cfg_net! { pub fn f() {} }`, `thread_local! { static X: u8 = 0; }`), a closure
given to a macro call (`rgtest!(name, |dir| { const X: u8 = 1; })`) and what a
`macro_rules!` template declares without naming it by a fragment are read as code
when their tokens parse; `fn $name()` declares nothing. Measured against `syn` on
five repositories (22,000 declarations in the largest, item macros opened by `syn`
too): every declaration `syn` sees is declared with its span, field, variant and
macro; what `syn` cannot open (a closure given to a macro call, a template) is
declared besides. Every function the complexity scan finds has its declaration,
functions in macros included.

TypeScript and JavaScript follow TypeScript's own parser. A declaration starts
on the line of its name and ends where its tree ends (a function a variable
holds ends where the function does). Declared: classes (decorators and
`abstract` as attributes), interfaces (with what they extend), type aliases,
enums, functions (overload signatures and `declare function` too), methods,
accessors, constructors, `#private` members, the functions that `const f = () =>`,
`const f = function`, an object property (`{ f() {}, g: () => {} }`) and a class
field hold, JSDoc as documentation, `import` (one per statement; the default or
namespace name is its alias), `export … from`, `import x = require()` and a
top-level `const x = require("m")`; and the names a module binds at its top
level: `const` as a constant, `let` and `var` as variables. A function-local
`const` is not a module constant. Measured against TypeScript's own parser on
four repositories (12,500 entities in the largest) every declaration, span, import
and binding matches, and every function the complexity scan finds has its
declaration.

Python follows Python's own `ast` (calls: see *Python calls*). A class or function spans from its `def` or
`class` line (not its decorators) to its last statement (not the comments
after it); a `def` is a function wherever it is (a method, a nested or a
conditional function); a docstring belongs to the definition it is in; each
name an import binds is one import (`import a, b`, `from m import (p, q)`,
`from __future__ import annotations`); module-level assignments are each
target of `A = B = …` and `NAME: T = …`, not tuple, attribute or augmented
targets, nor anything nested in a block. Measured against `ast` on three
repositories (2,500 to 17,000 entities each) every definition, span, import and
binding matches.

### C calls

C states its calls twice. `cx:calls` is what it always was: the same file, then a
header's `static inline`, then the one non-static definition whose directory
shares the most with the caller's (a guess between two programs' functions of one
name). `code:calls`, the predicate every language shares, states only what C's
linking makes certain:

- a definition in the caller's translation unit: the file itself, a `.c` file it
  `#include`s, a header's `static inline` that it includes (through other headers
  too); unless that definition is under `#if`/`#ifdef` (an include guard is not)
  and a definition with external linkage elsewhere could be linked instead;
- otherwise the one definition with external linkage in the repository.

Two or more are what the build picks between (two programs, two `#ifdef` builds):
the call points at a `code:ExternalSymbol` listing them as `code:candidates`, and
links to none. A call through a parameter (a callback) is no edge; a function-like
macro is a definition like a function; a name nothing defines is external.
A macro is the call where the file sees it: defined in the file, or in a
header it includes (through other headers, and through `#include NAME` where the
file defines `NAME` as a path); a header also sees the macros of the files that
include it. Function-like macros and object-like aliases (`#define hi_s_free
hi_free`) alike. `impact` and `claims` read a C graph through `code:calls` when it
states them, and the complexity model (fan-in, fan-out, cycles, growth estimates)
reads the same answer, calls inside macro bodies included (read from the
macro's file).

Measured against clang (its AST of every translation unit: each call's
declaration, and whether its definition is in the unit) on two repositories, Lua
and Redis with its vendored libraries: of 14,206 edges to a definition in the
caller's unit none is wrong; 13,628 more link to the only definition with external
linkage, which clang leaves to the linker. 99.5% (Redis) and 100% (Lua) of the
certain edges are `code:calls` edges; the rest are candidates (a header function
under `#if`) or functions a macro defines. Of the calls where `cx:calls` guesses
among several definitions, clang confirms 76, refutes 12 (a `.c` file included
by another) and cannot judge 12, on Redis. Moving the estimates to this answer
gave 16 more exact bounds on Lua (none lost), and on Redis 122 more and 65 fewer
(calls now ambiguous, or into macros behind jemalloc's `configure`-generated
preamble), with 8 bounds corrected from O(1) to O(n) (a macro of a header the
file does not include, `#define snprintf c99_snprintf`, had stood for
`snprintf`).

### Go

A Go file maps onto the same classes as the other languages:

| Go | Graph |
|----|-------|
| `package p` | a `Module` per file (a package spans files; the items stay file-scoped, like every non-C language) |
| `import` | `Import` (`importAlias`; a dot import is `isGlobImport`, a blank import has the alias `_`) |
| `func` | `Function` |
| `func (r *T) M()` | `Implementation` for `T` (one per file and receiver type) holding the method; the receiver is the first parameter, marked `isSelfParameter` |
| `type T struct` | `Struct` with `Field`s; an embedded field is named by its type and marked `isEmbedded`; a struct tag is a `hasAttribute` literal |
| `type T interface` | `Trait`; embedded interfaces are `rdfs:subClassOf` literals; a type set (`~int | ~string`) is a constraint, not an embedding |
| `type T U`, `type T = U` | `TypeAlias` |
| `const`, `var` | `Constant` / `Variable` |

Exported means an upper-case first letter. A `//go:` directive above a
function is an attribute, not documentation. Declarations inside a body are
not declarations, and a blank (`_`) name is not recorded. Whether a file is a
test (`_test.go`), generated or build-constrained is read from its `filePath`
and header; it is not a separate fact.

**Calls.** Every Go call that the source settles is an edge of the graph:
`code:calls` from the function to the repository function it names. The
source settles a bare `f()` (the function `f` of the same package, in any of
its files, or of a package it dot-imports), `pkg.F()` (the function `F` of the
package that import path names, where a module of the repository owns the
path: `go.mod` files are read, the longest module path wins, and a package is
bound by its clause name, not by the last element of its path) and `recv.M()`
where the source writes the type of `recv`. It writes it as a parameter or
result type, a `var x T`, a composite literal (`&T{}`, `T{}`), `new(T)`, a type
assertion, a field of a struct type (through embedded fields), the declared
result of a function or method the call names (`x := NewT()`, `x, err :=
s.Open()`, `NewT().M()`), the element of a slice, array, map or channel it
ranges over or indexes, or a named type of any of those. The method is then
`M` of that type, or promoted from a type it embeds; a field of function type
is a call through a value; a type declared outside the repository (`os.File`,
`error`) is an external symbol named for it. A name the function binds itself
hides the package's from the end of its declaration to the end of its block,
and an inner binding has its own type.

A call the source does not settle points at a `code:ExternalSymbol`: a name
nothing in the repository declares (`fmt.Println`, `len`), a method of a type
declared outside it (`os.File.Close`), a method on a value whose type the
source does not state (`*.Close`) or a call on an interface. A method on a value
of unwritten type lists every repository method of that name as
`code:candidates`; a call on an interface lists the methods of that name on the
repository types that have every method the interface lists. A candidate is
possible, never asserted; no caller is linked to it, not even when it is the
only one. Fan-in, fan-out, call cycles and the growth estimates
read the same answer.

Measured against `go/types` (the true static callee of every call) on six
Apache-2.0 repositories, 64,579 edges: every edge is the callee `go/types`
names (precision 1.0000 on each repository). Between 93% and 98% of the true
static calls to repository functions are edges. Every other one is listed as a
candidate of the symbol the caller points at, except five calls made from a
file the repository's own `.gitignore` excludes.

### Python calls

A Python call is an edge of the graph (`code:calls`), by the same rule as Go's:
what the source says it names and nothing it does not. The source settles

- a name the function or a function around it defines (a nested `def`), or its
  module defines (a function, or a class: calling a class is calling its
  `__init__`, found through its bases in the repository), or an import brings
  from a module of the repository (`from .util import f`, `import pkg.util as u`,
  `from pkg import f` through the `__init__.py` that re-exports it, `import *`);
  a module is found under a source root (a directory that is not itself a
  package), through namespace packages too;
- `self.m()` and `cls.m()` (the method of the class or its bases), `super().m()`,
  `Class.m()`, and `obj.m()` where the type of `obj` is written: a parameter or
  variable annotation, `x = Foo()` or the call of a function annotated `-> Foo`,
  a module-level value, `self.attr` as the class gives it (`self.attr = Foo()`,
  `attr: Foo`), the result of a method or a `@property` with a return annotation.
  A name bound twice to different types has none.

A name the function binds itself (a parameter, a variable, a `for` target)
hides the module's: calling it is a call through a value. A module the
repository does not hold is external, named by the module (`json.dumps`,
`os.path.join`), not by its alias. A method on a value whose type the source
does not state lists every repository method of that name as candidates and
links to none, even to one; a name defined in one branch and imported in another
is both, and so is ambiguous. `self.m()` runs a subclass's override when there
is one: the edge is the method the source names, and the override is not
followed.

Measured against `jedi` (every call site resolved to its definition, imports
read inside the repository only) on four repositories: of 5,731 edges `jedi`
could judge, every one is the definition `jedi` names (precision 1.0000 on each
repository); 71% to 93% of the definitions `jedi` finds in the repository are
edges, and nearly every other one is a candidate.

### Rust calls

A Rust call is an edge of the graph (`code:calls`), by the same rule: what the
source says it names and nothing it does not. The source settles

- a name the function declares inside it (a nested `fn`) or its module defines,
  or a `use` brings: the module tree as `mod` declares it (`x.rs`, `x/mod.rs`,
  inline modules, `#[path]`, a crate root's modules beside it), `crate::`,
  `self::`, `super::`, a crate of the workspace by its `Cargo.toml` name, globs
  and re-exports followed, a `use` in the function's own body first;
- `Type::f()` and `Self::f()` (an associated function, found the way Rust finds
  it: the type's own impl blocks first, then its trait impls, then a trait's
  default method), and `x.m()` where the type of `x` is written: `self` (its impl's
  type, or the type `self: Pin<&mut Self>` writes), a parameter or `let`
  annotation, a struct literal, a field's declared type, the return type of a
  function or method (`-> Self`, `Option`/`Result` through `?`, `unwrap`,
  `expect`), `Box`, `Rc` and `Arc` through to what they hold. A `let` binds
  from the end of its statement (`let m = m();` calls the function) to the end of
  its block; a name bound twice at one place to different types has none.

A name the function binds itself is a value: calling it is a call through a
value. An `async fn` gives a future until `.await`. An explicit deref (`(*x).m()`)
is not followed. A method of a generic parameter, `impl Trait` or `dyn Trait`
lists the methods of that name the repository's impls of the trait give (and its
default) as candidates and links to none, even to one; so does a repository trait
implemented for a type outside the repository (the type's own methods come first
and the source does not show them). A name declared and imported in one module
(two `cfg` alternatives) is ambiguous. Code inside a macro is read where it reads
as code: an item macro's items, a closure given to a macro call, the calls in a
macro's arguments (a call there to the function itself is a candidate: a macro may
rewrite what it is given). A crate outside the repository, `std` and the prelude
are external (`Vec::push`, `std::mem::swap`, `println!`).

Measured against `rust-analyzer` (its SCIP index: every call site's name resolved
to its definition) on five repositories, 19,218 edges it could judge: every edge
is the definition `rust-analyzer` names, except one in a file `rust-analyzer`
reads as cfg-disabled on the host where the edge follows the file's own `use`.
Between 73% (tokio, whose code is mostly in `cfg_*!` macros) and 96% of the
definitions `rust-analyzer` finds in the repository are edges; nearly every
other one is a candidate.

### JavaScript and TypeScript calls

A JavaScript or TypeScript call is an edge of the graph (`code:calls`), by the
same rule: what the source says it names and nothing it does not. The source
settles

- a name the function or a function around it declares, or its module
  defines, or an import brings from a module of the repository: `import { a as
  b }`, `import d`, `import * as ns`, `export … from` and `export *` followed
  through any depth, `require('./m')` and `const { a } = require('./m')`
  (inside a function too), `module.exports = fn` and `exports.f = g`, a
  relative path with or without its extension, `index` files, and `.js` naming
  the `.ts` source; a bare import names a package of the repository through
  its `package.json` (its `name`, and its entry: `source`, `module`, `main`,
  `types`, `exports`, a built path mapped to its source);
- `new Foo()` (the constructor, found through `extends`), `super(…)`,
  `this.m()`, `super.m()`, `Class.m()`, and `obj.m()` where the type of `obj` is
  written: a parameter, variable or property annotation, `new Foo()`, `as Foo`,
  the call of a function annotated `: Foo`, an `await` of one annotated
  `Promise<Foo>`, `this.p` as the class gives it (a declaration, a
  constructor parameter property, `this.p = new Foo()`), a name bound to
  `this` (`const self = this`), a module-level value. A property that is only
  ever a name of a function (`public getSpan = getSpan;`) is that function.
  A declared type wins over what is assigned; a name bound twice to different
  types has none.

A name the function binds itself (a parameter, a variable, a `for` target)
hides the module's: calling it is a call through a value. `this` inside a
`function` expression is not the method's. A type parameter (`T`) is no class.
A package the repository does not hold is external, named by the module
(`fs.readFile`, `lodash.map`); so is a global (`console.log`, `Object.keys`).
A method on a value whose type the source does not state lists every
repository method of that name as candidates and links to none, even to one;
a method of an interface lists the methods of that name on the classes that
`implements` it (or extend such a class), and links to none.

Measured against the TypeScript compiler (`getResolvedSignature` on every call
site, workspace packages mapped to their sources) on three repositories, 2,316
edges: every edge is a function the compiler names (precision 1.0000 on each).
Between 95.7% (the largest) and 100% of the functions the compiler finds in the
repository are edges; nearly every other one is a candidate, or a call
to a function declared inside another function (a `const f = () => …` inside a
function has a declaration but no facts of its own, so a call to it stays a call
through a value), or written `obj['name'](…)`.

A `vendor/` directory is skipped when it holds `modules.txt` (the directory
`go mod vendor` writes); a directory that is only named `vendor` is read.
`testdata/` directories are read.

The project is what git considers the repository: files ignored by
`.gitignore`, `.git/info/exclude` or the global excludes (a virtualenv, build
output) are not read; hidden but tracked directories such as `.github/` are.

`build-meta.json` names what a build read and wrote: `ontosys_version`,
`timestamp`, `git_head` and `git_dirty` (HEAD's commit, and whether the
working tree differed from it, `.ontosys/` excluded), `graph_sha256` (of
`graph.nt` as written; `graph.nt` is sorted and deterministic, so the same
tree, version and config give the same bytes), `inputs_sha256` (of
`inputs.sha256`), and `unparsed_by_extension` (files inside the repository
that no parser read, so silence is never mistaken for coverage). From the
repository root, `sha256sum -c .ontosys/data/inputs.sha256` names every input
that changed since the build. It also names the tool: `ontosys_commit` and
`ontosys_dirty` (the ontosys build that wrote the folder), `complexity_sha256`
and `complexity_method`, and a `complexity` summary (per language: functions
analysed and attached; functions by estimate basis, by reason an upper bound
is missing and by assumption; loops by bound class; findings; claims; and the
unlock list).

## Complexity

ontosys keeps facts about a function apart from estimates about it. All terms
are in `https://ontosys.io/ns/code#` and declared, with SHACL shapes, in
`ontology/code.ttl` (copied to `.ontosys/data/code.ttl`).

- **Structure (graph.nt)**, per function: `code:statementCount`,
  `code:cyclomatic` (1 + decision points), `code:cognitive`,
  `code:maxNesting`, `code:loopCount`, `code:maxLoopNesting`,
  `code:selfCalls` and `code:definitionSha256` (the definition's bytes as they
  are in the file, from its first decorator or attribute). One engine walks
  any tree-sitter function body; a profile per grammar (C, Rust, Python,
  JavaScript, TypeScript, TSX, Go) names its decision points, loops and calls.
  Named nested functions are their own functions; closures, lambdas and arrow
  functions count inside the function that contains them. For Rust, Python,
  Go and JS/TS, the facts attach to the line parsers' declarations by the line
  of each function's name; what cannot be attached is counted by cause.
- **Relationships (complexity.nt)**: `code:fanIn`, `code:fanOut`,
  `code:externalCallCount`, call cycles (`code:CallCycle`), and loop depth
  through repository calls. C macro calls link to their definitions
  (`code:resolvesTo`).
- **Growth (complexity.nt)**, one `code:GrowthEstimate` per function: an
  upper class (O(1) … O(n^k), O(b^n), rounded up, exact form kept) only when
  nothing in the body is unknown; a lower class counting only work that runs
  on every path; the size expressions as written; every assumption the bounds
  rest on; and, when there is no upper bound, every reason why
  (`code:blockedBy`: an uncosted, indirect, ambiguous or cyclic call, a
  blocked callee, a data-dependent or unbounded loop, unstructured flow, or
  parse errors). Loops, blockers and findings (a linear call in a loop
  condition, list membership, concatenation or a sort inside a loop, nested
  loops over one collection, recursion that recomputes) are evidence nodes.

  The estimates are read from the syntax, not proved. A counted loop is
  classified by its start, the direction of its step and its whole bound
  (`for (i = n; i > 0; i--)` is linear in `n`; a bound of `2 * n` is not a
  constant); a loop that runs while a value holds counts only when its body
  advances that value along a structure (`p = p->next`, `stack.pop()`), and
  a bound whose collection grows in the body is data-dependent. A loop that
  may run zero times (an unknown start, a generator expression, a constant
  range that is empty) adds nothing to the lower bound; neither does code
  after a `continue` or `break` in its loop, inside a lambda, or after a
  `return` inside a loop. Calling a generator or async function costs its
  caller no lower bound. A function handed to a higher-order call (`qsort`'s
  comparator, `map(f, xs)`, a lambda given to `sort`) is charged as many
  times as the catalog says the call may run it; a callback the analysis
  cannot name is an indirect call. Each classified loop records the
  `LoopShape` assumption: its bound holds only if nothing outside the text
  changes the loop's variables.
- **Costs** come from `ontology/cost-catalog.ttl` (worst case first, for any
  implementation; average and amortized costs are recorded, never used as
  bounds), from C macro bodies, and from a repository's own
  `.ontosys/cost-catalog.ttl`. An overlay entry states the cost of one of the
  repository's own functions or macros for its callers (recorded as the
  `OverlayCost` assumption; the function's own estimate stays derived from
  its body), and a size cap applies to a size only when every name in it is
  capped:

  ```turtle
  @prefix code: <https://ontosys.io/ns/code#> .
  [] a code:SizeCap ; code:sizeName "npos" ; code:cappedBy "MAXNUMPOS" .
  [] a code:CostEntry ; code:language "c" ; code:operation "find_entry" ;
     code:worstClass code:OLogN ; code:sizeOf "arg1" ; code:source "read 2026-11" .
  ```

  The build-meta unlock list names which uncatalogued callees keep the most
  functions without an upper bound, so the most useful entries are obvious.
  build-meta also records the overlay's and the claims' sha256 (their edits
  are input changes, not tool changes) and the time each phase took
  (`timings_ms`, with `call_edges`).
- **Claims**: a reading of a function, written to
  `.ontosys/claims/complexity.ttl` with the `code:definitionSha256` it was made
  against, is copied into complexity.nt on every build as current while the
  definition is byte-for-byte unchanged, and stale after.

## Survey

```bash
ontosys survey ~/code --depth 4            # read every .ontosys/ below ~/code
ontosys survey --report                    # progression per folder
ontosys survey --rebuild ~/code/some-repo  # measure HEAD in a temporary clone
```

`survey` only reads. Each folder gets one snapshot appended to
`~/.ontosys/survey/ledger.jsonl` (`--ledger` to choose): which ontosys built
it, from which tree, its digests, functions per language, complexity spreads
and summary, and its staleness (`stale-tool`, `stale-tree`, `no-meta`,
`current`). `--report` compares each folder's latest snapshot with the
previous one made by the same ontosys commit, so a tool change is never read
as a code change. `--rebuild` builds a repository's HEAD in a temporary clone
and leaves the owner's tree untouched.

C extraction details:

- **Body hash** — FNV-1a over the non-comment tokens of a function body: it
  changes when the code changes, not when comments, whitespace or line
  positions do.
- **Call resolution** — by paths only, so any layout resolves the same way: a
  definition in the caller's own file, then a static inline in a header, then
  the single definition whose directory shares the most leading directories
  with the caller's, then the single definition anywhere; anything else
  becomes `cx:ExternalSymbol`.
- **Parse recovery** — a length-preserving prepass derived from the scanned
  tree's own `#define`s: a function-like macro whose expansion opens a
  `for`/`while` header (`foreach(lc, list)`) is rewritten to
  `while (lc, list)`, and a macro that expands to nothing or only to compiler
  attributes is blanked (preprocessor lines keep their bytes, so include
  guards survive). `#ifdef` alternatives must agree, and macros defined
  through other macros are followed. The derived lists are written to
  `prepass.json`, with counts in `build-meta.json`, including indented
  `NAME(args)` statements whose macro no scanned file defines (a carved-out
  section's blind spot). Files that still have errors are re-parsed with
  conditional-compilation lines and bare `MACRO(args)` lines blanked, and the
  cleaner parse is kept. Each file records `cx:parseErrors`.

## Semantic Diff

```bash
ontosys diff path/to/old-checkout path/to/new-checkout --out report.md --json report.json
```

Both arguments may be repositories (their `.ontosys/data/graph.nt` is used) or
`.nt` files. Because instance IRIs are built from the project name and
repository paths / natural keys only, the same entity has the same IRI in both
builds, and the comparison is a streaming merge of two sorted files.
Differences are grouped by entity and reported by kind — types, macros,
globals, files, then functions per directory — with each changed function
classified as a *contract*, *role*, *dependencies*, *implementation* or
*docs* change. Line-number facts are ignored, and functions that move between
files unchanged are reported as moves.

It reads every language the same way: functions, structs and classes, enums,
traits and interfaces, type aliases, constants, imports, fields, parameters
and files each have a section; a function's parameters, its `oc:calls` edges
(where the language states them, today Go) and its `oc:definitionSha256` decide
its kind of change; a move is a function of the same name and the same
`oc:definitionSha256` that changed file. `--json` lists every changed entity
with its class, file, parent (a parameter's function) and the facts added and
removed, and a `moves` list; a moved function and its parameters are in
`moves` only.

The project name in IRIs comes from `project` in `.ontosys/config.json`, else
the basename of `remote.origin.url`, else the directory name — so two
worktrees of one repository produce comparable graphs.

## Impact

```bash
ontosys impact path/to/old-checkout path/to/new-checkout --json impact.json --out impact.md
```

What a change reaches. Every function the two builds differ in (added,
removed, moved or changed, with the kind of change `diff` gives it) is listed
with the functions that call it, nearest first up to `--hops` calls away
(default 3) and at most `--max` per function (default 200; the rest are
counted), each marked *also changed* when the change touched it too. A caller
is a function with a call edge to the changed one. A *possible* caller calls
through a value whose type the call does not write, and the changed function
is one of the methods it may be (see *Calls* under Go): possible, never
asserted, and not followed further. A removed function is listed with the
callers it had in the old build.

`--meaning` adds, for each changed function, which claims of its doc comment
the change breaks or fixes and which documents name it (see *Claims*).

`--history` adds, for each function that existed before, the commits behind
its lines in the old build (up to `--history-commits`, default 5): read from
`git blame` over the function's lines when asked, not stored in a graph (a
graph is the same for the same commit; history is not, a shallow clone has less
of it). Each commit has its date, subject, body (trailers removed, addresses
redacted), the `#123` references it names, and how many of the lines are its.
Nobody is named: no author, committer or address is read. A declaration whose end
the parser does not know gives the commit of its first line only.

Call edges are stated for every language ontosys reads; a build without them (an
older graph) says so and lists no callers. The result is deterministic: two builds give the same
bytes. A caller in a test file is listed like any other, with its file.

## Claims

```bash
ontosys claims [--all] [--out claims.md] [--json claims.json]
```

What doc comments say about their function, read against what the graph
states. A comment's claim is read from fixed phrases, and only from a sentence
that is about the function itself (it begins with the function's name, `It` or
`This function`; or, for complexity and recursion, is the first sentence and
begins with a verb) with nothing before the phrase that hands the subject on
(`tests that`, `which`, `;`). A test function's comment is not read.

| Claim | Read from | Checked against |
|---|---|---|
| complexity | `O(1)`, `O(log n)`, `O(n)`, `O(n log n)`, `O(n^2)`, `O(n^3)`, `constant time`, `linear time`, `quadratic`, ... | the growth class: **contradicted** when the function provably does more on every path, **confirmed** when its upper bound is within the claim, else unknown with the bounds |
| recursion | `recursively`, `calls itself` | a self-call or a call cycle; otherwise unknown (recursion through a function value is not followed) |
| deprecated | a line beginning `Deprecated:` or `@deprecated` | not true or false: *info*, with how many functions still call it |
| returns an error (Go) | `<name> returns an error` | the result type: confirmed when it holds `error`; contradicted only when every result is a basic type (`int`, `bool`, `string`, ...) or there is none; a named type is unknown |
| panics, never panics (Go) | `panics`, `never panics`, `does not panic` | a direct call to `panic` |

A claim is **contradicted** only when the facts prove the opposite and
**confirmed** only when they prove it. On the corpus the checker was built on
(six Apache-2.0 Go repositories, 198 claims) its first version contradicted 18
claims, every one a sentence about something else (a function a function
returns, what a test tests, "returns an error string"); the rules above are what
removed them, and none of the 198 is contradicted now.

`ontosys impact OLD NEW --meaning` reads the same claims before and after a
change and says which the change **breaks** (now contradicted), **fixes**, or
leaves holding, and adds the documents that name each changed function:
`ref` (an issue number its history cites, as `#123`), `symbol` (its name in code
formatting: a bare name only when no other function has it, a qualified one
when the qualifier is its type, directory or file) and `path` (its file), each
with the document's heading and line. Documents are the Markdown files of the
build (`docs.json`).

## Loading into an RDF Store

`graph.nt` is canonical N-Triples — byte-sorted, de-duplicated, no blank
nodes — so its SHA-256 is a content address for the graph. It is
byte-identical to pgRDF's own canonical export of the loaded graph, which
makes the producer's digest usable for content-addressed admission and makes
"was the load lossless?" a hash comparison:

```bash
sha256sum .ontosys/data/graph.nt      # equals the store's canonical-N-Triples digest after loading
```

pgRDF, from SQL (the file must be readable by the database server):

```sql
SELECT pgrdf.add_graph('urn:ontosys:myproject:v1');
SELECT pgrdf.load_turtle('/path/visible/to/server/graph.ttl',
                         pgrdf.graph_id('urn:ontosys:myproject:v1'));
```

or through the pgRDF MCP server's `pgrdf_import` (`file` + `expect_sha256`).
Load each version into its own named graph and scope every query with
`GRAPH <…>`. Cross-version questions are cheapest as single-triple `MINUS`:

```sparql
SELECT ?s ?p ?o WHERE {
  GRAPH <urn:ontosys:myproject:v1> { ?s ?p ?o }
  MINUS { GRAPH <urn:ontosys:myproject:v2> { ?s ?p ?o } }
}
```

On PostgreSQL 19 (≈1.1M triples per version) this reproduces `ontosys diff`'s
line-level delta exactly (22,584 removed / 15,188 added / 1,102,763 common
between 19beta3 and 19beta4). Unbounded property paths over `cx:calls`
(`cx:calls+`) are expensive on graphs this size — the exact function-only
closure of PostgreSQL 19 is ≈21.5M pairs — so prefer bounded hops, or compute
reachability outside the store.

## Known Limitations

- **Call resolution across link units.** `cx:calls` sees paths, not build
  targets: its nearest-directory rule ignores which binary the caller links into,
  so a call can link to a same-named function of another program. `code:calls`
  does not guess (see *C calls*): two definitions are candidates. Neither reads
  the build: which `#if` branch is compiled, which objects link together, or that
  a function-like macro in an include shadows a function of the same name. The
  complexity estimates read `code:calls`'s answer: a call `cx:calls` guesses is
  ambiguous there, and a macro behind a header the build generates
  (`configure`-made preambles) is unknown, not guessed.
- **Macro-generated and `#ifdef`-split definitions** are not seen (≈0.08% of
  function definitions on PostgreSQL 19, measured against an independent
  count).
- **Growth estimates are syntactic.** They rest on the assumptions each
  estimate records, and on these limits:
  - *One size variable.* Every size is `n`, so `O(n·m)` reads `O(n²)`; the
    size expressions name each one.
  - *Receivers of unknown type* take the worst catalog entry of the name:
    `x in y` is `O(n²)` because `y` may be a string (substring search).
  - *Element comparisons cost O(1).* Sorting strings, or `in` over a list of
    strings, does not count the length of each element.
  - *Operators are not costed*: comparing sequences (`a == b` on lists),
    `del`, slice assignment, `+` and `*` on sequences, spread (`...xs`),
    dispatch to a class's `__len__`/`__str__`/`__eq__` through `len()`,
    `str()` or `==`, and big-integer arithmetic (`pow` is uncatalogued).
  - *Aliases and callees.* A collection grown through another name, or a
    loop variable changed by a callee, is not seen; `LoopShape` says so.
  - *Accumulation* is modelled for catalog calls that grow an argument
    (`strcat`, `strncat`); string `+=` in a loop is a finding, not a bound.
  - *Iterators.* A `for` over an iterator is linear in its size, which may be
    infinite (`itertools.count()`); `next()` is O(1).
  - *Name resolution.* C picks the nearest directory (see above). Go, Rust,
    Python, JavaScript and TypeScript resolve by their own scoping rules and what
    the source writes (see *Go*, *Rust calls*, *Python calls* and *JavaScript and
    TypeScript calls*). A name
    defined by a function the scan could not attach is uncosted.
  - *Python.* A method on a value whose type the source does not state (a loop
    variable, an untyped parameter, the result of an unannotated function) is
    not linked: it names every repository method of that name as candidates. An
    override in a subclass, a name rebound at run time, `getattr`, decorators
    that replace a function, and `from x import *` of a module outside the
    repository are not followed. A call to a function a decorator wraps is a call
    to the function as written.
  - *Rust.* Calls resolve from what the source writes (see *Rust calls*). Not
    followed: `Deref` of the repository's own types, the payload type of an enum
    variant a `match` binds, closures' and iterator adapters' item types,
    `impl Trait` returns, macro expansion (a macro's tokens are read as written),
    and `cfg`: two definitions one `cfg` chooses between are ambiguous.
  - *JavaScript and TypeScript.* Calls resolve from what the source writes and
    nothing it does not (see *JavaScript and TypeScript calls*). A method on a
    value whose type the source does not state (an untyped parameter, a callback
    argument, a generic `T extends X`, a union of classes, the result of an
    unannotated function) is not linked: it names every repository method of
    that name as candidates. A call on an interface is never linked. `obj['m']()`,
    `fn.call(…)`/`apply`/`bind`, prototype assignment (`F.prototype.m = function`),
    a mixin base (`extends mixin(Base)`), `tsconfig` path aliases and the `exports`
    conditions of a package are not followed. A function declared by a `const`
    inside another function is a declaration without facts of its own.
  - *Go.* Calls resolve from what the source writes and nothing it does not
    (see *Calls* under Go). A method on a value whose type the source does not
    state (the result of a method of an interface, a package-level variable, a
    value from a generic type parameter, a call through `any`) is not linked:
    it names every repository method of that name as candidates, so a function
    reached only that way shows no caller. A call on an interface is never
    linked, even with one implementation. A call to a function that a `:=`,
    `var` or parameter of the same name hides is a call through a value.
    `T[int](x)` with one argument is a conversion to a generic type unless `T`
    is a repository function. Conversions to predeclared types are not calls.
    Build constraints are not read: a function defined once per platform in
    one package is ambiguous. Calls through function values are not followed.
  - *The grammar's age.* tree-sitter-go 0.25 does not know Go 1.26's `new(value)`.
    A file with errors is read a second time with `new` renamed to a
    same-length name, and the tree with fewer errors is kept; offsets and every
    stored text come from the source. Other syntax newer than the grammar
    appears as error nodes, counted per grammar in build-meta.
  - *Early exits through callees* (`exit`, `abort`, `panic!`, `longjmp`,
    exceptions) do not lower the lower bound.
  - *Macros.* Rust macro arguments are re-read as expressions; a macro whose
    arguments are not expressions but hold a call is an indirect call. A C
    loop macro is classified by its own expanded header; one whose name is
    under five characters cannot be rewritten in place (listed as
    `short_loop_macros` in build-meta), so its uses stay parse errors.

## Ontology Mappings

### Node Types

| Code Construct | RDF Type | Properties |
|----------------|----------|------------|
| Function/Method | `co:Function` | name, visibility, isAsync, parameters, returnType |
| Class/Struct | `code:Struct` | name, visibility, fields, generics |
| Trait/Interface | `code:Trait` | name, supertraits, methods |
| Enum | `code:Enum` | name, variants |
| Module | `co:Module` | name, visibility |
| Import | `code:Import` | path, alias |

### Relationships

| Predicate | Domain | Range | Description |
|-----------|--------|-------|-------------|
| `code:contains` | Container | Entity | Containment relationship |
| `code:calls` | Function | Function | Call graph edge |
| `code:implements` | Struct | Trait | Implementation relationship |
| `code:hasField` | Struct | Field | Field membership |
| `code:hasParameter` | Function | Parameter | Parameter membership |

## Explorer (`ontosys serve`)

`serve` loads the full `graph.nt` into an embedded, in-memory SPARQL store
([Oxigraph](https://github.com/oxigraph/oxigraph)) and opens a browser
explorer over it. With `--compare <other checkout or graph.nt>` a second build
is loaded as the named graph `urn:ontosys:baseline`, and every entity carries
its delta — the same computation `ontosys diff` reports.

- **Explore**: search every label in both builds; the selected entity shows
  what its class means (label and comment from the vocabulary), its
  change between builds, its properties, and its links grouped by predicate,
  outgoing and incoming. Each link is a step: it brings the target onto the
  canvas, connects it and focuses it, with back/forward history and a
  shareable URL.
- **Canvas**: the whole graph when small; otherwise a **class map**: one node per class, sized by its number of
  entities, linked by the relations between classes with their counts;
  clicking a class draws its entities a page at a time. Delta colouring and a
  "changed only" view.
- **Browse**: every class with its count; a class lists its entities by name,
  filterable, a page at a time — the way through any graph.
- **Stats**: SPARQL aggregates over the full graph, computed at startup —
  entities by class, triples by predicate, most linked entities, most called
  and most complex functions — every row clickable.
- **Delta**: added / removed / changed per kind, browsable lists.
- **SPARQL**: any read-only query, with examples; IRIs in results are links.
- **Groups and links**: a predicate with more than 12 targets is drawn as one
  group node ("← may raise · 20") that draws its members page by page when
  clicked; links are coloured by family (structure, reference, behaviour,
  SQL surface, type) with the same colour on the panel's group headers;
  *Link names* shows predicate names on the selection's links (default), on
  all links, or off — and always on hover.
- **View**: *all* (everything drawn so far; the settled layout stays frozen so
  selecting never moves the picture), *trail* (only the selections you walked
  through plus the current neighbourhood) or *focus* (only the current
  selection and its neighbours, laid out for reading). The choice is
  remembered; *Relayout* recomputes the layout on demand.
- Light / medium / dark themes (medium by default).

The browser only ever talks to the `serve` API; it never reads graph files or
a database directly. The store behind the API is embedded Oxigraph — pure
Rust, in memory, built without RocksDB, so no C++ toolchain is involved. A
pgRDF-backed store (querying a pgRDF database through the same API) is the
planned second backend.

`--overview-above <triples>` (default 250,000) sets when the overview replaces
the whole graph. Lines that are not valid N-Triples are skipped and counted
(shown on the canvas and at startup) rather than refusing the file.

HTTP API (JSON): `/api/info`, `/api/view`, `/api/classes`,
`/api/class?c=&q=&offset=`, `/api/node?iri=`,
`/api/links?iri=&p=&dir=`, `/api/search?q=`, `/api/aggregates`, `/api/delta`,
`/api/delta/list?class=&status=`, `/api/sparql?query=` (GET or POST).

PostgreSQL 19 (≈1.1M triples per build): both builds load in ≈3.5 s and use
≈2.4 GB of memory; aggregates take milliseconds, and the whole-graph
`baseline MINUS current` comparison ≈0.8 s.

## Type-Level Safety Patterns

This project demonstrates advanced Rust patterns:

### Type-State Pattern

```rust
// Pipeline states prevent invalid transitions at compile time
let pipeline = Pipeline::new()
    .discover(repo_path)?     // Uninitialized → Discovered
    .parse()?                 // Discovered → Parsed
    .build()?                 // Parsed → Built
    .validate()?              // Built → Validated
    .ready();                 // Validated → Ready

// This won't compile:
// Pipeline::new().parse()?  // ❌ Can't parse without discovering!
```

### Capability Tokens

```rust
// Zero-cost proofs that operations are authorized
mod capabilities {
    pub struct CanParse(());  // Private = unforgeable

    pub(crate) fn grant_parse() -> CanParse { CanParse(()) }
}

fn parse_file(_proof: &CanParse, source: &str) -> AST {
    // Caller MUST have capability token
}
```

### Sealed Traits

```rust
mod private { pub trait Sealed {} }

// Only types in this crate can implement CodeEntity
pub trait CodeEntity: private::Sealed {
    fn class_iri() -> Iri;
}
```

## Namespace Prefixes

```turtle
@prefix rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#> .
@prefix rdfs: <http://www.w3.org/2000/01/rdf-schema#> .
@prefix co: <http://codeontology.org/ontology/> .
@prefix code: <http://example.org/code/> .
@prefix data: <http://example.org/data/> .
@prefix prov: <http://www.w3.org/ns/prov#> .
@prefix doap: <http://usefulinc.com/ns/doap#> .
@prefix cx: <https://ontosys.io/ns/c#> .          # C constructs
@prefix oc: <https://ontosys.io/ns/code#> .       # complexity (ontology/code.ttl)
```

Instance IRIs: `https://ontosys.io/id/<project>/<kind>/<repository path or natural key>`.

## Tests

```bash
cargo test --all-targets                    # includes the explorer's HTTP API contract tests
node --test tests/ui/logic.test.cjs         # explorer decision logic (grouping, link identity, families, views)
cargo build --release && cd tests/ui && npm ci && npx playwright install chromium && npx playwright test
```

The API and end-to-end tests run against a small two-build fixture in
`tests/fixtures/` (`current.nt` / `baseline.nt`, regenerated by
`python3 tests/fixtures/gen.py`): a SQLSTATE raised by 20 functions (above the
group threshold), a catalog with two columns, and one added, removed and
changed entity each. The end-to-end suite covers selection stability (nothing
else moves, no duplicate links), group nodes, link families and names, the
"Changed only" fading regression, remembered view choice, and baseline-only
entities. CI runs all three layers.

## Requirements

- Rust 1.75+ (for building)
- Git repository (for initialization)

## Install

A release publishes one self-contained binary per architecture — no archive to
unpack, no runtime dependencies.

```bash
# amd64 / arm64 detected automatically
curl -fsSL https://raw.githubusercontent.com/styk-tv/ontosys/main/install.sh | sh

# or pick the asset directly
#   https://github.com/styk-tv/ontosys/releases/latest/download/ontosys-linux-amd64
#   https://github.com/styk-tv/ontosys/releases/latest/download/ontosys-linux-arm64
```

While the repository is private those asset URLs need credentials; the installer
uses the `gh` CLI or `$GH_TOKEN` automatically. Verify against `SHA256SUMS`,
published with every release.

## Building from Source

```bash
# Clone the repository
git clone https://github.com/styk-tv/ontosys
cd ontosys

# Build release binary
cargo build --release

# Install globally (optional)
cargo install --path .
```

## Configuration

Edit `.ontosys/config.json` to customize:

```json
{
  "project": "myproject",
  "languages": ["rust", "python", "typescript", "javascript", "go", "c"],
  "exclude_patterns": [
    "**/node_modules/**",
    "**/target/**",
    "**/__pycache__/**"
  ],
  "include_private": true,
  "extract_docs": true,
  "extract_calls": true
}
```

`project` is optional: it fixes the name used in instance IRIs (default: the
`remote.origin.url` basename, else the directory name). `c` is added by
`ontosys init` when the repository contains `.c` files. `exclude_patterns` is
not applied yet; use `.gitignore` (or `.git/info/exclude`) to leave files out.

## References

### Ontologies

- [BFO 2020](https://basic-formal-ontology.org/) - Basic Formal Ontology
- [CodeOntology](http://codeontology.org/) - OOP source code ontology
- [PROV-O](https://www.w3.org/TR/prov-o/) - Provenance tracking
- [DOAP](http://usefulinc.com/ns/doap#) - Project descriptions

### Rust Patterns

- [Type-State Pattern](https://cliffle.com/blog/rust-typestate/)
- [Session Types](https://arxiv.org/abs/1905.01738)
- [Capability-Based Security](https://en.wikipedia.org/wiki/Capability-based_security)

## License

MIT — see [LICENSE](LICENSE).
