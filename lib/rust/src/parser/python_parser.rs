//! # Python Parser
//!
//! A tree-sitter reading of Python source: classes, functions and methods with
//! their real spans, docstrings, decorators and parameters, every import, and
//! the names a module binds at its top level.
//!
//! Names and kinds are those the line-based reader this replaced produced, so
//! an entity keeps its IRI: a class is a `Struct`, a `def` anywhere (a method, a
//! nested function) is a `Function` named for itself, an import anywhere is a
//! `Use`, and a top-level `NAME = …` is a `Constant` or, when the name is not
//! upper case, a `Variable`.

use super::ast_node::*;
use crate::pipeline::PipelineError;
use std::path::Path;
use tree_sitter::{Node, Parser};

/// Parser for Python source code
pub struct PythonParser {
    _marker: (),
}

impl PythonParser {
    pub fn new() -> Result<Self, PipelineError> {
        Ok(Self { _marker: () })
    }

    pub fn parse_file(&self, path: &Path, source: &str) -> Result<Vec<AstNode>, PipelineError> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_python::LANGUAGE.into())
            .map_err(|e| PipelineError::ParseError(format!("Python grammar: {e}")))?;
        let tree = parser
            .parse(source, None)
            .ok_or_else(|| PipelineError::ParseError(format!("Python parse failed: {}", path.display())))?;
        let mut file = PyFile { src: source.as_bytes(), path, out: Vec::new() };
        let root = tree.root_node();
        // The module's docstring is the file's doc.
        if let Some((stmt, text)) = file.docstring_at(root) {
            let location = Some(file.loc(stmt));
            file.out.push(AstNode::FileDoc(FileDocNode { text, location }));
        }
        // Module-level names are the direct children of the module.
        let mut c = root.walk();
        for stmt in root.named_children(&mut c) {
            file.module_binding(stmt);
        }
        file.walk(root);
        Ok(file.out)
    }
}

struct PyFile<'a> {
    src: &'a [u8],
    path: &'a Path,
    out: Vec<AstNode>,
}

fn is_upper(name: &str) -> bool {
    name.chars().any(|c| c.is_uppercase()) && !name.chars().any(|c| c.is_lowercase())
}

