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

/// Build the fixture of one language, with extra files, as a repository: in memory, then written to disk as it is
/// built, which gives the same bytes.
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
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).args(["build", "--spill", "--memory-budget", "4096"]).current_dir(&repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    assert!(!repo.join(".ontosys/data/graph.ttl").exists(), "{lang}: the build written to disk ran (it writes no Turtle)");
    assert!(fs::read_to_string(repo.join(".ontosys/data/graph.nt")).unwrap() == nt, "{lang}: the build written to disk gives the same graph");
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

    // where the doc comment itself sits: a group counts for controller-gen when
    // it ends one blank line above it
    let (ds, de) = (format!("{OC}docStartLine"), format!("{OC}docEndLine"));
    assert_eq!((one(&go, thing, &ds), one(&go, thing, &de)), ("6".into(), "6".into()));
    assert_eq!((one(&go, size, &ds), one(&go, size, &de)), ("10".into(), "10".into()));
    let groups = build("go", &[("v1/groups.go", GROUPS_GO)]);
    assert_eq!(one(&groups, "/v1/groups.go/type/Ready", &ds), "5");
    assert_eq!(one(&groups, "/v1/groups.go/type/Failed", &ds), "3", "the group's doc, inherited");
}

/// The one object IRI of `subject predicate <…>`, as the part after `/file/`.
fn link(nt: &str, subject: &str, predicate: &str) -> String {
    let v = links(nt, subject, predicate);
    assert_eq!(v.len(), 1, "{subject} {predicate}: {v:?}");
    v[0].rsplit_once("/file/").map(|(_, f)| f.to_string()).unwrap_or_else(|| v[0].clone())
}

#[test]
fn go_fields_state_their_shape_base_type_and_where_it_is_declared() {
    let go = build("go", &[]);
    let (shape, base, rf, via) = (format!("{OC}typeShape"), format!("{OC}baseType"), format!("{OC}typeRef"), format!("{OC}typeVia"));
    let f = |n: &str| format!("/v1/spec.go/struct/Spec/field/{n}");
    assert_eq!(one(&go, &f("Name"), &base), "string");
    assert!(texts(&go, &f("Name"), &shape).is_empty() && links(&go, &f("Name"), &rf).is_empty());
    assert_eq!((one(&go, &f("Replicas"), &shape), one(&go, &f("Replicas"), &base)), ("pointer".into(), "int32".into()));
    assert_eq!((one(&go, &f("Tags"), &shape), one(&go, &f("Tags"), &base)), ("list".into(), "string".into()));
    // same file
    assert_eq!(one(&go, &f("Mode"), &base), "Mode");
    assert_eq!(link(&go, &f("Mode"), &rf), "v1/spec.go/type/Mode");
    // same package, another file
    assert_eq!(one(&go, &f("Address"), &shape), "pointer");
    assert_eq!(link(&go, &f("Address"), &rf), "v1/common.go/struct/Address");
    assert!(links(&go, &f("Address"), &via).is_empty());
    // a package outside the tree: the import it is written through, no declaration
    assert_eq!(one(&go, &f("Other"), &base), "common.Thing");
    assert_eq!(link(&go, &f("Other"), &via), "v1/spec.go/import/example.com/x/common");
    assert!(links(&go, &f("Other"), &rf).is_empty());
}

const NESTED_MOD: &str = "module example.com/x/api/v2\n\ngo 1.22\n";
const PORTS_GO: &str = "package v2\n\n// Port is a port.\ntype Port struct{}\n\ntype Ports map[string][]*Port\n";
const USES_GO: &str = r#"package v1

import (
	"strings"
	corev2 "example.com/x/api/v2/core/v2"
	"example.com/x/api/v2/core/v2"
	. "example.com/x/api/v2/core/v2"
)

type T struct{}

// Box holds one item.
type Box[T any] struct {
	Item T
}

type Uses struct {
	ByAlias  corev2.Port
	ByName   []*v2.Port
	ByDot    map[string]Port
	Embedded
	Map      v2.Ports
	Plat     Plat
	Text     strings.Builder
}

type Embedded struct{}
"#;

