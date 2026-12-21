// The live example's parts that run outside a browser: the tar reader, the relay, and the job.
//
//   node --test examples/live/test/live.test.mjs
//
// The package is the one lib/js/npm.sh builds (lib/js/pkg). The Worker, its runner and the private file system are
// the browser's; README.md says how they were checked.
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { mkdtempSync, mkdirSync, readdirSync, rmSync, statSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import { gunzipSync } from "node:zlib";
import http from "node:http";

import { Untar } from "../web/tar.js";
import { pack, unpack } from "../web/gzip.js";
import { startRelay } from "../server.mjs";
import job from "../web/ontosys-job.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../../..");
const entry = pathToFileURL(path.join(root, "lib/js/js/node.js")).href;
const fixture = "cli/tests/fixtures/members";

const git = (cwd, ...args) =>
  execFileSync("git", ["-C", cwd, "--no-optional-locks", "-c", "core.fsmonitor=false", ...args], { maxBuffer: 1 << 28 });
const sha256 = (bytes) => createHash("sha256").update(bytes).digest("hex");
const text = (files) => Object.fromEntries([...files].sort(([a], [b]) => (a < b ? -1 : 1)).map(([p, b]) => [p, Buffer.from(b).toString()]));

// A tree's files at a commit, as git holds them: path → bytes (links and submodules left out).
function committed(repo, treeish) {
  const files = new Map();
  for (const line of git(repo, "ls-tree", "-r", "-z", treeish).toString().split("\0")) {
    const m = line.match(/^(\d+) blob ([0-9a-f]+)\t(.+)$/);
    if (m && m[1] !== "120000") files.set(m[3], new Uint8Array(git(repo, "cat-file", "blob", m[2])));
  }
  return files;
}

// A repository of its own, committed, then changed without committing: staged, unstaged and untracked.
function scratchRepo() {
  const repo = mkdtempSync(path.join(tmpdir(), "ontosys-live-"));
  const id = ["-c", "user.name=Example", "-c", "user.email=example@example.org", "-c", "commit.gpgsign=false"];
  git(repo, "init", "-q", "-b", "main");
  mkdirSync(path.join(repo, "docs"));
  writeFileSync(path.join(repo, "orders.py"), "def total(xs):\n    return sum(xs)\n");
  writeFileSync(path.join(repo, "docs/README.md"), "# Orders\n\n`total` adds them.\n");
  git(repo, "add", "-A");
  git(repo, ...id, "commit", "-q", "-m", "Orders");
  writeFileSync(path.join(repo, "orders.py"), "def total(xs):\n    return 0\n");
  writeFileSync(path.join(repo, "staged.py"), "x = 1\n");
  git(repo, "add", "staged.py");
  writeFileSync(path.join(repo, "untracked.txt"), "kept\n");
  return repo;
}

// Every file or folder under `dir` written after `since` (a time in ms). A lock file made and removed again leaves
// its folder's time changed.
function changedSince(dir, since) {
  const out = [];
  const walk = (d) => {
    for (const name of readdirSync(d)) {
      const p = path.join(d, name);
      const s = statSync(p);
      if (s.mtimeMs > since) out.push(path.relative(dir, p));
      if (s.isDirectory()) walk(p);
    }
  };
  walk(dir);
  return out;
}

// The status of a GET whose path is sent exactly as written: fetch would resolve "..", where a server must refuse it.
function raw(base, rawPath) {
  const { hostname, port } = new URL(base);
  return new Promise((ok, fail) => {
    http.get({ hostname, port, path: rawPath }, (res) => {
      res.resume();
      ok(res.statusCode);
    }).on("error", fail);
  });
}

async function get(url) {
  const res = await fetch(url);
  return { status: res.status, commit: res.headers.get("x-commit"), body: new Uint8Array(await res.arrayBuffer()) };
}

// The tools a Worker's runner gives a job, here in Node: a store in a Map, messages kept.
function nodeTools(store = new Map()) {
  const sent = [];
  return {
    sent,
    store,
    watchMemory() {},
    core: (fn) => fn(),
    send: (message) => sent.push(message),
    openStore: async () => ({
      put: async (value) => (store.set(value.digest(), value.bytes()), value.digest()),
      get: async (digest) => store.get(digest),
    }),
  };
}

for (const [kind, prefix] of [["ustar prefix", `${"u".repeat(130)}/`], ["pax path", `${"x".repeat(160)}/`]]) {
  test(`a git archive read seven bytes at a time gives every file of its tree (${kind})`, () => {
    const tar = git(root, "archive", "--format=tar", `--prefix=${prefix}`, `HEAD:${fixture}`);
    const untar = new Untar({ strip: 1 });
    for (let i = 0; i < tar.length; i += 7) untar.push(tar.subarray(i, i + 7));
    untar.end();
    assert.deepEqual(text(untar.files), text(committed(root, `HEAD:${fixture}`)));
  });
}

test("a tar reader refuses what is not a tar archive, and an archive cut short", () => {
  assert.throws(() => new Untar().push(new Uint8Array(512).fill(65)), /not a tar archive/);
  const tar = git(root, "archive", "--format=tar", `HEAD:${fixture}`);
  const cut = new Untar();
  cut.push(tar.subarray(0, 1500));
  assert.throws(() => cut.end(), /cut short/);
});

