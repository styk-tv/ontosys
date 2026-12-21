# live: a repository's graph, built in a browser Worker

A page and a small relay. The relay streams a commit's archive to the page as git writes it; a Worker on the page runs
ontosys's WebAssembly (the npm package `ontosys`) on the stream and keeps the build in the browser's private file
system (OPFS), each file gzipped and named by the SHA-256 of its bytes. The build is loaded once; the page then asks
it questions in SPARQL, and opens a kept build again on a later visit without fetching anything.

It is an example, kept apart from the two other ways ontosys is used:

| Part | What it does | What it never does |
|---|---|---|
| The command line (`ontosys`) | Builds and asks the graph of a repository you have | Relay archives or serve them |
| The explorer (`ontosys serve`) | Serves one built graph, read-only | Fetch, clone or build a repository on request |
| This relay and page | Streams a commit's archive to the browser, where the build is made and kept | Build on the server, write to its disk, or touch a checkout |

The page can link to an explorer that serves the same repository; neither embeds the other.

## Run it

```sh
bash lib/js/npm.sh               # builds the package into lib/js/pkg (wasm-pack, the wasm32 target and clang)
node examples/live/server.mjs    # http://127.0.0.1:8793/
```

Or, without building, with a package from npm: `npm pack ontosys`, unpack the tarball, and name its folder with
`--package`.

Open the address in a current Chrome, Edge, Firefox or Safari, choose a repository, a ref and, if you like, one folder
of it, and press **Build**.

| Option | Meaning |
|---|---|
| `--port 8793` | The port. |
| `--host 127.0.0.1` | The address it listens on. Only localhost unless you say otherwise; in a container, `--host 0.0.0.0`. |
| `--repo name=path` | A git repository to relay, under `name`. Give it once for each. With none, the relay offers the repository it sits in. |
| `--github` | Also relay GitHub's tarball of a public repository's commit (GitHub gives it to a page only from its own origin). Off unless given. |
| `--package dir` | The package to serve: a folder holding `js/` and `pkg/`, as the npm tarball does. By default `lib/js`. |

## What the relay does, and does not

- `/src/local/<name>.tar.gz?ref=<ref>&path=<folder>` runs `git archive --format=tar.gz` on the commit `ref` names,
  or on one folder of it, and streams its output as it comes. The commit is sent in the `X-Commit` header.
- It reads only through `git archive` and `git rev-parse`, with git's optional locks and its file-system monitor
  turned off. Only committed content leaves: the working tree, the index and anyone's uncommitted work are never read
  and never changed. The tests prove it on a repository with staged, unstaged and untracked changes: no file or
  folder in it is written, and `git status` is the same after.
- Nothing is written to disk: no cache and no temporary file. The stream in flight is its only state; if the page
  leaves, git is stopped.
- Refs and folders are checked before git sees them: a ref that names no commit, a folder that is not in it, or a
  repository not offered is refused with 404, and anything that could be read as an option or climbs out of the
  tree with 400.
- Anyone who can reach it can read the committed content of the repositories it offers. Keep it on localhost, or
  behind the network of the container it runs in.

## What happens in the browser

1. The page starts a fresh Worker for every build. A WebAssembly module's memory grows and never shrinks, so ending
   the Worker is the only way to give it back.
2. The Worker fetches the archive, counts the bytes received, ungzips them with `DecompressionStream` and reads the tar
   as it arrives (`web/tar.js`), into memory. Nothing is unpacked to disk.
3. The files go to the package's `build`, which gives `graph.nt`, `complexity.nt` and `build.nt`: the same bytes
   `ontosys build` writes for the same commit. Each is gzipped with `CompressionStream` (`web/gzip.js`) and written
   to OPFS, in the folder `ontosys`, named by the SHA-256 of its bytes. N-Triples repeat each IRI many times, so a
   file keeps about a twentieth of its size.
4. The build is loaded once, with the package's `load`, and every question is asked of it in memory.
5. The builds are listed on the page (in `localStorage`); **Open** reads one back from OPFS, ungzips it, checks every
   file against its SHA-256, and loads it. A file kept unpacked by an earlier version of this page is read as it is.

The tiles show the bytes received and read, the files and their size, the time spent inside ontosys, the module's
memory (`WebAssembly.Memory.buffer.byteLength`, exact and the same on every machine for the same input), and what is
kept. The archive's files are held in memory while ontosys builds, so a repository needs a few times its source size
in memory. Measured in Chromium on the library's own source (99 files, 2.3 MiB): built and loaded in 5.8 seconds,
the module grew to 273 MiB, and the build's 47.5 MiB were kept as 2.2 MiB; each question took 3 to 21 ms. Opening
it again from OPFS took 0.7 seconds, nearly all of it the load, and the module grew to 144 MiB.

## The Worker's contract

`web/ontosys-job.js` is a job module: its default export, `async (input, tools)`, gives the functions the page calls,
one at a time. `web/runner.js` runs it in the Worker and `web/host.js` starts it from the page; any runner that gives
the same tools can run it.

| Function | What it does |
|---|---|
| `version()` | The version of ontosys the package carries. |
| `build({ url, strip, project, languages })` | Streams the archive at `url` into a build, keeps its files gzipped by digest, loads it, and gives the commit, the files read and each output's name, size, size kept and SHA-256. `strip` takes leading folders off every path (GitHub's tarballs have one). |
| `load({ digests })` | Takes a kept build back from the store and loads it, refusing any file that cannot be unpacked or whose SHA-256 is not its name. |
| `query({ sparql, limit })` | A read-only SPARQL query over the build loaded. |
| `output({ name })` | One of the build's files, read back from the store, to save. |

The tools are `watchMemory` (a memory the measures read), `core` (time counted as ontosys's), `send` (a message to the
page) and `openStore` (the store by digest).

## Tests

```sh
bash lib/js/npm.sh
node --test examples/live/test/live.test.mjs
```

They run in Node, on the package `lib/js/npm.sh` builds: the tar reader (ustar and pax paths, a stream read seven
bytes at a time, archives cut short, paths that climb out), the relay (the archive of a commit and of a folder, every
refusal, and the repository left as it was), gzip both ways, and the job (the build streamed through the relay is
the build the package makes from the same files, kept gzipped and read back by digest; a file kept unpacked is read;
changed bytes, packed or not, and a file cut short are refused). CI runs them. The
Worker, the runner and OPFS exist only in a browser; they were run in Chromium on a folder of this repository: built,
asked, reloaded and opened again from OPFS.

## Files

| File | What it does |
|---|---|
| `server.mjs` | The relay and the page's server; `startRelay` for the tests. |
| `web/index.html`, `web/style.css`, `web/app.js` | The page. |
| `web/host.js` | Starts the Worker and calls its functions. |
| `web/runner.js` | The Worker: runs the job and gives it its tools. |
| `web/ontosys-job.js` | The job: build, load, query, output. |
| `web/tar.js` | The tar reader. |
| `web/gzip.js` | Gzip both ways, with the platform's own streams. |
| `web/store.js` | The store in OPFS, by SHA-256. |
| `test/live.test.mjs` | The tests. |
