#!/usr/bin/env bash
# lib/js/npm.sh: build the npm package `ontosys` from lib/js, pack it, check what the tarball holds, and test it
# from Node as a user's code imports it.
#
#   lib/js/npm.sh
#
# 1. wasm-pack builds lib/js for the web target into lib/js/pkg/: one ontosys_bg.wasm and its glue, which both
#    entries load, js/web.js in browsers and bundlers and js/node.js in Node. The grammars' C builds for
#    wasm32-unknown-unknown with a clang that has that target: tree-sitter 0.27 links its own libc there, so the
#    grammars get tree-sitter-language's headers (CFLAGS, and its `wasm-headers` metadata) and empty sources in
#    place of the older libc it names (its `wasm-src` metadata, overridden to lib/js/wasm-libc).
# 2. npm pack writes lib/js/dist/ontosys-<version>.tgz, which must hold exactly the files listed below.
# 3. The tarball is unpacked into node_modules/ontosys of a fresh folder beside a copy of lib/js/test, so the tests
#    import the package by its name, through its exports map, and run there.
#
# Needs the wasm32-unknown-unknown target, wasm-pack, Node with npm, and clang with the wasm32 target (on macOS,
# Homebrew's llvm; Apple's clang has none). CC_wasm32_unknown_unknown and AR_wasm32_unknown_unknown, when set, win.
set -euo pipefail

js=$(cd "$(dirname "$0")" && pwd)

for tool in wasm-pack node npm cargo; do
  command -v "$tool" >/dev/null || { echo "npm.sh: $tool is missing" >&2; exit 1; }
done

if [ -z "${CC_wasm32_unknown_unknown:-}" ]; then
  for c in /opt/homebrew/opt/llvm/bin/clang /usr/local/opt/llvm/bin/clang clang; do
    if command -v "$c" >/dev/null && echo 'int x;' | "$c" --target=wasm32-unknown-unknown -x c -c - -o /dev/null 2>/dev/null; then
      export CC_wasm32_unknown_unknown
      CC_wasm32_unknown_unknown=$(command -v "$c")
      break
    fi
  done
fi
[ -n "${CC_wasm32_unknown_unknown:-}" ] || { echo "npm.sh: no clang with the wasm32 target" >&2; exit 1; }
if [ -z "${AR_wasm32_unknown_unknown:-}" ]; then
  ar="$(dirname "$CC_wasm32_unknown_unknown")/llvm-ar"
  [ -x "$ar" ] || ar=$(command -v llvm-ar || ls /usr/bin/llvm-ar-* 2>/dev/null | sort -V | tail -1 || true)
  [ -n "$ar" ] || { echo "npm.sh: no llvm-ar" >&2; exit 1; }
  export AR_wasm32_unknown_unknown=$ar
fi

# tree-sitter-language's own folder, from the lockfile's resolution.
headers=$(cargo metadata --format-version 1 --manifest-path "$js/Cargo.toml" --filter-platform wasm32-unknown-unknown |
  node -e '
    let s = ""; process.stdin.on("data", (d) => (s += d)).on("end", () => {
      const p = JSON.parse(s).packages.find((p) => p.name === "tree-sitter-language");
      if (!p) process.exit(1);
      console.log(require("node:path").join(require("node:path").dirname(p.manifest_path), "wasm", "include"));
    });')
[ -f "$headers/stdlib.h" ] || { echo "npm.sh: no wasm headers at $headers" >&2; exit 1; }
export CFLAGS_wasm32_unknown_unknown="-I$headers"

(cd "$js" && wasm-pack --quiet build --release --target web --out-dir pkg --out-name ontosys \
  --no-pack --no-gitignore --weak-refs -- --locked \
  --config "target.wasm32-unknown-unknown.tree-sitter-language.wasm-headers=\"$headers\"" \
  --config "target.wasm32-unknown-unknown.tree-sitter-language.wasm-src=\"$js/wasm-libc\"")

rm -rf "$js/dist"
mkdir -p "$js/dist"
(cd "$js" && npm pack --silent --pack-destination dist >/dev/null)
version=$(node -p "require('$js/package.json').version")
tgz="$js/dist/ontosys-$version.tgz"
[ -f "$tgz" ] || { echo "npm.sh: npm pack did not write $tgz" >&2; exit 1; }

want="LICENSE
README.md
js/api.js
js/index.d.ts
js/node.js
js/web.js
package.json
pkg/ontosys.d.ts
pkg/ontosys.js
pkg/ontosys_bg.wasm"
got=$(tar -tzf "$tgz" | sed 's|^package/||' | LC_ALL=C sort)
if [ "$got" != "$want" ]; then
  echo "npm.sh: the tarball holds other files than it should:" >&2
  diff <(echo "$want") <(echo "$got") >&2 || true
  exit 1
fi

dir=$(mktemp -d)
trap 'rm -rf "$dir"' EXIT
mkdir -p "$dir/node_modules/ontosys"
tar -xzf "$tgz" -C "$dir/node_modules/ontosys" --strip-components 1
cp -R "$js/test" "$dir/test"
(cd "$dir" && node --test test/*.test.mjs)
echo "npm.sh: $tgz ($(wc -c < "$js/pkg/ontosys_bg.wasm" | tr -d ' ') bytes of wasm) passed"
