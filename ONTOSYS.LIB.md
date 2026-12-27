# ONTOSYS.LIB — ontosys as a library

One of three pages: **the library** · [the command line](ONTOSYS.CLI.md) · [the explorer](ONTOSYS.SERVE.md) ·
back to the [README](README.md).

**Status:** draft for discussion, 2026-12-19, against v0.17 (`cf4efbf`). **Decided 2026-12-26** (reversing the
decision of 2026-12-19): no gix inside ontosys (§10.2); a caller that reads git hands ontosys the files.

- §2 and §3 describe what the `ontosys` crate does today. Every input and output in them comes from a real build.
- §4 onward is a proposal. None of it is built.

## 1. The question

Can a program take two branches, or two folders, and end up with a graph, without ontosys writing files along the
way? And what would make that easy for someone using the crate?

**Short answer:**

- **Today:** it works through files: two checkouts, two `.ontosys/` folders, then a comparison in memory (§2.3).
- **In memory only:** feasible. Every disk read of a build sits in one function, `commands::build::run`. Everything
  that function feeds (the parsers, the call resolvers, the complexity analysis) already works on bytes. §5–§8 propose
  how.

## 2. What a library user can do today

The running example is one Python file, `orders.py`, in a repository `shop` with two branches.

On `main`:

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
```

On `feature`, `common` uses a set instead:

```python
def common(a, b):
    seen = set(b)
    return [x for x in a if x in seen]
```

### 2.1 Build a graph

**Input:** a git repository on disk.

```rust
use ontosys::commands::{build, init};
use std::path::Path;

init::run(Path::new("shop"), false)?;      // first time: creates .ontosys/ and builds
build::run(Path::new("shop"), None, 8)?;   // every later build (None = the configured languages, 8 workers)

let mut options = build::BuildOptions::default();
options.narratives = true;                 // also data/narratives.jsonl: the commit's comments, docs and texts
build::run_with(Path::new("shop"), None, 8, &options)?;
```

**Output:** files, always under `<git root>/.ontosys/`.

| File | What it holds |
|---|---|
| `data/graph.nt` | The graph, as canonical N-Triples: sorted, no duplicates, the same bytes for the same input |
| `data/graph.ttl` | The same graph as Turtle |
| `data/complexity.nt` | Fan-in and fan-out, loop depth through calls, and growth estimates |
| `data/inputs.sha256` | One line per file read: `604f4f97…6ff9  orders.py` |
| `data/build-meta.json` | What was built, from what, by which ontosys (below) |
| `data/graph.json`, `data/docs.json` | The explorer's view, and the extracted docs |
| `data/narratives.jsonl` | With `narratives` set: each comment, doc and text as a JSON-LD line, checked against git and the graph |
| `data/code.ttl`, `data/c.ttl`, `data/structure.ttl`, `data/narratives.ttl` | The ontology: every term the outputs use is declared in one of them |
| `cache/build.log` | A journal of the build, written line by line as it runs |

Part of what `graph.nt` states about `common` on `main`:

```
common oc:calls contains .
common oc:calls xsym:*.append .
common oc:cyclomatic "3" .
common oc:cognitive "3" .
common oc:loopCount "1" .
common oc:maxNesting "2" .
```

Part of `build-meta.json` for that build:

```json
{
  "project": "shop",
  "git_head": "1a5acf683797d76f60a8f6ca9e5678fe36fb4968",
  "git_dirty": false,
  "ontosys_version": "0.17.0",
  "ontosys_commit": "cf4efbfe5fb2b404e4c4a6b9ab629ffd653497a8",
  "files_processed": 1,
  "triples_generated": 61,
  "inputs_sha256": "a3674ccf…6cf4",
  "graph_sha256": "023a38d7…b07b"
}
```

**In memory:** the same build, from files held in memory, with nothing read from disk or written to it. It needs no
git and no clock, so it runs in WebAssembly too; the npm and PyPI packages' `build` is this function.

```rust
use ontosys::commands::build;