#[test]
fn go_field_types_resolve_through_imports_and_nested_modules() {
    let go = build(
        "go",
        &[
            ("api/go.mod", NESTED_MOD),
            ("api/core/v2/ports.go", PORTS_GO),
            ("v1/uses.go", USES_GO),
            ("v1/plat_linux.go", "//go:build linux\n\npackage v1\n\ntype Plat struct{ fd int }\n"),
            ("v1/plat_windows.go", "//go:build windows\n\npackage v1\n\ntype Plat struct{ h uintptr }\n"),
        ],
    );
    let (shape, base, rf, via) = (format!("{OC}typeShape"), format!("{OC}baseType"), format!("{OC}typeRef"), format!("{OC}typeVia"));
    let f = |n: &str| format!("/v1/uses.go/struct/Uses/field/{n}");
    let port = "api/core/v2/ports.go/struct/Port";
    assert_eq!(link(&go, &f("ByAlias"), &rf), port);
    assert_eq!(link(&go, &f("ByAlias"), &via), "v1/uses.go/import/example.com/x/api/v2/core/v2");
    assert_eq!((one(&go, &f("ByName"), &shape), one(&go, &f("ByName"), &base)), ("list pointer".into(), "v2.Port".into()));
    assert_eq!(link(&go, &f("ByName"), &rf), port, "the package's own name");
    assert_eq!((one(&go, &f("ByDot"), &shape), one(&go, &f("ByDot"), &base)), ("map".into(), "Port".into()));
    assert_eq!(link(&go, &f("ByDot"), &rf), port, "a dot import");
    assert_eq!(link(&go, &f("Embedded"), &rf), "v1/uses.go/struct/Embedded");
    assert_eq!(link(&go, &f("Map"), &rf), "api/core/v2/ports.go/type/Ports");
    // the import the qualifier names, not just any import of the file
    assert_eq!(link(&go, &f("Text"), &via), "v1/uses.go/import/strings");
    assert!(links(&go, &f("Text"), &rf).is_empty(), "strings is not in the tree");
    // one declaration per build constraint: which one is the build's choice
    assert!(links(&go, &f("Plat"), &rf).is_empty(), "two files declare Plat");
    // a type parameter is not the package's type of the same name
    let item = "/v1/uses.go/struct/Box/field/Item";
    assert_eq!(one(&go, item, &base), "T");
    assert!(links(&go, item, &rf).is_empty(), "T is Box's type parameter");

    // each Go file names the go.mod that governs it
    let module = format!("{OC}inModule");
    assert_eq!(link(&go, "/file/v1/uses.go", &module), "go.mod");
    assert_eq!(link(&go, "/file/api/core/v2/ports.go", &module), "api/go.mod");
    assert_eq!(one(&go, "/file/api/go.mod", &format!("{OC}modulePath")), "example.com/x/api/v2");
    assert_eq!(one(&go, "/file/go.mod", &format!("{OC}modulePath")), "example.com/x");
}

#[test]
fn python_class_attributes_are_members_with_shape_and_type_links() {
    let py = build("py", &[]);
    let (shape, base, rf, via, init) =
        (format!("{OC}typeShape"), format!("{OC}baseType"), format!("{OC}typeRef"), format!("{OC}typeVia"), format!("{OC}initializer"));
    let ann = format!("{CODE}typeAnnotation");
    let f = |n: &str| format!("/spec.py/struct/Spec/field/{n}");
    assert_eq!(one(&py, &f("name"), &ann), "str");
    assert_eq!(one(&py, &f("name"), &base), "str");
    assert_eq!(one(&py, &f("name"), &init), "Field(..., min_length=1, description=\"The name of the thing.\")");
    assert_eq!(one(&py, &f("name"), &format!("{CODE}startLine")), "8");
    assert_eq!((one(&py, &f("replicas"), &shape), one(&py, &f("replicas"), &base)), ("optional".into(), "int".into()));
    assert_eq!((one(&py, &f("tags"), &shape), one(&py, &f("tags"), &base)), ("list".into(), "str".into()));
    assert_eq!(one(&py, &f("tags"), &init), "[]");
    // an inline Literal names no type
    assert_eq!(one(&py, &f("mode"), &ann), "Literal[\"a\", \"b\"]");
    assert!(texts(&py, &f("mode"), &base).is_empty() && texts(&py, &f("mode"), &shape).is_empty());
    // through the import alias to the class in the other file
    assert_eq!((one(&py, &f("address"), &shape), one(&py, &f("address"), &base)), ("optional".into(), "Addr".into()));
    assert_eq!(link(&py, &f("address"), &via), "spec.py/import/.common.Address");
    assert_eq!(link(&py, &f("address"), &rf), "common.py/struct/Address");
    // the other file's class has its member too
    assert_eq!(one(&py, "/common.py/struct/Address/field/street", &ann), "str");
}

