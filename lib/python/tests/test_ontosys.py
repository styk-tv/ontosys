"""The PyPI package, installed from its wheel: its version is the package's; a repository's files held in memory
build a build's files, which answer SPARQL with each IRI's label; a build loaded once answers each question as `query`
does; what is not a repository or a build is refused."""

from importlib.metadata import version

import pytest

import ontosys

LABEL = "http://www.w3.org/2000/01/rdf-schema#label"
CALLS = "https://ontosys.io/ns/code#calls"
DEPTH = "https://ontosys.io/ns/code#transitiveLoopDepth"
INT = "http://www.w3.org/2001/XMLSchema#integer"

GRAPH = f'<http://e/f1> <{LABEL}> "one" .\n<http://e/f2> <{CALLS}> <http://e/f1> .\n<http://e/f2> <{LABEL}> "two" .\n'
COMPLEXITY = f'<http://e/f1> <{DEPTH}> "2"^^<{INT}> .\n'

SHOP = {
    "orders.py": "\n".join([
        "def contains(items, value):",
        "    for item in items:",
        "        if item == value:",
        "            return True",
        "    return False",
        "",
        "",
        "def common(a, b):",
        "    found = []",
        "    for x in a:",
        "        if contains(b, x):",
        "            found.append(x)",
        "    return found",
        "",
    ]),
    "README.md": "# shop\n",
}


def test_the_version_is_the_packages():
    assert ontosys.__version__ == version("ontosys")


def test_a_select_names_its_rows_iris_by_their_labels_across_the_builds_files():
    r = ontosys.query({"graph.nt": GRAPH, "complexity.nt": COMPLEXITY}, f"SELECT ?f ?d WHERE {{ ?f <{DEPTH}> ?d }}")
    assert (r["kind"], r["vars"], r["truncated"], len(r["rows"])) == ("select", ["f", "d"], False, 1)
    assert r["rows"][0]["f"] == {"type": "iri", "value": "http://e/f1", "label": "one", "short": "http://e/f1"}
    assert r["rows"][0]["d"] == {"type": "literal", "value": "2", "datatype": INT, "lang": None}


def test_ask_and_construct_answer_too_and_limit_caps_the_rows():
    files = {"graph.nt": GRAPH.encode()}
    assert ontosys.query(files, f"ASK {{ <http://e/f2> <{CALLS}> <http://e/f1> }}") == {"kind": "ask", "boolean": True}
    g = ontosys.query(files, f"CONSTRUCT {{ ?s <urn:named> ?l }} WHERE {{ ?s <{LABEL}> ?l }}")
    assert (g["kind"], len(g["rows"])) == ("graph", 2)
    capped = ontosys.query(files, "SELECT * WHERE { ?s ?p ?o }", limit=1)
    assert (len(capped["rows"]), capped["truncated"]) == (1, True)


def test_a_line_that_is_not_n_triples_is_left_out():
    r = ontosys.query({"graph.nt": GRAPH + f'<http://e/a b> <{LABEL}> "bad" .\n'}, f"SELECT ?s WHERE {{ ?s <{LABEL}> ?l }}")
    assert len(r["rows"]) == 2


def test_what_is_not_a_builds_file_or_a_build_without_its_graph_is_refused_by_name():
    with pytest.raises(ValueError, match=r"^docs\.json: not a file of a build \(graph\.nt, complexity\.nt, build\.nt, narratives\.jsonl\)$"):
        ontosys.query({"graph.nt": GRAPH, "docs.json": "{}"}, "ASK {}")
    with pytest.raises(ValueError, match="^graph.nt is missing$"):
        ontosys.query({"complexity.nt": COMPLEXITY}, "ASK {}")
    with pytest.raises(TypeError):
        ontosys.query({"graph.nt": 7}, "ASK {}")
    with pytest.raises(ValueError, match="^syntax: "):
        ontosys.query({"graph.nt": GRAPH}, "SELECT nonsense")