impl<'a> PyFile<'a> {
    fn text(&self, n: Node) -> &'a str {
        n.utf8_text(self.src).unwrap_or("")
    }

    fn loc(&self, n: Node) -> SourceLocation {
        let s = n.start_position();
        let e = last_statement_end(n);
        SourceLocation::new(self.path, s.row + 1, s.column, e.row + 1, e.column)
    }

    /// Visit every node once, in source order: definitions and imports are
    /// found wherever they are (inside a class, a function, an `if`).
    fn walk(&mut self, n: Node<'a>) {
        let mut c = n.walk();
        for child in n.named_children(&mut c) {
            match child.kind() {
                "function_definition" => self.function(child, &[]),
                "class_definition" => self.class(child, &[]),
                "decorated_definition" => {
                    let decorators = self.decorators(child);
                    match child.child_by_field_name("definition") {
                        Some(d) if d.kind() == "function_definition" => self.function(d, &decorators),
                        Some(d) if d.kind() == "class_definition" => self.class(d, &decorators),
                        _ => {}
                    }
                    // The definition's own body is walked by `function`/`class`.
                    continue;
                }
                "import_statement" => self.import(child),
                "import_from_statement" | "future_import_statement" => self.import_from(child),
                _ => {}
            }
            // A function's or class's body is walked by its own handler; any
            // other statement is searched for definitions and imports.
            if !matches!(child.kind(), "function_definition" | "class_definition") {
                self.walk(child);
            }
        }
    }

    fn decorators(&self, decorated: Node<'a>) -> Vec<String> {
        let mut c = decorated.walk();
        decorated
            .named_children(&mut c)
            .filter(|d| d.kind() == "decorator")
            .map(|d| self.text(d).trim().to_string())
            .collect()
    }

    /// The docstring of a function, class or module body: its first statement,
    /// when that is a str literal, cleaned as `inspect.cleandoc` does.
    fn docstring(&self, body: Node<'a>) -> Option<String> {
        self.docstring_at(body).map(|(_, doc)| doc)
    }

    /// The docstring of a body and the statement that holds it, by Python's
    /// rule (`ast.get_docstring`): the first statement, comments skipped, when
    /// it is a str literal alone. Adjacent literals are one string, and
    /// parentheses make no node in Python's tree. An f-string or a bytes
    /// literal, alone or in a concatenation, is no docstring.
    fn docstring_at(&self, body: Node<'a>) -> Option<(Node<'a>, String)> {
        let first = code_children(body).into_iter().next()?;
        self.docstring_of(first).map(|doc| (first, doc))
    }

    /// A statement's docstring, when it is one: a str literal alone, cleaned.
    fn docstring_of(&self, first: Node<'a>) -> Option<String> {
        if first.kind() != "expression_statement" {
            return None;
        }
        let [mut value] = code_children(first)[..] else { return None };
        // A top-level comma makes the statement a tuple: `"""Doc.""",`.
        if first.children(&mut first.walk()).any(|k| k.kind() == ",") {
            return None;
        }
        while value.kind() == "parenthesized_expression" {
            let [inner] = code_children(value)[..] else { return None };
            value = inner;
        }
        let parts = match value.kind() {
            "string" => vec![value],
            "concatenated_string" => code_children(value),
            _ => return None,
        };
        let mut raw = String::new();
        for part in parts {
            raw.push_str(self.str_text(part)?);
        }
        let doc = clean_doc(&raw);
        (!doc.is_empty()).then_some(doc)
    }

    /// The text between a str literal's quotes as written (escape sequences
    /// stay as they are in the source), or none for any other string: only no
    /// prefix, `r` and `u` make a str with no interpolation.
    fn str_text(&self, string: Node<'a>) -> Option<&'a str> {
        let mut c = string.walk();
        let parts: Vec<Node> = string.children(&mut c).collect();
        let open = parts.iter().find(|p| p.kind() == "string_start")?;
        let prefix = self.text(*open).trim_end_matches(['"', '\'']).to_ascii_lowercase();
        if !matches!(prefix.as_str(), "" | "r" | "u") {
            return None;
        }
        let end = parts.iter().rev().find(|p| p.kind() == "string_end")?.start_byte();
        std::str::from_utf8(self.src.get(open.end_byte()..end)?).ok()
    }

    fn class(&mut self, n: Node<'a>, decorators: &[String]) {
        let Some(name) = n.child_by_field_name("name") else { return };
        let name = self.text(name).to_string();
        // Bases, as the graph has always carried them: one entry per positional
        // base; a keyword (`metaclass=M`) is not a base.
        let mut generics = Vec::new();
        if let Some(args) = n.child_by_field_name("superclasses") {
            let mut c = args.walk();
            for base in args.named_children(&mut c) {
                if matches!(base.kind(), "keyword_argument" | "comment") {
                    continue;
                }
                generics.push(GenericParam {
                    name: self.text(base).split_whitespace().collect::<Vec<_>>().join(" "),
                    kind: GenericKind::Type,
                    bounds: vec![],
                    default: None,
                });
            }
        }
        let body = n.child_by_field_name("body");
        let fields = body.map(|b| self.class_attributes(b)).unwrap_or_default();
        self.out.push(AstNode::Struct(StructNode {
            name,
            visibility: Visibility::Public,
            generics,
            fields,
            is_tuple: false,
            is_unit: false,
            doc_comment: body.and_then(|b| self.docstring(b)),
            attributes: decorators.to_vec(),
            location: Some(self.loc(n)),
        }));
        if let Some(b) = body {
            self.walk(b);
        }
    }

    /// The names a class body binds by assignment: `name: T = value`,
    /// `name: T`, `name = value` (a dataclass's or model's fields, an enum's
    /// members, class variables). The statement after one, comments passed
    /// over, is its doc when it is a docstring by the rule a body's first
    /// statement follows, as Sphinx and PEP 257 read attribute docstrings.
    /// Tuple, attribute and subscript targets bind no member of the class.
    fn class_attributes(&self, body: Node<'a>) -> Vec<FieldNode> {
        let mut out = Vec::new();
        let stmts = code_children(body);
        for (i, stmt) in stmts.iter().enumerate() {
            if stmt.kind() != "expression_statement" {
                continue;
            }
            let mut k = stmt.walk();
            let Some(assign) = stmt.named_children(&mut k).next().filter(|a| a.kind() == "assignment") else { continue };
            let Some(left) = assign.child_by_field_name("left").filter(|l| l.kind() == "identifier") else { continue };
            let name = self.text(left).to_string();
            let doc = stmts.get(i + 1).and_then(|next| self.docstring_of(*next));
            let visibility = if name.starts_with("__") && !name.ends_with("__") {
                Visibility::Private
            } else if name.starts_with('_') && !name.ends_with("__") {
                Visibility::Crate
            } else {
                Visibility::Public
            };
            let s = left.start_position();
            let e = stmt.end_position();
            out.push(FieldNode {
                name,
                type_annotation: assign.child_by_field_name("type").map(|t| self.text(t).to_string()),
                visibility,
                is_embedded: false,
                doc_comment: doc,
                attributes: Vec::new(),
                location: Some(SourceLocation::new(self.path, s.row + 1, s.column, e.row + 1, e.column)),
                initializer: assign.child_by_field_name("right").map(|r| self.text(r).to_string()),
                is_optional: false,
            });
        }
        out
    }

    fn function(&mut self, n: Node<'a>, decorators: &[String]) {
        let Some(name) = n.child_by_field_name("name") else { return };
        let name = self.text(name).to_string();
        let mut c = n.walk();
        let is_async = n.children(&mut c).any(|k| k.kind() == "async");
        let visibility = if name.starts_with("__") && name.ends_with("__") {
            Visibility::Public // dunder methods are part of the protocol
        } else if name.starts_with("__") {
            Visibility::Private // name mangling
        } else if name.starts_with('_') {
            Visibility::Crate // internal by convention
        } else {
            Visibility::Public
        };
        let body = n.child_by_field_name("body");
        self.out.push(AstNode::Function(FunctionNode {
            parameters: n.child_by_field_name("parameters").map(|p| self.parameters(p)).unwrap_or_default(),
            return_type: n.child_by_field_name("return_type").map(|t| self.text(t).trim().to_string()),
            name,
            visibility,
            generics: vec![],
            is_async,
            is_const: false,
            is_unsafe: false,
            is_extern: false,
            abi: None,
            body_calls: vec![],
            doc_comment: body.and_then(|b| self.docstring(b)),
            attributes: decorators.to_vec(),
            location: Some(self.loc(n)),
        }));
        if let Some(b) = body {
            self.walk(b);
        }
    }

    fn parameters(&self, list: Node<'a>) -> Vec<ParameterNode> {
        let mut out = Vec::new();
        let mut c = list.walk();
        for p in list.named_children(&mut c) {
            let (name_node, ty) = match p.kind() {
                "identifier" => (Some(p), None),
                "typed_parameter" => {
                    let mut k = p.walk();
                    let inner = p.named_children(&mut k).find(|x| x.kind() != "type");
                    (inner, p.child_by_field_name("type"))
                }
                "default_parameter" => (p.child_by_field_name("name"), None),
                "typed_default_parameter" => (p.child_by_field_name("name"), p.child_by_field_name("type")),
                "list_splat_pattern" | "dictionary_splat_pattern" => (Some(p), None),
                // `*` and `/` separate; they are not parameters.
                _ => (None, None),
            };
            let Some(mut name_node) = name_node else { continue };
            // `*args`, `**kwargs`: the name is the identifier inside.
            if matches!(name_node.kind(), "list_splat_pattern" | "dictionary_splat_pattern") {
                let mut k = name_node.walk();
                let Some(inner) = name_node.named_children(&mut k).next() else { continue };
                name_node = inner;
            }
            let name = self.text(name_node).to_string();
            if name.is_empty() {
                continue;
            }
            out.push(ParameterNode {
                is_self: name == "self" || name == "cls",
                name,
                type_annotation: ty.map(|t| self.text(t).trim().to_string()),
                is_mutable: false,
                is_reference: false,
            });
        }
        out
    }

    fn use_node(&mut self, n: Node<'a>, path: String, alias: Option<String>, is_glob: bool) {
        self.use_named(n, path, alias, is_glob, None);
    }

    fn use_named(&mut self, n: Node<'a>, path: String, alias: Option<String>, is_glob: bool, imported_name: Option<String>) {
        self.out.push(AstNode::Use(UseNode { path, alias, is_glob, visibility: Visibility::Private, location: Some(self.loc(n)), imported_name, key: None, doc_comment: None }));
    }

    /// `import a.b`, `import a.b as c`, `import a, b`: one `Use` per name.
    fn import(&mut self, n: Node<'a>) {
        let mut c = n.walk();
        for name in n.children_by_field_name("name", &mut c) {
            match name.kind() {
                "aliased_import" => {
                    let path = name.child_by_field_name("name").map(|x| self.text(x).to_string()).unwrap_or_default();
                    let alias = name.child_by_field_name("alias").map(|x| self.text(x).to_string());
                    self.use_node(n, path, alias, false);
                }
                _ => self.use_node(n, self.text(name).to_string(), None, false),
            }
        }
    }

    /// `from x import y`, `from x import y as z, w`, `from x import *`,
    /// `from . import y`: one `Use` per name, its path `x.y`.
    fn import_from(&mut self, n: Node<'a>) {
        let module = if n.kind() == "future_import_statement" {
            "__future__".to_string()
        } else {
            n.child_by_field_name("module_name").map(|m| self.text(m).split_whitespace().collect::<String>()).unwrap_or_default()
        };
        let dotted = |name: &str| if module.ends_with('.') { format!("{module}{name}") } else { format!("{module}.{name}") };
        let mut c = n.walk();
        if n.children(&mut c).any(|k| k.kind() == "wildcard_import") {
            self.use_node(n, format!("{module}.*"), None, true);
            return;
        }
        let mut k = n.walk();
        let names: Vec<Node> = n.children_by_field_name("name", &mut k).collect();
        for name in names {
            match name.kind() {
                "aliased_import" => {
                    let inner = name.child_by_field_name("name").map(|x| self.text(x).to_string()).unwrap_or_default();
                    let alias = name.child_by_field_name("alias").map(|x| self.text(x).to_string());
                    self.use_named(n, dotted(&inner), alias, false, Some(inner.clone()));
                }
                _ => {
                    let member = self.text(name).to_string();
                    self.use_named(n, dotted(&member), None, false, Some(member.clone()));
                }
            }
        }
    }

    /// The names a top-level statement binds: each target of `A = B = …` and
    /// `NAME: T = …`. Tuple, attribute and subscript targets, augmented
    /// assignment and a bare `NAME: T` bind nothing here.
    fn module_binding(&mut self, stmt: Node<'a>) {
        if stmt.kind() != "expression_statement" {
            return;
        }
        let mut c = stmt.walk();
        let Some(assign) = stmt.named_children(&mut c).find(|x| x.kind() == "assignment") else { return };
        let annotation = assign.child_by_field_name("type").map(|t| self.text(t).trim().to_string()).filter(|t| !t.is_empty());
        let mut targets: Vec<Node> = Vec::new();
        let mut cur = assign;
        let value = loop {
            let Some(left) = cur.child_by_field_name("left") else { return };
            targets.push(left);
            match cur.child_by_field_name("right") {
                Some(r) if r.kind() == "assignment" => cur = r,
                Some(r) => break Some(r),
                None => break None,
            }
        };
        // `NAME: T` with no value declares and binds nothing.
        let Some(value) = value else { return };
        let text: String = self.text(value).to_string();
        let single = targets.len() == 1;
        for t in targets {
            if t.kind() != "identifier" {
                continue;
            }
            let name = self.text(t).to_string();
            self.out.push(AstNode::Const(ConstNode {
                visibility: Visibility::Public,
                type_annotation: if single { annotation.clone() } else { None },
                value: (!text.is_empty()).then(|| text.clone()),
                is_variable: !is_upper(&name),
                doc_comment: None,
                location: Some(self.loc(stmt)),
                name,
            }));
        }
    }
}