const MODEL_TS: &str = r#"interface Owner {
  name: string;
}

export class Model {
  /** Its id. */
  @Column() id: number = 0;
  readonly tags?: Set<string>;
  private owner: Owner | undefined;
  handler = () => 1;
  static count: Record<string, Owner[]> = {};
}

export class Later {
  constructor() { this.x = 1; }
  x: number;
}

interface T { t: number }
class Box<T> { item: T; }
"#;

#[test]
fn typescript_interface_members_and_class_fields() {
    let ts = build("ts", &[("model.ts", MODEL_TS)]);
    let (shape, base, rf, opt) = (format!("{OC}typeShape"), format!("{OC}baseType"), format!("{OC}typeRef"), format!("{OC}isOptional"));
    let (ann, doc, attr) = (format!("{CODE}typeAnnotation"), format!("{CODE}documentation"), format!("{CODE}hasAttribute"));
    let f = |n: &str| format!("/spec.ts/trait/Spec/field/{n}");
    assert_eq!(one(&ts, &f("name"), &ann), "string");
    assert_eq!(one(&ts, &f("name"), &doc), "The name of the thing. @minLength 1");
    assert_eq!(one(&ts, &f("name"), &base), "string");
    assert_eq!(one(&ts, &f("replicas"), &opt), "true");
    assert_eq!(one(&ts, &f("replicas"), &ann), "number");
    assert!(texts(&ts, &f("name"), &opt).is_empty(), "name is required");
    assert_eq!((one(&ts, &f("tags"), &shape), one(&ts, &f("tags"), &base)), ("list".into(), "string".into()));
    assert_eq!(link(&ts, &f("mode"), &rf), "spec.ts/type/Mode");
    assert_eq!(one(&ts, &f("name"), &format!("{CODE}startLine")), "6");

    let m = |n: &str| format!("/model.ts/struct/Model/field/{n}");
    assert_eq!(one(&ts, &m("id"), &ann), "number");
    assert_eq!(one(&ts, &m("id"), &format!("{OC}initializer")), "0");
    assert_eq!(one(&ts, &m("id"), &doc), "Its id.");
    assert!(texts(&ts, &m("id"), &attr).contains(&"@Column()".to_string()));
    assert_eq!(one(&ts, &m("tags"), &opt), "true");
    assert!(texts(&ts, &m("tags"), &attr).contains(&"readonly".to_string()));
    assert_eq!((one(&ts, &m("tags"), &shape), one(&ts, &m("tags"), &base)), ("list".into(), "string".into()));
    assert_eq!((one(&ts, &m("owner"), &shape), one(&ts, &m("owner"), &base)), ("optional".into(), "Owner".into()));
    assert_eq!(link(&ts, &m("owner"), &rf), "model.ts/trait/Owner");
    assert_eq!(one(&ts, &m("owner"), &format!("{CODE}visibility")), "private");
    assert_eq!((one(&ts, &m("count"), &shape), one(&ts, &m("count"), &base)), ("map list".into(), "Owner".into()));
    assert!(texts(&ts, &m("count"), &attr).contains(&"static".to_string()));
    // a field declared after the constructor that assigns it is one member: the declaration
    let x = "/model.ts/struct/Later/field/x";
    assert_eq!(one(&ts, x, &format!("{CODE}startLine")), "16");
    assert_eq!(one(&ts, x, &ann), "number");
    // a class's type parameter is not the interface of the same name
    assert_eq!(one(&ts, "/model.ts/struct/Box/field/item", &base), "T");
    assert!(links(&ts, "/model.ts/struct/Box/field/item", &rf).is_empty());
    // a field that holds a function is the function, not a member
    assert!(texts(&ts, &m("handler"), &ann).is_empty() && links(&ts, "/model.ts/struct/Model", &format!("http://codeontology.org/ontology/hasField")).iter().all(|l| !l.ends_with("/handler")));
}

const WIDGET_JS: &str = r#"class Widget {
  size = 3;
  #secret = "x";
  constructor(a) {
    this.a = a;
    this.b.c = 1;
  }
  method() {
    this.late = 2;
  }
}
"#;

