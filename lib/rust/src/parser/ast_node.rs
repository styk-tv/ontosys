//! # AST Node Types
//!
//! Semantic AST nodes extracted from Tree-sitter parse trees.
//! These are the intermediate representation before RDF generation.

use std::path::PathBuf;

/// A group of comment lines with no blank line between them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommentGroup {
    /// The lines without their comment markers, as the doc comment is kept
    pub text: String,
    pub start_line: usize,
    pub end_line: usize,
}

/// Location in source code
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SourceLocation {
    pub file: PathBuf,
    pub start_line: usize,
    pub start_column: usize,
    /// `None` when the parser does not know where the declaration ends
    /// (the line-based parsers); the graph then states no end at all.
    pub end_line: Option<usize>,
    pub end_column: usize,
    /// The comment groups above the declaration's doc comment (above the
    /// declaration when it has none), back to the code before it, nearest
    /// first. Filled where a parser reads them (Go: controller-gen takes
    /// markers from such a group).
    pub preceding: Vec<CommentGroup>,
    /// The first and last line of the declaration's doc comment (of its
    /// group's, when it inherits that), where a parser reads them (Go).
    pub doc_lines: Option<(usize, usize)>,
}

impl SourceLocation {
    pub fn new(file: impl Into<PathBuf>, start_line: usize, start_column: usize, end_line: usize, end_column: usize) -> Self {
        Self {
            file: file.into(),
            start_line,
            start_column,
            end_line: Some(end_line),
            end_column,
            preceding: Vec::new(),
            doc_lines: None,
        }
    }

    /// A declaration whose start is known and whose end is not.
    pub fn start_only(file: impl Into<PathBuf>, start_line: usize, start_column: usize, end_column: usize) -> Self {
        Self {
            file: file.into(),
            start_line,
            start_column,
            end_line: None,
            end_column,
            preceding: Vec::new(),
            doc_lines: None,
        }
    }
}

/// Visibility modifier
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Visibility {
    #[default]
    Private,
    Public,
    Crate,
    Super,
    Restricted(String),
}

impl Visibility {
    pub fn from_tree_sitter(node_text: Option<&str>) -> Self {
        match node_text {
            Some("pub") => Visibility::Public,
            Some(s) if s.starts_with("pub(crate)") => Visibility::Crate,
            Some(s) if s.starts_with("pub(super)") => Visibility::Super,
            Some(s) if s.starts_with("pub(in") => {
                let path = s.trim_start_matches("pub(in ").trim_end_matches(')');
                Visibility::Restricted(path.to_string())
            }
            _ => Visibility::Private,
        }
    }
}

/// A semantic AST node representing a code construct
#[derive(Debug, Clone)]
pub enum AstNode {
    /// A module declaration
    Module(ModuleNode),

    /// A use/import statement
    Use(UseNode),

    /// A struct definition
    Struct(StructNode),

    /// An enum definition
    Enum(EnumNode),

    /// A trait definition
    Trait(TraitNode),

    /// An impl block
    Impl(ImplNode),

    /// A function definition
    Function(FunctionNode),

    /// A constant definition
    Const(ConstNode),

    /// A static variable
    Static(StaticNode),

    /// A type alias
    TypeAlias(TypeAliasNode),

    /// A macro definition
    Macro(MacroNode),

    /// The doc of a whole file: a Python module docstring, or the `//!` and
    /// `/*! */` comments at the top of a Rust file
    FileDoc(FileDocNode),
}

impl AstNode {
    pub fn name(&self) -> &str {
        match self {
            AstNode::Module(n) => &n.name,
            AstNode::Use(n) => &n.path,
            AstNode::Struct(n) => &n.name,
            AstNode::Enum(n) => &n.name,
            AstNode::Trait(n) => &n.name,
            AstNode::Impl(n) => n.self_type.as_deref().unwrap_or("impl"),
            AstNode::Function(n) => &n.name,
            AstNode::Const(n) => &n.name,
            AstNode::Static(n) => &n.name,
            AstNode::TypeAlias(n) => &n.name,
            AstNode::Macro(n) => &n.name,
            AstNode::FileDoc(_) => "",
        }
    }

    pub fn location(&self) -> Option<&SourceLocation> {
        match self {
            AstNode::Module(n) => n.location.as_ref(),
            AstNode::Use(n) => n.location.as_ref(),
            AstNode::Struct(n) => n.location.as_ref(),
            AstNode::Enum(n) => n.location.as_ref(),
            AstNode::Trait(n) => n.location.as_ref(),
            AstNode::Impl(n) => n.location.as_ref(),
            AstNode::Function(n) => n.location.as_ref(),
            AstNode::Const(n) => n.location.as_ref(),
            AstNode::Static(n) => n.location.as_ref(),
            AstNode::TypeAlias(n) => n.location.as_ref(),
            AstNode::Macro(n) => n.location.as_ref(),
            AstNode::FileDoc(n) => n.location.as_ref(),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            AstNode::Module(_) => "module",
            AstNode::Use(_) => "use",
            AstNode::Struct(_) => "struct",
            AstNode::Enum(_) => "enum",
            AstNode::Trait(_) => "trait",
            AstNode::Impl(_) => "impl",
            AstNode::Function(_) => "function",
            AstNode::Const(_) => "const",
            AstNode::Static(_) => "static",
            AstNode::TypeAlias(_) => "type_alias",
            AstNode::Macro(_) => "macro",
            AstNode::FileDoc(_) => "file_doc",
        }
    }
}

