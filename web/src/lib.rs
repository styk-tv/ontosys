//! # ontosys-web
//!
//! The explorer for a built graph: `ontosys serve`. The full `graph.nt` is
//! loaded into an in-memory SPARQL store (Oxigraph); with `--compare` a second
//! build is loaded as the named graph `urn:ontosys:baseline` and every entity
//! carries its delta.
//!
//! API (all JSON, read-only):
//!   /api/info                 build, sizes, baseline
//!   /api/view                 what to draw first: the whole graph when small, else the
//!                             grounded overview, else a map of classes and how they link
//!   /api/classes              every class with its number of entities
//!   /api/class?c=&q=&offset=  one page of a class's members, filtered by name
//!   /api/node?iri=            one entity: properties, grouped links in/out, grounding, delta
//!   /api/links?iri=&p=&dir=   one page of a node's links for a predicate
//!   /api/search?q=            label search over both builds
//!   /api/aggregates           SPARQL aggregates over the full graph, computed at startup
//!   /api/delta, /api/delta/list?class=&status=
//!   /api/sparql?query=        any read-only SPARQL query (GET or POST body)

mod explorer;

pub use explorer::{Explorer, Side};
use ontosys::commands::store::Loaded;
use ontosys::commands::{diff, find_git_root, info, success, warn};
use ontosys::report;
use axum::{
    extract::{Query, State},
    http::StatusCode,
    response::{Html, IntoResponse, Json, Response},
    routing::get,
    Router,
};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tower_http::cors::CorsLayer;

/// Above this many triples the first view is an overview, not the whole graph.
pub const MAX_FULL_VIEW: usize = 250_000;
/// Class-to-class links drawn on the class map.
const CLASS_LINKS: usize = 80;

const INDEX_HTML: &str = include_str!("viz/index.html");
const LOGIC_JS: &str = include_str!("viz/logic.js");
const FAVICON: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><circle cx="4" cy="4" r="3" fill="#2f6fd6"/><circle cx="12" cy="7" r="3" fill="#0f8b8d"/><circle cx="6" cy="13" r="2.5" fill="#e8823a"/></svg>"##;

struct AppState {
    explorer: Explorer,
    info: Value,
    view: Value,
    classes: Value,
    aggregates: Value,
}

type Shared = Arc<AppState>;
type Params = Query<HashMap<String, String>>;

/// Serve the explorer until the process is stopped. Starts its own async
/// runtime, so the caller needs none.
pub fn run(repo_path: &Path, port: u16, open_browser: bool, compare: Option<PathBuf>, overview_above: usize) -> anyhow::Result<()> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(serve(repo_path, port, open_browser, compare, overview_above))
}

async fn serve(repo_path: &Path, port: u16, open_browser: bool, compare: Option<PathBuf>, overview_above: usize) -> anyhow::Result<()> {
    report::heading("OntoSys Explorer");

    let current = if repo_path.is_file() {
        repo_path.to_path_buf()
    } else {
        let root = find_git_root(repo_path).unwrap_or_else(|| repo_path.to_path_buf());
        diff::resolve_graph(&root)?
    };
    let baseline = compare.as_deref().map(diff::resolve_graph).transpose()?;
    info(&format!("Graph:    {}", current.display()));
    if let Some(b) = &baseline {
        info(&format!("Baseline: {}", b.display()));
    }
    info("Loading into the SPARQL store...");

    let state = tokio::task::spawn_blocking(move || build_state(&current, baseline.as_deref(), overview_above)).await??;

    success(&format!(
        "Loaded {} triples{} in {} ms; view: {} ({} nodes)",
        state.explorer.loaded.triples_current,
        if state.explorer.loaded.triples_baseline > 0 { format!(" + baseline {}", state.explorer.loaded.triples_baseline) } else { String::new() },
        state.explorer.loaded.load_ms,
        state.view["mode"].as_str().unwrap_or("?"),
        state.view["nodes"].as_array().map_or(0, |a| a.len()),
    ));
    if state.explorer.loaded.skipped_lines > 0 {
        warn(&format!("Skipped {} lines that are not valid N-Triples", state.explorer.loaded.skipped_lines));
    }

    let app = router(Arc::new(state));

    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    report::blank();
    success(&format!("Explorer on http://localhost:{}", port));
    report::line("  → Press Ctrl+C to stop");
    report::blank();
    if open_browser {
        let _ = open::that(format!("http://localhost:{}", port));
    }
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, app).await?;
    Ok(())
}

