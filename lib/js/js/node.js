// The entry for Node: it reads ontosys_bg.wasm from disk, then offers the API. Browsers take web.js instead,
// which loads the same file.
import { readFile } from "node:fs/promises";
import init, { version as v } from "../pkg/ontosys.js";

await init({ module_or_path: await readFile(new URL("../pkg/ontosys_bg.wasm", import.meta.url)) });

export * from "./api.js";
export const version = v();
