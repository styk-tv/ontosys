//! Go profile. Decision points: `if`, `for` (every form), each `case` of an
//! expression switch, a type switch or a `select` (not `default`), `&&`, `||`.
//! Go has no `while`, no ternary and no exceptions: an error check is an `if`,
//! and `panic` is the only throw.

use super::super::engine::{Boundary, CallKind, Cog, Exit, Profile};
use super::super::Grammar;
use super::{children_with_fields, short_text, text};
use tree_sitter::Node;

pub struct GoProfile;
pub static GO: GoProfile = GoProfile;

/// A call to one of these is a conversion, not a call: `int64(x)`.
pub(crate) const PREDECLARED_TYPES: &[&str] = &[
    "any",
    "bool",
    "byte",
    "complex64",
    "complex128",
    "error",
    "float32",
    "float64",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "rune",
    "string",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
];

fn logical_op<'a>(n: Node, src: &'a [u8]) -> Option<&'a str> {
    if n.kind() != "binary_expression" {
        return None;
    }
    let op = text(n.child_by_field_name("operator")?, src);
    matches!(op, "&&" | "||").then_some(op)
}

/// The label of a `break`, `continue` or `goto`.
fn label_of(n: Node, src: &[u8]) -> Option<String> {
    let mut c = n.walk();
    let found = n.children(&mut c).find(|x| x.kind() == "label_name");
    found.map(|l| text(l, src).to_string())
}

fn is_clause(kind: &str) -> bool {
    matches!(kind, "for_clause" | "range_clause")
}

impl Profile for GoProfile {
    fn grammar(&self) -> Grammar {
        Grammar::Go
    }

    fn decisions(&self, n: Node, src: &[u8]) -> usize {
        match n.kind() {
            "if_statement" | "for_statement" | "expression_case" | "type_case"
            | "communication_case" => 1,
            "binary_expression" if logical_op(n, src).is_some() => 1,
            _ => 0,
        }
    }

    fn is_loop(&self, n: Node) -> bool {
        n.kind() == "for_statement"
    }

