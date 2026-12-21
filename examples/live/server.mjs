// The live page and its relay: no dependencies.
//
//   node examples/live/server.mjs [--port 8793] [--host 127.0.0.1] [--repo name=path ...] [--github] [--package dir]
//
//   /                                    the page (web/)
//   /ontosys/js/…, /ontosys/pkg/…        the npm package: lib/js as lib/js/npm.sh builds it, or --package dir
//   /api/repos                           the repositories it relays, each with its HEAD commit
//   /api/relay                           what it offers: { github }
//   /src/local/<name>.tar.gz?ref=&path=  `git archive` of a commit (or one folder of it), streamed as git writes it
//   /src/github/<owner>/<repo>.tar.gz?ref=
//                                        GitHub's tarball of a commit, streamed through (only with --github): GitHub
//                                        gives it to a page only from its own origin
//
// It relays and does nothing else. It never builds, never writes to disk (no cache, no temporary file), and reads a
// repository only through `git archive`, without git's optional locks or its file-system monitor, so a checkout,
// its index and anyone's uncommitted work are left exactly as they were. With no --repo it relays the repository it
// sits in.
import http from "node:http";
import { execFile, spawn } from "node:child_process";
import { createReadStream, existsSync, statSync } from "node:fs";
import path from "node:path";
import { Readable } from "node:stream";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const TYPES = {
  ".html": "text/html; charset=utf-8", ".js": "text/javascript", ".mjs": "text/javascript", ".css": "text/css",
  ".wasm": "application/wasm", ".json": "application/json", ".svg": "image/svg+xml", ".ts": "text/plain",
};
const NAME = /^[A-Za-z0-9._-]+$/;
const REF = /^[A-Za-z0-9][A-Za-z0-9._/~^-]*$/;
const SEGMENT = /^[A-Za-z0-9._@+-]+$/;

// git, reading only: no optional locks (a status never refreshes the index) and no file-system monitor started.
const READ = ["--no-optional-locks", "-c", "core.fsmonitor=false"];

function git(dir, args) {
  return new Promise((ok, fail) => {
    execFile("git", ["-C", dir, ...READ, ...args], { maxBuffer: 1 << 20 }, (error, stdout) =>
      error ? fail(error) : ok(stdout.trim()));
  });
}

class Refused extends Error {
  constructor(status, message) {
    super(message);
    this.status = status;
  }
}

function folder(p) {
  if (p === null || p === "") return null;
  const parts = p.split("/");
  if (!parts.every((s) => SEGMENT.test(s) && s !== "." && s !== "..")) throw new Refused(400, `not a folder of a repository: ${p}`);
  return parts.join("/");
}

// The commit `ref` names in `dir`, and the tree to archive: the commit's, or one folder of it.
async function resolve(name, dir, ref, sub) {
  if (!REF.test(ref)) throw new Refused(400, `not a ref: ${ref}`);
  const p = folder(sub);
  const commit = await git(dir, ["rev-parse", "--verify", "--quiet", "--end-of-options", `${ref}^{commit}`])
    .catch(() => { throw new Refused(404, `no commit ${ref} in ${name}`); });
  if (p === null) return { commit, tree: commit };
  const type = await git(dir, ["cat-file", "-t", `${commit}:${p}`]).catch(() => "");
  if (type !== "tree") throw new Refused(404, `no folder ${p} at ${commit} in ${name}`);
  return { commit, tree: `${commit}:${p}` };
}

// Streams `git archive` of `tree` as git writes it; the stream is the only state, and ends git if the page leaves.
function archive(dir, commit, tree, res) {
  const git = spawn("git", ["-C", dir, ...READ, "archive", "--format=tar.gz", tree], { stdio: ["ignore", "pipe", "pipe"] });
  let stderr = "";
  git.stderr.on("data", (d) => (stderr += d));
  git.on("error", (e) => res.destroy(e));
  res.writeHead(200, { "Content-Type": "application/gzip", "X-Commit": commit });
  git.stdout.pipe(res);
  res.on("close", () => git.exitCode === null && git.kill());
  git.on("close", (code) => {
    if (code !== 0 && !res.writableEnded) res.destroy(new Error(`git archive: ${code} ${stderr.trim()}`));
  });
}

async function github(owner, repo, ref, res) {
  const r = await fetch(`https://codeload.github.com/${owner}/${repo}/tar.gz/${ref}`, { headers: { "User-Agent": "ontosys-live" } });
  if (!r.ok) throw new Refused(r.status === 404 ? 404 : 502, `GitHub answered ${r.status} for ${owner}/${repo} ${ref}`);
  const headers = { "Content-Type": "application/gzip" };
  if (r.headers.get("content-length")) headers["Content-Length"] = r.headers.get("content-length");
  res.writeHead(200, headers);
  const body = Readable.fromWeb(r.body);
  res.on("close", () => body.destroy());
  body.pipe(res);
}