#[test]
fn javascript_class_fields_and_constructor_assignments_are_members() {
    let js = build("js", &[("widget.js", WIDGET_JS)]);
    let init = format!("{OC}initializer");
    let w = |n: &str| format!("/widget.js/struct/Widget/field/{n}");
    assert_eq!(one(&js, &w("size"), &init), "3");
    // `#` is percent-encoded in an IRI
    assert_eq!(one(&js, &w("%23secret"), &format!("{CODE}visibility")), "private");
    assert_eq!(one(&js, &w("a"), &init), "a");
    let fields = links(&js, "/widget.js/struct/Widget", "http://codeontology.org/ontology/hasField");
    assert!(!fields.iter().any(|l| l.ends_with("/b") || l.ends_with("/late")), "{fields:?}");
    // the fixture's constructor assignment, typed by its JSDoc @type
    let s = "/spec.js/struct/Spec/field/name";
    assert_eq!(one(&js, s, &init), "name");
    assert_eq!(one(&js, s, &format!("{CODE}typeAnnotation")), "string");
    assert_eq!(one(&js, s, &format!("{CODE}documentation")), "The name of the thing. @type {string}");
}

/// The import nodes of `file` (by its suffix) as (importPath, importedName, alias).
fn imports_of(nt: &str, file: &str) -> Vec<(String, String, String)> {
    let mut out: Vec<(String, String, String)> = links(nt, &format!("/file/{file}"), &format!("{CODE}hasImport"))
        .into_iter()
        .map(|iri| {
            let s = iri.rsplit_once("/file/").map(|(_, r)| r.to_string()).unwrap_or(iri);
            let get = |p: &str| texts(nt, &s, p).into_iter().next().unwrap_or_default();
            (get(&format!("{CODE}importPath")), get(&format!("{OC}importedName")), get(&format!("{CODE}importAlias")))
        })
        .collect();
    out.sort();
    out
}

#[test]
fn every_imported_name_is_its_own_import_node() {
    let ts = build("ts", &[("multi.ts", "import Def, { A, B as C } from \"./m\";\nimport * as ns from \"./n\";\n")]);
    let t = |a: &str, b: &str, c: &str| (a.to_string(), b.to_string(), c.to_string());
    assert_eq!(imports_of(&ts, "spec.ts"), vec![t("./common", "Address", "Addr")]);
    assert_eq!(
        imports_of(&ts, "multi.ts"),
        vec![t("./m", "A", ""), t("./m", "B", "C"), t("./m", "default", "Def"), t("./n", "", "ns")]
    );
    let js = build("js", &[]);
    assert_eq!(imports_of(&js, "spec.js"), vec![t("./common", "Address", "Addr")]);
    let py = build("py", &[]);
    assert!(imports_of(&py, "spec.py").contains(&t(".common.Address", "Address", "Addr")));
    let rs = build("rs", &[]);
    assert!(imports_of(&rs, "src/spec.rs").contains(&t("crate::common::Address", "Address", "Addr")));
}

#[test]
fn typescript_member_types_resolve_through_imports() {
    let ts = build(
        "ts",
        &[
            ("kinds.ts", "export type Kind = \"x\" | \"y\";\nexport enum Level { Low, High }\n"),
            ("again.ts", "export { Kind as Sort } from \"./kinds\";\n"),
            ("uses.ts", "import { Kind, Level } from \"./kinds\";\nimport { Sort } from \"./again\";\nexport interface Uses {\n  kind: Kind;\n  level?: Level;\n  sort: Sort;\n}\n"),
        ],
    );
    // a type alias and an enum of another file, and an alias re-exported under another name
    let u = |n: &str| format!("/uses.ts/trait/Uses/field/{n}");
    assert_eq!(link(&ts, &u("kind"), &format!("{OC}typeRef")), "kinds.ts/type/Kind");
    assert_eq!(link(&ts, &u("level"), &format!("{OC}typeRef")), "kinds.ts/enum/Level");
    assert_eq!(link(&ts, &u("sort"), &format!("{OC}typeRef")), "kinds.ts/type/Kind");
    let f = "/spec.ts/trait/Spec/field/address";
    assert_eq!(one(&ts, f, &format!("{OC}isOptional")), "true");
    assert_eq!(one(&ts, f, &format!("{OC}baseType")), "Addr");
    assert_eq!(link(&ts, f, &format!("{OC}typeRef")), "common.ts/trait/Address");
    let via = link(&ts, f, &format!("{OC}typeVia"));
    assert!(via.starts_with("spec.ts/import/"), "{via}");
}

const HOLDER_RS: &str = r#"use std::collections::HashMap;

pub struct Inner;
pub struct Leaf;

