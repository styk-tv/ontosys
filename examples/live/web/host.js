// On the page: a job module started in a Worker of its own that stays, its functions called with `call(name, args)`
// until `end()`. Ending the Worker is the only way to give back the memory of the WebAssembly module inside it,
// which never shrinks, so the page starts a fresh one for every build.

const failed = (data) => Object.assign(new Error(data.message), { name: data.name });

/** Starts `job` (a module URL) on `input`; gives `{ names, measure, call(name, args), end() }`. `onMessage` receives
 * what the job sends. */
export function startWorker(job, input, { onMessage } = {}) {
  const worker = new Worker(new URL("./runner.js", import.meta.url), { type: "module", name: "ontosys" });
  const waiting = new Map();
  let ids = 0;
  let ended = null;
  const endAll = (why) => {
    ended ??= why;
    worker.terminate();
    for (const { reject } of waiting.values()) reject(why);
    waiting.clear();
  };
  return new Promise((resolve, reject) => {
    const call = (name, args) => new Promise((ok, fail) => {
      if (ended) return fail(ended);
      const id = (ids += 1);
      waiting.set(id, { resolve: ok, reject: fail });
      worker.postMessage({ type: "call", id, name, args });
    });
    const end = () => endAll(new DOMException("the Worker was ended", "AbortError"));
    worker.onmessage = ({ data }) => {
      if (data.type === "started") resolve(Object.freeze({ names: data.names, measure: data.measure, call, end }));
      else if (data.type === "message") onMessage?.(data.message);
      else if (data.type === "error") {
        reject(failed(data));
        endAll(failed(data));
      } else if (data.type === "reply" || data.type === "failed") {
        const entry = waiting.get(data.id);
        waiting.delete(data.id);
        if (data.type === "reply") entry?.resolve({ result: data.result, measure: data.measure });
        else entry?.reject(failed(data));
      }
    };
    worker.onerror = (event) => {
      event.preventDefault();
      const why = new Error(event.message || "the Worker could not start or load its module");
      reject(why);
      endAll(why);
    };
    worker.postMessage({ type: "start", job: new URL(job, location.href).href, input });
  });
}