/// Module declaration
#[derive(Debug, Clone)]
pub struct ModuleNode {
    pub name: String,
    pub visibility: Visibility,
    pub is_inline: bool,
    pub items: Vec<AstNode>,
    pub doc_comment: Option<String>,
    pub location: Option<SourceLocation>,
    /// A file-level module (Go's package clause) of a generated file: one
    /// whose header says `Code generated … DO NOT EDIT.`
    pub is_generated: bool,
}

/// Use/import statement
#[derive(Debug, Clone)]
pub struct UseNode {
    pub path: String,
    pub alias: Option<String>,
    pub is_glob: bool,
    pub visibility: Visibility,
    pub location: Option<SourceLocation>,
    /// The name the source module exports, for an import that binds one
    /// (`import { Address as Addr }`: `Address`; `from m import x`: `x`)
    pub imported_name: Option<String>,
    /// What tells this import apart from the file's other imports, when the
    /// path alone does not (one `import { A, B }` statement is two imports)
    pub key: Option<String>,
    /// The doc comment written above the import
    pub doc_comment: Option<String>,
}

/// Struct definition
#[derive(Debug, Clone)]
pub struct StructNode {
    pub name: String,
    pub visibility: Visibility,
    pub generics: Vec<GenericParam>,
    pub fields: Vec<FieldNode>,
    pub is_tuple: bool,
    pub is_unit: bool,
    pub doc_comment: Option<String>,
    pub attributes: Vec<String>,
    pub location: Option<SourceLocation>,
}

/// Enum definition
#[derive(Debug, Clone)]
pub struct EnumNode {
    pub name: String,
    pub visibility: Visibility,
    pub generics: Vec<GenericParam>,
    pub variants: Vec<EnumVariant>,
    pub doc_comment: Option<String>,
    pub attributes: Vec<String>,
    pub location: Option<SourceLocation>,
}

/// Enum variant
#[derive(Debug, Clone)]
pub struct EnumVariant {
    pub name: String,
    pub fields: Vec<FieldNode>,
    pub discriminant: Option<String>,
    pub doc_comment: Option<String>,
    /// From the line of its name to its end, where the parser reads it
    pub location: Option<SourceLocation>,
}

/// Trait definition
#[derive(Debug, Clone)]
pub struct TraitNode {
    /// The type text as declared, when the language writes one (Go:
    /// `interface { … }`)
    pub declared_type: Option<String>,
    pub name: String,
    pub visibility: Visibility,
    pub generics: Vec<GenericParam>,
    pub supertraits: Vec<String>,
    pub items: Vec<TraitItem>,
    pub is_unsafe: bool,
    pub is_auto: bool,
    pub doc_comment: Option<String>,
    pub attributes: Vec<String>,
    pub location: Option<SourceLocation>,
}

/// Item within a trait
#[derive(Debug, Clone)]
pub enum TraitItem {
    Method(FunctionNode),
    /// A member an interface declares (TypeScript `name: T;`)
    Field(FieldNode),
    Type(AssociatedType),
    Const(ConstNode),
}

/// Associated type
#[derive(Debug, Clone)]
pub struct AssociatedType {
    pub name: String,
    pub bounds: Vec<String>,
    pub default: Option<String>,
    pub doc_comment: Option<String>,
    pub location: Option<SourceLocation>,
}

/// Impl block
#[derive(Debug, Clone)]
pub struct ImplNode {
    pub self_type: Option<String>,
    pub trait_name: Option<String>,
    pub generics: Vec<GenericParam>,
    pub items: Vec<ImplItem>,
    pub is_unsafe: bool,
    pub is_negative: bool,
    pub doc_comment: Option<String>,
    pub location: Option<SourceLocation>,
}

/// Item within an impl block
#[derive(Debug, Clone)]
pub enum ImplItem {
    Method(FunctionNode),
    Type(AssociatedType),
    Const(ConstNode),
}

/// Function definition
#[derive(Debug, Clone)]
pub struct FunctionNode {
    pub name: String,
    pub visibility: Visibility,
    pub generics: Vec<GenericParam>,
    pub parameters: Vec<ParameterNode>,
    pub return_type: Option<String>,
    pub is_async: bool,
    pub is_const: bool,
    pub is_unsafe: bool,
    pub is_extern: bool,
    pub abi: Option<String>,
    pub body_calls: Vec<FunctionCall>,
    pub doc_comment: Option<String>,
    pub attributes: Vec<String>,
    pub location: Option<SourceLocation>,
}

