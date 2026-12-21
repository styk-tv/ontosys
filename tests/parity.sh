#!/usr/bin/env bash
# tests/parity.sh <ontosys binary> <npm tarball>: the same build answers the same SPARQL with the same bytes through
# the command line and through the npm package (tests/parity/run.mjs). The build is of cli/tests/fixtures/members
# (Go, JavaScript, Python, Rust and TypeScript), copied into a fresh repository; the tarball is installed by name,
# as a user installs it. Nothing is written outside a temporary folder.
set -euo pipefail

bin=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
tgz=$(cd "$(dirname "$2")" && pwd)/$(basename "$2")
root=$(cd "$(dirname "$0")/.." && pwd)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cp -R "$root/cli/tests/fixtures/members" "$work/repo"
git -C "$work/repo" init -q
git -C "$work/repo" add -A
git -C "$work/repo" -c user.name=Parity -c user.email=parity@example.org commit -q -m fixture
"$bin" init -p "$work/repo" >/dev/null
"$bin" build -p "$work/repo" >/dev/null

mkdir -p "$work/node/node_modules/ontosys"
tar -xzf "$tgz" -C "$work/node/node_modules/ontosys" --strip-components 1
cp "$root"/tests/parity/run.mjs "$root"/tests/parity/*.rq "$work/node/"
(cd "$work/node" && node run.mjs "$bin" "$work/repo")
