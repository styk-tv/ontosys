// A tar archive read as it arrives, a piece at a time, into its files held in memory: nothing is written anywhere.
//
// It reads what `git archive` and GitHub's tarballs write: ustar headers, a path split into prefix and name, pax
// headers for longer paths and sizes, and the global pax header whose comment is the commit archived. Folders, links
// and devices are passed over; so is any path that is absolute or climbs out of the tree.

const BLOCK = 512;
const decoder = new TextDecoder();

// Text up to the first NUL.
function field(h, at, length) {
  const end = h.subarray(at, at + length).indexOf(0);
  return decoder.decode(h.subarray(at, end < 0 ? at + length : at + end));
}

function octal(h, at, length) {
  const s = field(h, at, length).trim();
  return s === "" ? 0 : parseInt(s, 8);
}

// The records of a pax header: "<length> <key>=<value>\n", one after another.
function paxRecords(bytes) {
  const out = {};
  let at = 0;
  while (at < bytes.length) {
    const space = bytes.indexOf(32, at);
    if (space < 0) break;
    const length = parseInt(decoder.decode(bytes.subarray(at, space)), 10);
    if (!(length > 0)) break;
    const record = decoder.decode(bytes.subarray(space + 1, at + length - 1));
    const eq = record.indexOf("=");
    if (eq > 0) out[record.slice(0, eq)] = record.slice(eq + 1);
    at += length;
  }
  return out;
}

// The path with its first `strip` folders taken off; null when it is a folder of those, or unsafe.
function clean(path, strip) {
  const parts = path.split("/").filter((p) => p !== "" && p !== ".");
  if (path.startsWith("/") || parts.includes("..")) return null;
  const kept = parts.slice(strip);
  return kept.length === 0 ? null : kept.join("/");
}

export class Untar {
  /** `strip`: the number of leading folders taken off every path (GitHub's tarballs have one). */
  constructor({ strip = 0 } = {}) {
    this.strip = strip;
    /** path → bytes, in the order the archive gives them. */
    this.files = new Map();
    /** The commit the archive says it holds (its global pax comment), or null. */
    this.commit = null;
    /** Bytes of the archive read so far. */
    this.read = 0;
    /** Bytes of the files kept so far. */
    this.bytes = 0;
    this.header = new Uint8Array(BLOCK);
    this.filled = 0; // bytes in `header`, or in `body` while one is being read
    this.body = null; // the entry being read: { bytes, kind, path }
    this.skip = 0; // bytes to pass over: an entry not kept, or padding
    this.pax = {}; // the next entry's pax records
    this.longName = null; // the next entry's GNU long name
    this.ended = false; // the zero block that ends the archive was read
  }

  /** Reads the next piece of the archive. */
  push(chunk) {
    this.read += chunk.length;
    let at = 0;
    while (at < chunk.length && !this.ended) {
      if (this.skip > 0) {
        const n = Math.min(this.skip, chunk.length - at);
        this.skip -= n;
        at += n;
      } else if (this.body) {
        const n = Math.min(this.body.bytes.length - this.filled, chunk.length - at);
        this.body.bytes.set(chunk.subarray(at, at + n), this.filled);
        this.filled += n;
        at += n;
        if (this.filled === this.body.bytes.length) this.#entryRead();
      } else {
        const n = Math.min(BLOCK - this.filled, chunk.length - at);
        this.header.set(chunk.subarray(at, at + n), this.filled);
        this.filled += n;
        at += n;
        if (this.filled === BLOCK) {
          this.filled = 0;
          this.#headerRead();
        }
      }
    }
  }

  /** Says the archive is over: refused when it was cut short. */
  end() {
    if (this.body || this.skip > 0 || this.filled > 0) {
      throw new Error(`the archive was cut short after ${this.read} bytes, inside an entry`);
    }
    if (!this.ended) throw new Error(`the archive was cut short after ${this.read} bytes, before its end`);
  }

  #headerRead() {
    const h = this.header;
    if (h.every((b) => b === 0)) {
      this.ended = true;
      return;
    }
    let sum = 0;
    for (let i = 0; i < BLOCK; i++) sum += i >= 148 && i < 156 ? 32 : h[i];
    if (sum !== octal(h, 148, 8)) throw new Error(`not a tar archive: a header's checksum is wrong at byte ${this.read}`);
    const type = String.fromCharCode(h[156] || 48);
    if (h[124] & 0x80) throw new Error(`${field(h, 0, 100)}: an entry of 8 GiB or more, too large to hold in memory`);
    let size = this.pax.size !== undefined ? Number(this.pax.size) : octal(h, 124, 12);
    if (!Number.isSafeInteger(size) || size < 0) throw new Error(`not a tar archive: a size that is not a number at byte ${this.read}`);
    const ustar = field(h, 257, 6) === "ustar";
    const prefix = ustar ? field(h, 345, 155) : "";
    const path = this.pax.path ?? this.longName ?? (prefix ? `${prefix}/${field(h, 0, 100)}` : field(h, 0, 100));
    if (type === "x" || type === "g" || type === "L") {
      size = octal(h, 124, 12);
      this.#read(size, { kind: type });
      return;
    }
    this.pax = {};
    this.longName = null;
    const kept = type === "0" || type === "7" ? clean(path, this.strip) : null;
    if (kept === null) this.#pass(size);
    else this.#read(size, { kind: "file", path: kept });
  }

  // Reads the next `size` bytes as the body of `entry`, then passes the padding to the next block.
  #read(size, entry) {
    this.body = { ...entry, bytes: new Uint8Array(size) };
    this.filled = 0;
    if (size === 0) this.#entryRead();
  }

  #pass(size) {
    this.skip = Math.ceil(size / BLOCK) * BLOCK;
  }

  #entryRead() {
    const { kind, path, bytes } = this.body;
    this.body = null;
    this.filled = 0;
    this.skip = (BLOCK - (bytes.length % BLOCK)) % BLOCK;
    if (kind === "file") {
      this.files.set(path, bytes);
      this.bytes += bytes.length;
    } else if (kind === "x") {
      this.pax = paxRecords(bytes);
    } else if (kind === "g") {
      const { comment } = paxRecords(bytes);
      if (comment && /^[0-9a-f]{40,64}$/.test(comment)) this.commit = comment;
    } else if (kind === "L") {
      this.longName = field(bytes, 0, bytes.length);
    }
  }
}
