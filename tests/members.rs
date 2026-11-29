//! How the graph presents record types: every named type with its doc comment
//! as written, members with their place in the file, and the raw text a value
//! is initialized with. Fixtures: tests/fixtures/members/<language>.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

const CODE: &str = "http://example.org/code/";
const OC: &str = "https://ontosys.io/ns/code#";

fn copy_dir(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for e in fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()));
        } else {
            fs::copy(&p, to.join(e.file_name())).unwrap();
        }
    }
}

/// Build the fixture of one language, with extra files, as a repository.
fn build(lang: &str, extra: &[(&str, &str)]) -> String {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let root = std::env::temp_dir().join(format!("ontosys-members-{lang}-{}-{n}", std::process::id()));
    let _ = fs::remove_dir_all(&root);
    let repo: PathBuf = root.join("repo");
    copy_dir(&Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/members").join(lang), &repo);
    for (name, text) in extra {
        let p = repo.join(name);
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }
    let git = |args: &[&str]| assert!(Command::new("git").args(args).current_dir(&repo).output().unwrap().status.success());
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["-c", "user.name=t", "-c", "user.email=t@localhost", "commit", "-qm", "c"]);
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("init").current_dir(&repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    let nt = fs::read_to_string(repo.join(".ontosys/data/graph.nt")).unwrap();
    let _ = fs::remove_dir_all(&root);
    nt
}

/// The lexical forms of `subject predicate "…"`, for the subject whose IRI ends with `subject`.
fn texts(nt: &str, subject: &str, predicate: &str) -> Vec<String> {
    let p = format!(" <{predicate}> ");
    nt.lines()
        .filter(|l| l.split(' ').next().is_some_and(|s| s.ends_with(&format!("{subject}>"))) && l.contains(&p))
        .filter_map(|l| {
            let o = l.split_once(&p)?.1.trim_end_matches(" .");
            let end = o.rfind('"')?;
            let mut out = String::new();
            let mut cs = o[1..end].chars();
            while let Some(c) = cs.next() {
                if c == '\\' {
                    match cs.next() {
                        Some('n') => out.push('\n'),
                        Some('t') => out.push('\t'),
                        Some('r') => out.push('\r'),
                        Some(x) => out.push(x),
                        None => {}
                    }
                } else {
                    out.push(c);
                }
            }
            Some(out)
        })
        .collect()
}

fn one(nt: &str, subject: &str, predicate: &str) -> String {
    let v = texts(nt, subject, predicate);
    assert_eq!(v.len(), 1, "{subject} {predicate}: {v:?}");
    v[0].clone()
}

#[test]
fn every_named_type_keeps_its_doc_comment_as_written() {
    let go = build("go", &[]);
    assert_eq!(
        one(&go, "/v1/spec.go/type/Mode", &format!("{CODE}documentation")),
        "Mode is a mode.\n+kubebuilder:validation:Enum=a;b"
    );
    let rs = build("rs", &[("src/alias.rs", "/// A count of things.\npub type Count = u32;\n")]);
    assert_eq!(one(&rs, "/src/alias.rs/type/Count", &format!("{CODE}documentation")), "A count of things.");
    let ts = build("ts", &[("alias.ts", "/** The kinds there are. */\nexport type Kind = \"x\" | \"y\";\n")]);
    assert_eq!(one(&ts, "/alias.ts/type/Kind", &format!("{CODE}documentation")), "The kinds there are.");
}

#[test]
fn members_have_their_place_in_the_file() {
    let go = build("go", &[]);
    let f = "/v1/spec.go/struct/Spec/field/Replicas";
    assert_eq!(one(&go, f, &format!("{CODE}filePath")), "v1/spec.go");
    assert_eq!(one(&go, f, &format!("{CODE}startLine")), "17");
    assert_eq!(one(&go, f, &format!("{CODE}endLine")), "17");
    let rs = build("rs", &[]);
    let f = "/src/spec.rs/struct/Spec/field/replicas";
    assert_eq!(one(&rs, f, &format!("{CODE}filePath")), "src/spec.rs");
    assert_eq!(one(&rs, f, &format!("{CODE}startLine")), "12");
}

const REGISTER_GO: &str = r#"package v1

import "k8s.io/apimachinery/pkg/runtime/schema"

// GroupName is the API group.
const GroupName = "example.com"

// SchemeGroupVersion is the group and version.
var SchemeGroupVersion = schema.GroupVersion{Group: GroupName, Version: "v1"}

const (
	First, Second = 1, 2
)
"#;

#[test]
fn package_level_values_keep_their_initializer_as_written() {
    let init = format!("{OC}initializer");
    let go = build("go", &[("v1/register.go", REGISTER_GO)]);
    assert_eq!(one(&go, "/v1/register.go/const/GroupName", &init), "\"example.com\"");
    assert_eq!(
        one(&go, "/v1/register.go/const/SchemeGroupVersion", &init),
        "schema.GroupVersion{Group: GroupName, Version: \"v1\"}"
    );
    assert_eq!(one(&go, "/v1/register.go/const/Second", &init), "2");

    let py = build("py", &[("consts.py", "LIMITS = {\n    \"a\": 1,\n}\n")]);
    assert_eq!(one(&py, "/consts.py/const/LIMITS", &init), "{\n    \"a\": 1,\n}");

    let ts = build("ts", &[("consts.ts", "export const Limits = {\n  a: 1,\n};\n")]);
    assert_eq!(one(&ts, "/consts.ts/const/Limits", &init), "{\n  a: 1,\n}", "raw, not one line");

    let rs = build("rs", &[("src/consts.rs", "pub const MAX: u32 = 10;\n")]);
    assert_eq!(one(&rs, "/src/consts.rs/const/MAX", &init), "10");
}

#[test]
fn a_long_initializer_is_cut_and_says_so() {
    let big = format!("BIG = [{}]\n", "1, ".repeat(2000));
    let py = build("py", &[("big.py", &big)]);
    let init = one(&py, "/big.py/const/BIG", &format!("{OC}initializer"));
    assert!(init.len() <= 4096 && init.starts_with("[1, 1, "), "{}", init.len());
    assert_eq!(one(&py, "/big.py/const/BIG", &format!("{OC}initializerTruncated")), "true");
}

/// IRIs of the objects of `subject predicate <…>`.
fn links(nt: &str, subject: &str, predicate: &str) -> Vec<String> {
    let p = format!(" <{predicate}> <");
    nt.lines()
        .filter(|l| l.split(' ').next().is_some_and(|s| s.ends_with(&format!("{subject}>"))) && l.contains(&p))
        .filter_map(|l| Some(l.split_once(&p)?.1.trim_end_matches(" .").trim_end_matches('>').to_string()))
        .collect()
}

const GROUPS_GO: &str = r#"package v1

// Phases of a thing.
type (
	// Ready is ready.
	Ready string
	Failed string
)

// Defaults for a thing.
const (
	A = 1
	// B is two.
	B = 2
)
"#;

#[test]
fn a_go_spec_without_a_doc_takes_its_groups_doc() {
    let go = build("go", &[("v1/groups.go", GROUPS_GO)]);
    let doc = format!("{CODE}documentation");
    assert_eq!(one(&go, "/v1/groups.go/type/Ready", &doc), "Ready is ready.");
    assert_eq!(one(&go, "/v1/groups.go/type/Failed", &doc), "Phases of a thing.");
    assert_eq!(one(&go, "/v1/groups.go/const/A", &doc), "Defaults for a thing.");
    assert_eq!(one(&go, "/v1/groups.go/const/B", &doc), "B is two.");
}

#[test]
fn a_go_import_alias_is_kept_as_written() {
    let src = "package v1\n\nimport (\n\t. \"example.com/x/dot\"\n\t_ \"example.com/x/blank\"\n)\n";
    let go = build("go", &[("v1/dots.go", src)]);
    let alias = format!("{CODE}importAlias");
    assert_eq!(one(&go, "/v1/dots.go/import/example.com/x/dot", &alias), ".");
    assert_eq!(one(&go, "/v1/dots.go/import/example.com/x/blank", &alias), "_");
}

#[test]
fn go_files_say_whether_they_are_tests_or_generated() {
    let go = build(
        "go",
        &[
            ("v1/spec_test.go", "package v1\n\nimport \"testing\"\n\nfunc TestSpec(t *testing.T) {}\n"),
            ("v1/zz_generated.deepcopy.go", "//go:build !ignore\n\n// Code generated by controller-gen. DO NOT EDIT.\n\npackage v1\n"),
        ],
    );
    assert_eq!(one(&go, "/file/v1/spec_test.go", &format!("{OC}isTest")), "true");
    assert_eq!(one(&go, "/file/v1/zz_generated.deepcopy.go", &format!("{OC}isGenerated")), "true");
    assert!(texts(&go, "/file/v1/spec.go", &format!("{OC}isTest")).is_empty());
    assert!(texts(&go, "/file/v1/spec.go", &format!("{OC}isGenerated")).is_empty());
}

const ROOT_GO: &str = r#"package v1

// +genclient
// +kubebuilder:object:root=true

// Thing is a thing.
type Thing struct {
	// +kubebuilder:validation:Optional

	// Size is its size.
	Size int `json:"size"`
}
"#;

#[test]
fn comment_groups_above_a_go_doc_are_kept_with_their_lines() {
    let go = build("go", &[("v1/root.go", ROOT_GO)]);
    let doc = format!("{CODE}documentation");
    let thing = "/v1/root.go/struct/Thing";
    assert_eq!(one(&go, thing, &doc), "Thing is a thing.");
    let above = links(&go, thing, &format!("{OC}precededBy"));
    assert_eq!(above.len(), 1, "{above:?}");
    let c = above[0].rsplit_once("/file/").unwrap().1.to_string();
    assert_eq!(one(&go, &c, &format!("{OC}text")), "+genclient\n+kubebuilder:object:root=true");
    assert_eq!(one(&go, &c, &format!("{CODE}startLine")), "3");
    assert_eq!(one(&go, &c, &format!("{CODE}endLine")), "4");

    let size = "/v1/root.go/struct/Thing/field/Size";
    assert_eq!(one(&go, size, &doc), "Size is its size.");
    let above = links(&go, size, &format!("{OC}precededBy"));
    assert_eq!(above.len(), 1, "{above:?}");
    let c = above[0].rsplit_once("/file/").unwrap().1.to_string();
    assert_eq!(one(&go, &c, &format!("{OC}text")), "+kubebuilder:validation:Optional");
    assert_eq!(one(&go, &c, &format!("{CODE}endLine")), "8");
}