/// Load the store and precompute what every page load needs.
fn build_state(current: &Path, baseline: Option<&Path>, overview_above: usize) -> anyhow::Result<AppState> {
    let ex = Explorer::new(Loaded::load(current, baseline)?);
    let classes = json!({ "items": ex.classes() });
    // No project-specific overview: large graphs open on their class map.
    let overview: Vec<String> = Vec::new();
    // Small graphs are drawn whole; large grounded ones as their grounded
    // overview; anything else as a map of its classes.
    let view = if ex.loaded.triples_current > overview_above && overview.is_empty() {
        json!({ "mode": "classes", "nodes": [], "edges": [], "classes": classes["items"], "class_links": ex.class_links(CLASS_LINKS) })
    } else {
        ex.view(&overview, overview_above)
    };
    let aggregates = aggregates(&ex);
    let meta = build_meta(current);
    let info = json!({
        "project": meta.get("project"),
        // The scanned tree's commit stands in for a release name (generic).
        "version": commit_name(&meta),
        // The comparison build is named the same way; without a record, by its role.
        "baseline": ex.base().and(baseline).map(|b| commit_name(&build_meta(b)).unwrap_or_else(|| "baseline".to_string())),
        "triples": ex.loaded.triples_current,
        "baseline_triples": ex.loaded.triples_baseline,
        "skipped_lines": ex.loaded.skipped_lines,
        "load_ms": ex.loaded.load_ms,
        "view_mode": view["mode"],
        "build": meta,
    });
    Ok(AppState { explorer: ex, info, view, classes, aggregates })
}

/// The build record of a graph the build wrote: `build-meta.json` beside a
/// `graph.nt`. Any other graph file has none, because a record lying beside it
/// describes a different graph.
fn build_meta(graph: &Path) -> Value {
    if graph.file_name().is_none_or(|n| n != "graph.nt") {
        return json!({});
    }
    graph
        .parent()
        .map(|d| d.join("build-meta.json"))
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(json!({}))
}

/// What a build is called: the first 8 characters of the commit it scanned.
fn commit_name(meta: &Value) -> Option<String> {
    meta.get("git_head").and_then(|h| h.as_str()).map(|h| h.chars().take(8).collect())
}

/// The two builds a delta compares, as the page names them.
fn delta_names(info: &Value) -> (&str, &str) {
    (info["baseline"].as_str().unwrap_or("baseline"), info["version"].as_str().unwrap_or("current"))
}

fn router(state: Shared) -> Router {
    Router::new()
        .route("/", get(|| async { Html(INDEX_HTML) }))
        .route("/logic.js", get(|| async { ([(axum::http::header::CONTENT_TYPE, "text/javascript")], LOGIC_JS) }))
        .route("/favicon.ico", get(|| async { ([(axum::http::header::CONTENT_TYPE, "image/svg+xml")], FAVICON) }))
        .route("/api/info", get(|State(s): State<Shared>| async move { Json(s.info.clone()) }))
        .route("/api/view", get(|State(s): State<Shared>| async move { Json(s.view.clone()) }))
        .route("/api/graph", get(|State(s): State<Shared>| async move { Json(s.view.clone()) }))
        .route("/api/aggregates", get(|State(s): State<Shared>| async move { Json(s.aggregates.clone()) }))
        .route("/api/classes", get(|State(s): State<Shared>| async move { Json(s.classes.clone()) }))
        .route("/api/class", get(class_members))
        .route("/api/delta", get(|State(s): State<Shared>| async move {
            let (baseline, current) = delta_names(&s.info);
            Json(s.explorer.delta_summary(baseline, current).unwrap_or(json!(null)))
        }))
        .route("/api/delta/list", get(delta_list))
        .route("/api/node", get(node))
        .route("/api/links", get(links))
        .route("/api/search", get(search))
        .route("/api/sparql", get(sparql_get).post(sparql_post))
        .layer(CorsLayer::permissive())
        .with_state(state)
}

