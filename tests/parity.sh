#!/usr/bin/env bash
# tests/parity.sh <ontosys binary> <package>...: each package, an npm tarball (.tgz) or a Python wheel (.whl), builds
# the same bytes as the command line from the same files, and answers the same SPARQL with the same answers
# (tests/parity/run.mjs, tests/parity/run.py). The build is of cli/tests/fixtures/members (Go, JavaScript, Python,
# Rust and TypeScript), copied into a fresh repository; each package is installed as a user installs it, the tarball
# by name into node_modules, the wheel into a fresh virtual environment. Nothing is written outside a temporary
# folder.
set -euo pipefail

abs() { echo "$(cd "$(dirname "$1")" && pwd)/$(basename "$1")"; }
bin=$(abs "$1")
shift
[ $# -gt 0 ] || { echo "parity.sh: give an npm tarball or a wheel" >&2; exit 1; }
root=$(cd "$(dirname "$0")/.." && pwd)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$root/cli/tests/fixtures/members" "$work/repo"
git -C "$work/repo" init -q
git -C "$work/repo" add -A
git -C "$work/repo" -c user.name=Parity -c user.email=parity@example.org commit -q -m fixture
"$bin" init -p "$work/repo" >/dev/null
"$bin" build -p "$work/repo" >/dev/null

for package in "$@"; do
  package=$(abs "$package")
  echo "== $(basename "$package")"
  case "$package" in
    *.tgz)
      rm -rf "$work/node"
      mkdir -p "$work/node/node_modules/ontosys"
      tar -xzf "$package" -C "$work/node/node_modules/ontosys" --strip-components 1
      cp "$root"/tests/parity/run.mjs "$root"/tests/parity/*.rq "$work/node/"
      (cd "$work/node" && node run.mjs "$bin" "$work/repo")
      ;;
    *.whl)
      rm -rf "$work/python" "$work/venv"
      python3 -m venv "$work/venv"
      "$work/venv/bin/python" -m pip install -q --disable-pip-version-check "$package"
      mkdir -p "$work/python"
      cp "$root"/tests/parity/run.py "$root"/tests/parity/*.rq "$work/python/"
      (cd "$work/python" && "$work/venv/bin/python" run.py "$bin" "$work/repo")
      ;;
    *) echo "parity.sh: $package is neither an npm tarball (.tgz) nor a wheel (.whl)" >&2; exit 1 ;;
  esac
done