let files: Vec<(&str, &[u8])> = vec![("orders.py", source.as_bytes())];
let mut options = build::FilesOptions::default();
options.project = "shop".into();           // what git would say: options.commit, options.dirty
let out = build::from_files(&files, &options)?;
// out.graph_nt, out.complexity_nt, out.build_nt: the bytes `build::run` writes for the same files
```

Each file is named by its path from the root. The files are the repository's boundary as given (no `.gitignore` is
read), less what a build passes over on disk: dependency and output folders and a Go vendor folder. Comments,
documents and history (`narratives`) are not read in memory yet.

**In a memory budget:** the same build, written to a folder as it is made. The files are parsed and built a batch at
a time, each batch's triples written to disk at once, and the files sorted on disk at the end, so the bytes are the
ones `from_files` gives. What stays in memory is what links the files: each function's name and file, what its
language's resolver reads of where it stands, and each file's scope. Each function's definition (its calls, loops
and, once resolved, their targets) goes to disk with its batch and is read back one function at a time. C's files
are parsed together, as C's macros need, then written to the graph one at a time, and their definitions go to disk
as C's model is made. The triples the member links read are written to disk too, and read back sorted, only those
the links look up. The
memory is checked after each step, the last after the files are written, so a build that returns stayed in its
budget.

```rust
use ontosys::commands::build;
use std::path::Path;

let mut options = build::FilesOptions::default();
options.project = "shop".into();
options.memory_budget_mb = Some(870);      // None: 85% of the cgroup's limit, else of the machine's
let written = build::from_files_to_dir(&files, &options, Path::new("out"))?;
// out/graph.nt, out/complexity.nt, out/build.nt: the bytes from_files gives; written.peak_mb, written.budget
```

After each batch and each step, what the process holds is checked against the budget: on Linux its anonymous and
shared pages, less those freed lazily (`RssAnon + RssShmem - LazyFree`); on macOS its physical footprint
(`memory::held`). Pages of files, and pages already freed that the system has not yet taken back, are in the
resident set but not held, since the kernel takes them back before it kills. What a step builds and frees before
the next check is seen through the process's high-water mark, once it has risen since the build began (macOS: the
footprint's; Linux: `VmHWM` less the pages of files and those freed lazily, an estimate). Over the budget, the build
stops with an error that names the step and the parts it counted, and writes nothing. The budget is checked between steps, not inside them, so it needs
room above it: by default it is 85% of the limit, which leaves 15%. The batches are sized from the budget (a 256th
of it, at most 8 MiB of source). While it works, the build needs about twice the graph's size on disk, in a folder
of its own inside `out`, removed when it ends. `ontosys build --spill` is the same build from the command line.
`hdt::write_files` writes the HDT file from the files on disk.

On vLLM (7,279 files, 5.3 M graph triples), the build in memory peaks at 9.3 GiB; written to disk with a 1.5 GiB
budget it peaks at 1.4 GiB, and the files are the same bytes. With 1 GiB it stops after the last batch: what links
vLLM's files is about 1 GiB.

### 2.2 Ask it questions

```rust
use ontosys::commands::store::Loaded;

let graph = Loaded::load(Path::new("shop/.ontosys/data/graph.nt"), None)?;
let result = graph.sparql("SELECT … WHERE { ?a oc:calls ?b … }", 20)?;   // JSON: { kind, vars, rows, truncated }
```

The store is in-process, with no database or server. It holds `graph.nt` with the `complexity.nt`, `build.nt` and
`narratives.jsonl` beside it, so one query joins the code, its growth facts, the build and the comments. The calls
query on `main` returns `common → contains`.

The files stream in. A file whose bytes match the sha256 its build recorded after checking every line
(`ntriples_checked` in `build-meta.json`) is read without being checked again; any other file is read checked.
`graph.reads` says how each file was read, and `graph.notes()` names a file that changed since its build.

Narratives read as triples without the store:

```rust
let jsonl = std::fs::read_to_string("shop/.ontosys/data/narratives.jsonl")?;
let nt = ontosys::narratives::to_ntriples(&jsonl)?;   // N-Triples, in the lines' order
```

The docstring of `total` in `orders.py` is a `code:Comment` with its `code:text` ("The sum of prices, taxed."), its
`code:position` (`code:Doc`), its blob, lines and bytes, and `code:documents` the function `total`.

With the `hdt` feature, a build is also one HDT file, compressed RDF that opens without being parsed:

```rust
use ontosys::commands::hdt::{write, Opened};

