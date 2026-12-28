# ontosys

[![site: ontosys.io](https://img.shields.io/badge/site-ontosys.io-0b7285.svg)](https://ontosys.io)
[![crates.io](https://img.shields.io/crates/v/ontosys.svg?logo=rust)](https://crates.io/crates/ontosys)
[![npm](https://img.shields.io/npm/v/ontosys.svg?logo=npm)](https://www.npmjs.com/package/ontosys)
[![PyPI](https://img.shields.io/pypi/v/ontosys.svg?logo=pypi&logoColor=white)](https://pypi.org/project/ontosys/)
[![docs.rs](https://img.shields.io/docsrs/ontosys?logo=docsdotrs)](https://docs.rs/ontosys)
[![ci](https://github.com/styk-tv/ontosys/actions/workflows/ci.yml/badge.svg)](https://github.com/styk-tv/ontosys/actions/workflows/ci.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](https://github.com/styk-tv/ontosys/blob/main/LICENSE)
[![status: before 1.0](https://img.shields.io/badge/status-before%201.0-lightgrey.svg)](https://github.com/styk-tv/ontosys/blob/main/lib/rust/CHANGELOG.md)

**A repository's code, as a graph.** ontosys reads Go, Rust, Python,
TypeScript, JavaScript and C, each with the language's own grammar, and writes
what it finds as RDF: every function, what it calls and what calls it, how
complex it is, and how its work grows, with the assumptions behind that. Then
you ask it in SPARQL, at the command line, from Rust, JavaScript or Python, or
in your browser at [ontosys.io](https://ontosys.io).

## Deeper than the syntax tree

A syntax tree says what is written. ontosys also follows what runs. Take two
Python functions:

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

`common` has one loop and nothing nested in it. Part of what ontosys wrote
about it:

```turtle
<…/orders.py/fn/common>
    oc:calls <…/orders.py/fn/contains> ;
    oc:loopCount 1 ;
    oc:maxLoopNesting 1 ;
    oc:transitiveLoopDepth 2 ;
    oc:cyclomatic 3 ;
    oc:cognitive 3 .

<…/orders.py/fn/common/estimate>
    oc:estimates <…/orders.py/fn/common> ;
    oc:lowerClass oc:ON ;
    oc:upperClass oc:ON2 ;
    oc:assumptionText "via contains", "each loop runs at most its bound" .
```

Its loop calls `contains`, which loops too, so the loops run two deep. Its work
grows as O(n) on every path and as O(n²) at worst, and the estimate names the
assumptions it rests on.

For every function, the graph holds:

- **Where it is:** file, lines and parameters, and a hash of its definition,
  so two builds compare function by function.
- **What it calls:** each call resolved to the function it reaches, across
  files and imports. When the source does not settle which function that is,
  the graph lists the candidates instead of guessing.
- **Who calls it:** how many functions call it, how many it calls, and how many
  of its calls leave the repository.
- **How complex it is:** cyclomatic and cognitive complexity, nesting, loops
  and statements.
- **How its work grows:** loop depth through its calls, and a growth class from
  O(1) to exponential, with the costs of library calls taken from a catalog of
  350 standard-library operations. When something in the body is unknown, no
  bound is stated.
- **Types and docs:** the class it belongs to, the types its parameters name,
  and its doc comment. Classes get their fields and methods the same way.

## How accurate

Call edges checked against each language's own tooling on real projects:

| Language | Checked against | Call edges | Disagreements |
|---|---|---:|---:|
| Go | `go/types` | 64,579 | 0 |
| Rust | rust-analyzer | 19,218 | 1¹ |
| Python | jedi | 5,731 | 0 |
| TypeScript, JavaScript | the TypeScript compiler | 2,316 | 0 |
| C | clang | 14,206 | 0 |

¹ In a file rust-analyzer treats as compiled out.

## Install

```bash
# Linux (amd64, arm64)
curl -fsSL https://raw.githubusercontent.com/styk-tv/ontosys/main/lib/rust/install.sh | sh

# Anywhere else: needs Rust and a C compiler
cargo install --locked --git https://github.com/styk-tv/ontosys --tag v0.17 ontosys-cli
```

Then, at the top of any git repository:

```bash
ontosys init
```

The graph is in `.ontosys/data/`.

## Features

- **Graph a repository or any folder**: [command line](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.CLI.md#build-a-graph) · [Rust](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.LIB.md#21-build-a-graph) · [JavaScript](https://github.com/styk-tv/ontosys/blob/main/lib/js/README.md#from-javascript) (files in memory, in browsers and Node) · [Python](https://github.com/styk-tv/ontosys/blob/main/lib/python/README.md#from-python) (files in memory)
- **Ask it questions in SPARQL**, in process: [command line](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.CLI.md#ask-it-questions) · [Rust](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.LIB.md#22-ask-it-questions) · [JavaScript](https://github.com/styk-tv/ontosys/blob/main/lib/js/README.md) (npm `ontosys`, WebAssembly, in browsers and Node) · [Python](https://github.com/styk-tv/ontosys/blob/main/lib/python/README.md) (PyPI `ontosys`)
- **Compare two versions function by function**: [command line](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.CLI.md#compare-two-versions) · [Rust](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.LIB.md#23-compare-two-branches)
- **See which callers a change reaches**: [command line](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.CLI.md#see-what-a-change-reaches)
- **Check what doc comments promise** against what the code does: [command line](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.CLI.md#check-what-doc-comments-promise)
- **Check it against its shapes** (SHACL), inside ontosys, on fastwsp: [command line](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.CLI.md#check-it-against-its-shapes) · [Rust](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.LIB.md#25-check-it-against-shapes)
- **Export** as Turtle, N-Triples, JSON-LD or HDT: [command line](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.CLI.md#export-it)
- **Rebuild on every change**: [command line](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.CLI.md#keep-it-current)
- **Explore it in a browser**, with a view of what changed: [explorer](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.SERVE.md)
- **Build one in a browser**, streamed from a commit and kept in the browser's own storage: [live example](https://github.com/styk-tv/ontosys/blob/main/examples/live/README.md)
- **Follow many repositories over time**: [command line](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.CLI.md#follow-repositories-over-time)

Every command and flag: [command-line reference](https://github.com/styk-tv/ontosys/blob/main/ONTOSYS.CLI.md#reference).

## Changes

See the [changelog](https://github.com/styk-tv/ontosys/blob/main/lib/rust/CHANGELOG.md).

MIT licensed, © Peter Styk ([styk.tv](https://styk.tv)). See
[LICENSE](https://github.com/styk-tv/ontosys/blob/main/LICENSE).
