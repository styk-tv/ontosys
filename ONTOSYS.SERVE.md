# ONTOSYS.SERVE — the explorer

One of three pages: [the library](ONTOSYS.LIB.md) · [the command line](ONTOSYS.CLI.md) · **the explorer** ·
back to the [README](README.md).

`ontosys serve` opens the graph in a browser. You start from a function, click your way along its calls, and ask
SPARQL questions when clicking is not enough. With `--compare` it shows what changed between two builds.

```bash
ontosys serve --open                          # http://localhost:3000
ontosys serve --compare ../other-build        # and the difference from another build
```

- It reads `.ontosys/data/` and listens on `127.0.0.1` only. Nothing leaves the machine.
- The explorer is in the release binaries. A build from source needs `--features web`.

Every screenshot below is ontosys's own repository: 130 files and 106,999 triples. The delta screenshots compare
its releases v0.14 and v0.15.

- [The screen](#the-screen)
- [Explore: start anywhere, follow links](#explore-start-anywhere-follow-links)
- [Three views of what is drawn](#three-views-of-what-is-drawn)
- [Large graphs open on a class map](#large-graphs-open-on-a-class-map)
- [Delta: what changed between two builds](#delta-what-changed-between-two-builds)
- [SPARQL](#sparql)
- [Stats](#stats)
- [Browse](#browse)
- [For scripts](#for-scripts)

## The screen

- **The panel, on the left.** The header gives the project, the commit and the graph's size. Below it are five
  tabs: Explore, Browse, Stats, SPARQL, and Delta when there is a comparison.
- **The canvas, on the right.** Drag nodes, scroll to zoom, click a node to select it.
- **The toolbar, above the canvas.**
  - *View*: what is drawn. All, trail or focus; see [below](#three-views-of-what-is-drawn).
  - *Theme*: light, medium or dark.
  - *Labels*: node names automatic, all, or off.
  - *Link names*: off, on the selection's links, or on all links.
  - *Fit*, *Relayout* and *Reset*: the last removes everything you added while exploring.
- **The legend, at the bottom.** It counts what is drawn by kind. Clicking a kind hides it or shows it again.

The browser remembers the view, theme and labels you chose.

## Explore: start anywhere, follow links

Search by name, or click a node. The panel shows the selection:

- its name, its kind and where it sits;
- three actions: *Focus*, *Draw all neighbours* and *Query in SPARQL*;
- **Links out — travel from here**: what it calls, its parameters, its fields and methods;
- **Links in — who points here**: its callers, the file that holds it;
- **Properties**: lines, visibility, return type, complexity, the doc comment.

Links are grouped by kind, with a count. Every row is a step: click it, and the target comes onto the canvas and
becomes the selection. *draw* puts a whole group on the canvas. Back, forward and the trail of names above the
card take you along the way you came. The address bar holds the selection, so a reload, or a link to the same
explorer, opens on it.

![diff::analyze with all its neighbours drawn](web/screenshots/explore.png)

Above: `analyze` in `diff.rs`, after *Draw all neighbours*. The canvas shows its two parameters, its callers, its
file, and the functions it calls. It makes 32 calls, so they hang off a group node, "→ calls · 30 of 32"; clicking
that node draws the rest. Any group larger than 12 is drawn this way, so a busy function stays readable.

## Three views of what is drawn

- **all**: everything drawn so far, in one layout that stays put while you explore.
- **trail**: the selections you walked through, plus the current one's neighbours. It is the path of an
  investigation.
- **focus**: only the selection and its neighbours, laid out with room to read.

![a trail from diff::analyze to impact::run, dark theme](web/screenshots/trail.png)

Above: trail view, dark theme, all labels. `analyze` in `diff.rs` was followed to its caller `analyze` in
`impact.rs`, then to that one's caller `run`. The trail above the card reads "analyze › analyze › run". The earlier
steps stay on the canvas, joined by the calls that led from one to the next.

## Large graphs open on a class map

Above 250,000 triples (`--overview-above N` changes the limit), the explorer does not draw every entity. It opens
on the classes instead:

- one circle per class, sized by how many entities it has;
- the links between classes, with how many links of each kind there are.

Clicking a class draws its next 24 members on a ring around it. Clicking it again draws 24 more.

![the class map of ontosys, with Trait and Enum drawn out](web/screenshots/classes.png)

Above: ontosys's own graph opened with `--overview-above 0`, light theme, link names on. The `Trait` and `Enum`
classes were clicked once each, and each shows 24 members on a ring. "hasMethod · 2,167" on the line from `File` to
`Function` counts the functions held by files.

## Delta: what changed between two builds

`ontosys serve --compare OLD` loads a second build beside the first. `OLD` is another repository built with
ontosys, or a `graph.nt` file.

- **On the canvas.** Added nodes are ringed green, removed red, changed amber. *Changed only* dims everything that
  did not change.
- **In the panel.** A changed entity gets a *Change* section that lists each fact removed and added.

![canonicalize, changed between v0.14 and v0.15](web/screenshots/delta-node.png)

Above: `canonicalize` between v0.14 and v0.15, in focus view. Sorting the graph moved to every core: `into_iter`
and `sort_by` were replaced by `into_par_iter` and `par_sort_by`, as the panel lists. The new callees and the new
test that calls it are ringed green; a caller and the file, which changed too, are ringed amber.

The **Delta** tab names the two builds by the commits they were built from, and sums up the change by kind, with
added, removed and changed counts. Click a count to list those
entities. Click one to travel to it, or *Draw these* to put the page on the canvas.

![the Delta tab: counts by kind and the 42 functions added](web/screenshots/delta-tab.png)

Above: 198 entities differ between v0.14 and v0.15, among them 42 functions added and 5 changed, and 6 structs
added and 2 changed. Clicking "42" listed the added functions, each with the folder it sits in.

With a comparison loaded, the SPARQL tab's examples add queries across both builds. The older build is the
named graph `<urn:ontosys:baseline>`, so one query can read both.

## SPARQL

The SPARQL tab runs any SELECT or ASK query over the graph:

- *Examples* holds the queries behind the Stats tab;
- Ctrl+Enter runs the query;
- each entity in the results is a link that travels to it on the canvas;
- a result shows up to 2,000 rows.

![a SPARQL query: the most complex functions and their callers](web/screenshots/sparql.png)

Above: the 15 functions with the highest cyclomatic complexity, with the number of functions that call each one,
in 14 ms over 106,999 triples. Behind it is the class map.

## Stats

The Stats tab holds five tables, computed with SPARQL when the explorer starts:

- entities by class;
- triples by predicate;
- the most linked entities;
- the most called functions;
- the most complex functions.

Each table shows its query (*query ↗* opens it in the SPARQL tab) and how long it took. Every entity in it is a
link.

![the Stats tab](web/screenshots/stats.png)

## Browse

The Browse tab lists every class with its count. Picking a class lists its members by name, 50 to a page, with a
filter. A member is a link. *Draw these* puts the page on the canvas.

## For scripts

The page talks to a small JSON API on the same port. A script can use it too:

| Route | Returns |
|---|---|
| `/api/info` | Project, commit, triple counts, the build record |
| `/api/search?q=` | Entities whose name matches |
| `/api/node?iri=` | One entity: kind, properties, links in and out by kind, its change |
| `/api/links?iri=&p=&dir=` | One kind of link of one entity, a page at a time |
| `/api/classes`, `/api/class?c=` | Every class with its count; one class's members |
| `/api/aggregates` | The Stats tables |
| `/api/delta`, `/api/delta/list` | The comparison's summary; the entities behind a count |
| `/api/sparql` | A SPARQL query, as `GET ?query=` or as a `POST` body |
