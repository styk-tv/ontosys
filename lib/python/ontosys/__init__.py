"""ontosys: a repository's code as a graph of what it does.

Rust does the work; this package carries calls into it (ontosys._ontosys). `build` turns a repository's files, held
in memory, into a build's files: the bytes `ontosys build` writes for the same files. `query` asks a build a
read-only SPARQL question; `load` loads a build once, to ask it many. `to_hdt` writes a build as one HDT file and
`load_hdt` opens one, answering as the build does. A refusal is a ValueError naming what is wrong.
"""

import json
from collections.abc import Iterable, Mapping

from ontosys import _ontosys
from ontosys._ontosys import __version__

__all__ = ["LoadedBuild", "__version__", "build", "load", "load_hdt", "query", "to_hdt"]


def _pairs(files: Mapping) -> list[tuple[str, bytes]]:
    """Files as (name, bytes) pairs, from a mapping of names to bytes or text."""
    if not isinstance(files, Mapping):
        raise TypeError("give the files as a mapping of names to bytes or text")
    pairs = []
    for name, value in files.items():
        if isinstance(value, str):
            value = value.encode()
        elif isinstance(value, (bytes, bytearray, memoryview)):
            value = bytes(value)
        else:
            raise TypeError(f"{name}: give its bytes or its text")
        pairs.append((name, value))
    return pairs


def build(
    files: Mapping,
    *,
    project: str | None = None,
    languages: Iterable[str] | None = None,
    extract_docs: bool | None = None,
    redact_emails: bool | None = None,
    commit: str | None = None,
    dirty: bool | None = None,
) -> dict[str, bytes]:
    """Build the graph of a repository's files held in memory, a mapping of paths from the root to bytes or text.

    Gives the build's files by name, as bytes: `graph.nt`, `complexity.nt` and `build.nt`, the bytes `ontosys build`
    writes for the same files, ready for `query`. Options: `project` (the name in every IRI, default "project"),
    `languages` (names; by default as `ontosys init` chooses), `extract_docs` and `redact_emails` (default true),
    `commit` and `dirty` (what git says of the files).
    """
    if isinstance(languages, str):
        raise TypeError("languages: give a list of names")
    langs = None if languages is None else list(languages)
    return dict(_ontosys.build(_pairs(files), project, langs, extract_docs, redact_emails, commit, dirty))


def query(build: Mapping, sparql: str, *, limit: int | None = None) -> dict:
    """Run a read-only SPARQL query over a build's files held in memory.

    `build` maps names to bytes or text: `graph.nt`, and any of `complexity.nt`, `build.nt` and `narratives.jsonl`.
    Gives {kind, vars, rows, truncated} (select and graph) or {kind, boolean} (ask); each IRI carries its label.
    `limit` caps the rows.
    """
    return json.loads(_ontosys.query(_pairs(build), sparql, limit))


class LoadedBuild:
    """A build's files loaded once: it answers each question as `query` does, without loading the files again. Its
    memory is given back when it is collected."""

    __slots__ = ("_held",)

    def __init__(self, held: "_ontosys.Loaded | _ontosys.OpenedHdt") -> None:
        self._held = held

    def query(self, sparql: str, *, limit: int | None = None) -> dict:
        """Run a read-only SPARQL query over the build, as `query` answers it. `limit` caps the rows."""
        return json.loads(self._held.query(sparql, limit))


def load(build: Mapping) -> LoadedBuild:
    """Load a build's files once, as `query` takes them, to ask them many questions."""
    return LoadedBuild(_ontosys.load(_pairs(build)))


def to_hdt(build: Mapping) -> bytes:
    """Write a build's files, as `query` takes them, as one HDT file: every triple the build holds, the same triples
    in any order giving the same bytes, the bytes `ontosys export --format hdt` writes."""
    return _ontosys.to_hdt(_pairs(build))


def load_hdt(data: bytes | bytearray | memoryview) -> LoadedBuild:
    """Open a build's HDT file, given as its bytes, to ask it many questions: it answers as the build's files do,
    opened without parsing them. The bytes are copied; changing them later changes no answer."""
    if not isinstance(data, (bytes, bytearray, memoryview)):
        raise TypeError("give the HDT file's bytes")
    return LoadedBuild(_ontosys.load_hdt(bytes(data)))