pub struct Holder<T> {
    pub item: T,
    pub boxed: Box<Inner>,
    pub map: HashMap<String, Vec<Inner>>,
    pub maybe: Option<Box<Inner>>,
}

pub mod inner {
    pub struct Leaf;
    pub struct Tree {
        pub leaf: Leaf,
    }
}

#[cfg(feature = "a")]
pub type Clock = u8;
#[cfg(not(feature = "a"))]
pub type Clock = ();
pub struct UsesClock {
    pub c: Clock,
}

pub mod pl {
    pub struct Condvar;
}
#[cfg(feature = "pl")]
use self::pl::Condvar;
#[cfg(not(feature = "pl"))]
use std::sync::Condvar;
pub struct Waits {
    pub cv: Condvar,
    pub direct: pl::Condvar,
}
"#;

#[test]
fn rust_fields_state_their_shape_and_link_through_uses_and_modules() {
    let rs = build("rs", &[("src/holder.rs", HOLDER_RS)]);
    let (shape, base, rf, via) = (format!("{OC}typeShape"), format!("{OC}baseType"), format!("{OC}typeRef"), format!("{OC}typeVia"));
    let f = |n: &str| format!("/src/spec.rs/struct/Spec/field/{n}");
    assert_eq!(one(&rs, &f("name"), &base), "String");
    assert!(links(&rs, &f("name"), &rf).is_empty(), "String is std's");
    assert_eq!((one(&rs, &f("replicas"), &shape), one(&rs, &f("replicas"), &base)), ("optional".into(), "u32".into()));
    assert_eq!((one(&rs, &f("tags"), &shape), one(&rs, &f("tags"), &base)), ("list".into(), "String".into()));
    assert_eq!(link(&rs, &f("mode"), &rf), "src/spec.rs/enum/Mode");
    assert_eq!((one(&rs, &f("address"), &shape), one(&rs, &f("address"), &base)), ("optional".into(), "Addr".into()));
    assert_eq!(link(&rs, &f("address"), &rf), "src/common.rs/struct/Address");
    assert!(link(&rs, &f("address"), &via).starts_with("src/spec.rs/import/"));

    let h = |n: &str| format!("/src/holder.rs/struct/Holder/field/{n}");
    assert_eq!(one(&rs, &h("item"), &base), "T");
    assert!(links(&rs, &h("item"), &rf).is_empty(), "a type parameter");
    assert_eq!((one(&rs, &h("boxed"), &shape), link(&rs, &h("boxed"), &rf)), ("pointer".into(), "src/holder.rs/struct/Inner".into()));
    assert_eq!((one(&rs, &h("map"), &shape), link(&rs, &h("map"), &rf)), ("map list".into(), "src/holder.rs/struct/Inner".into()));
    assert_eq!(one(&rs, &h("maybe"), &shape), "optional pointer");
    // in an inline module, its own Leaf, not the file's
    let leaf = links(&rs, "/src/holder.rs/struct/Tree/field/leaf", &rf);
    assert_eq!(leaf.len(), 1, "{leaf:?}");
    assert!(leaf[0].contains("/src/holder.rs/") && leaf[0].ends_with("Leaf~inner"), "{leaf:?}");
    // two declarations under cfg are two nodes, and a name they both answer to links to neither
    assert!(links(&rs, "/src/holder.rs/struct/UsesClock/field/c", &rf).is_empty());
    assert_eq!(texts(&rs, "/src/holder.rs/type/Clock", &format!("{CODE}startLine")).len(), 1, "not merged");
    // a cfg choice between the repository's type and an outside one links to neither
    assert!(links(&rs, "/src/holder.rs/struct/Waits/field/cv", &rf).is_empty());
    assert!(link(&rs, "/src/holder.rs/struct/Waits/field/direct", &rf).ends_with("/struct/Condvar"));
}

