//! # The build node
//!
//! What a build read and skipped, from which commit, by which ontosys, as a
//! node of its own in `build.nt`. Only what the inputs decide is stated: the
//! times, the memory and the journal of a build stay in `build-meta.json`, so
//! two builds of the same inputs write the same bytes.

use crate::ontology::{instance_iri, Iri, Literal, Project, Triple, TripleSet, OC};
use std::collections::BTreeMap;

/// The facts of one build.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildFacts {
    /// HEAD's commit; `None` outside a repository or before its first commit.
    pub commit: Option<String>,
    /// Whether the working tree differed from HEAD (`.ontosys/` excluded).
    pub working_tree_dirty: Option<bool>,
    pub ontosys_version: String,
    pub ontosys_commit: String,
    pub ontosys_dirty: bool,
    /// The languages the build read, by name.
    pub languages: Vec<String>,
    /// Every file the build read (the lines of `inputs.sha256`).
    pub files_read: usize,
    /// Source files parsed, of every language.
    pub files_parsed: usize,
    /// Source files that failed to parse at all.
    pub files_failed: usize,
    /// Files inside the repository the build did not read, by extension.
    pub not_read: BTreeMap<String, usize>,
    /// tree-sitter error nodes in the C files; `None` when there is no C.
    pub c_parse_error_nodes: Option<usize>,
    pub inputs_sha256: String,
    pub graph_sha256: String,
    pub complexity_sha256: String,
    pub catalog_version: String,
    pub redact_emails: bool,
}

impl BuildFacts {
    /// The build node's IRI: the project's, and the first 16 hex digits of
    /// the inputs' sha256.
    pub fn iri(&self, project_id: &str) -> Iri {
        let key: String = self.inputs_sha256.chars().take(16).collect();
        instance_iri(project_id, "build", &key)
    }