// One tar entry: its header and its body, padded to the block.
function block(name, type, body = "", size = null) {
  const h = new Uint8Array(512);
  const put = (at, s) => h.set(new TextEncoder().encode(s), at);
  put(0, name);
  put(100, "0000644\0");
  if (size) h.set(size, 124);
  else put(124, `${body.length.toString(8).padStart(11, "0")}\0`);
  put(156, type);
  put(257, "ustar\x0000");
  h.fill(32, 148, 156);
  put(148, `${h.reduce((a, b) => a + b, 0).toString(8).padStart(6, "0")}\0 `);
  const data = new Uint8Array(Math.ceil(body.length / 512) * 512);
  data.set(new TextEncoder().encode(body));
  return [h, data];
}

test("a tar reader refuses an entry too large to hold, rather than reading it as empty", () => {
  const huge = new Uint8Array(12);
  huge[0] = 0x80; // base-256: the size of an entry of 8 GiB or more
  huge[7] = 2;
  const [h] = block("big.bin", "0", "", huge);
  assert.throws(() => new Untar().push(h), /big\.bin: an entry of 8 GiB or more/);
});

test("a tar reader leaves out paths that climb out of the tree", () => {
  const parts = [...block("../up.py", "0", "a"), ...block("/abs.py", "0", "b"), ...block("ok.py", "0", "c"), new Uint8Array(1024)];
  const untar = new Untar();
  for (const p of parts) untar.push(p);
  untar.end();
  assert.deepEqual(text(untar.files), { "ok.py": "c" });
});

test("the relay streams a commit's archive, refuses what it does not hold, and leaves the repository as it was", async () => {
  const repo = scratchRepo();
  const status = git(repo, "status", "--porcelain=v1", "-uall").toString();
  const head = git(repo, "rev-parse", "HEAD").toString().trim();
  await new Promise((r) => setTimeout(r, 20));
  const since = Date.now();
  const relay = await startRelay({ port: 0, repos: { demo: repo } });
  try {
    const listed = await (await fetch(`${relay.url}/api/repos`)).json();
    assert.deepEqual(listed, [{ name: "demo", head }]);

    const whole = await get(`${relay.url}/src/local/demo.tar.gz?ref=HEAD`);
    assert.equal(whole.status, 200);
    assert.equal(whole.commit, head);
    const untar = new Untar();
    untar.push(gunzipSync(whole.body));
    untar.end();
    assert.deepEqual(text(untar.files), text(committed(repo, "HEAD")));
    assert.equal(untar.commit, head);

    const docs = await get(`${relay.url}/src/local/demo.tar.gz?ref=main&path=docs`);
    const part = new Untar();
    part.push(gunzipSync(docs.body));
    part.end();
    assert.deepEqual(Object.keys(text(part.files)), ["README.md"]);

    assert.equal((await get(`${relay.url}/src/local/other.tar.gz?ref=HEAD`)).status, 404);
    assert.equal((await get(`${relay.url}/src/local/demo.tar.gz?ref=nope`)).status, 404);
    assert.equal((await get(`${relay.url}/src/local/demo.tar.gz?ref=HEAD&path=missing`)).status, 404);
    assert.equal((await get(`${relay.url}/src/local/demo.tar.gz?ref=--output=x`)).status, 400);
    assert.equal((await get(`${relay.url}/src/local/demo.tar.gz?ref=HEAD&path=../x`)).status, 400);
    assert.equal((await get(`${relay.url}/src/github/a/b/main.tar.gz`)).status, 404, "GitHub is off unless asked for");
    assert.equal((await get(`${relay.url}/ontosys/js/web.js`)).status, 200);
    assert.equal(await raw(relay.url, "/ontosys/js/../Cargo.toml"), 404, "only the package's js/ and pkg/");
    assert.equal(await raw(relay.url, "/ontosys/pkg/%2e%2e/Cargo.toml"), 404, "only the package's js/ and pkg/");
    assert.equal(await raw(relay.url, "/../server.mjs"), 404, "only the page's own files");
    assert.equal(await raw(relay.url, "/%2e%2e/server.mjs"), 404, "only the page's own files");
    assert.equal(await raw(relay.url, "/ontosys/js/..%2fCargo.toml"), 404, "only the package's js/ and pkg/");
    assert.equal(await raw(relay.url, "/..%2fserver.mjs"), 404, "only the page's own files");
  } finally {
    await relay.close();
  }
  assert.deepEqual(changedSince(repo, since), []);
  assert.equal(git(repo, "status", "--porcelain=v1", "-uall").toString(), status);
  rmSync(repo, { recursive: true, force: true });
});

