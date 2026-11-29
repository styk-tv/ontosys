# ontosys

**ontosys turns a code repository into a graph you can explore, query and
compare.**

Point it at a repository in Go, Rust, Python, TypeScript, JavaScript or C. It
reads every file with a real parser and records each function, class and
import: where it is, what it calls, who calls it, and how complex it is. Then
you can:

- **browse** the result in your web browser;
- **ask** it questions ("who calls this?", "which functions branch the most?");
- **compare** two versions and see which callers a change reaches.

![The ontosys explorer showing Session.request in the requests library](docs/images/explorer-calls.png)

*`Session.request` in [requests](https://github.com/psf/requests): the seven
methods that call it (`get`, `post`, `put`, …) and the functions it calls
(`send`, `prepare_request`, …).*

## Try it

On Linux:

```bash
curl -fsSL https://raw.githubusercontent.com/styk-tv/ontosys/main/install.sh | sh
```

On macOS, or anywhere with [Rust](https://rustup.rs) and a C compiler:

```bash
cargo install --locked --git https://github.com/styk-tv/ontosys --tag v0.10
```

Then, inside any git repository:

```bash
ontosys init            # reads the code and builds the graph into .ontosys/
ontosys serve --open    # explore it at http://localhost:3000
```

## What it can tell you

| You want to know | Run |
|---|---|
| What is in this repository, and how does it fit together? | `ontosys serve --open` |
| Who calls this function? Which functions are the most complex? | `ontosys query '<SPARQL>'` |
| What changed between two versions, function by function? | `ontosys diff OLD NEW` |
| Which callers does that change reach? | `ontosys impact OLD NEW` |
| Do the doc comments' promises hold? | `ontosys claims` |

For example, requests 2.33.1 rewrote a header parser. This is what
`ontosys impact` says it reaches:

```markdown
## `_parse_content_type_header` — changed (implementation)

**Callers** (6)

- `get_encoding_from_headers` — 1 call away, `src/requests/utils.py`
- `test__parse_content_type_header` — 1 call away, `tests/test_utils.py`, also changed
- `build_response` — 2 calls away, `src/requests/adapters.py`
- `get_unicode_from_response` — 2 calls away, `src/requests/utils.py`
- `test_get_encoding_from_headers` — 2 calls away, `tests/test_utils.py`, also changed
- `send` — 3 calls away, `src/requests/adapters.py`
```

The [usage guide](docs/usage.md) runs every command on requests and shows the
real output.

## A call graph you can trust

A call edge points at exactly one function, or it isn't drawn. Sometimes the
source doesn't settle which function a call reaches, for example a method on
a value whose type isn't written down. Then ontosys doesn't guess: it records
the call with the functions it could be.

Each language was checked against its own tooling on real open-source
projects:

| Language | Checked against | Call edges checked | Disagreements |
|---|---|---:|---:|
| Go | `go/types` | 64,579 | 0 |
| Rust | rust-analyzer | 19,218 | 1, in a file rust-analyzer treats as compiled out |
| Python | jedi | 5,731 | 0 |
| TypeScript, JavaScript | the TypeScript compiler | 2,316 | 0 |
| C | clang | 14,206 | 0 |

[More on accuracy](docs/output.md#how-accurate-is-it), including how many
calls each language turns into edges.

## What you get

Everything goes into `.ontosys/` in your repository, as standard RDF:

- `graph.nt`: the graph. The same code always gives the same bytes, so its
  checksum identifies it.
- `complexity.nt`: complexity, call-graph measures, and growth estimates such
  as O(n) or O(n²), each with the assumptions behind it.
- `graph.ttl`, `graph.json`, `docs.json`: the same graph as Turtle, the
  explorer's view of it, and your comments and Markdown documents.

Because it is RDF, you can load it into any triple store and join it with
other data. [Output](docs/output.md) describes it all.

## Documentation

- [Install](docs/install.md): the Linux binary, or a build with Cargo
- [Usage](docs/usage.md): every command, on a real project
- [Output](docs/output.md): what the graph holds, and how accurate it is
- [Reference](docs/reference.md): how each language is read, complexity, the explorer, known limits
- [Development](docs/development.md): building, tests, releases
- [Changelog](CHANGELOG.md)

## License

MIT. See [LICENSE](LICENSE).
