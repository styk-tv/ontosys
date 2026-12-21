// A build's files are kept gzipped: N-Triples repeat each IRI many times, and gzip keeps about one byte in twenty.
// Both directions are the platform's own streams (browsers, Workers and Node have them), so the wasm module carries
// no compressor. A file is still known by the SHA-256 of its unpacked bytes.

const MAGIC = [0x1f, 0x8b];

async function through(bytes, stream) {
  return new Uint8Array(await new Response(new Blob([bytes]).stream().pipeThrough(stream)).arrayBuffer());
}

/** `bytes` gzipped. */
export function pack(bytes) {
  return through(bytes, new CompressionStream("gzip"));
}

/** The bytes `packed` holds. Bytes that do not begin as gzip does were kept unpacked (by an earlier version of this
 * page) and are given as they are: an N-Triples file never begins with gzip's first byte. */
export function unpack(packed) {
  if (packed.length < 2 || packed[0] !== MAGIC[0] || packed[1] !== MAGIC[1]) return Promise.resolve(packed);
  return through(packed, new DecompressionStream("gzip"));
}
