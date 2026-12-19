# ontosys

**Run it in a git folder. Get the code out as a graph.**

```bash
cd your-repo
ontosys init
```

ontosys reads the repository's Go, Rust, Python, TypeScript, JavaScript and C
with each language's own grammar, and writes what it finds to `.ontosys/data/`
as an RDF graph: N-Triples and Turtle that any RDF tool can read, described by
an OWL [ontology](https://github.com/styk-tv/ontosys/blob/main/lib/rust/ontology/code.ttl).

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

`ontosys --help` lists what else it does with the graph: ask it questions,
compare two builds, trace what a change reaches.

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

## Changes

See the [changelog](https://github.com/styk-tv/ontosys/blob/main/lib/rust/CHANGELOG.md).

MIT licensed, © Peter Styk ([styk.tv](https://styk.tv)). See
[LICENSE](https://github.com/styk-tv/ontosys/blob/main/LICENSE).
