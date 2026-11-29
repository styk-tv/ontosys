# Changelog

## 0.10 — Go

- **Go** (`.go`) is read with tree-sitter: package clause, imports, functions,
  methods (grouped per file and receiver type), structs with fields, embedded
  fields and tags, interfaces and embedded interfaces, defined types and
  aliases, constants and variables, generics — each with its real span. New
  predicate `code:isEmbedded` (on a `Field`); struct tags are `code:hasAttribute`
  on the field. Existing graphs are unchanged: a build of C, Rust, Python,
  TypeScript or JavaScript sources is byte-identical to 0.9's.
- **Go complexity**: a Go profile for the engine (cyclomatic, cognitive,
  loops with their header parts, calls, exits, closures), loop bounds for
  `for` and `range` forms, calls resolved by unique name into fan-in, fan-out
  and call cycles. A method recurses through its receiver, not by bare name.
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