/// Function parameter
#[derive(Debug, Clone)]
pub struct ParameterNode {
    pub name: String,
    pub type_annotation: Option<String>,
    pub is_self: bool,
    pub is_mutable: bool,
    pub is_reference: bool,
}

/// Function call within a body
#[derive(Debug, Clone)]
pub struct FunctionCall {
    pub callee: String,
    pub is_method: bool,
    pub location: Option<SourceLocation>,
}

/// Struct/enum field
#[derive(Debug, Clone)]
pub struct FieldNode {
    pub name: String,
    pub type_annotation: Option<String>,
    pub visibility: Visibility,
    /// An embedded (anonymous) field, as in Go: the field is named by its type.
    pub is_embedded: bool,
    pub doc_comment: Option<String>,
    pub attributes: Vec<String>,
    /// From the member's name (its type, for an embedded field) to its end
    pub location: Option<SourceLocation>,
    /// The text after its `=`, as written (a Python class attribute's value)
    pub initializer: Option<String>,
    /// The syntax marks it optional (TypeScript `name?:`, JSDoc `[name]`)
    pub is_optional: bool,
}

/// Generic parameter
#[derive(Debug, Clone)]
pub struct GenericParam {
    pub name: String,
    pub kind: GenericKind,
    pub bounds: Vec<String>,
    pub default: Option<String>,
}

/// Kind of generic parameter
#[derive(Debug, Clone)]
pub enum GenericKind {
    Type,
    Lifetime,
    Const,
}

/// Constant definition
#[derive(Debug, Clone)]
pub struct ConstNode {
    pub name: String,
    pub visibility: Visibility,
    pub type_annotation: Option<String>,
    pub value: Option<String>,
    /// A module-level binding that is not a constant by its language's
    /// convention (Python: a name that is not UPPER_CASE).
    pub is_variable: bool,
    pub doc_comment: Option<String>,
    pub location: Option<SourceLocation>,
}

/// Static variable
#[derive(Debug, Clone)]
pub struct StaticNode {
    pub name: String,
    pub visibility: Visibility,
    pub type_annotation: Option<String>,
    pub is_mutable: bool,
    pub doc_comment: Option<String>,
    pub location: Option<SourceLocation>,
}

/// Type alias
#[derive(Debug, Clone)]
pub struct TypeAliasNode {
    pub name: String,
    pub visibility: Visibility,
    pub generics: Vec<GenericParam>,
    pub aliased_type: String,
    pub doc_comment: Option<String>,
    pub location: Option<SourceLocation>,
    /// The members it declares (a JSDoc `@typedef`'s `@property` lines)
    pub fields: Vec<FieldNode>,
}

/// Macro definition
#[derive(Debug, Clone)]
pub struct MacroNode {
    pub name: String,
    pub is_declarative: bool,
    pub is_proc_macro: bool,
    pub doc_comment: Option<String>,
    pub location: Option<SourceLocation>,
}

/// A file's own doc, as written (markers removed, the lines joined with `\n`)
#[derive(Debug, Clone)]
pub struct FileDocNode {
    pub text: String,
    /// The file, and the lines the doc spans
    pub location: Option<SourceLocation>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_parsing() {
        assert_eq!(Visibility::from_tree_sitter(Some("pub")), Visibility::Public);
        assert_eq!(Visibility::from_tree_sitter(Some("pub(crate)")), Visibility::Crate);
        assert_eq!(Visibility::from_tree_sitter(None), Visibility::Private);
    }

    #[test]
    fn ast_node_kind() {
        let node = AstNode::Struct(StructNode {
            name: "Test".to_string(),
            visibility: Visibility::Public,
            generics: vec![],
            fields: vec![],
            is_tuple: false,
            is_unit: false,
            doc_comment: None,
            attributes: vec![],
            location: None,
        });
        assert_eq!(node.kind(), "struct");
        assert_eq!(node.name(), "Test");
    }

    /// One node of every kind, from Rust source.
    #[test]
    fn every_node_kind_has_its_name_and_kind() {
        let src = "//! File doc.\nuse std::fmt;\nmod m {}\npub struct S;\npub enum E { A }\npub trait T {}\nimpl T for S {}\nfn f() {}\nconst C: u8 = 1;\nstatic ST: u8 = 1;\ntype Al = u8;\nmacro_rules! mac { () => {} }\n";
        let nodes = crate::parser::RustParser::new().unwrap().parse_file(std::path::Path::new("lib.rs"), src).unwrap();
        let mut got: Vec<(&str, &str)> = nodes.iter().map(|n| (n.kind(), n.name())).collect();
        got.sort();
        assert_eq!(got, [("const", "C"), ("enum", "E"), ("file_doc", ""), ("function", "f"), ("impl", "S"), ("macro", "mac"),
                         ("module", "m"), ("static", "ST"), ("struct", "S"), ("trait", "T"), ("type_alias", "Al"), ("use", "std::fmt")]);
    }
}
