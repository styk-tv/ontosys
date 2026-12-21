// A store in the browser's private file system for this origin (OPFS): each value is a file named by its digest, which
// the job gives (the SHA-256 of the bytes the value holds, kept gzipped). Files are written and read through a
// SyncAccessHandle, which a browser gives only in a dedicated Worker; where the browser has Web Locks, every use of a
// file holds a lock named for it, so a second tab waits for the first. The job checks what it reads against the name.

const HEX = /^[0-9a-f]{64}$/;

function digestOf(text) {
  if (typeof text !== "string" || !HEX.test(text)) throw new RangeError(`not a digest: ${JSON.stringify(text)}`);
  return text;
}

/** Opens the store `name`, a folder of the origin's private file system. `spent.store` counts its time. */
export async function openStore(name, spent = { store: 0 }) {
  const root = await navigator.storage.getDirectory();
  const folder = await root.getDirectoryHandle(name, { create: true });
  const timed = async (fn) => {
    const started = performance.now();
    try {
      return await fn();
    } finally {
      spent.store += performance.now() - started;
    }
  };
  const lock = (digest, fn) => (navigator.locks ? navigator.locks.request(`ontosys store ${name}/${digest}`, fn) : fn());
  return Object.freeze({
    name,
    /** Writes `value.bytes()` as `value.digest()`; a file already of that length is left as it is. */
    async put(value) {
      const digest = digestOf(value.digest());
      const bytes = value.bytes();
      return timed(() => lock(digest, async () => {
        const file = await folder.getFileHandle(digest, { create: true });
        const handle = await file.createSyncAccessHandle();
        try {
          if ((await handle.getSize()) !== bytes.length) {
            await handle.truncate(0);
            const wrote = handle.write(bytes, { at: 0 });
            if (wrote !== bytes.length) throw new Error(`${wrote} of ${bytes.length} bytes of ${digest} were written`);
            await handle.flush();
          }
        } finally {
          await handle.close();
        }
        return digest;
      }));
    },
    /** The bytes stored as `digest`; a digest not stored is refused with NotFoundError. */
    async get(digest) {
      digestOf(digest);
      return timed(() => lock(digest, async () => {
        const handle = await (await folder.getFileHandle(digest)).createSyncAccessHandle();
        try {
          const bytes = new Uint8Array(await handle.getSize());
          const read = handle.read(bytes, { at: 0 });
          if (read !== bytes.length) throw new Error(`${read} of ${bytes.length} bytes of ${digest} were read`);
          return bytes;
        } finally {
          await handle.close();
        }
      }));
    },
    /** The digests stored, and their sizes. */
    async list() {
      return timed(async () => {
        const out = [];
        for await (const [entry, handle] of folder.entries()) {
          if (HEX.test(entry)) out.push({ digest: entry, bytes: (await handle.getFile()).size });
        }
        return out.sort((a, b) => (a.digest < b.digest ? -1 : 1));
      });
    },
  });
}
