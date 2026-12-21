"""tests/parity/run.py <ontosys binary> <repository built by it>: the PyPI package `ontosys`, installed in the Python
that runs this, builds the repository's files in memory, and each output must have the SHA-256 of the one the command
line wrote. Then each query of tests/parity/*.rq runs through the command line (`ontosys query --format json`) and
through the package over the same build's files: the two answers, the command line's `elapsed_ms` aside, must be
equal. Prints one line a check, as run.mjs does; exits 1 on any difference."""

import hashlib
import json
import subprocess
import sys
from pathlib import Path

import ontosys

binary, repo = sys.argv[1], Path(sys.argv[2])
here = Path(__file__).resolve().parent
data = repo / ".ontosys" / "data"
files = {n: (data / n).read_bytes() for n in ("graph.nt", "complexity.nt", "build.nt", "narratives.jsonl") if (data / n).exists()}


def sha(b: bytes) -> str:
    return hashlib.sha256(b).hexdigest()


def digest(answer: dict) -> str:
    return sha(json.dumps(answer, sort_keys=True, separators=(",", ":")).encode())


differ = 0

# The files the command line read: tracked, and untracked ones git does not ignore.
listed = subprocess.run(["git", "-C", str(repo), "ls-files", "-z", "--cached", "--others", "--exclude-standard"],
                        check=True, capture_output=True).stdout.decode()
sources = {p: (repo / p).read_bytes() for p in listed.split("\0") if p}
meta = json.loads((data / "build-meta.json").read_text())
built = ontosys.build(sources, project=meta["project"], commit=meta["git_head"], dirty=meta["git_dirty"])
for name, got in built.items():
    a, b = sha((data / name).read_bytes()), sha(got)
    print(f"{'same' if a == b else 'DIFFERENT'} build {name} {len(got)} bytes {a[:16]} {b[:16]}")
    differ += a != b

for q in sorted(here.glob("*.rq")):
    sparql = q.read_text()
    cli = json.loads(subprocess.run([binary, "query", "-p", str(repo), "--format", "json", sparql],
                                    check=True, capture_output=True).stdout)
    del cli["elapsed_ms"]
    py = ontosys.query(files, sparql)
    rows = f"{len(py['rows'])} rows" if "rows" in py else str(py["boolean"]).lower()
    same = cli == py
    print(f"{'same' if same else 'DIFFERENT'} {q.name} {rows} {digest(cli)[:16]} {digest(py)[:16]}")
    differ += not same

if differ:
    print(f"parity: {differ} differ", file=sys.stderr)
    sys.exit(1)