let bytes = write(&[("graph.nt", &graph_nt), ("complexity.nt", &complexity_nt)])?;   // not in WebAssembly
let hdt = Opened::from_bytes(&bytes)?;
let result = hdt.answer("SELECT … WHERE { ?a oc:calls ?b … }", 20)?;   // the store's JSON
```

`write` reads the files as `Loaded::from_bytes` does and keeps every triple; a term HDT cannot hold (U+0000) is
refused, not dropped. The same triples in any order give the same bytes: a blank node, which the store names afresh
on every load, is written by its canonical name (oxrdf's, which may change with oxrdf's version). The answers are the
store's; rows a question leaves unordered may come in another order, and an IRI with several labels may be named by
another of them (a build gives each IRI one). Questions run through oxigraph's SPARQL engine over the file's IDs.

### 2.3 Compare two branches

**Input:** two checkouts, each built. Today the second one is a clone of the branch beside the repository, so the
repository itself is only read:

```bash
git clone -q --branch feature "$PWD/shop" shop-feature
(cd shop && ontosys init) && (cd shop-feature && ontosys init)
```

From there, the comparison is in memory. It reads the two `graph.nt` texts:

```rust
use ontosys::commands::{diff, impact};

let old = std::fs::read_to_string("shop/.ontosys/data/graph.nt")?;
let new = std::fs::read_to_string("shop-feature/.ontosys/data/graph.nt")?;
let analysis = diff::analyze(&old, &new);                    // entity by entity
let (_, changed) = impact::analyze(&old, &new, 3, 50);       // + the callers each change reaches
```

**Output** (`ontosys diff` renders the same `Analysis`):

```
| Kind | Added | Removed | Changed |
| Functions | 0 | 0 | 1 |

- changed `common` — dependencies (orders.py)
  - + calls: `__contains__`
  - + calls: `set`
  - − calls: `contains`
  - − calls: `*.append`
  - oc:cognitive: `3` → `0`
  - code changed
  - oc:maxNesting: `2` → `0`
  - oc:statementCount: `5` → `2`
```

`impact` adds that nothing calls `common` within 3 calls.

**Both versions in one graph.** The store already holds two versions side by side. The second build goes into the
named graph `urn:ontosys:baseline`, and one query reads across both:

```rust
let both = Loaded::load(Path::new("shop-feature/.ontosys/data/graph.nt"),
                        Some(Path::new("shop/.ontosys/data/graph.nt")))?;
both.sparql("SELECT ?name ?before ?after WHERE {
               ?f rdfs:label ?name ; oc:cognitive ?after .
               GRAPH <urn:ontosys:baseline> { ?f oc:cognitive ?before }
               FILTER(?before != ?after) }", 50)?;
```

The output is `common: cognitive 3 → 0`, from 63 triples current and 61 in the baseline.

**Lining up.** Functions line up across versions by name. The project part of that name comes from `project` in
`.ontosys/config.json`, else the repository's `origin` remote, else the folder name. Two clones of one repository line
up. Two copied folders don't, unless both set `project`.

### 2.4 One file

A file can go through the parser and graph builder directly, with no git and no files written:

```rust
use ontosys::{GraphBuilder, MultiLanguageParser};

