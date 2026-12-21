// The entry for browsers and bundlers: it loads ontosys_bg.wasm from beside the module, then offers the API.
// Node takes node.js instead, which loads the same file from disk.
import init, { version as v } from "../pkg/ontosys.js";

await init();

export * from "./api.js";
export const version = v();
