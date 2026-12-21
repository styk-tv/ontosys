from collections.abc import Iterable, Mapping
from typing import Any

__version__: str

def build(
    files: Mapping[str, bytes | bytearray | memoryview | str],
    *,
    project: str | None = None,
    languages: Iterable[str] | None = None,
    extract_docs: bool | None = None,
    redact_emails: bool | None = None,
    commit: str | None = None,
    dirty: bool | None = None,
) -> dict[str, bytes]: ...
def query(
    build: Mapping[str, bytes | bytearray | memoryview | str], sparql: str, *, limit: int | None = None
) -> dict[str, Any]: ...

class LoadedBuild:
    def query(self, sparql: str, *, limit: int | None = None) -> dict[str, Any]: ...

def load(build: Mapping[str, bytes | bytearray | memoryview | str]) -> LoadedBuild: ...
def to_hdt(build: Mapping[str, bytes | bytearray | memoryview | str]) -> bytes: ...
def load_hdt(data: bytes | bytearray | memoryview) -> LoadedBuild: ...