// The file `rel` under `dir`, or null when there is none or it would leave `dir`.
function within(dir, rel) {
  const file = path.resolve(dir, `.${path.sep}${rel}`);
  if (file !== dir && !file.startsWith(dir + path.sep)) return null;
  if (existsSync(file) && statSync(file).isDirectory()) return within(file, "index.html");
  return existsSync(file) ? file : null;
}

/** Starts the page and its relay. `repos`: name → the folder of a git repository. Gives `{ url, close() }`. */
export async function startRelay({ host = "127.0.0.1", port = 8793, repos, github: githubOn = false,
  web = path.join(here, "web"), pkg = path.resolve(here, "../../lib/js") } = {}) {
  const names = Object.keys(repos ?? {}).sort();
  for (const n of names) if (!NAME.test(n)) throw new TypeError(`a repository's name is letters, digits, '.', '_' and '-': ${n}`);
  const server = http.createServer(async (req, res) => {
    res.setHeader("Cache-Control", "no-store");
    const url = new URL(req.url, "http://relay");
    const p = decodeURIComponent(url.pathname);
    try {
      if (req.method !== "GET" && req.method !== "HEAD") throw new Refused(405, "only GET");
      if (p === "/api/repos") {
        const head = (name) => git(repos[name], ["rev-parse", "HEAD"]).catch(() => null);
        const list = await Promise.all(names.map(async (name) => ({ name, head: await head(name) })));
        res.writeHead(200, { "Content-Type": "application/json" });
        return res.end(JSON.stringify(list));
      }
      if (p === "/api/relay") {
        res.writeHead(200, { "Content-Type": "application/json" });
        return res.end(JSON.stringify({ github: githubOn }));
      }
      let m = p.match(/^\/src\/local\/([^/]+)\.tar\.gz$/);
      if (m) {
        if (!names.includes(m[1])) throw new Refused(404, `no repository ${m[1]} is relayed`);
        const { commit, tree } = await resolve(m[1], repos[m[1]], url.searchParams.get("ref") ?? "HEAD", url.searchParams.get("path"));
        return archive(repos[m[1]], commit, tree, res);
      }
      m = p.match(/^\/src\/github\/([^/]+)\/([^/]+)\.tar\.gz$/);
      if (m && githubOn) {
        const ref = url.searchParams.get("ref") ?? "HEAD";
        if (!NAME.test(m[1]) || !NAME.test(m[2]) || !REF.test(ref)) throw new Refused(400, "not a GitHub repository and ref");
        return await github(m[1], m[2], ref, res);
      }
      m = p.match(/^\/ontosys\/(js|pkg)\/(.+)$/);
      const file = m ? within(path.join(pkg, m[1]), m[2]) : within(web, p === "/" ? "index.html" : p.slice(1));
      if (!file) throw new Refused(404, `not found: ${p}`);
      res.writeHead(200, { "Content-Type": TYPES[path.extname(file)] ?? "application/octet-stream" });
      createReadStream(file).pipe(res);
    } catch (e) {
      if (res.headersSent) return res.destroy();
      res.writeHead(e instanceof Refused ? e.status : 500, { "Content-Type": "text/plain; charset=utf-8" });
      res.end(e instanceof Refused ? e.message : String(e));
    }
  });
  await new Promise((ok, fail) => server.once("error", fail).listen(port, host, ok));
  const { port: bound } = server.address();
  return {
    url: `http://${host.includes(":") ? `[${host}]` : host}:${bound}`,
    close: () => new Promise((ok) => { server.closeAllConnections(); server.close(() => ok()); }),
  };
}

function options(argv) {
  const o = { repos: {} };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const value = () => {
      if (i + 1 >= argv.length) throw new TypeError(`${a} needs a value`);
      return argv[++i];
    };
    if (a === "--port") o.port = Number(value());
    else if (a === "--host") o.host = value();
    else if (a === "--github") o.github = true;
    else if (a === "--package") o.pkg = path.resolve(value());
    else if (a === "--repo") {
      const [name, dir] = value().split(/=(.*)/s);
      if (!dir) throw new TypeError("--repo takes name=path");
      o.repos[name] = path.resolve(dir);
    } else throw new TypeError(`unknown option ${a}`);
  }
  return o;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const o = options(process.argv.slice(2));
  if (Object.keys(o.repos).length === 0) {
    const top = await git(here, ["rev-parse", "--show-toplevel"]);
    o.repos[path.basename(top)] = top;
  }
  const pkg = o.pkg ?? path.resolve(here, "../../lib/js");
  if (!existsSync(path.join(pkg, "pkg/ontosys_bg.wasm"))) {
    console.error(`no package at ${pkg}: build it with lib/js/npm.sh, or name one with --package`);
    process.exit(1);
  }
  const { url } = await startRelay(o);
  console.log(`ontosys live: ${url}/  (relaying ${Object.keys(o.repos).join(", ")}${o.github ? ", and GitHub" : ""})`);
}