    /// The build node, its link from the project node, and a node per
    /// extension not read.
    pub fn to_triples(&self, project_id: &str) -> TripleSet {
        let b = self.iri(project_id);
        let mut out = TripleSet::new();
        let mut add = |p: &str, o: Literal| out.add(Triple::new(b.clone(), OC.iri(p), o));
        if let Some(c) = &self.commit {
            add("commit", Literal::string(c));
        }
        if let Some(d) = self.working_tree_dirty {
            add("workingTreeDirty", Literal::boolean(d));
        }
        add("ontosysVersion", Literal::string(&self.ontosys_version));
        add("ontosysCommit", Literal::string(&self.ontosys_commit));
        add("ontosysDirty", Literal::boolean(self.ontosys_dirty));
        for l in &self.languages {
            add("readsLanguage", Literal::string(l));
        }
        add("filesRead", Literal::integer(self.files_read as i64));
        add("filesParsed", Literal::integer(self.files_parsed as i64));
        add("filesFailed", Literal::integer(self.files_failed as i64));
        if let Some(n) = self.c_parse_error_nodes {
            add("cParseErrorNodes", Literal::integer(n as i64));
        }
        add("inputsSha256", Literal::string(&self.inputs_sha256));
        add("graphSha256", Literal::string(&self.graph_sha256));
        add("complexitySha256", Literal::string(&self.complexity_sha256));
        add("catalogVersion", Literal::string(&self.catalog_version));
        add("redactEmails", Literal::boolean(self.redact_emails));
        out.add(Triple::type_of(b.clone(), OC.iri("Build")));
        out.add(Triple::new(Project::new(project_id, project_id).iri, OC.iri("build"), b.clone()));
        for (ext, n) in &self.not_read {
            let e = Iri::new(format!("{}/not-read/{}", b.as_str(), crate::ontology::iri_segment(ext)));
            out.add(Triple::new(b.clone(), OC.iri("notRead"), e.clone()));
            out.add(Triple::type_of(e.clone(), OC.iri("UnreadExtension")));
            out.add(Triple::new(e.clone(), OC.iri("extension"), Literal::string(ext)));
            out.add(Triple::new(e, OC.iri("fileCount"), Literal::integer(*n as i64)));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> BuildFacts {
        BuildFacts {
            commit: Some("abc123".into()),
            working_tree_dirty: Some(false),
            ontosys_version: "0.19.0".into(),
            ontosys_commit: "def456".into(),
            ontosys_dirty: false,
            languages: vec!["Rust".into(), "C".into()],
            files_read: 12,
            files_parsed: 10,
            files_failed: 1,
            not_read: BTreeMap::from([("md".to_string(), 3), (".h (c++)".to_string(), 2)]),
            c_parse_error_nodes: Some(4),
            inputs_sha256: "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef".into(),
            graph_sha256: "11".into(),
            complexity_sha256: "22".into(),
            catalog_version: "v0".into(),
            redact_emails: true,
        }
    }

    fn lines(t: &TripleSet) -> Vec<String> {
        let mut t = t.clone();
        t.canonicalize();
        t.to_ntriples().lines().map(str::to_string).collect()
    }

    #[test]
    fn the_iri_is_the_projects_and_the_inputs() {
        assert_eq!(facts().iri("my app").as_str(), "https://ontosys.io/id/my%20app/build/0123456789abcdef");
    }

    #[test]
    fn the_project_links_its_build() {
        let nt = lines(&facts().to_triples("p"));
        let link = "<http://example.org/data/project/p> <https://ontosys.io/ns/code#build> <https://ontosys.io/id/p/build/0123456789abcdef> .";
        assert!(nt.iter().any(|l| l == link), "{nt:#?}");
        assert!(nt.iter().any(|l| l.ends_with("<http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://ontosys.io/ns/code#Build> .")));
    }

    #[test]
    fn every_fact_is_stated() {
        let nt = lines(&facts().to_triples("p")).join("\n");
        for (p, o) in [
            ("commit", "\"abc123\""),
            ("workingTreeDirty", "\"false\""),
            ("ontosysVersion", "\"0.19.0\""),
            ("ontosysCommit", "\"def456\""),
            ("ontosysDirty", "\"false\""),
            ("readsLanguage", "\"Rust\""),
            ("readsLanguage", "\"C\""),
            ("filesRead", "\"12\""),
            ("filesParsed", "\"10\""),
            ("filesFailed", "\"1\""),
            ("cParseErrorNodes", "\"4\""),
            ("inputsSha256", "\"0123456789abcdef"),
            ("graphSha256", "\"11\""),
            ("complexitySha256", "\"22\""),
            ("catalogVersion", "\"v0\""),
            ("redactEmails", "\"true\""),
        ] {
            assert!(nt.contains(&format!("<https://ontosys.io/ns/code#{p}> {o}")), "{p} {o}\n{nt}");
        }
    }

    #[test]
    fn each_extension_not_read_is_a_node_of_the_build() {
        let nt = lines(&facts().to_triples("p")).join("\n");
        let b = "https://ontosys.io/id/p/build/0123456789abcdef";
        let md = format!("<{b}/not-read/md>");
        assert!(nt.contains(&format!("<{b}> <https://ontosys.io/ns/code#notRead> {md} .")), "{nt}");
        assert!(nt.contains(&format!("{md} <https://ontosys.io/ns/code#extension> \"md\" .")));
        assert!(nt.contains(&format!("{md} <https://ontosys.io/ns/code#fileCount> \"3\"")));
        assert!(nt.contains(&format!("{md} <http://www.w3.org/1999/02/22-rdf-syntax-ns#type> <https://ontosys.io/ns/code#UnreadExtension> .")));
        assert!(crate::ontology::strict_violations(&nt).is_empty(), "{nt}");
    }

    #[test]
    fn what_is_unknown_is_not_stated() {
        let mut f = facts();
        f.commit = None;
        f.working_tree_dirty = None;
        f.c_parse_error_nodes = None;
        let nt = lines(&f.to_triples("p")).join("\n");
        for p in ["commit", "workingTreeDirty", "cParseErrorNodes"] {
            assert!(!nt.contains(&format!("code#{p}>")), "{p}\n{nt}");
        }
    }

    #[test]
    fn the_same_facts_give_the_same_bytes() {
        assert_eq!(lines(&facts().to_triples("p")), lines(&facts().to_triples("p")));
        let mut other = facts();
        other.inputs_sha256 = "f".repeat(64);
        assert_ne!(other.iri("p"), facts().iri("p"));
    }
}
