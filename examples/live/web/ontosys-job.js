// The job a Worker runs: ontosys's npm package loaded once, a repository's archive streamed into its build, and the
// build's files kept by their SHA-256 in a store; then questions asked of the build in memory.
//
// A job module: its default export, `async (input, tools)`, gives the functions the page calls, one at a time, and
// any runner that keeps this contract can run it (runner.js here; the tests in Node). `input.module` is the URL of
// the package's entry (js/web.js in a browser, js/node.js in Node). `tools` gives `watchMemory`, `core` (the time
// inside ontosys), `send` (a message to the page) and `openStore`.
import { Untar } from "./tar.js";

function hex(buffer) {
  let out = "";
  for (const byte of new Uint8Array(buffer)) out += byte.toString(16).padStart(2, "0");
  return out;
}

const sha256 = async (bytes) => hex(await crypto.subtle.digest("SHA-256", bytes));

export default async function job(input, tools) {
  const ontosys = await import(input.module);
  // The package's glue gives back the instance its entry already made; its memory is the one ontosys grows.
  const glue = await import(new URL("../pkg/ontosys.js", input.module).href);
  tools.watchMemory((await glue.default()).memory);
  const store = await tools.openStore("ontosys");
  let held = null; // the build: file name → bytes

  const build = () => {
    if (held === null) throw new Error("nothing built yet: build or load first");
    return held;
  };

  return {
    /** The version of ontosys the package carries. */
    async version() {
      return ontosys.version;
    },

    /** Streams the gzipped tar at `url` (fetch → gunzip → tar, in memory) into ontosys's build, keeps the build's
     * files in the store, and gives what was read and built. `strip`: leading folders taken off every path. */
    async build({ url, strip = 0, project, languages, every = 100 }) {
      const res = await fetch(url);
      if (!res.ok) throw new Error(`${url}: ${res.status} ${(await res.text()).trim()}`);
      const untar = new Untar({ strip });
      let received = 0;
      let last = -Infinity;
      const progress = (done) =>
        tools.send({ type: "progress", received, read: untar.read, files: untar.files.size, bytes: untar.bytes, done });
      const counted = new TransformStream({
        transform(chunk, out) {
          received += chunk.byteLength;
          out.enqueue(chunk);
        },
      });
      const reader = res.body.pipeThrough(counted).pipeThrough(new DecompressionStream("gzip")).getReader();
      for (;;) {
        const { value, done } = await reader.read();
        if (done) break;
        untar.push(value);
        if (performance.now() - last >= every) {
          last = performance.now();
          progress(false);
        }
      }
      untar.end();
      progress(true);
      const commit = res.headers.get("x-commit") ?? untar.commit ?? undefined;
      const outputs = tools.core(() =>
        ontosys.build(untar.files, { project, languages, commit, dirty: commit === undefined ? undefined : false }));
      held = outputs;
      const kept = [];
      for (const [name, bytes] of Object.entries(outputs)) {
        const digest = await sha256(bytes);
        await store.put({ bytes: () => bytes, digest: () => digest });
        kept.push({ name, bytes: bytes.length, digest });
      }
      return { commit: commit ?? null, files: untar.files.size, sourceBytes: untar.bytes, received, outputs: kept };
    },

    /** Takes a build back from the store: `digests` gives each file's name its digest. Bytes whose SHA-256 is not
     * their digest are refused. */
    async load({ digests }) {
      const loaded = {};
      for (const [name, digest] of Object.entries(digests)) {
        const bytes = await store.get(digest);
        const got = await sha256(bytes);
        if (got !== digest) throw new Error(`${name}: the bytes stored as ${digest} have the SHA-256 ${got}`);
        loaded[name] = bytes;
      }
      held = loaded;
      return Object.keys(loaded);
    },

    /** A read-only SPARQL query over the build held. */
    async query({ sparql, limit }) {
      const files = build();
      return tools.core(() => ontosys.query(files, sparql, limit === undefined ? undefined : { limit }));
    },

    /** A copy of one of the build's files, to save. */
    async output({ name }) {
      const bytes = build()[name];
      if (!bytes) throw new Error(`the build has no ${name}`);
      return bytes.slice();
    },
  };
}