fn bad(msg: impl std::fmt::Display) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": msg.to_string() }))).into_response()
}

fn num(p: &HashMap<String, String>, k: &str, default: usize, max: usize) -> usize {
    p.get(k).and_then(|v| v.parse().ok()).unwrap_or(default).min(max)
}

async fn blocking<F>(s: Shared, f: F) -> Response
where
    F: FnOnce(&Explorer) -> anyhow::Result<Value> + Send + 'static,
{
    match tokio::task::spawn_blocking(move || f(&s.explorer)).await {
        Ok(Ok(v)) => Json(v).into_response(),
        Ok(Err(e)) => bad(e),
        Err(e) => bad(e),
    }
}

async fn node(State(s): State<Shared>, Query(p): Params) -> Response {
    let Some(iri) = p.get("iri").cloned() else { return bad("iri required") };
    let n = num(&p, "n", 25, 500);
    blocking(s, move |l| l.node(&iri, n)).await
}

async fn links(State(s): State<Shared>, Query(p): Params) -> Response {
    let (Some(iri), Some(pred)) = (p.get("iri").cloned(), p.get("p").cloned()) else { return bad("iri and p required") };
    let incoming = p.get("dir").map_or(false, |d| d == "in");
    let (offset, limit) = (num(&p, "offset", 0, usize::MAX), num(&p, "limit", 50, 500));
    blocking(s, move |l| l.links(&iri, &pred, incoming, offset, limit)).await
}

async fn class_members(State(s): State<Shared>, Query(p): Params) -> Response {
    let Some(c) = p.get("c").cloned() else { return bad("c required") };
    let q = p.get("q").cloned().unwrap_or_default();
    let (offset, limit) = (num(&p, "offset", 0, usize::MAX), num(&p, "limit", 50, 500));
    blocking(s, move |l| Ok(l.class_members(&c, &q, offset, limit))).await
}

async fn search(State(s): State<Shared>, Query(p): Params) -> Response {
    let q = p.get("q").cloned().unwrap_or_default();
    let limit = num(&p, "limit", 30, 200);
    blocking(s, move |l| Ok(l.search(&q, limit))).await
}

async fn delta_list(State(s): State<Shared>, Query(p): Params) -> Response {
    let class = p.get("class").cloned().unwrap_or_default();
    let status = p.get("status").cloned().unwrap_or_else(|| "changed".into());
    let (offset, limit) = (num(&p, "offset", 0, usize::MAX), num(&p, "limit", 50, 500));
    blocking(s, move |l| Ok(l.delta_list(&class, &status, offset, limit))).await
}

async fn sparql_get(State(s): State<Shared>, Query(p): Params) -> Response {
    let Some(q) = p.get("query").cloned() else { return bad("query required") };
    let limit = num(&p, "limit", 1000, 10_000);
    blocking(s, move |l| l.sparql(&q, limit)).await
}

async fn sparql_post(State(s): State<Shared>, Query(p): Params, body: String) -> Response {
    let q = if let Some(rest) = body.strip_prefix("query=") {
        urlencoding_decode(rest)
    } else {
        body
    };
    let limit = num(&p, "limit", 1000, 10_000);
    blocking(s, move |l| l.sparql(&q, limit)).await
}

/// Form decoding, byte by byte: `+` is a space, `%XY` a byte; a `%` not
/// followed by two hex digits stays as it is. Never slices the text, so a
/// multibyte character after `%` cannot panic it (the release build aborts
/// on panic, which would end the explorer).
fn urlencoding_decode(s: &str) -> String {
    let b = s.as_bytes();
    let hex = |c: Option<&u8>| c.and_then(|&c| (c as char).to_digit(16)).map(|d| d as u8);
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' => match (hex(b.get(i + 1)), hex(b.get(i + 2))) {
                (Some(h), Some(l)) => {
                    out.push(h * 16 + l);
                    i += 2;
                }
                _ => out.push(b'%'),
            },
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