#[test]
fn jsdoc_typedefs_are_types_with_their_properties_as_members() {
    let js = build("js", &[]);
    let (ann, opt, init, doc) = (format!("{CODE}typeAnnotation"), format!("{OC}isOptional"), format!("{OC}initializer"), format!("{CODE}documentation"));
    let p = |n: &str| format!("/spec.js/type/Spec/field/{n}");
    assert_eq!(one(&js, &p("name"), &ann), "string");
    assert_eq!(one(&js, &p("name"), &doc), "The name of the thing.");
    assert_eq!(one(&js, &p("replicas"), &ann), "number");
    assert_eq!(one(&js, &p("replicas"), &opt), "true");
    assert_eq!(one(&js, &p("replicas"), &init), "1");
    assert_eq!(one(&js, &p("replicas"), &format!("{CODE}startLine")), "5");
    assert_eq!(one(&js, &p("tags"), &format!("{OC}typeShape")), "list");
    assert_eq!(one(&js, &p("address"), &opt), "true");
    // the typedef of another file, reached through the require's destructuring
    assert_eq!(link(&js, &p("address"), &format!("{OC}typeRef")), "common.js/type/Address");
    assert!(link(&js, &p("address"), &format!("{OC}typeVia")).starts_with("spec.js/import/"));
    assert_eq!(one(&js, "/common.js/type/Address/field/street", &doc), "The street.");
    assert_eq!(one(&js, "/common.js/type/Address", &format!("{CODE}aliasedType")), "Object");
}

const DOC_GO: &str = r#"// Copyright the authors.
// Licensed under the Apache License.

// +groupName=acme.example.com

// Package v1 is the API.
package v1
"#;

#[test]
fn a_go_package_clause_keeps_the_comment_groups_above_it() {
    let go = build("go", &[("v1/doc.go", DOC_GO)]);
    let m = "/v1/doc.go/module/v1";
    assert_eq!(one(&go, m, &format!("{CODE}documentation")), "Package v1 is the API.");
    assert_eq!((one(&go, m, &format!("{OC}docStartLine")), one(&go, m, &format!("{OC}docEndLine"))), ("6".into(), "6".into()));
    let above = links(&go, m, &format!("{OC}precededBy"));
    assert_eq!(above.len(), 2, "{above:?}");
    let nearest = above.iter().find(|c| c.ends_with("/comment/1")).unwrap().rsplit_once("/file/").unwrap().1.to_string();
    assert_eq!(one(&go, &nearest, &format!("{OC}text")), "+groupName=acme.example.com");
    assert_eq!(one(&go, &nearest, &format!("{CODE}endLine")), "4");
}

#[test]
fn a_go_interface_states_its_declared_type() {
    let go = build("go", &[("v1/reader.go", "package v1\n\ntype Reader interface {\n\tRead(p []byte) (n int, err error)\n}\n")]);
    let t = one(&go, "/v1/reader.go/trait/Reader", &format!("{CODE}aliasedType"));
    assert_eq!(t.split_whitespace().collect::<String>(), "interface{Read(p[]byte)(nint,errerror)}");
}

#[test]
fn a_go_interface_type_is_written_in_one_line_form_without_comments() {
    let src = "package v1\n\n// Pkg is a package.\ntype Pkg interface { //nolint:interfacebloat // a note\n\truntime.Object\n\t// GetDeps gets the dependencies.\n\t// goverter:ignore X\n\tGetDeps() []Dependency\n\tSet(\n\t\ta int, // first\n\t\tb ...string,\n\t) error\n\n\tEmpty()\n\tGet(key string) /* nil when absent */ *Thing\n}\n\ntype Any interface{}\n";
    let go = build("go", &[("v1/pkg.go", src)]);
    assert_eq!(
        one(&go, "/v1/pkg.go/trait/Pkg", &format!("{CODE}aliasedType")),
        "interface{runtime.Object; GetDeps() []Dependency; Set(a int, b ...string) error; Empty(); Get(key string) *Thing}"
    );
    assert_eq!(one(&go, "/v1/pkg.go/trait/Any", &format!("{CODE}aliasedType")), "interface{}");
}

#[test]
fn a_go_struct_type_written_in_place_is_in_one_line_form() {
    let src = "package v1\n\ntype R struct {\n\tSpec struct {\n\t\tControllerClass string `json:\"controller\"`\n\t\t// B and C are counts.\n\t\tB, C int\n\t} `json:\"spec\"`\n\tDone chan struct{}\n}\n\ntype Handlers = map[string]interface {\n\tServe()\n\tClose()\n}\n";
    let go = build("go", &[("v1/r.go", src)]);
    let ty = |field: &str| one(&go, &format!("/v1/r.go/struct/R/field/{field}"), &format!("{CODE}typeAnnotation"));
    assert_eq!(ty("Spec"), "struct{ControllerClass string `json:\"controller\"`; B, C int}");
    assert_eq!(ty("Done"), "chan struct{}");
    assert_eq!(
        one(&go, "/v1/r.go/type/Handlers", &format!("{CODE}aliasedType")),
        "map[string]interface{Serve(); Close()}"
    );
}