let nodes = MultiLanguageParser::new()?.parse_file(Path::new("orders.py"), &source)?;
let triples = GraphBuilder::new("shop").build_from_ast(&nodes)?;
let nt = triples.to_ntriples();
```

This gives the skeleton only: 41 triples, against 61 from a build of the same file. It covers definitions, places,
parameters, visibility and flags. It has no `oc:calls`, no complexity, no growth estimate and no `definitionSha256`, so
two such graphs cannot be compared for changed bodies. Everything deeper happens later, inside `build::run`.

### 2.5 Check it against shapes

**Input:** a graph as N-Triples (or Turtle), and SHACL shapes as Turtle, or the shapes ontosys ships.

```rust
use ontosys::shapes::{validate, Data, Shapes, Verdict};

let graph = std::fs::read_to_string("shop/.ontosys/data/graph.nt")?;
let complexity = std::fs::read_to_string("shop/.ontosys/data/complexity.nt")?;
let report = validate(&Shapes::shipped(), &Data::read_ntriples(&[&graph, &complexity])?);
match report.verdict() {
    Verdict::Conforms => {}
    Verdict::Violated => eprintln!("{}", report.text(20)),     // each result: focus, path, value, component, shape
    Verdict::Unevaluated => eprintln!("{}", report.text(20)),  // nothing failed, but not everything was checked
}
let w3c = report.turtle();       // sh:ValidationReport, one text for one report
let digest = report.digest();    // its SHA-256, by fastwsp
```

**Output:** a `Report` with its results and the checks it did not make (`results()`, `unevaluated()`), as text,
the W3C form, JSON, and a digest. `Verdict::Unevaluated` is never a pass: see
[the command](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.CLI.md#check-it-against-its-shapes) for what is
read.

A SHACL 1.2 node expression can be evaluated on its own, on a focus node and in a scope of variables, each term
written as N-Triples writes one:

```rust
use ontosys::shapes::{evaluate, Data, Evaluation, Shapes};