// ----------------------------------------------------------------------------
// Aggregates — real numbers over the full graph, computed once at startup
// ----------------------------------------------------------------------------

const PREFIXES: &str = "PREFIX rdf: <http://www.w3.org/1999/02/22-rdf-syntax-ns#>
PREFIX rdfs: <http://www.w3.org/2000/01/rdf-schema#>
PREFIX cx: <https://ontosys.io/ns/c#>
";

/// (id, title, what it measures, SPARQL body)
const AGGREGATES: &[(&str, &str, &str, &str)] = &[
    ("classes", "Entities by class", "Every typed entity in the current build, by its class.",
     "SELECT ?class (COUNT(?s) AS ?count) WHERE { ?s a ?class FILTER(!STRSTARTS(STR(?class), \"http://www.w3.org/2002/07/owl#\")) } GROUP BY ?class ORDER BY DESC(?count)"),
    ("predicates", "Triples by predicate", "How often each relation or property is stated.",
     "SELECT ?predicate (COUNT(*) AS ?triples) WHERE { ?s ?predicate ?o } GROUP BY ?predicate ORDER BY DESC(?triples) LIMIT 40"),
    ("linked", "Most linked entities", "Entities by number of links pointing at them (types excluded).",
     "SELECT ?entity (COUNT(?s) AS ?links) WHERE { ?s ?p ?entity FILTER(isIRI(?entity) && ?p != rdf:type) } GROUP BY ?entity ORDER BY DESC(?links) LIMIT 30"),
    ("called", "Most called functions", "Functions by number of distinct callers.",
     "SELECT ?function (COUNT(DISTINCT ?caller) AS ?callers) WHERE { ?caller cx:calls ?function . ?function a cx:Function } GROUP BY ?function ORDER BY DESC(?callers) LIMIT 30"),
    ("complex", "Most complex functions", "Cyclomatic complexity (1 + branch points).",
     "SELECT ?function ?complexity WHERE { ?function cx:complexity ?complexity } ORDER BY DESC(?complexity) LIMIT 30"),
];

fn aggregates(l: &Explorer) -> Value {
    let mut out = Vec::new();
    for (id, title, about, body) in AGGREGATES {
        let query = format!("{}{}", PREFIXES, body);
        match l.sparql(&query, 100) {
            Ok(r) if r["rows"].as_array().map_or(false, |a| !a.is_empty()) => out.push(json!({
                "id": id, "title": title, "about": about, "query": query,
                "vars": r["vars"], "rows": r["rows"], "elapsed_ms": r["elapsed_ms"],
            })),
            Ok(_) => {}
            Err(e) => out.push(json!({ "id": id, "title": title, "error": e.to_string() })),
        }
    }
    json!({ "items": out, "prefixes": PREFIXES })
}

