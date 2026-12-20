//! The tree-sitter node kinds a comment's position is read from, per
//! language. This is data: the extractor reads it, and so does the checker
//! that counts what the extractor should have found.

use super::runs::Lang;

/// One language's node kinds.
pub(crate) struct Syntax {
    /// Function-like nodes: a run one of them encloses, starting on a later
    /// line, is inside its body.
    pub funcs: &'static [&'static str],
    /// Declarations: what a run can be the doc of, or sit directly above. A
    /// `parent>child` entry is a `parent` whose first named child is a
    /// `child` (a Python assignment statement).
    pub decls: &'static [&'static str],
    /// Attribute and decorator nodes, which may stand between a run and its
    /// declaration.
    pub attrs: &'static [&'static str],
}

const RUST: Syntax = Syntax {
    funcs: &["function_item", "closure_expression"],
    decls: &[
        "function_item",
        "function_signature_item",
        "struct_item",
        "enum_item",
        "enum_variant",
        "union_item",
        "trait_item",
        "impl_item",
        "mod_item",
        "const_item",
        "static_item",
        "type_item",
        "associated_type",
        "macro_definition",
        "field_declaration",
        "use_declaration",
        "extern_crate_declaration",
        "foreign_mod_item",
    ],
    attrs: &["attribute_item"],
};

const PYTHON: Syntax = Syntax {
    funcs: &["function_definition", "lambda"],
    decls: &[
        "function_definition",
        "class_definition",
        "decorated_definition",
        "import_statement",
        "import_from_statement",
        "expression_statement>assignment",
    ],
    attrs: &[],
};

const GO: Syntax = Syntax {
    funcs: &["function_declaration", "method_declaration", "func_literal"],
    decls: &[
        "package_clause",
        "function_declaration",
        "method_declaration",
        "type_declaration",
        "type_spec",
        "type_alias",
        "const_declaration",
        "const_spec",
        "var_declaration",
        "var_spec",
        "field_declaration",
        "method_elem",
    ],
    attrs: &[],
};

const C: Syntax = Syntax {
    funcs: &["function_definition"],
    decls: &[
        "function_definition",
        "declaration",
        "struct_specifier",
        "union_specifier",
        "enum_specifier",
        "type_definition",
        "field_declaration",
        "enumerator",
        "preproc_def",
        "preproc_function_def",
    ],
    attrs: &[],
};

const JS_FUNCS: &[&str] = &[
    "function_declaration",
    "generator_function_declaration",
    "function_expression",
    "generator_function",
    "arrow_function",
    "method_definition",
];

const JAVASCRIPT: Syntax = Syntax {
    funcs: JS_FUNCS,
    decls: &[
        "function_declaration",
        "generator_function_declaration",
        "class_declaration",
        "lexical_declaration",
        "variable_declaration",
        "export_statement",
        "import_statement",
        // `this.name = …`: a field a constructor makes
        "expression_statement>assignment_expression",
        "method_definition",
        "field_definition",
    ],
    attrs: &["decorator"],
};

const TYPESCRIPT: Syntax = Syntax {
    funcs: JS_FUNCS,
    decls: &[
        "function_declaration",
        "generator_function_declaration",
        "class_declaration",
        "abstract_class_declaration",
        "lexical_declaration",
        "variable_declaration",
        "export_statement",
        "import_statement",
        // `this.name = …`: a field a constructor makes
        "expression_statement>assignment_expression",
        "method_definition",
        "public_field_definition",
        "interface_declaration",
        "type_alias_declaration",
        "enum_declaration",
        "internal_module",
        "module",
        "ambient_declaration",
        "function_signature",
        "method_signature",
        "abstract_method_signature",
        "property_signature",
    ],
    attrs: &["decorator"],
};

/// The node kinds of `lang`.
pub(crate) fn syntax(lang: Lang) -> &'static Syntax {
    match lang {
        Lang::Rust => &RUST,
        Lang::Python => &PYTHON,
        Lang::Go => &GO,
        Lang::C => &C,
        Lang::JavaScript => &JAVASCRIPT,
        Lang::TypeScript | Lang::Tsx => &TYPESCRIPT,
    }
}

impl Syntax {
    /// Whether `node` is one of the declarations.
    pub fn is_decl(&self, node: tree_sitter::Node) -> bool {
        self.decls.iter().any(|d| match d.split_once('>') {
            Some((parent, child)) => node.kind() == parent && node.named_child(0).is_some_and(|c| c.kind() == child),
            None => node.kind() == *d,
        })
    }
}