def test_a_build_gives_graph_complexity_and_build_as_bytes():
    out = ontosys.build(SHOP)
    assert list(out) == ["graph.nt", "complexity.nt", "build.nt"]
    assert all(isinstance(b, bytes) and b for b in out.values())


def test_query_reads_what_build_gives():
    r = ontosys.query(ontosys.build(SHOP), """
        PREFIX code: <https://ontosys.io/ns/code#>
        SELECT ?function ?depth WHERE {
          ?estimate code:estimates ?function ; code:upperClass code:ON2 .
          ?function code:transitiveLoopDepth ?depth .
        }""")
    assert [(row["function"]["label"], row["depth"]["value"]) for row in r["rows"]] == [("common", "2")]


def test_languages_choose_what_is_read():
    out = ontosys.build({"a.py": "def f():\n    pass\n", "b.go": "package b\n\nfunc G() {}\n"}, languages=["go"])
    graph = out["graph.nt"].decode()
    assert "b.go" in graph and "a.py" not in graph


def test_refusals_name_what_is_wrong():
    with pytest.raises(ValueError, match="^\"/a.py\": not a path from the repository's root$"):
        ontosys.build({"/a.py": "x = 1\n"})
    with pytest.raises(ValueError, match="^no source file of the languages read"):
        ontosys.build({"notes.txt": "x"})
    with pytest.raises(ValueError, match="^Unknown language: cobol$"):
        ontosys.build({"a.py": "x"}, languages=["cobol"])
    with pytest.raises(TypeError):
        ontosys.build({"a.py": 5})
    with pytest.raises(TypeError):
        ontosys.build([("a.py", "x")])
    with pytest.raises(TypeError, match="^languages: give a list of names$"):
        ontosys.build({"a.py": "x"}, languages="go")


def test_build_query_and_load_write_nothing_to_stdout_or_stderr(capfd):
    ontosys.query(ontosys.build(SHOP), "ASK { ?s ?p ?o }")
    ontosys.load(ontosys.build(SHOP)).query("ASK { ?s ?p ?o }")
    assert capfd.readouterr() == ("", "")


QUESTIONS = [
    (f"SELECT ?f ?d WHERE {{ ?f <{DEPTH}> ?d }}", None),
    (f"ASK {{ <http://e/f2> <{CALLS}> <http://e/f1> }}", None),
    (f"CONSTRUCT {{ ?s <urn:named> ?l }} WHERE {{ ?s <{LABEL}> ?l }}", None),
    ("SELECT * WHERE { ?s ?p ?o }", 1),
]


def test_a_build_loaded_once_answers_each_question_as_query_does():
    files = {"graph.nt": GRAPH, "complexity.nt": COMPLEXITY}
    loaded = ontosys.load(files)
    for sparql, limit in QUESTIONS:
        assert loaded.query(sparql, limit=limit) == ontosys.query(files, sparql, limit=limit), sparql
        assert loaded.query(sparql, limit=limit) == ontosys.query(files, sparql, limit=limit), f"{sparql}, asked again"


def test_a_loaded_build_holds_its_own_copy_bytes_changed_after_load_change_no_answer():
    data = bytearray(GRAPH.encode())
    loaded = ontosys.load({"graph.nt": data})
    data[:] = b" " * len(data)
    assert len(loaded.query(f"SELECT ?s WHERE {{ ?s <{LABEL}> ?l }}")["rows"]) == 2


def test_load_refuses_what_query_refuses():
    with pytest.raises(ValueError, match=r"^docs\.json: not a file of a build \(graph\.nt, complexity\.nt, build\.nt, narratives\.jsonl\)$"):
        ontosys.load({"graph.nt": GRAPH, "docs.json": "{}"})
    with pytest.raises(ValueError, match="^graph.nt is missing$"):
        ontosys.load({"complexity.nt": COMPLEXITY})
    with pytest.raises(TypeError):
        ontosys.load({"graph.nt": 7})
    with pytest.raises(ValueError, match="^syntax: "):
        ontosys.load({"graph.nt": GRAPH}).query("SELECT nonsense")
