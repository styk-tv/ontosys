// The job a Worker runs: ontosys's npm package loaded once, a repository's archive streamed into its build, and the
// build's files kept gzipped in a store, each by the SHA-256 of its bytes; the build is loaded once, and every
// question is asked of it in memory.
//
// A job module: its default export, `async (input, tools)`, gives the functions the page calls, one at a time, and
// any runner that keeps this contract can run it (runner.js here; the tests in Node). `input.module` is the URL of
// the package's entry (js/web.js in a browser, js/node.js in Node). `tools` gives `watchMemory`, `core` (the time
// inside ontosys), `send` (a message to the page) and `openStore`.
import { Untar } from "./tar.js";
import { pack, unpack } from "./gzip.js";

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
  let graph = null; // the build, loaded once: it answers every question
  let kept = null; // the build's files: name → digest in the store

  const held = () => {
    if (graph === null) throw new Error("nothing built yet: build or load first");
    return graph;
  };
  /** Holds `next` as the build, its files kept as `digests`; the build held before gives its memory back. */
  const hold = (next, digests) => {
    graph?.free();
    graph = next;
    kept = digests;
  };
  /** The bytes of `name`, stored as `digest`: unpacked, and refused unless their SHA-256 is the digest. */
  const read = async (name, digest) => {
    const stored = await store.get(digest);
    let bytes;
    try {
      bytes = await unpack(stored);
    } catch (e) {
      throw new Error(`${name}: the bytes stored as ${digest} could not be unpacked: ${e.message}`);
    }
    const got = await sha256(bytes);
    if (got !== digest) throw new Error(`${name}: the bytes stored as ${digest} have the SHA-256 ${got}`);
    return bytes;
  };

  return {
    /** The version of ontosys the package carries. */
    async version() {
      return ontosys.version;
    },

    /** Streams the gzipped tar at `url` (fetch → gunzip → tar, in memory) into ontosys's build, keeps the build's
     * files in the store, gzipped, loads the build, and gives what was read and built. `strip`: leading folders
     * taken off every path. */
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
      const described = [];
      const digests = {};
      for (const [name, bytes] of Object.entries(outputs)) {
        const digest = await sha256(bytes);
        const packed = await pack(bytes);
        await store.put({ bytes: () => packed, digest: () => digest });
        described.push({ name, bytes: bytes.length, stored: packed.length, digest });
        digests[name] = digest;
      }
      hold(tools.core(() => ontosys.load(outputs)), digests);
      return { commit: commit ?? null, files: untar.files.size, sourceBytes: untar.bytes, received, outputs: described };
    },

    /** Takes a build back from the store and loads it: `digests` gives each file's name its digest. Bytes whose
     * SHA-256 is not their digest are refused. */
    async load({ digests }) {
      const files = {};
      for (const [name, digest] of Object.entries(digests)) files[name] = await read(name, digest);
      hold(tools.core(() => ontosys.load(files)), { ...digests });
      return Object.keys(files);
    },

    /** A read-only SPARQL query over the build held. */
    async query({ sparql, limit }) {
      const graph = held();
      return tools.core(() => graph.query(sparql, limit === undefined ? undefined : { limit }));
    },

    /** One of the build's files, read back from the store, to save. */
    async output({ name }) {
      held();
      if (!Object.hasOwn(kept, name)) throw new Error(`the build has no ${name}`);
      return read(name, kept[name]);
    },
  };
}
