# Changelog

## 0.22.26 — the C model on disk

- In a build written to disk, C's graph is written one file at a time, and
  each C function's definitions are resolved and written to disk as the
  model is made, as the other languages' are; C's files and their index are
  let go once the model is made. The bytes are the same; redis peaks at
  about 160 MiB (was 330).
- A build written to disk of a repository with C files alone now writes the
  project node, as the build in memory does.

## 0.22.25 — the definitions on disk

- In a build written to disk, each function's definition (its calls, loops,
  evidence and, once resolved, targets) is written to disk with its batch.
  Memory keeps what the resolvers read across functions: its IRI, name,
  file, and where it stands in its language. Calls are resolved one function
  at a time from those records, and the later tiers read the definitions
  back the same way. The bytes are the same; vLLM peaks at about 300 MiB (was
  580) and builds in a 435 MiB budget; ruff peaks at about 200 MiB (was 315).
- `FnRec::defs` is no longer a public field: read a function's definitions
  with `Model::defs`, and `Model::def_count`, `Model::all_stub` and
  `Model::any_deferred` for what is kept of them in memory.

## 0.22.24 — the member view on disk

- In a build written to disk, the triples the member links read are written
  to disk as they are made and sorted there by node. Only what the links look
  up is read back into memory, in the order it came: each declaration or
  holder of fields with its file path, what those hold through `hasField`,
  `hasTypeParameter` and `hasImport`, and the `hasField` rows that name
  them. The bytes are the same; vLLM peaks at about 580 MiB (was 800) and
  builds in an 870 MiB budget.
- The memory is also checked after the two files are sorted and after the
  closure check, so a build that returns stayed in its budget.

## 0.22.23 — a batch forgets the IRIs it claimed

