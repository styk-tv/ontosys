//! Narratives read back from the graph what it states of spans and docs:
//! every entity with a start line, in its file.

mod common;
use common::{every_language, read};
use std::collections::BTreeSet;

const STARTS: [&str; 3] = [
    "<http://example.org/code/startLine>",
    "<https://ontosys.io/ns/c#line>",
    "<https://ontosys.io/ns/c#startLine>",
];

/// The subjects of the lines whose predicate is `pred`, or whose object is
/// `object` with predicate rdf:type.
fn subjects<'a>(nt: &'a str, pred: &str, object: Option<&str>) -> BTreeSet<&'a str> {
    nt.lines()
        .filter_map(|l| {
            let (s, rest) = l.split_once(' ')?;
            let (p, o) = rest.split_once(' ')?;
            (p == pred && object.is_none_or(|want| o.starts_with(want))).then_some(s)
        })
        .collect()
}

/// A subject's `rdfs:label`.
fn label<'a>(nt: &'a str, subject: &str) -> &'a str {
    let head = format!("{subject} <http://www.w3.org/2000/01/rdf-schema#label> \"");
    nt.lines().find_map(|l| l.strip_prefix(head.as_str())?.split_once('"').map(|(v, _)| v)).unwrap_or_else(|| panic!("{subject} has no label"))
}

#[test]
fn facts_cover_every_language() {
    let data = every_language("facts");
    let nt = read(&data, "graph.nt");
    let groups = subjects(&nt, "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>", Some("<https://ontosys.io/ns/code#Comment>"));
    let started: BTreeSet<&str> = STARTS.iter().flat_map(|p| subjects(&nt, p, None)).filter(|s| !groups.contains(s)).collect();
    assert!(started.len() > 90, "{} entities start somewhere", started.len());
    let summary = ontosys::narratives::graph_facts_summary(&nt);
    let lines: Vec<Vec<&str>> = summary.lines().map(|l| l.split(' ').collect()).collect();
    assert_eq!(lines.iter().filter(|l| l[1] != "-").count(), started.len(), "every entity with a start line is in a file:\n{summary}");
    let rdf_type = "<http://www.w3.org/1999/02/22-rdf-syntax-ns#type>";
    for (kind, path) in [("<http://example.org/code/EnumVariant>", "src/lib.rs"), ("<https://ontosys.io/ns/c#Field>", "csrc/util.h"), ("<https://ontosys.io/ns/c#EnumMember>", "csrc/util.h")] {
        let all = subjects(&nt, rdf_type, Some(kind));
        assert!(!all.is_empty(), "no {kind}");
        for s in all {
            let name = label(&nt, s);
            let line = lines.iter().find(|l| l[0] == path && l[3] == name).unwrap_or_else(|| panic!("{name} ({kind}) is not in {path}:\n{summary}"));
            assert!(line[1] != "-" && line[2] != "-", "{name} has no span: {line:?}");
        }
    }
    let files = nt.lines().filter_map(|l| l.split_once(" <http://example.org/code/hasFile> ").map(|(_, o)| o.trim_end_matches(" ."))).collect::<BTreeSet<_>>();
    let docs: BTreeSet<&str> = ["<http://example.org/code/documentation>", "<http://www.w3.org/2000/01/rdf-schema#comment>"]
        .iter()
        .flat_map(|p| subjects(&nt, p, None))
        .filter(|s| !files.contains(s))
        .collect();
    assert!(docs.len() >= 5, "{} entities have a doc", docs.len());
    assert_eq!(lines.iter().filter(|l| l[4] == "true").count(), docs.len(), "every entity's doc is read:\n{summary}");
}