    fn loop_condition_field(&self, n: Node) -> Option<&'static str> {
        (n.kind() == "for_statement").then_some("condition")
    }

    /// A range expression and a `for` initializer run once.
    fn loop_once_field(&self, n: Node) -> Option<&'static str> {
        if n.kind() != "for_statement" {
            return None;
        }
        let mut c = n.walk();
        let ranges = n.children(&mut c).any(|k| k.kind() == "range_clause");
        Some(if ranges { "right" } else { "initializer" })
    }

    /// `for init; cond; post { }` and `for k, v := range x { }` keep their parts
    /// inside a clause node; a bare `for cond { }` has no field at all.
    fn children<'t>(&self, n: Node<'t>) -> Option<Vec<(Node<'t>, Option<&'t str>)>> {
        if n.kind() != "for_statement" {
            return None;
        }
        let mut out = Vec::new();
        for (child, field) in children_with_fields(n) {
            if is_clause(child.kind()) {
                out.extend(children_with_fields(child));
            } else if field.is_none() && child.is_named() && !child.kind().contains("comment") {
                out.push((child, Some("condition")));
            } else {
                out.push((child, field));
            }
        }
        Some(out)
    }

    fn is_conditional_child(&self, parent: Node, field: Option<&str>, src: &[u8]) -> bool {
        match parent.kind() {
            "if_statement" => matches!(field, Some("consequence" | "alternative")),
            "expression_case" => field != Some("value"),
            "type_case" => field != Some("type"),
            "communication_case" => field != Some("communication"),
            "default_case" => true,
            "binary_expression" => field == Some("right") && logical_op(parent, src).is_some(),
            _ => false,
        }
    }

    /// Only a statement's body nests; its initializer, condition, tag and range
    /// are read at the statement's own level.
    fn nests_child(&self, parent: Node, field: Option<&str>) -> bool {
        match parent.kind() {
            "if_statement" => !matches!(field, Some("initializer" | "condition")),
            "for_statement" => !matches!(
                field,
                Some("initializer" | "condition" | "update" | "left" | "right")
            ),
            "expression_switch_statement" => !matches!(field, Some("initializer" | "value")),
            "type_switch_statement" => !matches!(field, Some("initializer" | "alias" | "value")),
            _ => true,
        }
    }

    fn cognitive(&self, n: Node, parent: Option<Node>, src: &[u8]) -> Cog {
        match n.kind() {
            // `else if` hangs its `if` off the outer one's `alternative`.
            "if_statement" if parent.is_some_and(|p| p.kind() == "if_statement") => Cog::ElseIf,
            "if_statement"
            | "for_statement"
            | "expression_switch_statement"
            | "type_switch_statement"
            | "select_statement" => Cog::Nesting,
            // A plain `else { }` is the `alternative` block itself.
            "block"
                if parent.is_some_and(|p| {
                    p.kind() == "if_statement" && p.child_by_field_name("alternative") == Some(n)
                }) =>
            {
                Cog::Flat
            }
            "break_statement" | "continue_statement" if label_of(n, src).is_some() => Cog::FlatLeaf,
            "goto_statement" => Cog::FlatLeaf,
            _ => Cog::None,
        }
    }

    fn bool_op(&self, n: Node, src: &[u8]) -> Option<String> {
        logical_op(n, src).map(str::to_string)
    }

    fn boundary(&self, n: Node) -> Boundary {
        match n.kind() {
            "function_declaration" | "method_declaration" => Boundary::Named,
            "func_literal" => Boundary::Anonymous,
            _ => Boundary::None,
        }
    }

    fn call<'t>(
        &self,
        n: Node<'t>,
        src: &[u8],
    ) -> Option<(CallKind, String, Option<String>, Option<Node<'t>>)> {
        if n.kind() == "type_conversion_expression" {
            let ty = n.child_by_field_name("type")?;
            return (ty.kind() == "generic_type")
                .then(|| (CallKind::Indirect, short_text(ty, src), None, None));
        }
        if n.kind() != "call_expression" {
            return None;
        }
        let mut f = n.child_by_field_name("function")?;
        // `Map[int, string](xs)`: the type arguments are not part of the name.
        if f.kind() == "index_expression" {
            f = f.child_by_field_name("operand")?;
        }
        let args = n.child_by_field_name("arguments");
        Some(match f.kind() {
            "identifier" => {
                let name = text(f, src);
                if PREDECLARED_TYPES.contains(&name) {
                    return None;
                }
                (CallKind::Direct, name.to_string(), None, args)
            }
            "selector_expression" => {
                let field = f
                    .child_by_field_name("field")
                    .map(|x| text(x, src).to_string())
                    .unwrap_or_default();
                let recv = f.child_by_field_name("operand").map(|x| short_text(x, src));
                (CallKind::Method, field, recv, args)
            }
            _ => (CallKind::Indirect, short_text(f, src), None, args),
        })
    }

    fn is_statement(&self, n: Node) -> bool {
        let k = n.kind();
        k.ends_with("_statement")
            || matches!(
                k,
                "short_var_declaration" | "var_declaration" | "const_declaration"
            )
    }

    fn exit(&self, n: Node, src: &[u8]) -> Exit {
        match n.kind() {
            "return_statement" => Exit::Return,
            "break_statement" => Exit::Break(label_of(n, src)),
            "continue_statement" => Exit::Continue(label_of(n, src)),
            "goto_statement" => Exit::Goto(label_of(n, src).unwrap_or_default()),
            "call_expression"
                if n.child_by_field_name("function")
                    .is_some_and(|f| f.kind() == "identifier" && text(f, src) == "panic") =>
            {
                Exit::Throw
            }
            _ => Exit::None,
        }
    }

    fn is_switch(&self, n: Node) -> bool {
        matches!(
            n.kind(),
            "expression_switch_statement" | "type_switch_statement" | "select_statement"
        )
    }

    fn label(&self, n: Node, src: &[u8]) -> Option<String> {
        if n.kind() != "labeled_statement" {
            return None;
        }
        n.child_by_field_name("label")
            .map(|l| text(l, src).to_string())
    }

    /// A doc comment and a `//go:` directive are comments above the
    /// declaration, never part of it.
    fn definition_start(&self, def: Node) -> usize {
        def.start_byte()
    }
}
