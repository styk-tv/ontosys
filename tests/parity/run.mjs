// tests/parity/run.mjs <ontosys binary> <repository built by it>: each query of tests/parity/*.rq runs through the
// command line (`ontosys query --format json`) and through the npm package `ontosys`, imported by name from the
// folder this runs in, over the same build's files. The two answers, the command line's `elapsed_ms` aside, must
// have the same SHA-256. Prints one line a query; exits 1 on any difference.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { query } from "ontosys";

const [bin, repo] = process.argv.slice(2);
const here = new URL(".", import.meta.url).pathname;
const data = join(repo, ".ontosys", "data");
const files = {};
for (const name of ["graph.nt", "complexity.nt", "build.nt", "narratives.jsonl"]) {
  if (existsSync(join(data, name))) files[name] = readFileSync(join(data, name));
}

const digest = (answer) => createHash("sha256").update(JSON.stringify(answer)).digest("hex");
let differ = 0;
for (const q of readdirSync(here).filter((f) => f.endsWith(".rq")).sort()) {
  const sparql = readFileSync(join(here, q), "utf8");
  const cli = JSON.parse(execFileSync(bin, ["query", "-p", repo, "--format", "json", sparql], { encoding: "utf8", maxBuffer: 1 << 28 }));
  delete cli.elapsed_ms;
  const js = query(files, sparql);
  const [a, b] = [digest(cli), digest(js)];
  const rows = js.rows ? `${js.rows.length} rows` : `${js.boolean}`;
  console.log(`${a === b ? "same" : "DIFFERENT"} ${q} ${rows} ${a.slice(0, 16)} ${b.slice(0, 16)}`);
  if (a !== b) differ++;
}
if (differ) {
  console.error(`parity: ${differ} answers differ`);
  process.exit(1);
}