let data = Data::read_ntriples(&["<http://e/a> <http://e/p> <http://e/b> ."])?;
let shapes = Shapes::read_turtle(&["@prefix shnex: <http://www.w3.org/ns/shacl-node-expr#> .
    _:e shnex:count [ shnex:pathValues <http://e/p> ] ."])?;
match evaluate(&shapes, &data, "_:e", Some("<http://e/a>"), &[])? {
    Evaluation::Nodes(nodes) => println!("{nodes:?}"),   // ["\"1\"^^<http://www.w3.org/2001/XMLSchema#integer>"]
    Evaluation::Failure(why) => eprintln!("{why}"),      // an evaluation failure, as SHACL defines one
    Evaluation::Unevaluated(why) => eprintln!("{why}"),  // one ontosys cannot finish
}
```

## 3. What gets in a library user's way (measured on v0.17)

1. **A build needs git.** A plain folder is refused ("Not a git repository"). A bare `git init` is enough: no commit and
   no remote are needed. `build-meta.json` then has no `git_head` or `git_dirty`, and the project is named after the
   folder.
2. **Whole repository only.** Given a folder inside a repository, the build reads the enclosing repository from its
   root. The config's `exclude_patterns` is read but not applied (a `TODO` in `discover_files`).
3. **It writes into the repository**, into `.ontosys/data/` and `.ontosys/cache/build.log`. There is no way to keep the
   output elsewhere or only in memory.
4. **`init::run` on an initialised folder builds nothing.** It prints "Already initialized" and returns `Ok`. A
   rebuild has to call `build::run`.
5. **It prints.** Messages go to stdout and stderr unless a sink is set. `report::set_sink` takes effect once per
   process.
6. **It sizes the host's thread pool.** `build::run` calls rayon's `build_global`. A library should not set a pool
   for the program that embeds it.
7. **A comparison is not data you can keep.** `diff::Analysis` and `impact::Seed` cannot be serialized. The JSON comes
   only from the command line's report writers, and the comparison itself is never a graph.
8. **`diff` does not see growth.** It reads `graph.nt` only, while the growth estimates are in `complexity.nt`. In the
   example, `common` went from O(n)…O(n²) on `main` to O(n)…O(n³) on `feature`, and the report does not say so.
9. **One file gets the skeleton only** (§2.4).
10. **A precision gap the example surfaced** (separate from the library question).
    - `seen = set(b)` is not read as making `seen` a set.
    - With the receiver unknown, `x in seen` takes the worst `__contains__` of any built-in: `str`, at O(n²).
    - Inside the comprehension's loop, that gives O(n³) for code that is O(n) on average.
    - The estimate is honest about this: it lists "__contains__ on seen: a built-in type or a repository class". But
      it reads as a regression.
11. **A query could not see the growth facts** (resolved in 0.19). `ontosys query` and `Loaded::load` loaded
    `graph.nt` only, while fan-in and fan-out, loop depth through calls and the growth estimates are in
    `complexity.nt`. They now load `complexity.nt` and `build.nt` beside it: on the example,
    `SELECT … { ?f oc:transitiveLoopDepth ?depth }` returns `common`'s depth of 2.
12. **A clone made with `git clone .` is named `.`.** Its `origin` is recorded as `…/shop/.`, the project name is taken
    from the last part of that, and every IRI then differs from the original's: 19 entities differ instead of 4. A
    clone made from the full path (`"$PWD"`) lines up.

## 4. What a library user wants

- **A CI check:** compare a pull request's branch with `main` without checking anything out, and fail if a function's
  growth class rises.
- **An editor or an agent:** graph unsaved buffers, or a single file with full depth.
- **Two folders:** a vendored copy against its upstream release, or two extracted tarballs.
- **A notebook or a service:** build, query, throw away, and leave nothing on disk.

**Principles for the API:**

- One call per story.
- Nothing written unless asked.
- The same bytes as the command line.
- What was read, and by which ontosys, travels with the result.
- No gix inside ontosys (decided 2026-12-26, §10.2): a caller that reads git hands ontosys a revision's files as
  bytes. No new crates.

## 5. Approaches

**A. Wrap today's build in temporary directories.** Check each branch out (a worktree) or copy each folder into a
temporary directory, run `build::run` there, read the files back, and delete the directory.

- For: no change to the build. A day's work.
- Against: still disk, and a full copy or checkout per side, which is slow on large repositories. Worktrees are git
  side effects. Items 4–7 of §3 remain.

**B. A build core over an in-memory file set** *(recommended)*. Split `build::run` into three parts:

1. A *source* gives a set of files: a folder on disk, a git revision read from the object store, or files handed in.
2. A *core* turns that file set plus options into a `Build` in memory.
3. *Sinks* write it out only on request.

The command line becomes "source = the repository's folder, sink = `.ontosys/data/`", and must produce the same bytes
as today.

- For: every story in §4. It fixes items 1–7 of §3 along the way.
- Against: it touches the largest function in the crate (lines 21–712). That work is bounded, because the analysis
  past the parser already takes bytes: about 13 disk reads in `build.rs` become file-set lookups.

**C. Incremental comparison**, built on B. Between two revisions, re-parse only the files that differ and reuse the
rest. This is the fast path for large repositories, and it needs B first.

**Recommendation:** B now. C only if comparisons on large repositories prove slow.

## 6. Proposed API (approach B)

A sketch. The names are open.

### 6.1 Inputs

```rust
use ontosys::{Options, Source};

Source::dir("path/to/folder")                   // any folder; git not required
Source::git("path/to/repo", "main")             // a branch, tag or commit; nothing checked out
Source::files([("orders.py", bytes), …])        // in memory: unsaved buffers, a tarball's entries

let opts = Options::default()                   // every language, all cores, silent
    .project("shop");                           // names the IRIs; set it and two folders line up
```

A git source reads the commit's tree (`git ls-tree`, `git cat-file --batch`). It sees exactly the tracked files,
whatever `.gitignore` or the working tree say. A folder source reads the folder as `ontosys build` does today:
uncommitted edits included, `.gitignore` honoured. The build record says which kind of source it was.

### 6.2 One source → a graph

```rust
let main = ontosys::build(&Source::git("shop", "main"), &opts)?;

main.graph_nt()         // &str: the same bytes `ontosys build` writes to graph.nt
main.complexity_nt()    // &str
main.meta()             // &BuildMeta (§7)
main.store()?           // Loaded: SPARQL in memory, as in §2.2
main.write_to(dir)?     // only if you want today's .ontosys/data/ files
```

For the example, `graph_nt()` returns the 61 triples of §2.1, and `meta()` holds what §2.1's `build-meta.json` holds.

### 6.3 Two sources → a comparison

```rust
let cmp = ontosys::compare(&Source::git("shop", "main"),
                           &Source::git("shop", "feature"), &opts)?;

cmp.changed()           // Vec<Change>: function, change kind, facts added and removed,
                        //   callers reached, growth before and after
cmp.store()?            // one store: new as the default graph, old as <urn:ontosys:baseline>
cmp.to_json()           // what `ontosys diff --json` writes today, plus growth
cmp.old(), cmp.new()    // the two Builds
```

`compare` builds both sides with the same `Options`, so two folders line up without further setup.

For the example, the values come from the real builds in §2.3. The layout is proposed:

```
common  changed (dependencies)  orders.py
  calls      − contains   − *.append   + set   + __contains__
  facts      cognitive 3 → 0 · maxNesting 2 → 0 · statements 5 → 2
  growth     O(n)…O(n²) → O(n)…O(n³)
  callers    none within 3 calls
```

### 6.4 "End up with a graph": two shapes

1. **Side by side.** Both graphs sit in one store, the old one as a named graph: `cmp.store()`. Anything can be asked
   across versions (§2.3). This exists today from files, and needs no new vocabulary.
2. **A delta graph.** The comparison itself becomes RDF, a few triples per change, and can be merged into any store:

   ```turtle
   [] a oc:Change ;
      oc:changeOf   <…/orders.py/fn/common> ;
      oc:changeKind "dependencies" ;
      oc:callAdded  <…/xsym/set> ;
      oc:callRemoved <…/orders.py/fn/contains> ;
      oc:upperBefore oc:ON2 ;
      oc:upperAfter  oc:ON3 .
   ```

   This adds terms to the ontology. The addition is backward compatible, but whoever reads the graph should hear
   about it first.

## 7. How it is recorded when nothing is written

A `Build` carries a `BuildMeta` with:

- **the source:** a folder path; a repository, revision and resolved commit; or "files";
- **the inputs manifest:** sha256 per file;
- **who built it:** the ontosys version and commit;
- **the rest of today's record:** the counts and the time per phase.

`write_to` writes today's `build-meta.json` from the same struct, and a `Comparison` carries both sides' records. A
graph made in memory can still say exactly what it was made from and by what. Nothing about provenance depends on
files being written.

## 8. What changes inside (approach B)

- **`build::run` is split** into source → file set → core → `Build` → sinks. The roughly 13 disk reads in `build.rs`
  become lookups in the file set; the writes move to `write_to`.
  - The reads are: the source files, `go.mod`, `package.json`, `Cargo.toml`, the config, the cost-catalog overlay, the
    claims file and the markdown docs.
  - The parsers, call resolvers and complexity code take bytes already. They don't change.
- **The journal** goes to a sink: a file for the command line, nothing or a callback for the library.
- **A local thread pool** replaces rayon's global one, sized by `Options`.
- **The project name** comes from `Options`, else the config, else the remote, else the folder name.
- **The command line keeps its behaviour.** `ontosys build` becomes `build(Source::dir(root))` followed by
  `write_to(.ontosys/data)`.
- **Acceptance:**
  - `graph.nt` and `complexity.nt` byte-identical to v0.17 on the test corpora;
  - the 511 tests pass;
  - no new crates besides gix's;
  - a git source matches a folder source on a clean checkout of the same commit.
- **Possible by-product:** `ontosys diff --rev main feature`, with no checkouts or clones.

## 9. Open questions

1. "Two branches → a graph": should it be side by side (§6.4 1), a delta graph (§6.4 2), or both?
2. Should a comparison report growth changes? That means `diff` reading `complexity.nt` too (§3.8).
3. How should git sources be read: through the `git` command, as ontosys already does, or with an embedded git library
   (no git needed on the machine, but many more crates)? §10 measures the options and recommends gix. **Decided
   2026-12-26: no gix inside ontosys** (reversing 2026-12-19's gix); the caller reads git and hands over the files.
4. Memory: comparing two large repositories holds two graphs at once. `build-meta.json` records peak memory per phase;
   measure on the largest corpus before promising a ceiling.
5. Which of this becomes public, stable API on crates.io in 0.x? Does `commands` stay public beside it?
6. A single file with full depth (`Source::files` with one file) turns its calls into other files into external
   symbols. Is that the expected answer?
7. Should the `set()` precision gap (§3.10) be a separate item?
8. Should a store load `complexity.nt` beside `graph.nt` (§3.11), so one query reaches the growth facts? Answered in
   0.19: it does, and `build.nt` too.

## 10. Reading a revision without touching the repository (research, 2026-12-19)

**The need.** A library user names a repository and a revision, perhaps only some folders or files in it: `a/` and
`c/` but not `b/`, or two single files. ontosys gets each file's path, bytes and blob id, and nothing in the repository
changes:

- no checkout, no worktree, no clone;
- no index write, no lock file;
- no fetch.

The repository may belong to someone else. The blob id matters because two revisions share most files. In the
measurements below, 74 of about 82 source files were identical between v0.14 and v0.15. A parse keyed by blob id can
be done once for both sides.

**Prior art.** cargo-semver-checks reads its `--baseline-rev` this way, with gix: it resolves the revision's tree and
reads the blobs without a worktree
([source](https://github.com/obi1kenobi/cargo-semver-checks/blob/49fbda7a723db4295e5838457480649e4b799f9f/src/rustdoc_gen.rs#L673-L806)).
semgrep's `--baseline-commit` runs `git worktree add`, which writes into `.git/worktrees`. That is the pattern to avoid
([source](https://github.com/semgrep/semgrep/blob/1ddf67633d7d8330ca701918e1904a750772017c/libs/git_wrapper/Git_wrapper.ml#L487-L536)).

### 10.1 Measured

A small program per option read ontosys's own repository at tags v0.14 and v0.15. It also read a packed tokio clone,
1.40 against 1.47, 782 files. Every option returned the same files, bytes and blob ids. Times are the median of 15
runs on a 12-core laptop.

| | gix 0.91 | git2 0.21 (libgit2) | the `git` command |
|---|---|---|---|
| Added to `Cargo.toml` | `gix = { version = "0.91", default-features = false, features = ["sha1", "revision"] }` | `git2 = { version = "0.21", default-features = false, features = ["vendored-libgit2"] }` | nothing |
| Crates | 92, of which 59 are new to ontosys | 7, of which 3 are new | none |
| Network, async or TLS crates | none | none with `vendored-libgit2`. Without it, a system libgit2 was linked silently, and it loads OpenSSL and libssh2 | none |
| Needs | nothing | a C compiler | `git` on the machine |
| Clean release build | 11 s | 7.5 s | 0.4 s |
| `src`, one revision | 4.8 ms | 8.0 ms | 22.9 ms |
| Whole tree, one revision | 10.1 ms | 14.4 ms | 31.5 ms |
| tokio, one revision | 10–13 ms | 19–22 ms | 29–33 ms |

**Read-only, checked.** All three ran under a macOS sandbox that refused every write inside the repository, and
returned the same results. One finding came from that check:

- Plain `git status` writes `.git/index.lock`. With `--no-optional-locks`, which ontosys already passes, it does
  not.
- In a partial clone, a missing blob makes the `git` command fetch it and write a pack into the repository, even
  with `--no-optional-locks`.
- `GIT_NO_LAZY_FETCH=1` stops that fetch. gix and git2 never fetch.

`git archive` was not measured. Its tar stream carries no blob ids, and `export-ignore` and `export-subst` change what
it contains.

### 10.2 Decision: no gix inside ontosys (2026-12-26)

**Decision (2026-12-26):** ontosys does not take gix; this reverses the decision of 2026-12-19. A caller that reads
git, with gix or anything else, hands ontosys a revision's files as bytes (`build::from_files`,
`build::from_files_to_dir`). Where ontosys reads a repository on disk itself, it keeps the `git` command. The
recommendation below is kept as the record of what was weighed.

**The recommendation as it stood (2026-12-19):** gix, its types private, everything it returns becoming ontosys's
own paths, bytes, ids and errors.

- **Fastest** in every run, and the fixed cost per revision is small: 5–13 ms. A comparison reads two revisions.
- **Self-contained:** no C compiler, no system library, no `git` on the machine. That suits a library embedded in a
  service or a CI image.
- **No network crates.** `default-features = false` leaves gix's transport without any client.
- **Read-only by construction:** it has no lazy fetch to switch off. A missing object is an error.
- **Proven for exactly this job:** cargo-semver-checks uses the same gix line for the same reading.

**The costs, stated plainly:**

- 59 new crates and about 11 s more for a clean build. This goes against §4's "no new crates" and the habit of small
  builds.
- gix makes a breaking release about once a month: 0.85 to 0.91 in six months. It needs Rust 1.95 or later.
- gix types must therefore stay out of ontosys's public API: `Source::git(repo, rev)` takes strings and returns
  ontosys's own file set. An upgrade then never breaks a user.

**Fallback:** if the crates are vetoed, use the `git` command. It adds nothing and matches the five places ontosys
already runs `git`. The plumbing:

- `git --no-optional-locks -C <repo> ls-tree -r -z --full-tree <rev> -- <paths>`;
- then one `git cat-file --batch` process for all the blobs;
- `GIT_NO_LAZY_FETCH=1` always set.

The price is about 15 ms more per revision, and `git` must be installed.

**Not git2.** Its lean build linked a system library that loads OpenSSL and libssh2. libgit2 has no partial-clone
support. And a missing branch name came back as "ambiguous lookup – OID prefix is too short".

### 10.3 What a git source must handle

Measured on small fixture repositories:

| Case | What all three readers do | What ontosys should do |
|---|---|---|
| Submodule (mode 160000) | report a commit id and no blob | skip it, and record it as a gitlink in the build record |
| Symlink (mode 120000) | the bytes are the link's target path | skip it; never parse a target path as source |
| Git LFS pointer | the 130-byte pointer text | skip files starting `version https://git-lfs.github.com/spec/v1`, and count them in the journal |
| Partial clone, blob missing | "not found" (the `git` command fetches unless told not to) | fail with the path that is missing; never fetch |
| Shallow clone, revision absent | fails to resolve the revision | a clear error naming the revision |
| Linked worktree, bare repository | work | nothing special |
| `.gitattributes`, `core.autocrlf` | the committed bytes (LF), not the checkout's (CRLF) | fine for parsing: line numbers match, byte offsets may not |

**Folder against revision.** A comparison of uncommitted work against `main` reads one side from the folder and the
other from git, and the two file sets differ:

- a revision includes tracked files that `.gitignore` matches; the folder walk skips them;
- the folder walk includes untracked files; a revision has none.

The build record states which kind of source each side was. For the folder side, a blob id comes from hashing
`blob <length>\0<bytes>`, which is how git computes one. Where a filter changes the bytes, the only cost is a parse
that the cache could have saved.

### 10.4 What it changes in the proposal

- (Written for the 2026-12-19 decision, reversed 2026-12-26: §10.2.) §6.1's `Source::git` reads through gix.
  `Source::git(repo, rev).only(["a/", "c/"])` limits it to some folders or
  files, by filtering the tree walk on path prefixes, with no checkout.
- The parse cache keyed by blob id makes approach C (§5) almost free once B exists. A comparison parses the shared
  files once.
- The five existing `git` command calls (`git_state`, the remote, `survey`, `history`) can stay as they are. Moving
  them to gix is a later, separate choice.