- In a build written to disk, the IRIs a batch's definitions claimed are
  forgotten when the batch ends: each begins with its own file's IRI, so no
  definition in a later batch can take one. `GraphBuilder::plan_batches`
  names the files first and checks that they keep apart; when two names read
  as one (a `\` reads as `/`), the IRIs are kept, as before. The builder is
  freed when the last batch ends. The bytes are the same; vLLM holds about
  90 MiB less from the last batch on, ruff about 30 MiB.

## 0.22.22 — the budget counts what is held

- The memory budget is checked against what the process cannot give back
  (`memory::held`): on Linux its anonymous and shared pages less those freed
  lazily (`RssAnon + RssShmem - LazyFree`), on macOS its physical footprint.
  Before, it was the resident set, which also counts files' pages and pages
  already freed (on macOS about 60% more on large builds), so builds that fit
  were refused. Each check also takes the process's high-water mark when it
  has risen since the build began, so a step that grew past the budget and
  freed what it built before the check is refused too. The journal and the
  error name each part.

## 0.22.21 — builds in a memory budget

- `ontosys build --spill` and `build::from_files_to_dir` write the triples to
  disk as they make them, a batch of files at a time, and sort them there:
  the same bytes as the build in memory, in a fraction of its memory (vLLM:
  1.4 GiB, against 9.3 GiB). `--memory-budget` (`memory_budget_mb`) sets the
  memory they may hold, by default 85% of the cgroup's limit, else the
  machine's; over it, the build stops with an error naming the step and
  writes nothing, instead of being killed.
- `hdt::write_files` writes the HDT file from a build's files on disk.
- `memory` gives the limit a process runs under and what it holds.
- Each member-link step reads a graph it does not own:
  `member_triples_of`, over `TripleRef`.

## 0.22.20 — node expressions

- SHACL 1.2's node expressions are evaluated: the `shnex:` library and the
  custom functions a shapes graph declares, in `sh:values`, `sh:defaultValue`,
  `sh:targetNode`, `sh:deactivated`, `sh:expression` and
  `sh:nodeByExpression`. `shapes::evaluate` evaluates one on its own. SPARQL's
  functions (`sparql:`) are unevaluated. Before, each was unevaluated, except
  that a blank `sh:targetNode` was read as a constant, and
  `sh:deactivated "true"` (a string) deactivated its shape.
- `sh:lessThan` and the ranges order each of XSD's date and time types against
  its own kind. Before, only `xsd:dateTime` was ordered.
- Shape checks and node expressions nested past 64 levels are unevaluated.
  Before, a shape that reaches itself along a long enough chain of nodes
  overflowed the stack.

## 0.22.19 — the caller's conformance-disallow set

- `ontosys validate --disallow SEVERITY` (repeatable) and
  `shapes::validate_disallowing` name the severities whose results break
  conformance, in place of SHACL 1.2's default set. The set holds for nested
  checks too, and the W3C report names it by `sh:conformanceDisallows`. The
  JSON report lists the set used.

## 0.22.18 — where targets, unique values and lists of node kinds

- `sh:targetWhere` is evaluated: a shape targets every node of the data that
  conforms to the where shape. `sh:uniqueValuesFor` is evaluated against the
  shape's own target nodes. `sh:nodeKind` may be a list of node kinds, any one
  of which will do, and `sh:TripleTerm` is read. Before, each was unevaluated.

## 0.22.17 — conditions, and severities in nested checks

- `sh:condition` is evaluated: a shape applies only to the focus nodes that
  conform to its conditions (a condition that is a class brings its
  superclasses that are shapes and classes). Before, a shape with one was
  unevaluated.
- A nested check (`sh:node`, `sh:not`, `sh:and`, `sh:or`, `sh:xone`, qualified
  and list shapes, conditions) now fails only on a result of a severity that
  breaks conformance (`sh:Violation`, `sh:Warning`, `sh:Info`), as SHACL 1.2
  has it. Before, a `sh:Debug` result inside `sh:not` made the outer shape
  pass.

## 0.22.16 — SHACL 1.2's list and set components

- `sh:singleLine`, `sh:subsetOf`, `sh:someValue`, `sh:rootClass`, and the list
  components `sh:memberShape`, `sh:minListLength`, `sh:maxListLength` and
  `sh:uniqueMembers` are evaluated. A value node that is not a SHACL list in the
  data is a result of each list component. Before, each was unevaluated.

## 0.22.15 — doubles and floats

- `xsd:double` and `xsd:float` texts are read exactly (XSD 1.1's lexical form,
  with `INF`, `-INF` and `NaN`) and rounded to their nearest value by fastwsp.
  The ranges and `sh:lessThan` compare them with other numbers as XPath
  promotes them. Before, each such comparison was unevaluated.
- `sh:datatype` checks the texts of `xsd:double` and `xsd:float`.
- A float whose nearest double lies halfway between two floats is unevaluated.

## 0.22.14 — dates and times

- `sh:datatype` checks the texts of XSD's nine date and time types
  (`xsd:dateTime`, `xsd:dateTimeStamp`, `xsd:date`, `xsd:time` and the `g`
  types) by XSD 1.1's patterns and the days of each month, and `rdf:HTML`,
  whose lexical space is every string. Before, each was unevaluated.
- The four ranges, `sh:lessThan` and `sh:lessThanOrEquals` order
  `xsd:dateTime` by XSD's partial order, with oxsdatatypes. A bound may now
  be a string or a boolean too.
- Values of two datatypes that no SPARQL operator compares, such as a date and
  a number, are a result, not unevaluated.

## 0.22.13 — patterns with digits, subtraction and flags

- `sh:pattern` reads `\d` and `\D` (Unicode 17.0's decimal digits, carried as
  data), class subtraction such as `[a-z-[aeiou]]`, and the flags `s`, `x`,
  `q` and `i`, as XPath's `fn:matches` has them; `m` where the pattern has no
  anchor. `\S` is read inside a class too. Before, each left the constraint
  unevaluated.
- An unknown flag now says which character it is.

## 0.22.12 — the rest of SHACL Core's components

- `validate` evaluates `equals`, `disjoint`, `lessThan`, `lessThanOrEquals`
  (against any SHACL path), `languageIn`, `uniqueLang`, `closed` (with
  `ignoredProperties` and `sh:ByTypes`) and `qualifiedValueShape` (its counts,
  disjoint from its siblings). Before, each was unevaluated. A count it cannot
  settle, because a value's answer is unknown, stays unevaluated.
- `lessThan` orders numbers exactly, strings and booleans; dates, doubles and
  language-tagged strings are not ordered yet and stay unevaluated.
- A result of `closed` names the predicate it does not allow as its path.

## 0.22.11 — every SHACL path

- `validate` reads every SHACL path: sequences, alternatives, inverses of
  either, and `*`, `+` and `?`. A path is compiled into a fastwsp automaton
  and walked over the data; a cycle ends the walk. Before, any path but a
  predicate or its inverse was unevaluated. All the W3C path tests now agree.
- A result's path is written in SPARQL property-path syntax, and the W3C
  report writes it back as SHACL path triples, so the report reads back as
  the same path.

## 0.22.10 — on fastwsp 0.9.19

- fastwsp 0.9.19, its latest release. Nothing ontosys calls changed; 0.9.19
  adds exact square roots and the nearest double to a fraction, each with its
  check. ontosys follows each fastwsp release, still pinned exactly.

## 0.22.9 — a shape it cannot read whole is never passed

- A term that is not one more constraint and could change any result, such
  as `sh:condition` or an `sh:` term `validate` does not know, now leaves its
  whole shape unevaluated. Before, it was read as one more constraint, and four
  W3C SHACL 1.2 tests passed where violations were expected. `sh:targetWhere`,
  an unsupported `sh:entailment` and the parameters of a constraint component
  the shapes declare are unevaluated too, never ignored.
- SHACL 1.2's `sh:shape` in the data, `sh:ShapeClass`, lists of classes or
  datatypes, constant `sh:values` and `sh:defaultValue`, and severities that
  do not break conformance (`sh:Debug`, `sh:Trace`) are read.
- One result for each constraint and each route to a shared shape, as W3C
  counts them. Before, equal results were merged.

## 0.22.8 — a build checked against its own shapes

- `ontosys validate` checks a build, or any N-Triples, against SHACL shapes
  inside ontosys (`ontosys::shapes`): SHACL Core's targets, predicate and
  inverse paths and twenty components. What it does not evaluate is listed as
  unevaluated, never passed: a report conforms only when nothing is left.
- fastwsp is a dependency, pinned exactly: patterns, exact numbers, class
  closures and the report's digest are its.
- A claims file whose `madeAgainst` is not a sha256 is refused, as the
  shipped `ClaimShape` requires.

## 0.22.7 — the site on every package page

- npm, PyPI and crates.io name https://ontosys.io as the homepage, beside the
  repository and its issues, with more keywords, PyPI classifiers, and docs.rs
  documenting every feature.

## 0.22.6 — a build as one HDT file

- `ontosys export --format hdt` writes every triple a build holds as one HDT
  file, compressed RDF that opens without being parsed: this repository's
  build, 65 MB of N-Triples, is 2.6 MB.
- npm `loadHdt(bytes)` and PyPI `load_hdt(data)` open it and answer as `load`
  does; PyPI `to_hdt(build)` writes it. In Node it opens in a tenth of the
  time `load` takes, in an eighth of the memory.
- The library's `hdt` feature carries it; the command line has it on.

## 0.22.5 — a build loaded once, kept gzipped in the browser

- npm and PyPI: `load(build)` loads a build's files once and answers many
  questions without loading them again; each answer is the one `query` gives.
  In JavaScript, `free()` gives its memory back at once.
- `examples/live`: the build is loaded once, so a question takes milliseconds,
  and its files are kept gzipped, about a twentieth of their size. Files kept
  unpacked by the previous version are still read.

## 0.22.4 — a repository built in a browser Worker

- `examples/live`: a page and a small relay. The relay streams a commit's
  `git archive` as git writes it, writing nothing to disk and never touching a
  checkout; a Worker runs the npm package on the stream and keeps the build in
  the browser's private storage, each file named by its SHA-256. CI checks
  that the streamed build is the package's build of the same files.

## 0.22.3 — ontosys in Python

- The PyPI package `ontosys` (from `lib/python`): `build(files)` and
  `query(build, sparql)` from Python 3.11 and later, with wheels for Linux and
  macOS. Like the npm package, every release checks that it builds the same
  bytes as the command line and gives the same answers.
- A query over a build held in memory no longer reserves room for a million
  triples: in WebAssembly, a one-triple query took 167 MiB and now takes
  8 MiB. Answers are unchanged.

## 0.22.2 — a build in memory, in browsers and Node

- The npm package builds: `build(files)` takes a repository's files held in
  memory and gives `graph.nt`, `complexity.nt` and `build.nt`, the bytes
  `ontosys build` writes for the same files; every release checks that on the
  same repository. Its page now says what the graph holds and the questions it
  answers.
- Library: `build::from_files` builds files held in memory, with no folder,
  no git and no clock; `build::run` is the same code over a folder.

## 0.22.1 — ontosys in JavaScript: SPARQL over a build, in browsers and Node

- The npm package `ontosys` (from `lib/js`): the library compiled to
  WebAssembly. `query(files, sparql)` answers a read-only SPARQL query over a
  build's files held in memory, with the same bytes `ontosys query --format
  json` gives (its `elapsed_ms` aside); every release checks that on the same
  build.
- Library: `Loaded::from_bytes` loads a build's files given as bytes, with no
  thread and no clock; `Loaded::answer` is a query's answer without its time.

## 0.22.0 — narratives: documents and the code they name

- With `--narratives`, the built commit's documents are read by section,
  and the names and paths that comments, documents and commit messages
  write are mentions: linked when exactly one thing in scope has the name
  or the path, never a guess, and found and resolved again by a separate
  reading before they are written. This sums up 0.21.1 to 0.21.4; nothing
  behaves differently since 0.21.4.

## 0.21.4 — narratives: documents and commits name the code

- Documents and commit messages have mentions too. A document's bare names
  have no scope; its qualified names link as a comment's do, and its paths
  are read from the root and from the document's folder. A commit's names
  and paths are looked up among the files it touched that the built commit
  still holds, and each mention says it was resolved at the built commit.
- A name joined by `::` is no longer read as a Python module path:
  `torch::nn` names the C++ namespace, not `torch/nn/__init__.py`.

## 0.21.3 — narratives: comments name files

- A path a comment writes, in backticks or in plain text, is a mention too:
  linked to the built commit's file with that path, and a line or a range
  of lines after it is recorded. A URL is no path. Paths are found and
  resolved again by a separate reading before they are written.

## 0.21.2 — narratives: comments name the code

- A name a comment writes in backticks is a mention: linked to what it
  names when exactly one thing in scope has the name, never a guess. A bare
  name is looked up in the comment's own file, or, in a function's doc or
  body, first among its parameters; `Owner.member` and a Python module path
  from the root anywhere. A mention with several candidates says
  how many; one with none says so. Each is found and resolved again by a
  separate reading before it is written.

## 0.21.1 — narratives: documents, by section

- With `--narratives`, the built commit's documents are read too, whatever
  languages the build reads: markdown, reStructuredText, AsciiDoc, plain
  text, and README, LICENSE and the like. Each is cut into sections at its
  headings, and the sections hold every byte but a blank prefix. A
  section's heading, level, lines and text are found again by a separate
  reading before it is written. Markdown's HTML blocks hold no headings, as
  CommonMark reads them; MDX's tags are JSX and open none.

## 0.21.0 — narratives: the repository's history

- With `--narratives`, the history the local repository holds is read with
  the built commit's texts: every commit on HEAD, the branches and the tags,
  with its whole message, its parents and its hashed people; the people its
  trailers name; the merge requests its message names; annotated tags'
  messages; notes; and the files it touched. Every link is checked against
  git's own answer before it is written. Nothing is fetched, and nothing in
  `.git` is written. 0.20.3 to 0.20.8 added these one at a time.
- A gitlink's changes are checked as git lists them even where the
  repository's settings tell git to ignore submodules; they were counted as
  failed links there.

## 0.20.8 — narratives: the files each commit touched

- A commit links each file it changed that the built commit still holds:
  the graph's File node, or a text file node for a file the graph does not
  hold. The paths are its tree against its first parent's (a root's
  against nothing), read from the trees and checked against git's own
  `log --name-status`. A shallow boundary reads none, and a partial clone
  that lacks trees reads none, counted; nothing is fetched.

## 0.20.7 — narratives: tag messages and notes

- An annotated tag is a node of its own, with its whole message, its
  tagger and the commit it tags; its ref links to it. Each note a notes
  ref holds is a node with its text and the commit it is about, or the
  reason it links to none (a commit not read). Notes refs are listed,
  their own commits are not walked. Tags and notes are checked against
  git's own `for-each-ref` and `notes list`. A partial clone that lacks a
  notes ref's trees has that ref's notes counted as unread; nothing is
  fetched.

## 0.20.6 — narratives: the people a commit's trailers name

- A commit links the people its trailers name, read by git's own rule for
  where trailers are: `Signed-off-by`, `Co-authored-by`, `Reviewed-by`,
  `Acked-by`, `Tested-by`, `Reported-by`, `Suggested-by`, `Helped-by` and
  `Cc` each have their own link; any other key ending `-by` (as
  `Assisted-by`) keeps its key on a node of its own. People are hashed as
  everywhere else. Each commit's trailers are checked against git's.

## 0.20.5 — narratives: merge requests in the forms git holds

0.20.4 was not released.

- Narratives also hold the merge requests that commit messages name: a
  subject ending `(#N)`, a merge commit `Merge pull request #N from …`, or
  a line `See merge request <path>!N`. Each request is one node by its
  number, with its titles, the commits it was merged as and, for a merge
  commit, the commits it brought in. Every fact is read again from git's
  own messages and ranges before it is written. Nothing is asked of a
  forge.

## 0.20.3 — narratives: the repository's commits

- Narratives also hold every commit that HEAD, the local and remote
  branches and the tags reach, each with its whole message, its parents,
  its committer date and its author and committer (hashed, like every
  person), and the refs that name them. Each fact is checked against git's
  own answer before it is written. Stashes, backups and replaced objects
  are not read.

## 0.20.2 — narratives: a decorator the code applies is no person

- In narratives, an `@` word naming a decorator the repository's own code
  applies (as the graph states it, `code:hasAttribute`) stays as written,
  as `@onlyCUDA` or `@dtypes` in a test suite that defines them.

## 0.20.1 — narratives: an `@` word is a person only where one is meant

- In narratives, an `@` word is hashed as a person only when it follows a
  space, an opening bracket, a comma or an opening quote. Doc commands and
  tags written mid-line (`@ref`, `@param`, `@minLength`), decorators named
  in prose (`@staticmethod`), operators and directives (`+@all`,
  `(a@b)@c`, `:@YES`), paths and members (`@types/node`,
  `@torch._dynamo`) and numbers (`@1`) now stay as written.

## 0.20.0 — narratives: every doc reaches its declaration

- Narratives (`ontosys build --narratives`, not yet a stable API): on the
  C, Go, Python, Rust and TypeScript repositories measured, no link fails
  its checks and every comment found is kept. The build reports how many
  links it checked.
- More docs reach their declaration, in the graph and in narratives alike:
  - Python: class attribute docstrings;
  - C: macros, prototypes, globals and typedefs; each name of a declaration
    of several; a comment trailing an enumerator past its comma, or a
    variable declared on one line; an include guard's `#define` documents
    nothing;
  - Rust: impls, statics, `use` items, associated types and tuple fields;
    a doc in a macro body past an attribute written as tokens;
  - TypeScript and JavaScript: a JSDoc above an import, a destructured
    `require`, an exported or several-name declaration and `this.x = …` in
    a constructor; `@typedef` and `@property` stay inside their JSDoc.
- `narratives.ttl`, the vocabulary of narratives, is written beside the
  graph with the other ontology files.
- Fixes: a C prototype named in parentheses after an unknown macro
  (`API int (f) (void);`) is named `f`, no longer by its return type, so
  such prototypes no longer share one IRI; a Python docstring indented with
  a non-ASCII space keeps its text; `"hello"@en` is no person handle.

## 0.19.33 — `ontosys build --narratives`

- `ontosys build --narratives` writes `narratives.jsonl` and its context
  beside the graph, read from the local repository only, and records their
  sha256 and what was read and proved in `build-meta.json`. `graph.nt`,
  `complexity.nt` and `build.nt` are the same bytes with the flag or
  without, and nothing in `.git` changes. A build without the flag, or of a
  repository with no commit yet, removes an earlier `narratives.jsonl`.
  Submodules are listed, never read.
- `ontosys query` and the explorer load `narratives.jsonl` beside the graph
  into the one store: verified by its recorded sha256, else read checked
  with the lines that do not parse left out and counted.
- Library: `commands::build::run_with` and `BuildOptions`.

## 0.19.32 — narratives checked before they are written

- Narratives (not yet a stable API): `narratives::read` checks every run
  against git and the graph before writing its lines. An independent count
  of the file's comments must give the same runs and positions; each text
  must be the one at its span; each link and reason must follow from its
  rule, and a `documents` link must be held by the doc the graph attached.
  Each doc the graph holds must be exactly the docs that document it. A
  link that fails is not written; the totals, per method tallies and the
  first failures are reported, and the lines must join the project.
- Fixes: a Go method's doc names the method, never the `impl` that holds
  it; a C comment that ends on the row its declaration starts on is that
  code's trailing comment.

## 0.19.31 — narratives as JSON-LD lines

- Narratives (not yet a stable API): written one JSON-LD object per line,
  each naming the shipped context. First come the text files the graph holds
  no node for, then each file's comments in their order in the file, then
  the people they name, the submodules not read, and what the build read.
  Every comment keeps its blob, bytes, lines and position, linked or not.
  Keys come in one fixed order, starting with `@context`, `type` and `id`.
- `narratives::to_ntriples` reads the lines in parallel and joins them in
  line order; of several bad lines it names the first.

## 0.19.30 — narratives linked by fixed rules

- Narratives (not yet a stable API): each comment run becomes a narrative
  with a content-addressed IRI (its file and the hash of its text, so it
  stays put when lines move) and at most one primary link, chosen by its
  position: a doc `documents` its declaration, a comment above one
  `precedes` it, a comment in a body is `commentsInside` the innermost
  entity whose span holds it, and a C field's or member's same-line comment
  documents it when nothing else does. Any run may also be
  `commentsInside` its enclosing entity.
- A run in a syntax error, in a file whose working lines differ from the
  commit's, or pointing at something the graph does not hold, gets no
  link and says why. Line endings alone do not make a file changed.

## 0.19.29 — facts read back from the graph

- Narratives (not yet a stable API): one pass over `graph.nt` reads what
  narratives link to: each file the project holds, by path, with its doc,
  and each entity placed in a file, with its start and end line, label and
  doc (`ex:documentation`, or a C entity's `rdfs:comment`). C fields and
  enum members take their parent's file; Go comment groups and Go `impl`
  holders are told apart. Only the predicates it needs are read, and no
  store is loaded.

## 0.19.28 — comment runs and where they sit

- Narratives (not yet a stable API): one tree-sitter parse of each file gives
  its comment runs. A run is consecutive comments of one family, each on its
  own line and on the line after the one before; a trailing comment, a
  docstring and (except in Go and C) a block comment are runs of one. The
  families are plain, outer doc, inner doc and docstring.
- Each run has one position, the first that holds: Doc, Trailing,
  InsideBody, AboveDeclaration, FileHeader or Elsewhere, and for Doc,
  AboveDeclaration and a C field's or member's trailing comment, the
  declaration it points at, by its start line and name. Rust docs reach
  their item across plain comments and attributes; Python docstrings follow
  Python's rule; C docs allow one blank line and look through opening
  `#if` lines.
- Spans are the blob's bytes and lines; a byte order mark shifts no line,
  and a file that is not UTF-8 is read lossily and said to be.

## 0.19.27 — people as hashes

- Narratives (not yet a stable API): every identity in a text becomes
  `[person:<id>]`, the id the first 16 hex digits of a SHA-256 of the
  repository's salt (its lowest root commit), the name and the address.
  Identities are a `Name <address>` pair after the repository's `.mailmap`, a
  bare address, an `@author` argument, and an @handle where a person is meant
  (not a decorator, a doc tag, code or part of an identifier). The same pair
  gives the same id; no name or address is kept.
- On a copyright line the holders stay as written; an address there becomes
  `<email>` and is joined to no id.

## 0.19.26 — a text without its comment syntax

- Narratives (not yet a stable API): a comment's or docstring's text drops
  only its comment syntax. A line comment loses `///`, `//!`, `//` or `#` and
  one space; a block comment its opener, `*/` and the leading `*` of each line;
  a docstring its prefix and quotes, its content kept raw. Every word stays,
  and a final `\r` is part of the line ending.
- A text's kinds come from fixed markers only, case-sensitive, at word
  boundaries: Caution (`SAFETY:`, `WARNING:`, `Do not`, a line `# Safety` or
  `# Panics`), Task (`TODO`, `FIXME`, `HACK`, `XXX`), Deprecated, Licence
  (`SPDX-License-Identifier`, `Copyright`) and Generated (a line
  `Code generated … DO NOT EDIT`).

## 0.19.25 — a reader that cannot fetch

- **The narratives git reader reads partial clones without fetching.** In a
  blobless or treeless clone it asks git only for the objects the clone holds:
  a blob it lacks reads as missing, and a tree it lacks is listed itself.
  Before, a blobless clone's tree could not be read. No transport is allowed
  either, so no git command it runs can reach a remote.
- **No inherited `GIT_*` variable reaches git.** One that names another
  repository, object store, namespace or configuration changes nothing read.
- The reader runs four git commands and no other: `rev-parse`, `rev-list`,
  `cat-file --batch`, and in a partial clone `cat-file --batch-check
  --batch-all-objects`. Trees are read from their objects, not `ls-tree`.

## 0.19.24 — a doc block links as one

- **docs.json: every line of a long doc comment names its definition.** A
  line more than ten lines above the definition (a long `///` block, or
  attributes between) is linked when its whole block, the doc lines on
  consecutive lines around it, is that definition's documentation in the
  graph, line for line, and ends at most ten lines above it. Before, it was
  linked to nothing. A doc line with a marker word (kind `todo`) is a line of
  its block and is linked with it. Doc lines inside a macro call stay
  unlinked, even when a later definition's documentation shares a line with
  them. Lines within ten lines are linked as before.
- Library: `DocsBuilder::add_source_file_from` links a file's comments with a
  graph's documentation, and `GraphEntities::documentation_is` says whether
  some lines are a definition's documentation.

## 0.19.23 — a steady git test

- Tests: the git repositories the tests build turn off git's background
  maintenance. A commit could start it, and its lock file could come and go
  while a test checked that reading changes nothing in `.git`.

## 0.19.22 — one node per definition

- **A name defined twice in one scope is two nodes.** Two `impl` blocks of
  one type, a static, a module or an enum variant under two `#[cfg]`s, a macro
  defined again, a class field assigned twice: each is a node of its own, and
  the second is named `~2`, as functions already were. Before, they were one
  node with several start lines, and the associated types of two impls merged
  too.
- IRIs change only for the second and later definitions of such a name, and
  for what those hold.

## 0.19.21 — doc links name graph nodes

- **docs.json links to the graph's own nodes.** Each `entity_iri` is the IRI
  `graph.nt` gives the definition. Before, it followed an older scheme that named
  no node of the graph, so every `entity_iri` value changes.
- **A doc comment inside a struct, an `impl` or a class names that
  definition.** A field's, a method's or a variant's doc was linked to the
  next top-level item below it, or to nothing.
- An `entity_iri` is not email-redacted, as in the graph.
- Library: `DocsBuilder::add_source_file_at` and `GraphEntities` link a file's
  comments to a graph already built.

## 0.19.20 — whole comments, exact lines

- **Comments reach the graph whole.** A C comment run is no longer cut. One
  blank line, and opening `#if`, `#ifdef` or `#ifndef` lines, may stand between
  a comment and the declaration it documents. Rust `//!` docs and Python module
  docstrings are stated on the file.
- **Python docstrings follow Python's rule.** Comments before one are skipped;
  f-strings, bytes literals and tuples of strings are not docstrings.
- **Every C entity and Rust enum variant states its lines.** A C macro ends at
  its last continuation line and keeps its full value, so `complexity.nt`
  changes for functions that use such a macro.
- **docs.json:** headings inside fenced code are not headings.
- `ontosys::narratives` is new and hidden: not a stable API until 0.20.

## 0.19 — one connected graph

- **Every node of a build's graph reaches the project.** Declarations link to
  their file, blockers to their estimate, C files to the project, and a Rust
  trait's methods and associated types to the trait. The build checks this and
  records it in `build-meta.json`; `ontosys stats` prints it.
- **The build is a node of the graph**, in `build.nt`: its commit, the ontosys
  that built it, the files it read, and the checksums of its outputs.
- **`query` and `serve` load the complexity data and the build with the
  graph**, so one query can join them. Loading takes more memory: 6.4 GB
  instead of 4.7 GB on a 7,274-file repository.
- **Every term a build uses is declared**, in `code.ttl`, `c.ttl` and
  `structure.ttl` beside the graph.
- **Breaking:** a Rust trait's methods are named under the trait, each function
  states only its own language's flags, and `ontosys::grounding` is removed.

## 0.18 — the explorer names what it compares

- **The explorer names the two builds it compares** by the commits they were
  built from, in the Delta tab and in a change's heading: `258c4d00 →
  8c0f0c59`. A build without a record is named "baseline" or "current".
  Before, the Delta tab showed only the arrow.
- **The explorer's header counts the functions of every language.** It
  counted only C's, as "C functions".
- **Three pages document ontosys:** the command line (every command, with
  examples from real builds, and every flag), the library, and the explorer,
  with screenshots. The README ends with a list of features that links into
  them.
- The library itself is unchanged from 0.17.

## 0.17 — a library on crates.io

- **ontosys is a library.** Everything the command does is a function in the
  `ontosys` crate (`ontosys::commands`): build a repository's graph, query it,
  compare two builds, from your own Rust code. The library pulls in no web
  server and no async runtime.
- **Messages go through one place.** Commands report through
  `ontosys::report`. The command line draws them as before; a program using
  the library can route them into its own logging or silence them.
- **`ontosys serve` is optional when building from source.** The release
  binaries include it; `cargo install` builds it with `--features web`.
- **`build --incremental` is hidden from the help.** It never changed what a
  build reads. It is still accepted, so scripts that pass it keep working.
- **Dependencies are at their current releases**, and `cargo audit` finds no
  advisories. Dates are handled by jiff, as chrono is no longer maintained.

## 0.15 — builds that say what they are doing

- **A build journal.** `.ontosys/cache/build.log` is written line by line as a
  build runs: each phase's start and end with its time and the peak memory so
  far, what call resolution is about to do per language, progress every 10
  seconds, and the name of any function still being resolved after 10 seconds.
  `build-meta.json` keeps `phases_ms`, `slowest_functions` and
  `c_error_files`. A build that seems stuck says where.
- **Rust workspaces whose modules re-export each other build in under a
  minute.** Looking a name up through `pub use m::*` chains walked the same
  chains again for every name, exponentially in their depth; a 2,078-file
  workspace did not finish in 15 minutes. Each lookup is now worked out once.
  It builds in 49 seconds, and other repositories' graphs are byte-identical.
- **C++ headers are not read as C.** A `.h` file only C++, CUDA or HIP sources
  include is counted as not read (`.h (c++)`) instead of being parsed as C
  into error nodes. A Python and C++ framework went from 304,149 C error nodes
  to 16,926; a C library's graph is unchanged.
- **The graph is sorted on every core**, with the same bytes: the sort phase of
  a 6.8M-statement graph went from 16 to 8 seconds.

## 0.14 — large Python repositories build in a minute

- **Finding the module an import names is a lookup, not a scan of every
  file.** Resolving a Python import walked every file path of the build, for
  every import a call went through. On a 7,300-file Python repository the
  build took 9 minutes 13 seconds; it now takes 48 seconds, and its
  `graph.nt` and `complexity.nt` are byte-identical to before: nothing the
  graph states changes, only how long it takes to state it.

## 0.13 — Go types on one line

- **Go types written over several lines are stated on one line, as Go writes
  them.** An interface or struct type, wherever it is written (an interface's
  `code:aliasedType`, a field's or parameter's `code:typeAnnotation`, an
  alias), is its keyword and its members separated by `; `:
  `interface{runtime.Object; GetDependencies() []Dependency}`. A parameter
  list is its declarations separated by `, `. Comments inside the type are
  left out; an interface method's doc is already that method's. Before, the
  members were joined by spaces, so where one ended and the next began was
  lost. On six Go repositories only these values change, and the text of 34
  API interfaces matches an independent extractor's exactly.

## 0.12 — every language's record types, and their links

- **Python class attributes are members.** A class body's `name: T = value`,
  `name: T` and `name = value` become fields (`co:Field`). Each field has its
  annotation as written, its value as written (`oc:initializer`, e.g. a
  pydantic `Field(...)`), the string after it as its doc, and its place.
  Annotations state their wrappers and the class inside (`oc:typeShape`:
  `optional` for `Optional[T]` and `T | None`, `list`, `map`; `oc:baseType`).
  A class of the repository is linked (`oc:typeRef`) through imports, aliases
  and re-exports, and through the import it is written with (`oc:typeVia`).
  Measured against jedi on requests, flask, click and opentelemetry-python:
  - 331 links, none wrong;
  - every class jedi finds in a `.py` file is linked;
  - 59 links are forward references in the same module, which jedi cannot
    resolve and the source confirms;
  - 9 classes declared only in protobuf `.pyi` stubs are not linked, since
    ontosys reads `.py`.
- **TypeScript and JavaScript members.** Members are an interface's
  properties, a class's fields, and a constructor's `this.x = value` (typed
  by a JSDoc `@type`). Each has its declared type, JSDoc, decorators,
  modifiers, value and place; `name?:` is `oc:isOptional`. Types state
  their shape (`T[]`, `Array`, `Set` are list; `Record`, `Map`, index
  signatures are map; `| undefined`, `| null` are optional) and the name
  inside. A class, interface, type alias or enum of the repository is linked
  (`oc:typeRef`) through imports, re-exports and `export *`, and the import
  it is written through too (`oc:typeVia`). Measured against the TypeScript
  compiler on opentelemetry-js: 673 links, all right, and every repository
  type it names is linked.
- **Go package clauses and interfaces state what a reader of the API needs.**
  A package clause keeps the comment groups above it (`oc:precededBy`), such
  as a `+groupName=` block separated from the package doc by a blank line,
  and states where its doc sits (`oc:docStartLine`, `oc:docEndLine`). A Go
  interface states its declared type text (`code:aliasedType`).
- **JSDoc `@typedef`s are types.** In a JavaScript file, a
  `@typedef {Object} Name` with its `@property` lines is a type alias with
  members: each property's type, `[optional]`, `[name=default]` (as
  `oc:initializer`) and description. A typedef is importable, so
  `const { Address: Addr } = require("./common")` links to it.
- **One import node per imported name.**
  - `import Def, { A, B as C } from "m"` is three imports: `default`, `A`,
    and `B` aliased `C`. `const { A, B: C } = require("m")` is two.
  - Each import states the name it takes from its module (`oc:importedName`);
    Python's and Rust's imports state it too.
  - TypeScript and JavaScript import IRIs change accordingly.
- **Rust fields state what their type names.**
  - Each field gets its wrappers outer to inner (`Option` is optional;
    `Vec`, the sets, arrays and slices are list; `HashMap` and `BTreeMap`
    are map; `&`, `Box`, `Rc` and `Arc` are pointer) and the path inside
    them.
  - A struct, enum, trait or type alias of the repository is linked by the
    call resolver's own `use` and module resolution, read in the module the
    struct is declared in (inline `mod`s included). The `use` the path is
    written through is linked too.
  - A `cfg` choice links to neither alternative: two declarations of one
    name, or a repository type against an outside one.
  - Type aliases of one name in one file (`cfg` alternatives) are now two
    nodes, not one with merged facts.
  - Measured against rust-analyzer on fd, ripgrep, bat and tokio: 907 links,
    none wrong.

## 0.11 — record types read whole, identities that survive edits

- **Every named type keeps its doc comment as written**, marker lines
  included. Type aliases had lost theirs in every language: a Go
  `type Mode string` above `+kubebuilder:validation:Enum=a;b` had no
  documentation.
- **Members carry their place** (`code:filePath`, `code:startLine`,
  `code:endLine`), and **values keep their initializer as written**
  (`oc:initializer`, up to 4096 bytes, `oc:initializerTruncated` beyond).
  The Python, TypeScript and Rust parsers no longer clip or flatten values.
  `diff` now sees a changed value: requests 2.33.1's header-validation fix
  (`$` → `\Z`) shows as four changed constants.
- **Go fields state what their type names.**
  - Each field gets the wrappers its declared type carries, outer to inner
    (`oc:typeShape`: pointer, list, map), and the name inside (`oc:baseType`).
  - When the scanned tree declares that name, the field links to the
    declaration (`oc:typeRef`), and to the import it is written through
    (`oc:typeVia`).
  - Names resolve by Go's rules: the field's package, its imports, dot
    imports, and the `go.mod` owning an import path, nested modules included.
    A struct's type parameter is never a package type.
  - Every Go file links to its `go.mod` (`oc:inModule`, `oc:modulePath`).
  - Measured against `go/types` on six repositories: of 5,420 fields naming a
    type the repository declares, every one links to that declaration and none
    is missed. The shapes of 14,530 fields agree.
- **Go declarations keep what controller-gen reads.**
  - Each declaration keeps the comment groups above its doc (`oc:precededBy`
    → `oc:Comment`, with their lines), such as the `+genclient` and
    `+kubebuilder:resource` block above a CRD type.
  - Each declaration states where its doc sits (`oc:docStartLine`,
    `oc:docEndLine`).
  - A spec in a `type ( … )` or `const ( … )` group without its own doc takes
    the group's.
  - A dot import keeps its alias `.`.
  - Files say whether they are tests (`oc:isTest`) or generated
    (`oc:isGenerated`).
- **One import node per import.** A path imported twice in one file (two
  aliases, two `cfg` branches, two TypeScript statements) was one node with
  merged facts. It is now one node per import.
- **No line in any identity.** Two definitions of one name in one file were
  told apart by their start line (`send~L634`), so any edit above them changed
  their IRI, their parameters' IRIs and the IRIs of the outside symbols that
  listed them, and `diff` and `impact` reported them as removed and added.
  Every language but C was affected; Python most (methods of one name in
  several classes, functions nested in tests). Now:
  - a name used once in its file keeps its plain IRI;
  - when several definitions share a name, each is named by what holds it
    (`send~HTTPAdapter`, `cli~test_basic`, `new~inherent-for-Point`);
  - a name still shared after that gets an ordinal in order of appearance
    (`x~C~2`).

  On 14 repositories in five languages, the new graph is the old one with
  only those IRIs renamed: the same triples and the same call edges. Go and C
  graphs without such names are byte-identical.
- **`diff` compares a call to an outside symbol by the name it calls.** A
  symbol's IRI also says which functions it may be, so a new method of that
  name anywhere re-keyed it, and every caller showed as changed. Those callers
  are no longer listed; the new method is, and `impact` lists them as its
  possible callers.

  Together, the two changes shrink the diffs of consecutive releases. Each
  line shows the entities reported before → after; the rest is real change:

  - requests 2.33.0→2.33.1: 130 → 5
  - flask 3.1.2→3.1.3: 501 → 52
  - click 8.5.0→8.5.1: 3,006 → 489
  - fd 10.5.1→10.5.2: 26 → 13
- **Explorer: what the panel's *draw* button puts on the canvas keeps its
  change.** In a comparison (`serve --compare`), entities drawn from a panel
  group were coloured unchanged until selected; now they are ringed as
  changed, added or removed from the start. An end-to-end test covers it.
- **Documentation**: a short README for newcomers, and `docs/` with
  install, usage (every command run on a real project, with its output and
  screenshots of the explorer), output (what the graph holds, and how accurate
  it is), reference (the former README's detail) and development. The
  Ontology Mappings and Namespace Prefixes sections now match the graphs
  ontosys writes.
- **`serve --port` has no short form.** `-p` was both `--port` and the global
  `--path`: a debug build panicked on `ontosys serve`, and in a release build
  `serve -p` meant the port. `-p` is now `--path` in every command. A test
  checks the whole command-line definition.
- `build --help` lists every language (`c`, `go` were missing).

## 0.10 — every language read with tree-sitter, and its calls

- **Go** (`.go`) is read with tree-sitter: package clause, imports, functions,
  methods (grouped per file and receiver type), structs with fields, embedded
  fields and tags, interfaces and embedded interfaces, defined types and
  aliases, constants and variables, generics — each with its real span. New
  predicate `code:isEmbedded` (on a `Field`); struct tags are `code:hasAttribute`
  on the field. The Go commit changed no other language's graph; the changes to
  Rust, Python, TypeScript and JavaScript are listed below.
- **Go complexity**: a Go profile for the engine (cyclomatic, cognitive,
  loops with their header parts, calls, exits, closures), loop bounds for
  `for` and `range` forms, fan-in, fan-out and call cycles. A method recurses
  through its receiver, not by bare name.
- **Go call edges** (`code:calls`, new in graph.nt): a call the source settles
  (a function of the same package, a function of an imported package that lives
  in the repository, a method on the method's own receiver) is an edge to that
  function; a call it does not settle points at a `code:ExternalSymbol`, which
  lists the repository methods it may be as `code:candidates` and links to none.
  The source writes the type of a method's receiver as a parameter, `var`,
  literal, `new`, assertion, struct field (embedded fields too), the declared
  result of a function or method, or the element of what a `range` or an
  index reads: that settles the method, a promoted one, a field that holds a
  function, a type outside the repository, or the implementers of an
  interface (candidates, never linked). `go.mod` files are read and are
  inputs of the build. New terms
  `code:calls`, `code:ExternalSymbol`, `code:candidates` in `ontology/code.ttl`.
  Rust, JS/TS and C state no `code:calls` yet.
- **`ontosys diff` for every language.** An entity of any class has its own
  section (functions, structs and classes, enums, traits and interfaces, type
  aliases, constants, variables, imports, fields, parameters, modules, files)
  instead of "other (count only)"; the line and column facts of the non-C
  graph are ignored, so a comment added above a function no longer changes it;
  a function that changed file with the same name and `oc:definitionSha256` is
  a move; `--json` gains `file`, `parent` and a `moves` list. The terms
  ontosys owns print with prefixes (`co:`, `code:`, `oc:`): a C report shows
  `code changed` for `oc:definitionSha256` and `oc:statementCount` for the
  full IRI it used to print. Nothing else in a C report moves.
- **Python is read with tree-sitter** (it was line-based). Classes, functions
  and methods now have real end lines (to the last statement, as `ast` says)
  and the docstring they contain (the line reader gave a docstring to the
  *next* definition); parameters, return types and multi-line decorators are
  whole; every name an import binds is its own import (`import a, b`,
  `from m import (p, q)`, `from __future__ import …`); a keyword argument of a
  class (`metaclass=M`) is no longer a base. Names, kinds and IRIs of
  definitions and module-level bindings are unchanged: on four repositories
  (21,000 functions in one) no function, class, constant or variable is lost,
  and the entities lost are imports and parameters the line reader got
  wrong (`import x  # comment`, `t.Any]`, `*`). Measured against Python's own
  `ast`: every definition, span, import and binding matches on three
  repositories.
- **TypeScript and JavaScript are read with tree-sitter** (they were line-based,
  and never saw a class method). Methods, accessors, constructors and the functions
  that variables, object properties and class fields hold are declared, with real
  end lines and JSDoc; every import form is an import (a multi-line
  `import {\n  a,\n} from 'x'` was one named `{`), and `export … from` and
  `require` are too; a function-local `const` is no longer a module constant,
  `export type { … }` is no longer a type alias named `{`. Names, kinds and IRIs of
  classes, interfaces, type aliases, enums, functions and module constants are
  unchanged: nothing of those is lost; what is lost is the line reader's mistakes
  (7,939 function-local constants on opentelemetry-js, 229 non-functions read as
  functions). Measured against TypeScript's own parser: every declaration, span,
  import and binding matches on four repositories, and the complexity scan's
  functions that found no declaration (60% of TypeScript functions on
  opentelemetry-js, 17% on a mixed repository) now all have one.
- **Rust is read with tree-sitter** (it was line-based, and never saw a field, a
  variant, a `static`, a type alias, a macro, or where anything ends). Structs with
  their fields (a tuple's by position), enums with their variants, traits (their
  associated types), impl blocks, functions and methods with real spans, generics,
  parameters, return type and modifiers, every `use` as one statement (a multi-line
  `use a::{\n    b,\n}` was one named `a::{`), `mod`, `const`, `static`, type aliases,
  `macro_rules!` (now with a location and its doc), doc comments and attributes.
  Items a macro declares are read: `cfg_net! { pub fn f() {} }`,
  `thread_local! { … }`, a closure given to a macro call, and what a
  `macro_rules!` template declares without naming it by a fragment. Names, kinds and
  IRIs of functions, structs, enums, traits, constants, modules and imports are
  unchanged; what changes is the line reader's mistakes: an impl with generics
  (`impl<T> Foo<T>`) was named `inherent-for-` and is `inherent-for-Foo`. Measured
  against `syn` on five repositories: every declaration, span, field, variant and
  macro `syn` sees agrees, and what it cannot open (a closure given to a macro call,
  a template) is declared besides. Kept / fixed / lost on those: 79 declarations the old reader had are
  gone: 45 are `fn $name()` of a template (no function), 28 are in a comment or a
  string, 3 are in a DSL (`quote!`, `proptest!`), 3 are methods of a type a template
  names by a fragment. New: fields, variants, statics, type aliases, macros,
  associated types, and every declaration in a multi-line construct.
- **C states `code:calls`** beside `cx:calls` (which is unchanged), so one query
  traces calls across every language. A call links only where C's linking makes
  the definition certain: the caller's translation unit (the file, a `.c` file it
  includes, a header's `static inline` it includes through its headers, unless
  under `#if` while another definition could be linked), else the one definition
  with external linkage; two or more are candidates (`cx:calls` keeps its
  nearest-directory guess). `impact` and `claims` read `code:calls` on a C graph
  that states them, and so does the complexity model: fan-in, fan-out, cycles and
  growth estimates of C now rest on `code:calls`'s answer (a call `cx:calls`
  guesses is ambiguous; a macro is the call only where the file sees it, object-like
  aliases included; a call in a macro body is read from the macro's file). On Lua
  16 more functions have exact bounds; on Redis 122 more and 65 fewer, and 8 bounds
  move from O(1) to O(n) that a macro of an unincluded header had stood for.
  Measured against clang on Lua and Redis: of 14,206 edges within a translation
  unit none is wrong.
- **Rust call edges** (`code:calls`, as for Go): a call the source settles (a
  function of the module or nested in the caller, a name `use` brings through the
  module tree, globs, re-exports and workspace crates, `Type::f()` and `Self::f()`
  found the way Rust finds them, and `x.m()` where the source writes the type of
  `x`: `self`, a parameter, a `let`, a field, a return type, through `?`, `Box`,
  `Rc`, `Arc`) is an edge; a call on a generic, `impl Trait` or `dyn Trait` lists
  the impls as candidates and links to none. Code inside macros is read where it
  reads as code: the complexity scan now gives facts to functions an item macro
  declares (`cfg_rt! { pub fn spawn() }`), with the file's lines. Measured against
  rust-analyzer on five repositories: of 19,218 judged edges none is wrong (one
  disagreement is a file rust-analyzer reads as cfg-disabled); 73% to 96% of
  rust-analyzer's edges are ours.
- **Python call edges** (`code:calls`, as for Go): a call the source settles
  (a function of the module, a nested function, an imported name, a class
  constructor through its bases, `self.m()`, `super().m()`, `Class.m()`, and
  `obj.m()` where the source writes the type of `obj`) is an edge; a call it
  does not settle points at an external symbol listing the candidates. Fan-in,
  fan-out, cycles and the growth estimates read the same answer. Measured
  against `jedi`: of 5,731 judged edges on four repositories none is wrong.
  A method on a value of unwritten type used to be linked when the method's
  name was unique in the repository; it is now a candidate.
- **JavaScript and TypeScript call edges** (`code:calls`, as for Go and Python):
  a call the source settles (a function of the module, a nested function, an
  imported name through `import`, `require` and any chain of re-exports, a
  package of the repository through its `package.json`, a constructor through
  `extends`, `this.m()`, `super.m()`, `Class.m()`, and `obj.m()` where the source
  writes the type of `obj`) is an edge; a call it does not settle points at an
  external symbol listing the candidates, and a call on an interface lists its
  implementers and links to none. Measured against the TypeScript compiler on
  three repositories: all 2,316 edges are functions the compiler names; 95.7% of
  the compiler's edges on the largest are ours. A method on a value of unwritten
  type used to be linked when the method's name was unique in the repository; it
  is now a candidate.
- **`ontosys claims`**: the claims doc comments make (complexity, recursion,
  deprecation; for Go, `returns an error` and `panics`), each checked against
  the graph: confirmed, contradicted (only when the facts prove the opposite),
  or unknown with the reason. **`impact --meaning`** says which claims a change
  breaks or fixes and which documents name each changed function (by issue
  number, code-formatted name or path).
- **`ontosys impact OLD NEW`**: for every function two builds differ in, the
  functions that call it, nearest first (`--hops`, `--max`), each marked when
  the change touched it too, and the functions that may call it through a
  value of unwritten type. Stated for every language ontosys reads.
  `--history` adds the commits behind each changed function's lines (git
  blame in the old repository: date, subject, body without trailers or
  addresses, `#123` references, line count; no author is read).
- `diff`: a function whose IRI moved only because its line did (two of one
  name in a file) is a shift, not a move and not a change.
- A `vendor/` directory holding `modules.txt` is skipped.
- tree-sitter-go 0.25 does not know Go 1.26's `new(value)`; such a file is
  read a second time with the call renamed (see Known Limitations).
- Loop classification and the cognitive-nesting rule take new, optional
  per-grammar hooks; the other grammars' results are unchanged.
- `ontosys init` lists `go` among the default languages. An existing
  `config.json` keeps the languages it names: add `"go"` to read Go.

## 0.9 — generic, with function complexity

- **No project-specific code.** The PostgreSQL grounding layer is removed
  (`pg:`/`pgcat:` terms, its views in serve, diff and the explorer). The C
  prepass derives loop and erased macros from the scanned tree's own
  `#define`s; C call resolution uses paths only. Any repository, or a
  carved-out part of one, builds the same way.
- **Complexity** for C, Rust, Python, JavaScript, TypeScript and TSX:
  structure per function in graph.nt; call graph, growth estimates (upper
  and lower classes read from the syntax, each with the assumptions it rests
  on and every unknown with its reason; see Known Limitations), loops,
  blockers, findings and claims in the new `data/complexity.nt`; the
  vocabulary and SHACL shapes in `ontology/code.ttl`; a cost catalog
  (callbacks and growing arguments included) with a per-repository overlay
  that may state the repository's own functions and macros; an unlock list,
  the overlay's and claims' sha256 and per-phase timings in build-meta.
- **`ontosys survey`**: read every `.ontosys/` on a machine into a private
  ledger; progression report; rebuild in a temporary clone.
- build-meta names the ontosys commit that wrote it.
- C: `#define`s are extracted from `.c` files too; function-pointer
  parameters keep their names.

## 0.8

- Line-based parsers no longer claim an end line they do not know.
- build-meta records `git_head`, `git_dirty`, `graph_sha256`,
  `inputs_sha256` and `unparsed_by_extension`; `data/inputs.sha256` lists
  every file the build read.

## 0.7

- Non-C IRIs are file-scoped and percent-encoded; a build refuses to write a
  graph a strict N-Triples loader would refuse.
- Email addresses in literals can be redacted.