// ----------------------------------------------------------------------------
// API tests — the HTTP contract the explorer relies on, over a small fixture
// (tests/fixtures/{current,baseline}.nt; regenerate with tests/fixtures/gen.py)
// ----------------------------------------------------------------------------
#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use std::collections::BTreeSet;
    use std::sync::OnceLock;
    use tower::ServiceExt;

    const ID: &str = "https://ontosys.io/id/fixture/";

    fn fixture(name: &str) -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures").join(name)
    }

    fn app() -> Router {
        static APP: OnceLock<Router> = OnceLock::new();
        APP.get_or_init(|| {
            let st = build_state(&fixture("current.nt"), Some(&fixture("baseline.nt")), MAX_FULL_VIEW).expect("fixture loads");
            router(Arc::new(st))
        })
        .clone()
    }

    fn enc(s: &str) -> String {
        s.bytes()
            .map(|b| if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) { (b as char).to_string() } else { format!("%{:02X}", b) })
            .collect()
    }

    async fn call(req: Request<Body>) -> (StatusCode, String, Vec<u8>) {
        let res = app().oneshot(req).await.unwrap();
        let status = res.status();
        let ctype = res.headers().get("content-type").map(|v| v.to_str().unwrap_or("").to_string()).unwrap_or_default();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap().to_vec();
        (status, ctype, bytes)
    }

    async fn get(uri: &str) -> (StatusCode, Value) {
        let (s, _, b) = call(Request::get(uri).body(Body::empty()).unwrap()).await;
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }

    async fn node(iri: &str, n: usize) -> Value {
        let (s, v) = get(&format!("/api/node?iri={}&n={}", enc(iri), n)).await;
        assert_eq!(s, StatusCode::OK, "{}", v);
        v
    }

    fn group<'a>(v: &'a Value, dir: &str, p_suffix: &str) -> &'a Value {
        v[if dir == "in" { "incoming" } else { "outgoing" }]
            .as_array()
            .unwrap()
            .iter()
            .find(|g| g["p"].as_str().unwrap().ends_with(p_suffix))
            .unwrap_or_else(|| panic!("no {} group {} in {}", dir, p_suffix, v))
    }

    #[tokio::test]
    async fn info_reports_both_builds() {
        let (s, v) = get("/api/info").await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["triples"], 125);
        assert_eq!(v["baseline_triples"], 128);
        assert_eq!(v["version"], Value::Null, "no build-meta beside the fixture: no commit to show");
        assert_eq!(v["baseline"], "baseline", "a loaded comparison graph is named generically");
    }

    #[tokio::test]
    async fn view_includes_removed_added_changed_without_duplicate_links() {
        let (_, v) = get("/api/view").await;
        assert_eq!(v["mode"], "full");
        let status = |iri: &str| v["nodes"].as_array().unwrap().iter().find(|n| n["iri"] == iri).map(|n| n["status"].clone());
        assert_eq!(status(&format!("{}pg/catalog/pg_demo/column/c", ID)), Some(json!("removed")));
        assert_eq!(status(&format!("{}fn/src/demo.c/f21", ID)), Some(json!("removed")));
        assert_eq!(status(&format!("{}fn/src/demo.c/f20", ID)), Some(json!("added")));
        assert_eq!(status(&format!("{}fn/src/demo.c/f01", ID)), Some(json!("changed")));
        assert_eq!(status(&format!("{}pg/sqlstate/22012", ID)), Some(json!("unchanged")));
        assert!(!v["nodes"].as_array().unwrap().iter().any(|n| n["types"].to_string().contains("owl:")), "vocabulary is not drawn");
        let edges = v["edges"].as_array().unwrap();
        let unique: BTreeSet<String> = edges.iter().map(|e| format!("{}|{}|{}", e["source"], e["p"], e["target"])).collect();
        assert_eq!(unique.len(), edges.len(), "each link once");
        let removed_edge = edges.iter().any(|e| e["target"] == format!("{}pg/catalog/pg_demo/column/c", ID) && e["status"] == "removed");
        assert!(removed_edge, "the removed column's link is drawn as removed");
    }

    #[tokio::test]
    async fn node_reports_large_fanout_with_total_and_sample() {
        let v = node(&format!("{}pg/sqlstate/22012", ID), 5).await;
        let g = group(&v, "in", "#mayRaise");
        assert_eq!(g["total"], 20, "true total, for the group node");
        assert_eq!(g["items"].as_array().unwrap().len(), 5, "sample limited by n");
        assert_eq!(g["label"], "may raise");
        assert!(v["grounding"].as_array().unwrap().iter().all(|x| x["groundedIn"].is_null()), "no project-specific groundedIn is read");
    }

    #[tokio::test]
    async fn node_lists_small_fanout_completely() {
        let v = node(&format!("{}pg/catalog/pg_demo", ID), 30).await;
        let g = group(&v, "out", "#hasColumn");
        assert_eq!(g["total"], 2);
        let labels: Vec<&str> = g["items"].as_array().unwrap().iter().map(|i| i["label"].as_str().unwrap()).collect();
        assert_eq!(labels, vec!["pg_demo.a", "pg_demo.b"]);
    }

    #[tokio::test]
    async fn links_page_through_a_group_without_overlap() {
        let mut seen = BTreeSet::new();
        for off in [0, 7, 14] {
            let (s, v) = get(&format!("/api/links?iri={}&p={}&dir=in&offset={}&limit=7",
                enc(&format!("{}pg/sqlstate/22012", ID)), enc("https://ontosys.io/ns/pg#mayRaise"), off)).await;
            assert_eq!(s, StatusCode::OK);
            for i in v["items"].as_array().unwrap() {
                assert!(seen.insert(i["iri"].as_str().unwrap().to_string()), "page overlap at offset {}", off);
            }
        }
        assert_eq!(seen.len(), 20);
    }

    #[tokio::test]
    async fn removed_entity_is_served_from_the_baseline() {
        let v = node(&format!("{}pg/catalog/pg_demo/column/c", ID), 10).await;
        assert_eq!(v["side"], "baseline");
        assert_eq!(v["status"], "removed");
        assert!(!v["delta"]["changes"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn changed_entity_carries_its_delta() {
        let v = node(&format!("{}fn/src/demo.c/f01", ID), 10).await;
        assert_eq!(v["status"], "changed");
        let calls = v["delta"]["changes"].as_array().unwrap().iter().find(|c| c["p"] == "cx:calls").expect("calls changed");
        assert_eq!(calls["removed"], json!(["f03"]));
        assert_eq!(calls["added"], json!(["f02"]));
    }

    #[tokio::test]
    async fn search_ranks_exact_then_prefix_across_both_builds() {
        let (_, v) = get("/api/search?q=f0&limit=50").await;
        assert!(v["total"].as_u64().unwrap() >= 9);
        let (_, v) = get("/api/search?q=pg_demo").await;
        assert_eq!(v["items"][0]["label"], "pg_demo", "exact match first");
        let (_, v) = get("/api/search?q=f21").await;
        assert_eq!(v["items"][0]["status"], "removed", "baseline-only entities are findable");
    }

    #[tokio::test]
    async fn sparql_select_ask_post_and_errors() {
        let q = "SELECT (COUNT(?f) AS ?n) WHERE { ?f a <https://ontosys.io/ns/c#Function> }";
        let (s, v) = get(&format!("/api/sparql?query={}", enc(q))).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["rows"][0]["n"]["value"], "20");
        let (_, v) = get(&format!("/api/sparql?query={}", enc("ASK { ?s ?p ?o }"))).await;
        assert_eq!(v["boolean"], true);
        let (s, _, b) = call(Request::post("/api/sparql").body(Body::from(
            "SELECT (COUNT(*) AS ?removed) WHERE { GRAPH <urn:ontosys:baseline> { ?s ?p ?o } MINUS { ?s ?p ?o } }")).unwrap()).await;
        let v: Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(s, StatusCode::OK);
        assert_eq!(v["rows"][0]["removed"]["value"], "11", "matches the line diff of the fixture files");
        let (s, v) = get(&format!("/api/sparql?query={}", enc("SELEC nope"))).await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(v["error"].as_str().unwrap().contains("syntax"));
    }

    /// A form-encoded query is decoded; a malformed one is refused as a bad
    /// query, never a panic (the release build aborts on panic, which would
    /// end the whole explorer).
    #[tokio::test]
    async fn form_encoded_sparql_posts_decode_and_malformed_ones_do_not_panic() {
        let form = |body: &'static [u8]| {
            Request::post("/api/sparql")
                .header("content-type", "application/x-www-form-urlencoded")
                .body(Body::from(body))
                .unwrap()
        };
        let (s, _, b) = call(form(b"query=ASK%20%7B%20%3Fs%20%3Fp%20%3Fo%20%7D")).await;
        assert_eq!(s, StatusCode::OK);
        assert_eq!(serde_json::from_slice::<Value>(&b).unwrap()["boolean"], true);
        for bad in [&b"query=%a\xc3\xa9"[..], b"query=%", b"query=%4", b"query=%zz", b"query=%\xc3\xa9x"] {
            let (s, _, _) = call(form(bad)).await;
            assert_eq!(s, StatusCode::BAD_REQUEST, "{:?}", String::from_utf8_lossy(bad));
        }
        assert_eq!(urlencoding_decode("a+b%41%e2%82%ac"), "a bA€");
    }

    #[tokio::test]
    async fn delta_summary_and_lists() {
        // the fixtures carry no build record, so the two builds go by their roles
        let (_, v) = get("/api/delta").await;
        assert_eq!(v["baseline"], "baseline");
        assert_eq!(v["current"], "current");
        let f = v["sections"].as_array().unwrap().iter().find(|s| s["class"] == "cx:Function").unwrap();
        assert_eq!((f["added"].as_u64(), f["removed"].as_u64(), f["changed"].as_u64()), (Some(1), Some(1), Some(1)));
        let (_, v) = get("/api/delta/list?class=cx:Function&status=removed").await;
        assert_eq!(v["total"], 1);
        assert_eq!(v["items"][0]["label"], "f21");
    }

    /// Each build is named by the commit its build record states. A graph file the
    /// build did not write has no record, even when one lies beside it.
    #[tokio::test]
    async fn builds_are_named_by_their_commits() {
        let dir = std::env::temp_dir().join(format!("ontosys-web-names-{}", std::process::id()));
        let (old, new) = (dir.join("old"), dir.join("new"));
        for (d, nt, head) in [(&old, "baseline.nt", "aaaaaaaa11112222"), (&new, "current.nt", "bbbbbbbb33334444")] {
            std::fs::create_dir_all(d).unwrap();
            std::fs::copy(fixture(nt), d.join("graph.nt")).unwrap();
            std::fs::write(d.join("build-meta.json"), format!(r#"{{"project":"fixture","git_head":"{head}"}}"#)).unwrap();
        }
        let st = build_state(&new.join("graph.nt"), Some(&old.join("graph.nt")), MAX_FULL_VIEW).unwrap();
        assert_eq!(st.info["version"], "bbbbbbbb");
        assert_eq!(st.info["baseline"], "aaaaaaaa");
        let res = router(Arc::new(st)).oneshot(Request::get("/api/delta").body(Body::empty()).unwrap()).await.unwrap();
        let v: Value = serde_json::from_slice(&axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap()).unwrap();
        assert_eq!((v["baseline"].as_str(), v["current"].as_str()), (Some("aaaaaaaa"), Some("bbbbbbbb")));

        std::fs::copy(fixture("baseline.nt"), new.join("other.nt")).unwrap();
        let st = build_state(&new.join("graph.nt"), Some(&new.join("other.nt")), MAX_FULL_VIEW).unwrap();
        assert_eq!(st.info["baseline"], "baseline", "the record beside other.nt is graph.nt's");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[tokio::test]
    async fn bad_iri_is_rejected() {
        let (s, v) = get("/api/node?iri=not%20an%20iri").await;
        assert_eq!(s, StatusCode::BAD_REQUEST);
        assert!(v["error"].is_string());
    }

    // ------------------------------------------------------------------------
    // Generic graphs: no PostgreSQL grounding, classes outside ontosys's
    // namespaces, and a few invalid lines (tests/fixtures/gen_generic.py).
    // ------------------------------------------------------------------------
    const CO: &str = "http://codeontology.org/ontology/";
    const DEMO: &str = "http://example.org/data/project/demo/";

    fn generic_app() -> Router {
        static APP: OnceLock<Router> = OnceLock::new();
        APP.get_or_init(|| {
            let st = build_state(&fixture("generic.nt"), None, 0).expect("generic fixture loads despite invalid lines");
            router(Arc::new(st))
        })
        .clone()
    }

    async fn generic_get(uri: &str) -> (StatusCode, Value) {
        let res = generic_app().oneshot(Request::get(uri).body(Body::empty()).unwrap()).await.unwrap();
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await.unwrap();
        (status, serde_json::from_slice(&bytes).unwrap_or(Value::Null))
    }

    #[tokio::test]
    async fn invalid_lines_are_skipped_and_counted() {
        let (_, v) = generic_get("/api/info").await;
        assert_eq!(v["skipped_lines"], 2);
        assert_eq!(v["triples"], 320);
        let (_, v) = get("/api/info").await;
        assert_eq!(v["skipped_lines"], 0, "a clean graph skips nothing");
    }

    #[tokio::test]
    async fn ungrounded_large_graph_opens_on_a_class_map() {
        let (_, v) = generic_get("/api/view").await;
        assert_eq!(v["mode"], "classes", "declared but uninstantiated PostgreSQL classes are not an overview");
        let class = |c: &str| v["classes"].as_array().unwrap().iter().find(|x| x["iri"] == c).cloned();
        let f = class(&format!("{}Function", CO)).expect("Function class");
        assert_eq!(f["count"], 30);
        assert_eq!(f["label"], "Function", "unlabelled classes are named by their local name");
        assert_eq!(class(&format!("{}Parameter", CO)).unwrap()["count"], 60);
        assert!(!v["classes"].to_string().contains("owl#"), "vocabulary is not drawn");
        let link = v["class_links"].as_array().unwrap().iter()
            .find(|l| l["target"] == format!("{}Function", CO) && l["p"].as_str().unwrap().ends_with("hasMethod"))
            .expect("Project → Function link");
        assert_eq!(link["source"], "http://usefulinc.com/ns/doap#Project");
        assert_eq!(link["count"], 30);
    }

    #[tokio::test]
    async fn class_members_page_without_overlap_and_filter_by_name() {
        let c = enc(&format!("{}Function", CO));
        let mut seen = BTreeSet::new();
        for (off, expect) in [(0, 24), (24, 6)] {
            let (s, v) = generic_get(&format!("/api/class?c={}&offset={}&limit=24", c, off)).await;
            assert_eq!(s, StatusCode::OK);
            assert_eq!(v["total"], 30);
            let items = v["items"].as_array().unwrap();
            assert_eq!(items.len(), expect);
            for i in items {
                assert!(seen.insert(i["iri"].as_str().unwrap().to_string()), "page overlap at offset {}", off);
            }
        }
        let (_, v) = generic_get(&format!("/api/class?c={}&q=handler_1", c)).await;
        assert_eq!(v["total"], 10);
        assert_eq!(v["items"][0]["label"], "handler_10", "sorted by name");
    }

    #[tokio::test]
    async fn entity_kind_falls_back_to_its_own_class() {
        let (_, v) = generic_get(&format!("/api/node?iri={}&n=5", enc(&format!("{}fn/handler_00", DEMO)))).await;
        assert_eq!(v["kind"], format!("{}Function", CO));
        let params = v["outgoing"].as_array().unwrap().iter().find(|g| g["p"].as_str().unwrap().ends_with("hasParameter")).unwrap();
        assert_eq!(params["items"][0]["kind"], format!("{}Parameter", CO));
    }

    #[tokio::test]
    async fn classes_and_stats_cover_every_namespace() {
        let (_, v) = generic_get("/api/classes").await;
        assert!(v["items"].as_array().unwrap().iter().any(|c| c["iri"] == format!("{}Function", CO) && c["count"] == 30));
        let (_, v) = get("/api/classes").await;
        assert!(v["items"].as_array().unwrap().iter().any(|c| c["iri"] == "https://ontosys.io/ns/c#Function" && c["count"] == 20));
        let (_, v) = generic_get("/api/aggregates").await;
        let classes = v["items"].as_array().unwrap().iter().find(|a| a["id"] == "classes").expect("classes aggregate");
        assert!(classes["rows"].to_string().contains("codeontology.org/ontology/Function"));
        assert!(v["items"].as_array().unwrap().iter().any(|a| a["id"] == "predicates"), "predicate counts");
    }

    #[tokio::test]
    async fn ui_assets_are_served() {
        let (s, ctype, b) = call(Request::get("/").body(Body::empty()).unwrap()).await;
        let html = String::from_utf8(b).unwrap();
        assert_eq!(s, StatusCode::OK);
        assert!(ctype.starts_with("text/html"));
        for marker in ["id=\"viewmode\"", "id=\"plabels\"", "src=\"/logic.js\""] {
            assert!(html.contains(marker), "page lacks {}", marker);
        }
        let (s, ctype, b) = call(Request::get("/logic.js").body(Body::empty()).unwrap()).await;
        assert_eq!(s, StatusCode::OK);
        assert!(ctype.starts_with("text/javascript"));
        assert!(String::from_utf8(b).unwrap().contains("GROUP_MAX"));
    }
}