test("pack gives gzip that unpack takes back; bytes that are not gzip pass unpack as they are", async () => {
  const nt = new TextEncoder().encode(`<http://e/a> <http://e/b> "c" .\n`.repeat(1000));
  const packed = await pack(nt);
  assert.deepEqual([...packed.subarray(0, 2)], [0x1f, 0x8b], "gzip's magic");
  assert.ok(packed.length * 10 < nt.length, `${packed.length} bytes packed from ${nt.length}`);
  assert.deepEqual(Buffer.from(await unpack(packed)), Buffer.from(nt));
  assert.deepEqual(gunzipSync(packed), Buffer.from(nt), "any gzip reader takes it");
  assert.deepEqual(Buffer.from(await unpack(nt)), Buffer.from(nt), "kept unpacked by an earlier version");
  assert.deepEqual(Buffer.from(await unpack(new Uint8Array())), Buffer.alloc(0));
  await assert.rejects(unpack(packed.subarray(0, packed.length - 8)));
});

test("the job builds a streamed commit to the bytes the package builds from its files, and keeps them by digest, packed", async () => {
  const ontosys = await import(entry);
  const head = git(root, "rev-parse", "HEAD").toString().trim();
  const relay = await startRelay({ port: 0, repos: { ontosys: root } });
  const tools = nodeTools();
  try {
    const api = await job({ module: entry }, tools);
    const built = await api.build({ url: `${relay.url}/src/local/ontosys.tar.gz?ref=HEAD&path=${fixture}`, project: "members" }, tools);
    const expected = ontosys.build(committed(root, `HEAD:${fixture}`), { project: "members", commit: head, dirty: false });
    assert.equal(built.commit, head);
    assert.equal(built.files, committed(root, `HEAD:${fixture}`).size);
    assert.deepEqual(built.outputs.map((o) => o.name), ["graph.nt", "complexity.nt", "build.nt"]);
    for (const o of built.outputs) {
      assert.equal(o.digest, sha256(expected[o.name]), o.name);
      assert.equal(o.bytes, expected[o.name].length, o.name);
      const stored = tools.store.get(o.digest);
      assert.deepEqual([...stored.subarray(0, 2)], [0x1f, 0x8b], `${o.name} is kept packed`);
      assert.equal(o.stored, stored.length, o.name);
      assert.equal(sha256(gunzipSync(stored)), o.digest, o.name);
    }
    assert.ok(tools.sent.some((m) => m.type === "progress" && m.files > 0), "progress was sent");
    const answer = await api.query({ sparql: "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }" });
    assert.ok(Number(answer.rows[0].n.value) > 0);
    assert.deepEqual(await api.query({ sparql: "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }" }), answer, "asked again");
    assert.deepEqual(Buffer.from(await api.output({ name: "graph.nt" })), Buffer.from(expected["graph.nt"]));
    await assert.rejects(api.output({ name: "constructor" }), { message: "the build has no constructor" });

    // A second job reads the build back from the store by its digests, and answers the same.
    const again = await job({ module: entry }, tools);
    const digests = Object.fromEntries(built.outputs.map((o) => [o.name, o.digest]));
    await again.load({ digests });
    assert.deepEqual(await again.query({ sparql: "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }" }), answer);
    assert.deepEqual(Buffer.from(await again.output({ name: "graph.nt" })), Buffer.from(expected["graph.nt"]));

    // A file an earlier version kept unpacked is read as it is.
    tools.store.set(digests["graph.nt"], expected["graph.nt"]);
    const older = await job({ module: entry }, tools);
    await older.load({ digests });
    assert.deepEqual(await older.query({ sparql: "SELECT (COUNT(*) AS ?n) WHERE { ?s ?p ?o }" }), answer);

    // Bytes changed in the store, packed or not, are refused, never read as the build.
    const refused = /graph\.nt: the bytes stored as [0-9a-f]{64} have the SHA-256 [0-9a-f]{64}/;
    for (const changed of [new TextEncoder().encode("<a> <b> <c> .\n"), await pack(new TextEncoder().encode("<a> <b> <c> .\n"))]) {
      tools.store.set(digests["graph.nt"], changed);
      await assert.rejects(job({ module: entry }, tools).then((j) => j.load({ digests })), refused);
    }
    const whole = await pack(expected["graph.nt"]);
    tools.store.set(digests["graph.nt"], whole.subarray(0, whole.length - 8));
    await assert.rejects(job({ module: entry }, tools).then((j) => j.load({ digests })),
      /graph\.nt: the bytes stored as [0-9a-f]{64} could not be unpacked: /);

    // A store that fails is reported in its own words, not as bytes that could not be unpacked.
    const failing = { ...tools, openStore: async () => ({ get: async () => { throw new Error("the disk is gone"); } }) };
    await assert.rejects(job({ module: entry }, failing).then((j) => j.load({ digests })), { message: "the disk is gone" });
  } finally {
    await relay.close();
  }
});

test("the job refuses an archive the relay will not give, with the relay's reason", async () => {
  const relay = await startRelay({ port: 0, repos: { ontosys: root } });
  const tools = nodeTools();
  try {
    const api = await job({ module: entry }, tools);
    await assert.rejects(api.build({ url: `${relay.url}/src/local/ontosys.tar.gz?ref=nope` }, tools), /404.*no commit nope/);
    await assert.rejects(api.query({ sparql: "ASK { ?s ?p ?o }" }), /nothing built yet/);
  } finally {
    await relay.close();
  }
});
