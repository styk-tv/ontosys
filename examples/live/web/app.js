// The page: it asks the relay what it can stream, starts a fresh Worker for every build, draws what the Worker
// reports while it reads, and asks the build questions. The Worker stays until the next build, holding the build in
// memory for the questions; the build's files stay in this browser's private storage, by digest, across visits.
import { startWorker } from "./host.js";

const $ = (id) => document.getElementById(id);
const PACKAGE = new URL("/ontosys/js/web.js", location.href).href;
const KEPT = "ontosys-live/builds";

const PREFIXES = `PREFIX code: <https://ontosys.io/ns/code#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
`;
const PRESETS = [
  ["What is in it, by kind", `${PREFIXES}SELECT ?type (COUNT(?thing) AS ?count) WHERE {
  ?thing a ?type .
} GROUP BY ?type ORDER BY DESC(?count)`],
  ["What will get slow as the input grows?", `${PREFIXES}SELECT ?function ?growth ?why WHERE {
  ?estimate code:estimates ?function ; code:upperClass ?worst .
  FILTER(?worst NOT IN (code:O1, code:OLogN, code:ON))
  BIND(STRAFTER(STR(?worst), "#") AS ?growth)
  OPTIONAL { ?estimate code:assumptionText ?why FILTER(STRSTARTS(?why, "via ")) }
} ORDER BY ?function`],
  ["What is called from the most places?", `${PREFIXES}SELECT ?function (COUNT(DISTINCT ?caller) AS ?callers) WHERE {
  ?caller code:calls ?function .
} GROUP BY ?function ORDER BY DESC(?callers) LIMIT 25`],
];

let worker = null;
let current = null; // the build shown: { label, commit, outputs }

const bytes = (n) => (n == null ? "–" : n < 1024 ? `${n} B` : n < 1 << 20 ? `${(n / 1024).toFixed(1)} KiB` : `${(n / (1 << 20)).toFixed(1)} MiB`);
const ms = (n) => (n == null ? "–" : n < 1000 ? `${n.toFixed(0)} ms` : `${(n / 1000).toFixed(2)} s`);
const short = (sha) => (sha ? sha.slice(0, 12) : "none");
const setTile = (id, text) => ($(id).textContent = text);
const status = (text) => ($("status").textContent = text);

function el(tag, attrs = {}, ...children) {
  const e = document.createElement(tag);
  Object.assign(e, attrs);
  e.append(...children);
  return e;
}

function kept() {
  try {
    return JSON.parse(localStorage.getItem(KEPT) ?? "[]");
  } catch {
    return [];
  }
}

function keep(build) {
  const list = [build, ...kept().filter((b) => b.key !== build.key)].slice(0, 12);
  localStorage.setItem(KEPT, JSON.stringify(list));
  drawKept();
}

function drawKept() {
  const list = kept();
  $("kept").hidden = list.length === 0;
  $("kept-list").replaceChildren(...list.map((b) => {
    const open = el("button", { textContent: "Open", type: "button" });
    open.onclick = () => openKept(b).catch((e) => status(e.message));
    return el("li", {}, open, el("span", { textContent: `${b.label} at ${short(b.commit)}` }),
      el("small", { textContent: `ontosys ${b.version}, ${new Date(b.at).toLocaleString()}` }));
  }));
}

async function fresh() {
  worker?.end();
  worker = null;
  const started = await startWorker("./ontosys-job.js", { module: PACKAGE }, {
    onMessage(m) {
      if (m.type !== "progress") return;
      setTile("received", bytes(m.received));
      setTile("read", bytes(m.read));
      setTile("files", String(m.files));
      setTile("source-bytes", bytes(m.bytes));
      setTile("memory", bytes(m.memory));
      status(m.done ? "building…" : "reading the archive…");
    },
  });
  worker = started;
  return started;
}

function show(build, measure) {
  current = build;
  $("built").hidden = false;
  $("ask").hidden = false;
  $("about").textContent = `${build.label} at commit ${short(build.commit)}, built by ontosys ${build.version}.`;
  $("outputs").replaceChildren(...build.outputs.map((o) => {
    const save = el("button", { textContent: "Save", type: "button" });
    save.onclick = () => saveOutput(o.name).catch((e) => status(e.message));
    return el("tr", {}, el("td", {}, el("code", { textContent: o.name })), el("td", { textContent: bytes(o.bytes) }),
      el("td", { textContent: bytes(o.stored ?? o.bytes) }),
      el("td", {}, el("code", { textContent: o.digest, title: "SHA-256: the file's name in this browser's storage" })),
      el("td", {}, save));
  }));
  setTile("stored", bytes(build.outputs.reduce((a, o) => a + (o.stored ?? o.bytes), 0)));
  if (measure) {
    setTile("core", ms(measure.ms.core));
    setTile("memory", bytes(measure.memory.end));
  }
}

