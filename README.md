# ontosys

**Turn a code repository into a graph you can explore, query and compare.**

ontosys reads Go, Rust, Python, TypeScript, JavaScript and C with real parsers.
It records every function, class and import: where it is, what it calls, who
calls it, and how complex it is.

![What one changed function in requests reaches](docs/images/impact-chain.png)

*requests 2.33.1 rewrote `_parse_content_type_header` (left). The explorer
shows what calls it, up to three calls away (`HTTPAdapter.send`). The two tests
ringed in gold changed in the same release.*

## Install

```bash
# Linux (amd64, arm64)
curl -fsSL https://raw.githubusercontent.com/styk-tv/ontosys/main/install.sh | sh

# macOS and others: needs Rust and a C compiler
cargo install --locked --git https://github.com/styk-tv/ontosys --tag v0.14
```

## Use

```bash
cd your-repo
ontosys init                # read the code, write the graph to .ontosys/
ontosys serve --open        # browse it at http://localhost:3000
ontosys query '<SPARQL>'    # ask it: who calls this? what branches most?
ontosys diff   OLD NEW      # what changed between two checkouts, entity by entity
ontosys impact OLD NEW      # which callers each change reaches
ontosys claims              # check what doc comments promise
```

`OLD` and `NEW` are two checkouts, each built with `ontosys init`. Here is what
`impact` printed for the release in the picture:

```
5 functions differ; 6 others call them (within 3 calls).
…
## `_parse_content_type_header` — changed (implementation)

**Callers** (6)

- `get_encoding_from_headers` — 1 call away, `src/requests/utils.py`
- `test__parse_content_type_header` — 1 call away, `tests/test_utils.py`, also changed
- `build_response` — 2 calls away, `src/requests/adapters.py`
- `get_unicode_from_response` — 2 calls away, `src/requests/utils.py`
- `test_get_encoding_from_headers` — 2 calls away, `tests/test_utils.py`, also changed
- `send` — 3 calls away, `src/requests/adapters.py`
```

## How accurate

A call edge points at one function, or it is not drawn. When the source
doesn't settle which function a call reaches, ontosys records the possible
targets instead of guessing. Checked against each language's own tooling on
real projects:

| Language | Checked against | Call edges | Disagreements |
|---|---|---:|---:|
| Go | `go/types` | 64,579 | 0 |
| Rust | rust-analyzer | 19,218 | 1¹ |
| Python | jedi | 5,731 | 0 |
| TypeScript, JavaScript | the TypeScript compiler | 2,316 | 0 |
| C | clang | 14,206 | 0 |

¹ In a file rust-analyzer treats as compiled out.

## Documentation

- [Install](docs/install.md): the binary, or a build with Cargo
- [Usage](docs/usage.md): each command on a real project, with its output
- [Output](docs/output.md): what is in `.ontosys/`, and what each number means
- [Reference](docs/reference.md): how each language is read, complexity, known limits
- [Development](docs/development.md): building, tests, releases
- [Changelog](CHANGELOG.md)

MIT licensed. See [LICENSE](LICENSE).
