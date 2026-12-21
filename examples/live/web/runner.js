// The Worker's own module: it starts the job module the page names and answers calls to its functions one at a time
// (start → started, call → reply or failed, the job's own messages, and error), giving the job its tools: `core`,
// `send`, `watchMemory` and `openStore`. Every reply carries its measure: the time inside ontosys, in the store and
// elsewhere, and the memory watched before and after.
import { openStore } from "./store.js";

const now = () => performance.now();
const watched = new Set();
const spent = { core: 0, store: 0 };

const memory = () => {
  let bytes = null;
  for (const source of watched) bytes = (bytes ?? 0) + (typeof source === "function" ? source() : source.buffer.byteLength);
  return bytes;
};

const tools = Object.freeze({
  /** Calls `fn` and counts its time as ontosys's. */
  core(fn) {
    const started = now();
    try {
      return fn();
    } finally {
      spent.core += now() - started;
    }
  },
  /** Sends `message` to the page, with the memory watched now. */
  send(message, transfer = []) {
    postMessage({ type: "message", message: { ...message, memory: memory() } }, transfer);
  },
  /** Adds a memory to what measures read: a WebAssembly.Memory, or a function giving bytes. */
  watchMemory(source) {
    watched.add(source);
  },
  openStore: (name) => openStore(name, spent),
});

// The time and memory from here to when the function it gives is called.
function span() {
  const t = now();
  const { core, store } = spent;
  const start = memory();
  return () => {
    const total = now() - t;
    const inCore = spent.core - core;
    const inStore = spent.store - store;
    const end = memory();
    return {
      ms: { core: inCore, store: inStore, other: Math.max(0, total - inCore - inStore), total },
      memory: { start, end, grew: start === null || end === null ? null : end - start },
    };
  };
}

// A result that is a whole buffer of its own is moved to the page, not copied.
const movable = (v) => (ArrayBuffer.isView(v) && v.byteOffset === 0 && v.byteLength === v.buffer.byteLength ? [v.buffer] : []);
const failure = (e) => ({ name: String(e?.name ?? "Error"), message: String(e?.message ?? e) });

let object = null;
let chain = Promise.resolve();

onmessage = ({ data }) => {
  chain = chain.then(async () => {
    if (data.type === "start") {
      try {
        const stop = span();
        const job = (await import(data.job)).default;
        object = await job(data.input, tools);
        const names = Object.keys(object).filter((k) => typeof object[k] === "function").sort();
        postMessage({ type: "started", names, measure: stop() });
      } catch (e) {
        postMessage({ type: "error", ...failure(e) });
      }
    } else if (data.type === "call") {
      const stop = span();
      try {
        if (typeof object?.[data.name] !== "function") throw new TypeError(`no function ${data.name} to call`);
        const result = await object[data.name](data.args, tools);
        postMessage({ type: "reply", id: data.id, result, measure: stop() }, movable(result));
      } catch (e) {
        postMessage({ type: "failed", id: data.id, ...failure(e) });
      }
    }
  });
};
