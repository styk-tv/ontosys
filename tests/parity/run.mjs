// tests/parity/run.mjs <ontosys binary> <repository built by it>: the npm package `ontosys`, imported by name from
// the folder this runs in, builds the repository's files in memory, and each output must have the SHA-256 of the
// one the command line wrote. Then each query of tests/parity/*.rq runs through the command line
// (`ontosys query --format json`) and through the package over the same build's files: the two answers, the
// command line's `elapsed_ms` aside, must have the same SHA-256. Prints one line a check; exits 1 on any difference.
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { build, query } from "ontosys";

const [bin, repo] = process.argv.slice(2);
const here = new URL(".", import.meta.url).pathname;
const data = join(repo, ".ontosys", "data");
const files = {};
for (const name of ["graph.nt", "complexity.nt", "build.nt", "narratives.jsonl"]) {
  if (existsSync(join(data, name))) files[name] = readFileSync(join(data, name));
}

const digest = (answer) => createHash("sha256").update(JSON.stringify(answer)).digest("hex");
const sha = (bytes) => createHash("sha256").update(bytes).digest("hex");
let differ = 0;

// The files the command line read: tracked, and untracked ones git does not ignore.
const listed = execFileSync("git", ["-C", repo, "ls-files", "-z", "--cached", "--others", "--exclude-standard"], { encoding: "utf8" });
const sources = {};
for (const path of listed.split("\0").filter(Boolean)) sources[path] = readFileSync(join(repo, path));
const meta = JSON.parse(readFileSync(join(data, "build-meta.json"), "utf8"));
const built = build(sources, { project: meta.project, commit: meta.git_head, dirty: meta.git_dirty });
for (const [name, bytes] of Object.entries(built)) {
  const [a, b] = [sha(readFileSync(join(data, name))), sha(bytes)];
  console.log(`${a === b ? "same" : "DIFFERENT"} build ${name} ${bytes.length} bytes ${a.slice(0, 16)} ${b.slice(0, 16)}`);
  if (a !== b) differ++;
}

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
  console.error(`parity: ${differ} differ`);
  process.exit(1);
}