async function saveOutput(name) {
  const { result } = await worker.call("output", { name });
  const a = el("a", { href: URL.createObjectURL(new Blob([result])), download: name });
  a.click();
  setTimeout(() => URL.revokeObjectURL(a.href), 60_000);
}

function source() {
  if (document.querySelector("input[name=kind]:checked").value === "github") {
    const [owner, repo] = $("gh").value.trim().split("/");
    const ref = $("ghref").value.trim() || "HEAD";
    return { label: `${owner}/${repo}`, project: repo, strip: 1,
      url: `/src/github/${owner}/${repo}.tar.gz?ref=${encodeURIComponent(ref)}` };
  }
  const repo = $("repo").value;
  const ref = $("ref").value.trim() || "HEAD";
  const folder = $("folder").value.trim().replace(/^\/+|\/+$/g, "");
  const q = new URLSearchParams({ ref });
  if (folder) q.set("path", folder);
  return { label: folder ? `${repo}/${folder}` : repo, project: folder ? folder.split("/").pop() : repo, strip: 0,
    url: `/src/local/${repo}.tar.gz?${q}` };
}

async function build(event) {
  event.preventDefault();
  const s = source();
  $("build").disabled = true;
  $("built").hidden = true;
  $("ask").hidden = true;
  for (const id of ["received", "read", "files", "source-bytes", "core", "memory", "stored"]) setTile(id, "–");
  status("starting a Worker…");
  try {
    const w = await fresh();
    const version = (await w.call("version")).result;
    const { result, measure } = await w.call("build", { url: s.url, strip: s.strip, project: s.project });
    const built = { key: `${s.url} ${result.commit}`, label: s.label, commit: result.commit, version, at: Date.now(),
      outputs: result.outputs };
    keep(built);
    show(built, measure);
    status(`${result.files} files read and built in ${ms(measure.ms.total)}.`);
  } catch (e) {
    status(e.message);
  } finally {
    $("build").disabled = false;
  }
}

async function openKept(b) {
  status("opening…");
  const w = await fresh();
  const digests = Object.fromEntries(b.outputs.map((o) => [o.name, o.digest]));
  const { measure } = await w.call("load", { digests });
  show(b, null);
  setTile("memory", bytes(measure.memory.end));
  status(`opened from this browser's storage in ${ms(measure.ms.total)}; each file checked against its SHA-256.`);
}

function cell(term) {
  if (!term) return el("td");
  // An IRI by its label; with none, by its short form, or the last part of the IRI where there is no short form.
  if (term.type === "iri") {
    const name = term.label ?? (term.short !== term.value ? term.short : term.value.split(/[#/]/).pop() || term.value);
    return el("td", { textContent: name, title: term.value });
  }
  return el("td", { textContent: term.value });
}

async function ask() {
  $("run").disabled = true;
  try {
    const { result, measure } = await worker.call("query", { sparql: $("sparql").value, limit: 1000 });
    if (result.kind === "ask") {
      $("answer").replaceChildren(el("tr", {}, el("td", { textContent: String(result.boolean) })));
      $("answered").textContent = `answered in ${ms(measure.ms.core)}`;
      return;
    }
    $("answer").replaceChildren(
      el("thead", {}, el("tr", {}, ...result.vars.map((v) => el("th", { textContent: v })))),
      el("tbody", {}, ...result.rows.map((r) => el("tr", {}, ...result.vars.map((v) => cell(r[v]))))),
    );
    $("answered").textContent = `${result.rows.length}${result.truncated ? "+" : ""} rows in ${ms(measure.ms.core)}`;
  } catch (e) {
    $("answered").textContent = e.message;
  } finally {
    $("run").disabled = false;
  }
}

function explorerLink() {
  const v = $("explorer").value.trim();
  const ok = /^https?:\/\/[^\s]+$/.test(v);
  $("explorer-link").hidden = !ok;
  if (ok) $("explorer-link").href = v;
}

async function init() {
  $("preset").replaceChildren(...PRESETS.map(([label], i) => el("option", { value: String(i), textContent: label })));
  $("preset").onchange = () => ($("sparql").value = PRESETS[Number($("preset").value)][1]);
  $("sparql").value = PRESETS[0][1];
  $("run").onclick = ask;
  $("form").onsubmit = build;
  $("explorer").value = new URLSearchParams(location.search).get("explorer") ?? "";
  $("explorer").oninput = explorerLink;
  explorerLink();
  drawKept();
  const [repos, relay] = await Promise.all([fetch("/api/repos").then((r) => r.json()), fetch("/api/relay").then((r) => r.json())]);
  $("repo").replaceChildren(...repos.map((r) => el("option", { value: r.name, textContent: `${r.name} (${short(r.head)})` })));
  $("github").hidden = !relay.github;
}

init().catch((e) => status(e.message));