/// The named children of `n` that are code, not comments.
fn code_children(n: Node) -> Vec<Node> {
    let mut c = n.walk();
    n.named_children(&mut c).filter(|k| k.kind() != "comment").collect()
}

/// Where a definition's last statement ends. tree-sitter puts the comments
/// that follow it inside the block, so the node's end is later than Python's
/// own `end_lineno`; a block-structured node ends where its last
/// non-comment child does. Anything else (an expression, a call with its
/// closing bracket) ends where its node does.
fn last_statement_end(n: Node) -> tree_sitter::Point {
    const BLOCKS: &[&str] = &[
        "function_definition", "class_definition", "decorated_definition", "block", "if_statement", "elif_clause", "else_clause",
        "for_statement", "while_statement", "try_statement", "except_clause", "except_group_clause", "finally_clause",
        "with_statement", "match_statement", "case_clause",
    ];
    if !BLOCKS.contains(&n.kind()) {
        return n.end_position();
    }
    let mut c = n.walk();
    let last = n.named_children(&mut c).filter(|x| x.kind() != "comment").last();
    match last {
        Some(x) => last_statement_end(x),
        None => n.end_position(),
    }
}

/// `inspect.cleandoc`: the first line stripped, the others dedented by their
/// common margin, blank lines at both ends removed.
pub fn clean_doc(raw: &str) -> String {
    let mut lines: Vec<&str> = raw.lines().collect();
    let margin = lines
        .iter()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.chars().count() - l.trim_start().chars().count())
        .min()
        .unwrap_or(0);
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    for (i, l) in lines.drain(..).enumerate() {
        out.push(if i == 0 { l.trim_start().to_string() } else { l.chars().skip(margin).collect() });
    }
    while out.last().is_some_and(|l| l.trim().is_empty()) {
        out.pop();
    }
    while out.first().is_some_and(|l| l.trim().is_empty()) {
        out.remove(0);
    }
    out.iter().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(src: &str) -> Vec<AstNode> {
        PythonParser::new().unwrap().parse_file(Path::new("pkg/mod.py"), src).unwrap()
    }

    fn functions(nodes: &[AstNode]) -> Vec<&FunctionNode> {
        nodes.iter().filter_map(|n| if let AstNode::Function(f) = n { Some(f) } else { None }).collect()
    }

    fn lines(loc: &Option<SourceLocation>) -> (usize, Option<usize>) {
        let l = loc.as_ref().unwrap();
        (l.start_line, l.end_line)
    }

    /// Module-level assignments, by the rule Python's own `ast` gives: direct
    /// module children only; each target of `A = B = …`; `NAME: T = …` but not a
    /// bare `NAME: T`; no tuple, attribute, subscript or augmented targets; nothing
    /// inside strings, brackets, continuations or indented blocks.
    #[test]
    fn module_assignments_follow_python_rules() {
        let source = r#""""Module doc.
FAKE_IN_DOC = 1
class FakeInDoc:
"""
import os
TAXONOMY_VERSION = "legacy-9-v1"
LEVEL2_LABELS = (
    "a",
)
CONFIG = dict(
FOO_KWARG=1,
)
A = B = 3
logger: Logger = get_logger()
bare: int
x, y = 1, 2
obj.attr = 3
items[0] = 1
COUNT += 1
EQ == 3
if True:
    NESTED = 1
s = """
IN_STRING = 2
"""
long_value = 1 + \
2
AFTER = 'x'  # comment = not a target
LAMBDA = lambda v: v == 1
def f():
    INNER = 1
"#;
        let nodes = parse(source);
        let found: Vec<(String, bool, usize)> = nodes
            .iter()
            .filter_map(|n| match n {
                AstNode::Const(c) => Some((c.name.clone(), c.is_variable, c.location.as_ref().unwrap().start_line)),
                _ => None,
            })
            .collect();
        let expect: Vec<(String, bool, usize)> = [
            ("TAXONOMY_VERSION", false, 6), ("LEVEL2_LABELS", false, 7), ("CONFIG", false, 10),
            ("A", false, 13), ("B", false, 13), ("logger", true, 14), ("s", true, 23),
            ("long_value", true, 26), ("AFTER", false, 28), ("LAMBDA", false, 29),
        ].iter().map(|(n, v, l)| (n.to_string(), *v, *l)).collect();
        assert_eq!(found, expect);
        let annotated = nodes.iter().find_map(|n| match n { AstNode::Const(c) if c.name == "logger" => c.type_annotation.clone(), _ => None });
        assert_eq!(annotated.as_deref(), Some("Logger"));
        assert!(!nodes.iter().any(|n| matches!(n, AstNode::Struct(s) if s.name == "FakeInDoc")), "nothing inside a docstring is a definition");
        assert!(nodes.iter().any(|n| matches!(n, AstNode::Function(f) if f.name == "f")), "definitions after strings are still found");
    }

    /// A multi-line value is read whole, and a binding spans its statement.
    #[test]
    fn a_module_binding_spans_its_statement_and_keeps_its_whole_value() {
        let nodes = parse("LEVELS = (\n    \"a\",\n    \"b\",\n)\n");
        let AstNode::Const(c) = &nodes[0] else { panic!("{nodes:?}") };
        assert_eq!(lines(&c.location), (1, Some(4)));
        assert_eq!(c.value.as_deref(), Some("(\n    \"a\",\n    \"b\",\n)"));
    }

    #[test]
    fn non_ascii_text_in_strings_is_read_byte_safely() {
        let nodes = parse("MSG = \"\u{2713} done\"\nDOC = \"\"\"\n\u{2713}\u{2713}\"\"\"\nNEXT = '\u{e9}'\n");
        let names: Vec<&str> = nodes.iter().filter_map(|n| match n { AstNode::Const(c) => Some(c.name.as_str()), _ => None }).collect();
        assert_eq!(names, vec!["MSG", "DOC", "NEXT"]);
    }

    #[test]
    fn prose_that_looks_like_a_class_is_not_one() {
        let nodes = parse("\"\"\"\nclass with the same cache). Per panel: prompts (canonical)\n\"\"\"\n");
        // The module's docstring is the file's doc, and no definition.
        assert!(nodes.iter().all(|n| matches!(n, AstNode::FileDoc(_))), "{nodes:?}");
    }

    #[test]
    fn a_class_and_its_methods_have_real_spans_docstrings_and_decorators() {
        let src = "@dataclass\nclass MyClass(Base, metaclass=Meta):\n    \"\"\"A sample class.\n\n    More.\n    \"\"\"\n\n    def __init__(self, name: str) -> None:\n        self.name = name\n\n    @property\n    def greet(self) -> str:\n        \"\"\"Say hello.\"\"\"\n        return f\"Hello, {self.name}\"\n\n    async def fetch(self, url: str, *, retries: int = 3, **kw) -> dict:\n        pass\n";
        let nodes = parse(src);
        let AstNode::Struct(c) = &nodes[0] else { panic!() };
        assert_eq!(c.name, "MyClass");
        assert_eq!(lines(&c.location), (2, Some(17)), "from the `class` line, not the decorator, to its last line");
        assert_eq!(c.attributes, vec!["@dataclass"]);
        assert_eq!(c.doc_comment.as_deref(), Some("A sample class.\n\nMore."));
        let bases: Vec<&str> = c.generics.iter().map(|g| g.name.as_str()).collect();
        assert_eq!(bases, vec!["Base"], "a keyword argument is not a base");
        let f = functions(&nodes);
        assert_eq!(f.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), vec!["__init__", "greet", "fetch"]);
        assert_eq!(lines(&f[0].location), (8, Some(9)));
        assert_eq!(lines(&f[1].location), (12, Some(14)), "the `def` line, not the decorator");
        assert_eq!(f[1].attributes, vec!["@property"]);
        assert_eq!(f[1].doc_comment.as_deref(), Some("Say hello."), "its own docstring");
        assert!(f[2].is_async);
        assert_eq!(f[0].return_type.as_deref(), Some("None"));
        let names = |f: &FunctionNode| f.parameters.iter().map(|p| (p.name.clone(), p.type_annotation.clone(), p.is_self)).collect::<Vec<_>>();
        assert_eq!(names(f[0]), vec![("self".to_string(), None, true), ("name".to_string(), Some("str".to_string()), false)]);
        assert_eq!(
            names(f[2]).iter().map(|p| p.0.as_str()).collect::<Vec<_>>(),
            vec!["self", "url", "retries", "kw"],
            "a bare `*` is not a parameter and a star is not part of a name"
        );
    }

    /// The docstring that follows a `def` belongs to it, and not to the next
    /// definition (the line reader attached it to the next).
    #[test]
    fn a_docstring_belongs_to_the_definition_it_is_in() {
        let nodes = parse("def a():\n    \"\"\"About a.\"\"\"\n\ndef b():\n    return 1\n");
        let f = functions(&nodes);
        assert_eq!(f[0].doc_comment.as_deref(), Some("About a."));
        assert_eq!(f[1].doc_comment, None);
    }

    #[test]
    fn nested_and_conditional_definitions_are_found_wherever_they_are() {
        let src = "def outer():\n    def inner():\n        return 1\n    return inner\n\nif True:\n    def cond():\n        pass\n    class K:\n        def m(self):\n            pass\ntry:\n    import fast\nexcept ImportError:\n    import slow as fast\n";
        let nodes = parse(src);
        let names: Vec<&str> = functions(&nodes).iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, vec!["outer", "inner", "cond", "m"]);
        assert!(nodes.iter().any(|n| matches!(n, AstNode::Struct(s) if s.name == "K")));
        let uses: Vec<(String, Option<String>)> =
            nodes.iter().filter_map(|n| if let AstNode::Use(u) = n { Some((u.path.clone(), u.alias.clone())) } else { None }).collect();
        assert_eq!(uses, vec![("fast".to_string(), None), ("slow".to_string(), Some("fast".to_string()))]);
    }

    #[test]
    fn every_name_an_import_binds_is_its_own_use() {
        let nodes = parse("import os, sys as system\nimport a.b.c\nfrom typing import List, Dict as D\nfrom . import sibling\nfrom .. import up\nfrom .pkg import thing\nfrom collections import *\nfrom m import (\n    p,\n    q,\n)\n");
        let uses: Vec<(String, Option<String>, bool)> = nodes
            .iter()
            .filter_map(|n| if let AstNode::Use(u) = n { Some((u.path.clone(), u.alias.clone(), u.is_glob)) } else { None })
            .collect();
        let want = |p: &str, a: Option<&str>, g: bool| (p.to_string(), a.map(str::to_string), g);
        assert_eq!(
            uses,
            vec![
                want("os", None, false),
                want("sys", Some("system"), false),
                want("a.b.c", None, false),
                want("typing.List", None, false),
                want("typing.Dict", Some("D"), false),
                want(".sibling", None, false),
                want("..up", None, false),
                want(".pkg.thing", None, false),
                want("collections.*", None, true),
                want("m.p", None, false),
                want("m.q", None, false),
            ]
        );
    }

    /// `from __future__ import annotations` has a node kind of its own.
    #[test]
    fn a_future_import_is_an_import() {
        let nodes = parse("from __future__ import annotations, division\n");
        let uses: Vec<String> = nodes.iter().filter_map(|n| if let AstNode::Use(u) = n { Some(u.path.clone()) } else { None }).collect();
        assert_eq!(uses, vec!["__future__.annotations", "__future__.division"]);
    }

    /// Python's `ast` ends a definition at its last statement; tree-sitter
    /// counts the comments after it. The span is the statement's.
    #[test]
    fn a_definition_ends_at_its_last_statement_not_at_a_trailing_comment() {
        let src = "class K:\n    def a(self):\n        if x:\n            return 1\n            # inner trailing\n        # trailing\n\n    # between\n    def b(self):\n        pass\n\n    # after b\n\n# at the end\n";
        let nodes = parse(src);
        let AstNode::Struct(k) = &nodes[0] else { panic!() };
        assert_eq!(lines(&k.location), (1, Some(10)), "the class ends at `pass`");
        let f = functions(&nodes);
        assert_eq!(lines(&f[0].location), (2, Some(4)), "a ends at `return 1`");
        assert_eq!(lines(&f[1].location), (9, Some(10)));
    }

    #[test]
    fn visibility_follows_the_leading_underscores() {
        let nodes = parse("def pub(): pass\ndef _internal(): pass\ndef __mangled(): pass\ndef __dunder__(): pass\n");
        let v: Vec<Visibility> = functions(&nodes).iter().map(|f| f.visibility.clone()).collect();
        assert_eq!(v, vec![Visibility::Public, Visibility::Crate, Visibility::Private, Visibility::Public]);
    }

    #[test]
    fn a_syntax_error_costs_only_the_broken_part() {
        let nodes = parse("def good():\n    return 1\n\ndef broken(:\n    pass\n\ndef also_good():\n    return 2\n");
        let names: Vec<&str> = functions(&nodes).iter().map(|f| f.name.as_str()).collect();
        assert!(names.contains(&"good") && names.contains(&"also_good"), "{names:?}");
    }

    #[test]
    fn python_is_upper_matches_str_isupper() {
        for (name, upper) in [("TAXONOMY_VERSION", true), ("_PRIVATE", true), ("T1", true), ("__all__", false),
                              ("logger", false), ("Mixed", false), ("_1", false)] {
            assert_eq!(is_upper(name), upper, "{}", name);
        }
    }

    fn doc_of(nodes: &[AstNode], name: &str) -> Option<String> {
        nodes
            .iter()
            .find_map(|n| match n {
                AstNode::Function(f) if f.name == name => Some(f.doc_comment.clone()),
                AstNode::Struct(s) if s.name == name => Some(s.doc_comment.clone()),
                _ => None,
            })
            .flatten()
    }

    fn file_doc(nodes: &[AstNode]) -> Option<String> {
        nodes.iter().find_map(|n| if let AstNode::FileDoc(d) = n { Some(d.text.clone()) } else { None })
    }

    #[test]
    fn a_docstring_keeps_its_escape_sequences() {
        let n = parse("def f():\n    \"\"\"Split on \\n and \\t.\"\"\"\n");
        assert_eq!(doc_of(&n, "f").as_deref(), Some("Split on \\n and \\t."));
    }

    /// A raw or u-prefixed string is a docstring, its text kept as written.
    #[test]
    fn a_raw_docstring_is_kept_verbatim() {
        let n = parse(r#"def f():
    r"""Match \d+ and \n here."""
def g():
    U'Plain.'
"#);
        assert_eq!(doc_of(&n, "f").as_deref(), Some(r"Match \d+ and \n here."));
        assert_eq!(doc_of(&n, "g").as_deref(), Some("Plain."));
    }

    /// Python's rule (`ast.get_docstring`): only a str literal is a
    /// docstring. An f-string is a joined string and a bytes literal is
    /// bytes; neither is one, alone or in a concatenation.
    #[test]
    fn an_fstring_or_bytes_is_not_a_docstring() {
        let n = parse(r#"def f():
    f"""Uses {x} here."""
def b():
    b"""Bytes."""
def rb():
    Rb'Raw bytes.'
def mixed():
    "Plain " f"and {x}."
"#);
        for name in ["f", "b", "rb", "mixed"] {
            assert_eq!(doc_of(&n, name), None, "{name}");
        }
        assert_eq!(file_doc(&parse("F\"\"\"Not a module doc.\"\"\"\n")), None);
    }

    /// Adjacent string literals are one string, as Python joins them, in
    /// parentheses or not.
    #[test]
    fn implicit_concatenation_is_one_docstring() {
        let n = parse(r#"def f():
    "First. " 'Second.'
def g():
    ("One "
     "two.")
"#);
        assert_eq!(doc_of(&n, "f").as_deref(), Some("First. Second."));
        assert_eq!(doc_of(&n, "g").as_deref(), Some("One two."));
    }

    /// A top-level comma makes the statement a tuple, which is no docstring
    /// (Python's `ast.get_docstring` gives None for each of these); a
    /// semicolon after the string ends the statement and keeps it one.
    #[test]
    fn a_tuple_is_not_a_docstring() {
        let n = parse(r#"def f():
    """Doc.""",
def g():
    "a", "b"
def h():
    ("a" "b"),
def k():
    """Kept.""";
"#);
        for name in ["f", "g", "h"] {
            assert_eq!(doc_of(&n, name), None, "{name}");
        }
        assert_eq!(doc_of(&n, "k").as_deref(), Some("Kept."));
        assert_eq!(file_doc(&parse("\"\"\"Not a module doc.\"\"\",\nx = 1\n")), None);
    }

    #[test]
    fn a_comment_before_the_module_docstring_does_not_hide_it() {
        let n = parse("#!/usr/bin/env python\n# Copyright x\n\"\"\"The module.\"\"\"\n");
        assert_eq!(file_doc(&n).as_deref(), Some("The module."));
    }

    #[test]
    fn a_comment_before_a_functions_docstring_does_not_hide_it() {
        let n = parse("def f():\n    # note\n    \"\"\"About f.\"\"\"\n    return 1\n");
        assert_eq!(doc_of(&n, "f").as_deref(), Some("About f."));
    }

    #[test]
    fn a_module_docstring_is_the_files_doc() {
        let n = parse("\"\"\"The module.\"\"\"\nx = 1\n");
        assert_eq!(file_doc(&n).as_deref(), Some("The module."));
    }

    /// A string that is not the module's first statement is no doc of it.
    #[test]
    fn a_module_without_a_docstring_has_no_file_doc() {
        let n = parse("x = 1\n\"\"\"Not first.\"\"\"\ndef f():\n    pass\n");
        assert_eq!(file_doc(&n), None);
    }

    #[test]
    fn clean_doc_dedents_like_inspect_cleandoc() {
        assert_eq!(clean_doc("  First.\n\n    Indented.\n      More.\n    "), "First.\n\nIndented.\n  More.");
        assert_eq!(clean_doc("One line"), "One line");
        assert_eq!(clean_doc("\n\n  x\n  "), "x");
        assert_eq!(clean_doc("A\n   B\n  \u{a0}C"), "A\nB\nC", "the margin counts characters, as Python does");
    }

    #[test]
    fn a_class_docstring_documents_the_class() {
        let n = parse("class C:\n    \"\"\"About C.\"\"\"\n    x = 1\n");
        assert_eq!(doc_of(&n, "C").as_deref(), Some("About C."));
    }

    /// A class attribute's doc is the statement after its assignment, comments
    /// passed over, when that is a docstring by the rule a body's first
    /// statement follows.
    #[test]
    fn an_attribute_docstring_follows_the_docstring_rule() {
        let src = "class C:\n    x: int = 1\n    \"\"\"X \\n doc.\"\"\"\n    y = 2\n    # between\n    (\"Y\" \" doc.\")\n    z = 3\n    f\"no\"\n    w = 4\n    b\"no\"\n    v = 5\n    \"no\", \"tuple\"\n    u = 6\n    \"\"\n";
        let nodes = parse(src);
        let AstNode::Struct(c) = &nodes[0] else { panic!() };
        let docs: Vec<(&str, Option<&str>)> = c.fields.iter().map(|f| (f.name.as_str(), f.doc_comment.as_deref())).collect();
        assert_eq!(docs, [("x", Some("X \\n doc.")), ("y", Some("Y doc.")), ("z", None), ("w", None), ("v", None), ("u", None)]);
    }
}
