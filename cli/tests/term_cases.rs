//! Every term the ontology declares, and when a build writes it.
//!
//! Each row of `CASES` names a term, a fixture whose build writes it, and the
//! construct that makes the build write it. A term no build writes is in
//! `NEVER`, with the reason. A declared term in neither list fails, so a new
//! term arrives with its case, and a case its fixture stops producing fails
//! with its when-line.

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

use common::read;
use ontosys::ontology::declared::declared_terms;
use ontosys::ontology::ONTOLOGY_FILES;

const RDF_TYPE: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
const OWL: &str = "http://www.w3.org/2002/07/owl#";
const SH_NODE_SHAPE: &str = "http://www.w3.org/ns/shacl#NodeShape";

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Fixture {
    /// Every language, with most of what each declares.
    Languages,
    /// Generic defaults, a glob import, generated Go, a Go comment group, a
    /// Go interface call, a member typed through an import, a long initializer.
    Rare,
    /// Python and C functions of every growth class, bound, finding and
    /// assumption the analysis names.
    Growth,
    /// A second build that reads a claims file and a cost overlay.
    Inputs,
    /// A build that reads the narratives too: every position, kind and
    /// reason, a person, a Go comment group, a text file, a submodule; and
    /// its history, three commits of which the shallow file cuts the first
    /// (the third with a trailer of each key), then a merge in each merge
    /// form.
    Narratives,
}
use Fixture::*;

const FIXTURES: [Fixture; 5] = [Languages, Rare, Growth, Inputs, Narratives];

/// Why a declared term is never written by a build.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Why {
    Shape,
    Closed,
    Inverse,
    Catalog,
    Report,
    Dead,
}
use Why::*;

impl Why {
    fn reason(self) -> &'static str {
        match self {
            Shape => "a SHACL shape for checking complexity.nt: vocabulary, not data",
            Closed => "the class of a closed set: its individuals are written, and it is their type only in the ontology",
            Inverse => "an inverse, declared so a reader can follow a link both ways: only the forward link is written",
            Catalog => "a column of the cost catalog or a repository's overlay: read by a build, never written",
            Report => "written by `ontosys validate` into its validation report, never by a build",
            Dead => "no parser writes it yet: to be made live or removed",
        }
    }
}

/// Term, the fixture whose build writes it, and when a build writes it.
const CASES: &[(&str, Fixture, &str)] = &[
    // Written by a build of every language (`common::every_language`).
    ("co:Field", Languages, "a field of a struct, class, interface or enum variant"),
    ("co:File", Languages, "a Rust, Python, Go, TypeScript or JavaScript file"),
    ("co:Function", Languages, "a function or method of any language but C"),
    ("co:Module", Languages, "a Rust mod, or a Go package"),
    ("co:Parameter", Languages, "a parameter of a non-C function"),
    ("co:hasField", Languages, "a struct, trait or variant holding a field"),
    ("co:hasMethod", Languages, "a file, module, impl block or trait holding a function"),
    ("co:hasParameter", Languages, "a function with a parameter"),
    ("code:AnalysedFunction", Languages, "every function with a body"),
    ("code:Blocker", Languages, "a construct that keeps an upper bound unknown"),
    ("code:Build", Languages, "every build"),
    ("code:ExternalSymbol", Languages, "a call that settles on no single repository function"),
    ("code:GoModule", Languages, "a go.mod"),
    ("code:GrowthEstimate", Languages, "every function with a body"),
    ("code:IndirectCall", Languages, "a call through a pointer or callback (`fn(x)` with `op fn`)"),
    ("code:Loop", Languages, "a loop"),
    ("code:LoopShapeAssumption", Languages, "a classified loop"),
    ("code:O1", Languages, "a function with no loop"),
    ("code:ON", Languages, "one loop over an input"),
    ("code:SizeBound", Languages, "a loop bounded by an input's size"),
    ("code:UncostedCall", Languages, "a call to an external name with no catalog entry"),
    ("code:UnreadExtension", Languages, "a file in the repository the build did not read (README.md)"),
    ("code:UnstructuredFlow", Languages, "a backward goto"),
    ("code:assumes", Languages, "a bound that rests on an assumption"),
    ("code:assumptionText", Languages, "a bound that rests on an assumption"),
    ("code:baseType", Languages, "a typed member"),
    ("code:basis", Languages, "every function with a body"),
    ("code:blockedBy", Languages, "a function with a blocker"),
    ("code:blockerText", Languages, "a blocker"),
    ("code:boundClass", Languages, "a loop"),
    ("code:boundExpression", Languages, "a loop with a written bound"),
    ("code:build", Languages, "every build"),
    ("code:cParseErrorNodes", Languages, "a build that read C"),
    ("code:calls", Languages, "a function that calls something"),
    ("code:catalogVersion", Languages, "every build"),
    ("code:cognitive", Languages, "every function with a body"),
    ("code:commit", Languages, "a build inside a repository with a commit"),
    ("code:complexitySha256", Languages, "every build"),
    ("code:cyclomatic", Languages, "every function with a body"),
    ("code:definitionSha256", Languages, "every function with a body"),
    ("code:degree", Languages, "a function with a polynomial bound"),
    ("code:docEndLine", Languages, "a declaration with a doc comment"),
    ("code:docStartLine", Languages, "a declaration with a doc comment"),
    ("code:estimates", Languages, "every function with a body"),
    ("code:extension", Languages, "a file the build did not read"),
    ("code:externalCallCount", Languages, "every function with a body"),
    ("code:fanIn", Languages, "every function with a body"),
    ("code:fanOut", Languages, "every function with a body"),
    ("code:fileCount", Languages, "a file the build did not read"),
    ("code:filesFailed", Languages, "every build"),
    ("code:filesParsed", Languages, "every build"),
    ("code:filesRead", Languages, "every build"),
    ("code:graphSha256", Languages, "every build"),
    ("code:hasAssociatedType", Languages, "a Rust trait or impl with an associated type"),
    ("code:hasBlocker", Languages, "a function with a blocker"),
    ("code:importedName", Languages, "an import that takes a name from its module"),
    ("code:inFile", Languages, "every declaration, member and comment group"),
    ("code:inFunction", Languages, "a loop or finding"),
    ("code:inModule", Languages, "a Go file under a go.mod"),
    ("code:initializer", Languages, "a constant, variable or member with `= ...`"),
    ("code:inputsSha256", Languages, "every build"),
    ("code:isOptional", Languages, "a TypeScript `name?:` member"),
    ("code:isTest", Languages, "a Go _test.go file"),
    ("code:loopCount", Languages, "every function with a body"),
    ("code:loopDepth", Languages, "a loop"),
    ("code:lowerClass", Languages, "every function with a body"),
    ("code:maxLoopNesting", Languages, "every function with a body"),
    ("code:maxNesting", Languages, "every function with a body"),
    ("code:modulePath", Languages, "a go.mod's module statement"),
    ("code:notRead", Languages, "a file in the repository the build did not read"),
    ("code:ontosysCommit", Languages, "every build"),
    ("code:ontosysDirty", Languages, "every build"),
    ("code:ontosysVersion", Languages, "every build"),
    ("code:readsLanguage", Languages, "every language the build read"),
    ("code:reason", Languages, "a blocker"),
    ("code:redactEmails", Languages, "every build"),
    ("code:resolvesTo", Languages, "a call to a name only a macro defines"),
    ("code:selfCalls", Languages, "every function with a body"),
    ("code:sizeExpression", Languages, "a loop bounded by a size"),
    ("code:startLine", Languages, "a loop, blocker or finding"),
    ("code:statementCount", Languages, "every function with a body"),
    ("code:transitiveLoopDepth", Languages, "every function with a body"),
    ("code:typeRef", Languages, "a member whose base type is declared once in the tree"),
    ("code:typeShape", Languages, "a member whose type has wrappers (optional, list, pointer, map)"),
    ("code:upperClass", Languages, "a function whose body is all known"),
    ("code:workingTreeDirty", Languages, "a build inside a repository"),
    ("cx:Enum", Languages, "a C enum"),
    ("cx:EnumMember", Languages, "a C enumerator"),
    ("cx:ExternalSymbol", Languages, "a C call to a name the repository does not define once"),
    ("cx:Field", Languages, "a C struct or union member"),
    ("cx:Function", Languages, "a C function with a body"),
    ("cx:GlobalVariable", Languages, "a C file-scope variable"),
    ("cx:HeaderFile", Languages, "a .h file"),
    ("cx:Macro", Languages, "a #define"),
    ("cx:Prototype", Languages, "a C declaration without a body"),
    ("cx:SourceFile", Languages, "a .c file"),
    ("cx:Struct", Languages, "a C struct"),
    ("cx:SystemHeader", Languages, "an #include outside the repository"),
    ("cx:Typedef", Languages, "a C typedef"),
    ("cx:Union", Languages, "a C union"),
    ("cx:arity", Languages, "every C function"),
    ("cx:bodyHash", Languages, "every C function"),
    ("cx:calls", Languages, "a C call"),
    ("cx:complexity", Languages, "every C function"),
    ("cx:declaredIn", Languages, "a C prototype"),
    ("cx:declares", Languages, "a prototype with a definition"),
    ("cx:definedIn", Languages, "every C definition"),
    ("cx:endLine", Languages, "every C function"),
    ("cx:hasField", Languages, "a C struct or union"),
    ("cx:hasMember", Languages, "a C enum"),
    ("cx:includes", Languages, "an #include"),
    ("cx:index", Languages, "a C field or enumerator"),
    ("cx:isInline", Languages, "a C `inline` function"),
    ("cx:isStatic", Languages, "a C `static` function or variable"),
    ("cx:line", Languages, "a C declaration other than a function"),
    ("cx:macroParameters", Languages, "a function-like #define"),
    ("cx:parameters", Languages, "every C function"),
    ("cx:parseErrors", Languages, "every C file"),
    ("cx:path", Languages, "every C file"),
    ("cx:returnType", Languages, "every C function"),
    ("cx:signature", Languages, "a C function or prototype"),
    ("cx:startLine", Languages, "every C function"),
    ("cx:statementCount", Languages, "every C function"),
    ("cx:text", Languages, "a C typedef"),
    ("cx:typeText", Languages, "a C field or global variable"),
    ("cx:usesType", Languages, "a C function that uses a struct or union"),
    ("cx:value", Languages, "a #define's body, or an enumerator's `= 2`"),
    ("doap:Project", Languages, "every build: the repository's node"),
    ("ex:AssociatedType", Languages, "a Rust trait's `type Out;`"),
    ("ex:ConstParameter", Languages, "a Rust `const N: usize` generic parameter"),
    ("ex:Constant", Languages, "a const, or a Python module-level name in upper case"),
    ("ex:Enum", Languages, "a Rust or TypeScript enum"),
    ("ex:EnumVariant", Languages, "a variant of a Rust or TypeScript enum"),
    ("ex:Implementation", Languages, "a Rust impl block, or a Go receiver type's methods"),
    ("ex:Import", Languages, "a use, import or require"),
    ("ex:LifetimeParameter", Languages, "a Rust `'a` parameter"),
    ("ex:Macro", Languages, "a Rust `macro_rules!`"),
    ("ex:StaticVariable", Languages, "a Rust static"),
    ("ex:Struct", Languages, "a Rust or Go struct, a Python, TypeScript or JavaScript class"),
    ("ex:Trait", Languages, "a Rust trait, a Go or TypeScript interface"),
    ("ex:TypeAlias", Languages, "a type alias, or a Go named type"),
    ("ex:TypeParameter", Languages, "a generic type parameter"),
    ("ex:Variable", Languages, "a module-level Go var, TypeScript or JavaScript let or var, Python lower-case name"),
    ("ex:abi", Languages, "a function in a Rust `extern \"C\"` block"),
    ("ex:aliasedType", Languages, "a type alias's target, or a Go interface's text"),
    ("ex:defaultType", Languages, "a Rust associated type with a default (`type Out = u8;` in an impl)"),
    ("ex:discriminant", Languages, "a Rust enum variant with `= 3`"),
    ("ex:documentation", Languages, "a doc comment or docstring"),
    ("ex:endLine", Languages, "a declaration whose parser knows its last line"),
    ("ex:filePath", Languages, "every non-C file and declaration"),
    ("ex:forType", Languages, "a Rust impl block"),
    ("ex:hasAttribute", Languages, "a Rust attribute or Python decorator"),
    ("ex:hasEnum", Languages, "a file or module holding an enum"),
    ("ex:hasFile", Languages, "every file the build read"),
    ("ex:hasImport", Languages, "a file or module with an import"),
    ("ex:hasStruct", Languages, "a file or module holding a struct or class"),
    ("ex:hasSubmodule", Languages, "a Rust file holding a `mod`"),
    ("ex:hasTrait", Languages, "a file or module holding a trait or interface"),
    ("ex:hasTypeParameter", Languages, "a generic declaration"),
    ("ex:hasVariant", Languages, "an enum with a variant"),
    ("ex:implements", Languages, "a Rust `impl Trait for Type`"),
    ("ex:importAlias", Languages, "an import that renames (`List as L`)"),
    ("ex:importPath", Languages, "every import"),
    ("ex:isAsync", Languages, "every Rust, Python, JavaScript and TypeScript function"),
    ("ex:isConst", Languages, "every Rust function"),
    ("ex:isDeclarativeMacro", Languages, "a Rust `macro_rules!`"),
    ("ex:isEmbedded", Languages, "a Go struct field that embeds its type"),
    ("ex:isExtern", Languages, "a function in a Rust `extern` block"),
    ("ex:isMutable", Languages, "a `&mut` parameter or a `static mut`"),
    ("ex:isNegativeImpl", Languages, "a Rust `impl !Sync for T`"),
    ("ex:isReference", Languages, "a parameter taken by reference"),
    ("ex:isSelfParameter", Languages, "a method's self parameter"),
    ("ex:isTupleStruct", Languages, "a Rust tuple struct"),
    ("ex:isUnitStruct", Languages, "a Rust unit struct"),
    ("ex:isUnsafe", Languages, "every Rust function and trait, and an unsafe impl"),
    ("ex:language", Languages, "every non-C file"),
    ("ex:position", Languages, "a generic parameter"),
    ("ex:returnType", Languages, "a function with a written return type"),
    ("ex:startColumn", Languages, "every non-C declaration"),
    ("ex:startLine", Languages, "every non-C declaration"),
    ("ex:typeAnnotation", Languages, "a typed parameter, field, constant or variable"),
    ("ex:typeBound", Languages, "a bounded type parameter or associated type (`T: Display`)"),
    ("ex:variantIndex", Languages, "every enum variant"),
    ("ex:visibility", Languages, "every non-C declaration"),
    // Written for rare constructs (`Rare`).
    ("code:Comment", Rare, "a Go comment group set apart from a doc comment by a blank line (above `T`); only Go's parser keeps them"),
    ("code:candidates", Rare, "a Go interface method call two types implement (`s.Show()`)"),
    ("code:initializerTruncated", Rare, "an initializer over 4096 bytes (`BIG`)"),
    ("code:isGenerated", Rare, "a Go file headed `// Code generated ... DO NOT EDIT.`"),
    ("code:precededBy", Rare, "a Go comment group above a declaration"),
    ("code:text", Rare, "a Go comment group"),
    ("code:typeVia", Rare, "a member typed through an import (`home: os.PathLike`, `S fmt.Stringer`)"),
    ("cx:fieldType", Rare, "a C field whose type is a struct (`struct point a;`)"),
    ("ex:defaultValue", Rare, "a Rust generic parameter with a default (`T = u8`)"),
    ("ex:isGlobImport", Rare, "`use std::io::*;`"),
    // Written by the complexity analysis of Python and C functions (`Growth`).
    ("code:AmbiguousCall", Growth, "a method two classes define, one unbounded (`ambiguous`)"),
    ("code:BlockedCallee", Growth, "a call to an unbounded repository function (`blocked`)"),
    ("code:BuiltinReceiverAssumption", Growth, "a method on a receiver whose type is not written (`builtin`: xs.append)"),
    ("code:CallCycle", Growth, "two functions that call each other (`ping`, `pong`)"),
    ("code:CatalogCaseAssumption", Growth, "a catalog entry whose worst case is used over its amortized one (`amortized`: append)"),
    ("code:ConcatInLoop", Growth, "a string built by `+=` in a loop (`concat`)"),
    ("code:ConstantBound", Growth, "a loop over a constant (`constant_loop`)"),
    ("code:ConstantNameAssumption", Growth, "a loop bounded by an upper-case name (`LIMIT`)"),
    ("code:CyclicCall", Growth, "a call inside a call cycle (`ping`)"),
    ("code:DataDependentLoop", Growth, "a loop the text does not bound (`walk`, to the end of a list)"),
    ("code:Finding", Growth, "a shape worth attention (`sort_each`)"),
    ("code:HalvingBound", Growth, "a loop that halves its counter (`halving`)"),
    ("code:LinearCallInLoopCondition", Growth, "`strlen` in a C loop condition (`count`)"),
    ("code:ListMembershipInLoop", Growth, "`x in list` inside a loop (`member`)"),
    ("code:MergedDefinitionsAssumption", Growth, "two #ifdef definitions of one C function (`pick`)"),
    ("code:OExp", Growth, "unmemoised double recursion (`fib`)"),
    ("code:OLogN", Growth, "a halving loop (`halving`)"),
    ("code:ON2", Growth, "two nested loops (`quadratic`)"),
    ("code:ON3", Growth, "three nested loops (`cubic`)"),
    ("code:ONK", Growth, "four nested loops (`quartic`)"),
    ("code:ONLogN", Growth, "a sort (`sorted_once`)"),
    ("code:SameCollectionNestedLoops", Growth, "two loops over one collection (`quadratic`)"),
    ("code:SentinelBound", Growth, "a loop that runs until its collection is empty (`shrink`)"),
    ("code:SortInLoop", Growth, "a sort inside a loop (`sort_each`)"),
    ("code:Unbounded", Growth, "`while True` (`forever`)"),
    ("code:UnboundedLoop", Growth, "`while True` (`forever`)"),
    ("code:UnknownBound", Growth, "a loop whose bound the text does not fix (`walk`)"),
    ("code:UnmemoizedMultiRecursion", Growth, "two recursive calls without a cache (`fib`)"),
    ("code:Unparsed", Growth, "a C body with a syntax error (`broken`)"),
    ("code:base", Growth, "an exponential bound (`fib`)"),
    ("code:blockedCallee", Growth, "a call to an unbounded repository function (`blocked`)"),
    ("code:definitionCount", Growth, "two #ifdef definitions of one C function (`pick`)"),
    ("code:evidenceText", Growth, "a finding"),
    ("code:exactForm", Growth, "a bound rounded up to its class (`sort_each`: n^2 log n)"),
    ("code:findingKind", Growth, "a finding"),
    ("code:inCallCycle", Growth, "a function in a call cycle (`ping`)"),
    ("code:memberCount", Growth, "a call cycle (`ping`, `pong`)"),
    // Written from claims and a cost overlay a second build reads (`Inputs`).
    ("code:Claim", Inputs, "a claim in .ontosys/claims/complexity.ttl"),
    ("code:Current", Inputs, "a claim made against the function's current definition (`f`)"),
    ("code:OverlayCapAssumption", Inputs, "a loop over a size the overlay caps (`capped`: npos)"),
    ("code:OverlayCostAssumption", Inputs, "a call to a function the overlay costs (`uses_lookup`)"),
    ("code:Stale", Inputs, "a claim made against another definition (`g`)"),
    ("code:about", Inputs, "a claim"),
    ("code:claimStatus", Inputs, "a claim"),
    ("code:madeAgainst", Inputs, "a claim"),
    ("code:madeAt", Inputs, "a claim"),
    ("code:madeBy", Inputs, "a claim"),
    ("code:sizeMeaning", Inputs, "a claim"),
    // Written to narratives.jsonl by a build that reads the narratives (`Narratives`).
    ("code:AboveDeclaration", Narratives, "a plain comment on the line above a declaration (`// Above a function.`)"),
    ("code:AmbiguousMention", Narratives, "a mention more than one candidate in scope has the name of (`new`: Point's and Other's)"),
    ("code:Caution", Narratives, "a comment with `SAFETY:`"),
    ("code:Commit", Narratives, "every commit HEAD and the refs reach"),
    ("code:Deprecated", Narratives, "a doc with `@deprecated`"),
    ("code:Doc", Narratives, "a doc comment or docstring"),
    ("code:DocumentSection", Narratives, "a part of a document from its heading (docs/guide.md, docs/notes.rst)"),
    ("code:Elsewhere", Narratives, "a comment apart from any declaration (`// TODO: alone.`)"),
    ("code:FileChangedSinceCommit", Narratives, "a comment in a file the working tree has changed (src/changed.rs)"),
    ("code:FileHeader", Narratives, "a plain comment opening a file (`// Code generated ...`)"),
    ("code:Generated", Narratives, "a line `Code generated ... DO NOT EDIT`"),
    ("code:GitLabMergeRequest", Narratives, "a merge commit with `See merge request grp/proj!34`"),
    ("code:InSyntaxError", Narratives, "a doc inside a syntax error (web/broken.ts)"),
    ("code:InsideBody", Narratives, "a comment inside a function's body"),
    ("code:Licence", Narratives, "a comment with `SPDX-License-Identifier`"),
    ("code:Mention", Narratives, "a name in a code span of a comment (`Point::new`)"),
    ("code:MergePullRequest", Narratives, "a merge commit `Merge pull request #7 from ann/feat`"),
    ("code:MergeRequest", Narratives, "every request a commit names (#7, #12, #34)"),
    ("code:NarrativesRead", Narratives, "every build that reads the narratives"),
    ("code:NoMatch", Narratives, "a mention nothing in scope has the name of (`missing`; `depth` above helper, outside its scope)"),
    ("code:NoScope", Narratives, "a bare name in a document (`f` in docs/guide.md)"),
    ("code:NotInGraph", Narratives, "a comment in a committed file the graph does not hold (src/ignored.rs)"),
    ("code:NotInHistory", Narratives, "a note on a commit the shallow file cuts off (the first)"),
    ("code:Note", Narratives, "a note (`git notes add`)"),
    ("code:Person", Narratives, "a name and address in a text (`Ann Example <ann@example.org>`)"),
    ("code:Ref", Narratives, "HEAD, a branch (main)"),
    ("code:SquashSubject", Narratives, "a subject ending `(#12)`"),
    ("code:Tag", Narratives, "an annotated tag (v1)"),
    ("code:Task", Narratives, "a comment with `TODO`"),
    ("code:TextFile", Narratives, "a committed file the graph does not hold (src/ignored.rs)"),
    ("code:Trailer", Narratives, "a trailer `Approved-by: Bo Example <bo@example.org>` (`Third (#12)`)"),
    ("code:Trailing", Narratives, "a comment after code on its line (`// across`)"),
    ("code:UnreadSubmodule", Narratives, "a gitlink (vendor/lib)"),
    ("code:ackedBy", Narratives, "a trailer `Acked-by:` naming someone (`Third (#12)`)"),
    ("code:annotates", Narratives, "a note on a commit read (HEAD)"),
    ("code:authoredBy", Narratives, "every commit (`Ann Example <ann@example.org>` after the first)"),
    ("code:blob", Narratives, "every comment"),
    ("code:blobsMissing", Narratives, "every build that reads the narratives"),
    ("code:builtAs", Narratives, "HEAD's commit"),
    ("code:candidateCount", Narratives, "an ambiguous mention (`new`: 2)"),
    ("code:cc", Narratives, "a trailer `Cc:` naming someone (`Third (#12)`)"),
    ("code:coAuthoredBy", Narratives, "a trailer `Co-authored-by:` naming someone (`Third (#12)`)"),
    ("code:commentsFound", Narratives, "every build that reads the narratives"),
    ("code:commentsInside", Narratives, "a comment inside a declaration"),
    ("code:commentsKept", Narratives, "every build that reads the narratives"),
    ("code:commitsFound", Narratives, "every build that reads the narratives"),
    ("code:commitsKept", Narratives, "every build that reads the narratives"),
    ("code:committedAt", Narratives, "every commit"),
    ("code:committedBy", Narratives, "every commit"),
    ("code:documents", Narratives, "a doc comment, a docstring, a trailing comment on a member"),
    ("code:endByte", Narratives, "every comment"),
    ("code:endOffset", Narratives, "every mention"),
    ("code:form", Narratives, "every merge request"),
    ("code:gitlink", Narratives, "a gitlink (vendor/lib)"),
    ("code:helpedBy", Narratives, "a trailer `Helped-by:` naming someone (`Third (#12)`)"),
    ("code:inNotesRef", Narratives, "every note"),
    ("code:includesCommit", Narratives, "a request merged by a merge commit (#7, #34)"),
    ("code:islands", Narratives, "every build that reads the narratives"),
    ("code:kind", Narratives, "a comment with a marker (`TODO`, `SAFETY:`)"),
    ("code:linksFailed", Narratives, "every build that reads the narratives"),
    ("code:lossyFiles", Narratives, "every build that reads the narratives"),
    ("code:lossyMessages", Narratives, "every build that reads the narratives"),
    ("code:mentionIn", Narratives, "every mention"),
    ("code:mentions", Narratives, "a mention one candidate in scope has the name of (`Point::new`, `helper()`, `self.x`; `depth` inside helper, its parameter), or a file of the built commit (`src/lib.rs:2-3`, `docs/guide.md`)"),
    ("code:mentionsEndLine", Narratives, "a path with lines (`src/lib.rs:2-3`: 3)"),
    ("code:mentionsFound", Narratives, "every build that reads the narratives"),
    ("code:mentionsKept", Narratives, "every build that reads the narratives"),
    ("code:mentionsLine", Narratives, "a path with lines (`src/lib.rs:2-3`: 2)"),
    ("code:mentionsLinked", Narratives, "every build that reads the narratives"),
    ("code:mentionsPerson", Narratives, "a name and address in a text (`Ann Example <ann@example.org>`)"),
    ("code:mergeRequests", Narratives, "every build that reads the narratives"),
    ("code:mergedAs", Narratives, "every merge request"),
    ("code:notesFound", Narratives, "every build that reads the narratives"),
    ("code:notesKept", Narratives, "every build that reads the narratives"),
    ("code:number", Narratives, "every merge request"),
    ("code:ofBuild", Narratives, "every build that reads the narratives"),
    ("code:parent", Narratives, "a commit with a parent read (`Third (#12)`)"),
    ("code:person", Narratives, "a trailer `Approved-by: Bo Example <bo@example.org>` (`Third (#12)`)"),
    ("code:position", Narratives, "every comment"),
    ("code:precedes", Narratives, "a plain comment on the line above a declaration"),
    ("code:refName", Narratives, "every ref"),
    ("code:refOf", Narratives, "every ref"),
    ("code:reportedBy", Narratives, "a trailer `Reported-by:` naming someone (`Third (#12)`)"),
    ("code:resolvedAt", Narratives, "every mention in a commit message (`helper` in `Third (#12)`)"),
    ("code:reviewedBy", Narratives, "a trailer `Reviewed-by:` naming someone (`Third (#12)`)"),
    ("code:sameRunAs", Narratives, "a Go comment group the graph keeps (above `T`)"),
    ("code:shallow", Narratives, "every build that reads the narratives"),
    ("code:shallowBoundary", Narratives, "a commit the shallow file lists, its parent not read (`Second.`)"),
    ("code:signedOffBy", Narratives, "a trailer `Signed-off-by:` naming someone (`Third (#12)`)"),
    ("code:startByte", Narratives, "every comment"),
    ("code:startOffset", Narratives, "every mention"),
    ("code:subject", Narratives, "every commit"),
    ("code:submoduleNotRead", Narratives, "a gitlink (vendor/lib)"),
    ("code:suggestedBy", Narratives, "a trailer `Suggested-by:` naming someone (`Third (#12)`)"),
    ("code:tagObject", Narratives, "a ref naming an annotated tag (v1)"),
    ("code:taggedBy", Narratives, "an annotated tag (v1)"),
    ("code:tags", Narratives, "an annotated tag of a commit (v1)"),
    ("code:tagsFound", Narratives, "every build that reads the narratives"),
    ("code:tagsKept", Narratives, "every build that reads the narratives"),
    ("code:testedBy", Narratives, "a trailer `Tested-by:` naming someone (`Third (#12)`)"),
    ("code:textsDiffering", Narratives, "every build that reads the narratives"),
    ("code:tip", Narratives, "a ref naming a commit"),
    ("code:title", Narratives, "a request whose commit states a title (`Feat title`, `Third`)"),
    ("code:touched", Narratives, "a commit adding a file the built commit holds (feat.txt)"),
    ("code:touchedUnread", Narratives, "every build that reads the narratives"),
    ("code:documentsRead", Narratives, "every build that reads the narratives"),
    ("code:heading", Narratives, "a section opened by a heading (`# Guide`)"),
    ("code:level", Narratives, "a section opened by a heading (`Setup` underlined with `-`, level 2)"),
    ("code:sectionsFound", Narratives, "every build that reads the narratives"),
    ("code:sectionsKept", Narratives, "every build that reads the narratives"),
    ("code:trailerKey", Narratives, "a trailer `Approved-by: Bo Example <bo@example.org>` (`Third (#12)`)"),
    ("code:trailerPerson", Narratives, "a trailer `Approved-by: Bo Example <bo@example.org>` (`Third (#12)`)"),
    ("code:unlinkedBecause", Narratives, "a comment linked to nothing, with its reason"),
    ("code:unlinkedCount", Narratives, "every build that reads the narratives"),
];

/// Declared terms no build writes.
const NEVER: &[(&str, Why)] = &[
    ("code:AnalysedFunctionShape", Shape),
    ("code:AssumptionKindShape", Shape),
    ("code:BlockReasonShape", Shape),
    ("code:BlockerShape", Shape),
    ("code:BoundClassShape", Shape),
    ("code:CallCycleShape", Shape),
    ("code:ClaimShape", Shape),
    ("code:ClaimStatusShape", Shape),
    ("code:CostEntryShape", Shape),
    ("code:FindingKindShape", Shape),
    ("code:FindingShape", Shape),
    ("code:GrowthClassShape", Shape),
    ("code:GrowthEstimateShape", Shape),
    ("code:LoopShape", Shape),
    ("code:MacroLinkShape", Shape),
    ("code:SizeCapShape", Shape),
    ("code:TierAShape", Shape),
    ("code:AssumptionKind", Closed),
    ("code:BlockReason", Closed),
    ("code:BoundClass", Closed),
    ("code:ClaimStatus", Closed),
    ("code:CommentPosition", Closed),
    ("code:MergeRequestForm", Closed),
    ("code:FindingKind", Closed),
    ("code:GrowthClass", Closed),
    ("code:NarrativeKind", Closed),
    ("code:UnlinkedReason", Closed),
    ("code:hasDeclaration", Inverse),
    ("code:hasEstimate", Inverse),
    ("code:holds", Inverse),
    ("cx:defines", Inverse),
    ("code:CostEntry", Catalog),
    ("code:SizeCap", Catalog),
    ("code:amortizedClass", Catalog),
    ("code:averageClass", Catalog),
    ("code:callbackArg", Catalog),
    ("code:cappedBy", Catalog),
    ("code:growsArg", Catalog),
    ("code:iterates", Catalog),
    ("code:language", Catalog),
    ("code:operation", Catalog),
    ("code:receiverType", Catalog),
    ("code:sizeName", Catalog),
    ("code:sizeOf", Catalog),
    ("code:source", Catalog),
    ("code:worstClass", Catalog),
    ("code:UnevaluatedCheck", Report),
    ("code:unevaluated", Report),
    ("ex:calls", Dead),
    ("ex:isAutoTrait", Dead),
    ("ex:isProcMacro", Dead),
];

const GROWTH_PY: &str = r#"LIMIT = 8
SIZE = 3


class Node:
    """A node."""

    next: "Node" = None


def quadratic(xs):
    for x in xs:
        for y in xs:
            pass


def cubic(xs, ys, zs):
    for x in xs:
        for y in ys:
            for z in zs:
                pass


def quartic(a, b, c, d):
    for w in a:
        for x in b:
            for y in c:
                for z in d:
                    pass


def halving(n):
    while n > 1:
        n = n // 2


def sort_each(xs):
    for x in xs:
        xs.sort()


def sorted_once(xs):
    return sorted(xs)


def constant_loop():
    for i in range(LIMIT):
        pass


def fib(n):
    if n < 2:
        return n
    return fib(n - 1) + fib(n - 2)


def concat(xs):
    s = ''
    for x in xs:
        s += f'{x},'
    return s


def member(xs):
    seen = []
    for x in xs:
        if x in seen:
            pass


def walk(node):
    while node is not None:
        node = node.next


def forever():
    while True:
        pass


def shrink(q):
    while q:
        q = q[1:]


def ping(n):
    return pong(n - 1) if n else 0


def pong(n):
    return ping(n - 1) if n else 0


def blocked(xs):
    forever()


def builtin(xs):
    xs.append(1)


def amortized(xs):
    out = []
    for x in xs:
        out.append(x)
    return out


def ambiguous(o):
    o.run()


class A:
    def run(self):
        pass


class B:
    def run(self):
        while True:
            pass
"#;

const PICK_C: &str = r#"#include <string.h>
struct point { int x; int y; };
struct line { struct point a; struct point b; };
#ifdef FAST
int pick(int n) { return n; }
#else
int pick(int n) { int s = 0; for (int i = 0; i < n; i++) s += i; return s; }
#endif
int count(char *s) { int c = 0; for (int i = 0; i < strlen(s); i++) c++; return c; }
"#;

const BROKEN_C: &str = "int broken(int n) { int x = (n + ; return x; }\nint fine(int n) { return n; }\n";

const RARE_RS: &str = r#"use std::io::*;
pub struct Buf<T = u8, const N: usize = 4> {
    data: [T; N],
}
"#;

const RARE_GO: &str = r#"// Code generated by hand. DO NOT EDIT.

package gen

import "fmt"

type Shower interface{ Show() }

// Kept apart from T's doc by a blank line.

// T holds a stringer.
type T struct{ S fmt.Stringer }

func (t T) Show() {}

type U struct{}

func (u U) Show() {}

func Use(s Shower) { s.Show() }
"#;

const SHAPES_C: &str = "struct point { int x; int y; };\nstruct line { struct point a; struct point b; };\n";

/// `{x5000}` stands for an initializer of 5000 bytes.
const RARE_PY: &str = r#"import os

BIG = "{x5000}"


class Node:
    """A node."""

    home: os.PathLike = None
"#;

const CALC_PY: &str = r#"def f(xs):
    for x in xs:
        for y in xs:
            pass


def g(xs):
    for x in xs:
        pass


def lookup(table, key):
    return table[key]


def uses_lookup(table, keys):
    for k in keys:
        lookup(table, k)


def capped(npos):
    for i in range(npos):
        pass
"#;

/// A file of each language with every comment position and kind; a person
/// in a Rust comment and in a Python docstring; a Go comment group the graph
/// keeps; a syntax error; a file the working tree changes after the commit,
/// and one the graph is told to ignore.
const NARRATIVE_FILES: &[(&str, &str)] = &[
    ("Cargo.toml", "[package]\nname = \"n\"\nversion = \"0.1.0\"\n"),
    (
        "src/lib.rs",
        "//! SPDX-License-Identifier: MIT\n\n/// A point.\npub struct Point {\n    pub x: i32, // across\n}\n\n// Above a function.\npub fn f() -> i32 {\n    // SAFETY: none needed; thanks to Ann Example <ann@example.org>.\n    1\n}\n\n// TODO: alone.\n\npub fn g() {}\n\nimpl Point {\n    pub fn new() -> Point {\n        Point { x: 0 }\n    }\n}\n\npub struct Other;\n\nimpl Other {\n    pub fn new() -> Other {\n        Other\n    }\n}\n\n// Uses `Point::new`, `new`, `helper()`, `self.x`, `depth`, `missing` and `None`.\npub fn helper(depth: u8) {\n    // Halves `depth`; see src/lib.rs:2-3 and docs/guide.md.\n    _ = depth / 2;\n}\n",
    ),
    ("src/changed.rs", "/// Before.\npub fn c() {}\n"),
    ("src/ignored.rs", "/// Not in the graph.\npub fn i() {}\n"),
    ("pkg/mod.py", "\"\"\"The module.\n\n@author Ann Example <ann@example.org>\n\"\"\"\n\n\ndef f():\n    \"\"\"F.\"\"\"\n"),
    ("go.mod", "module example.com/m\n\ngo 1.21\n"),
    ("gen/gen.go", RARE_GO),
    ("web/app.ts", "/** @deprecated Use B. */\nexport class A {}\n"),
    ("web/broken.ts", "class X {\n  m(: void {\n    /** In error. */\n    n() {}\n  }\n}\n"),
    ("docs/guide.md", "---\ntitle: Guide\n---\n# Guide\n\nRead `f` in src/lib.rs.\n\n```sh\n# not a heading\n```\n\nSetup\n-----\n\nRun it.\n"),
    ("docs/notes.rst", "=====\nNotes\n=====\n\nSome notes.\n\nDetails\n-------\n\nMore.\n"),
];

/// The repository of `NARRATIVE_FILES` with a gitlink and two more commits,
/// the shallow file listing the first of them; its working tree then
/// changes one file and ignores another, and a build reads the narratives.
fn narratives() -> PathBuf {
    let data = common::build_with_gitlink("narratives", NARRATIVE_FILES, "vendor/lib", "0123456789abcdef0123456789abcdef01234567");
    let repo = data.parent().and_then(Path::parent).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git").args(["-c", "user.name=Ann Example", "-c", "user.email=ann@example.org"]).args(args).current_dir(repo).output().unwrap();
        assert!(out.status.success(), "git {args:?}");
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    git(&["commit", "-q", "--allow-empty", "-m", "Second."]);
    let keys = ["Signed-off-by", "Co-authored-by", "Reviewed-by", "Acked-by", "Tested-by", "Reported-by", "Suggested-by", "Helped-by", "Cc", "Approved-by"];
    let trailers: String = keys.iter().map(|key| format!("{key}: Bo Example <bo@example.org>\n")).collect();
    git(&["commit", "-q", "--allow-empty", "-m", &format!("Third (#12)\n\nCalls `helper`.\n\n{trailers}")]);
    let root = git(&["rev-list", "--max-parents=0", "HEAD"]);
    git(&["notes", "add", "-m", "On the first commit.", &root]);
    std::fs::write(repo.join(".git/shallow"), git(&["rev-parse", "HEAD~1"]) + "\n").unwrap();
    for (branch, message) in [("feat", "Merge pull request #7 from ann/feat\n\nFeat title"), ("g", "Merge branch 'g' into 'main'\n\nG title\n\nSee merge request grp/proj!34")] {
        git(&["checkout", "-q", "-b", branch]);
        std::fs::write(repo.join(format!("{branch}.txt")), "On a branch.\n").unwrap();
        git(&["add", &format!("{branch}.txt")]);
        git(&["commit", "-q", "-m", "On a branch."]);
        git(&["checkout", "-q", "-"]);
        git(&["merge", "-q", "--no-ff", branch, "-m", message]);
    }
    git(&["tag", "-a", "v1", "-m", "Release one."]);
    git(&["notes", "add", "-m", "Seen.", "HEAD"]);
    std::fs::write(repo.join("src/changed.rs"), "// edited\n/// Before.\npub fn c() {}\n").unwrap();
    std::fs::write(repo.join(".gitignore"), "src/ignored.rs\n.ontosys/\n").unwrap();
    common::ontosys(&data, &["build", "--narratives"]);
    data
}

impl Fixture {
    fn build(self) -> PathBuf {
        match self {
            Languages => common::every_language("cases"),
            Rare => {
                let consts = RARE_PY.replace("{x5000}", &"x".repeat(5000));
                common::build("rare", &[
                    ("Cargo.toml", "[package]\nname = \"t\"\nversion = \"0.1.0\"\n"),
                    ("src/lib.rs", RARE_RS),
                    ("go.mod", "module example.com/g\n\ngo 1.21\n"),
                    ("gen/gen.go", RARE_GO),
                    ("csrc/shapes.c", SHAPES_C),
                    ("pkg/consts.py", &consts),
                ])
            }
            Growth => common::build("growth", &[("pkg/growth.py", GROWTH_PY), ("csrc/pick.c", PICK_C), ("csrc/broken.c", BROKEN_C)]),
            Inputs => inputs(),
            Narratives => narratives(),
        }
    }
}

/// The first build gives `f` and `g` their definition sha256. A claim made
/// against `f`'s is current, one made against another is stale. The overlay
/// caps `npos` and costs `lookup`. The second build reads both.
fn inputs() -> PathBuf {
    let data = common::build("inputs", &[("pkg/calc.py", CALC_PY)]);
    let repo = data.parent().and_then(Path::parent).unwrap();
    let graph = read(&data, "graph.nt");
    let definition = |name: &str| {
        let tail = format!("/fn/{name}> <https://ontosys.io/ns/code#definitionSha256> \"");
        let line = graph.lines().find(|l| l.contains(&tail)).unwrap_or_else(|| panic!("no definitionSha256 for {name}"));
        (line[1..line.find('>').unwrap()].to_string(), line.split('"').nth(1).unwrap().to_string())
    };
    let ((f, f_sha), (g, _)) = (definition("f"), definition("g"));
    let claim = |about: &str, against: &str, upper: &str| {
        format!("[] a code:Claim ; code:about <{about}> ; code:madeAgainst \"{against}\" ;\n  \
             code:upperClass code:{upper} ; code:lowerClass code:O1 ; code:sizeMeaning \"n = len(xs)\" ;\n  \
             code:madeBy \"a reader\" ; code:madeAt \"2026-12-19\" .\n")
    };
    let prefix = "@prefix code: <https://ontosys.io/ns/code#> .\n";
    std::fs::create_dir_all(repo.join(".ontosys/claims")).unwrap();
    std::fs::write(repo.join(".ontosys/claims/complexity.ttl"), format!("{prefix}{}{}", claim(&f, &f_sha, "ON2"), claim(&g, &"0".repeat(64), "ON"))).unwrap();
    std::fs::write(
        repo.join(".ontosys/cost-catalog.ttl"),
        format!(
            "{prefix}[] a code:SizeCap ; code:sizeName \"npos\" ; code:cappedBy \"MAXNUMPOS\" .\n\
             [] a code:CostEntry ; code:language \"python\" ; code:operation \"lookup\" ; code:worstClass code:OLogN ;\n  \
             code:sizeOf \"arg1\" ; code:source \"read 2026-12-19\" .\n"
        ),
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_ontosys")).arg("build").current_dir(repo).output().unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    data
}

/// What one fixture's build wrote: its text, and each IRI by its position.
struct Written {
    text: String,
    predicates: BTreeSet<String>,
    types: BTreeSet<String>,
    objects: BTreeSet<String>,
}

impl Written {
    fn read(data: &Path) -> Written {
        let mut text = ["graph.nt", "complexity.nt", "build.nt"].map(|f| read(data, f)).concat();
        text += &ontosys::narratives::to_ntriples(&read(data, "narratives.jsonl")).expect("narratives.jsonl reads as RDF");
        let (mut predicates, mut types, mut objects) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
        for line in text.lines() {
            let mut parts = line.splitn(3, ' ');
            let (Some(_), Some(p), Some(o)) = (parts.next(), parts.next(), parts.next()) else { continue };
            let p = p.trim_start_matches('<').trim_end_matches('>');
            if let Some(o) = o.strip_prefix('<').and_then(|o| o.split_once('>')).map(|(o, _)| o.to_string()) {
                if p == RDF_TYPE { types.insert(o) } else { objects.insert(o) };
            }
            predicates.insert(p.to_string());
        }
        Written { text, predicates, types, objects }
    }
}

/// Each fixture, built once for all the tests of this file.
fn written(fixture: Fixture) -> &'static Written {
    static BUILT: OnceLock<BTreeMap<Fixture, Written>> = OnceLock::new();
    &BUILT.get_or_init(|| {
        std::thread::scope(|s| {
            let builds: Vec<_> = FIXTURES.iter().map(|&f| s.spawn(move || (f, Written::read(&f.build())))).collect();
            builds.into_iter().map(|b| b.join().unwrap()).collect()
        })
    })[&fixture]
}

fn full(term: &str) -> String {
    let (prefix, local) = term.split_once(':').unwrap_or_else(|| panic!("{term}: no prefix"));
    let ns = match prefix {
        "code" => "https://ontosys.io/ns/code#",
        "cx" => "https://ontosys.io/ns/c#",
        "ex" => "http://example.org/code/",
        "co" => "http://codeontology.org/ontology/",
        "doap" => "http://usefulinc.com/ns/doap#",
        _ => panic!("{term}: unknown prefix"),
    };
    format!("{ns}{local}")
}

/// Every term the ontology files declare, with its types, but the files' own
/// owl:Ontology headers.
fn declared() -> BTreeMap<String, BTreeSet<String>> {
    let texts: Vec<&str> = ONTOLOGY_FILES.iter().map(|(_, text)| *text).collect();
    let mut terms = declared_terms(&texts);
    terms.retain(|_, types| !types.contains(&format!("{OWL}Ontology")));
    terms
}

/// The position a term holds when a build writes it.
fn position(types: &BTreeSet<String>) -> Option<&'static str> {
    let is = |t: &str| types.contains(&format!("{OWL}{t}"));
    if is("Class") {
        Some("the type of a node")
    } else if is("NamedIndividual") {
        Some("an object")
    } else if types.iter().any(|t| t.ends_with("Property")) {
        Some("a predicate")
    } else {
        None
    }
}

#[test]
fn every_declared_term_has_a_case_or_a_reason() {
    let declared = declared();
    let mut listed = BTreeSet::new();
    let mut problems = Vec::new();
    for term in CASES.iter().map(|c| c.0).chain(NEVER.iter().map(|n| n.0)) {
        if !listed.insert(full(term)) {
            problems.push(format!("{term} is listed twice"));
        }
    }
    for iri in declared.keys().filter(|iri| !listed.contains(*iri)) {
        problems.push(format!("{iri} is declared, with no case and no reason"));
    }
    for iri in listed.iter().filter(|iri| !declared.contains_key(*iri)) {
        problems.push(format!("{iri} is listed, but not declared"));
    }
    for (term, why) in NEVER {
        let shape = declared.get(&full(term)).is_some_and(|types| types.contains(SH_NODE_SHAPE));
        if shape != (*why == Shape) {
            problems.push(format!("{term}: a never-written term is a shape exactly when its reason is Shape"));
        }
    }
    assert!(problems.is_empty(), "the tables do not match the ontology:\n{}", problems.join("\n"));
}

#[test]
fn every_case_is_written_by_its_fixture() {
    let declared = declared();
    let mut failures = Vec::new();
    for (term, fixture, when) in CASES {
        let iri = full(term);
        let Some(at) = declared.get(&iri).and_then(position) else {
            failures.push(format!("{term} is not a declared class, individual or property"));
            continue;
        };
        let w = written(*fixture);
        let set = match at {
            "the type of a node" => &w.types,
            "an object" => &w.objects,
            _ => &w.predicates,
        };
        if !set.contains(&iri) {
            failures.push(format!("{term} is not {at} in the {fixture:?} build, which should hold: {when}"));
        }
    }
    assert!(failures.is_empty(), "{} of {} cases fail:\n{}", failures.len(), CASES.len(), failures.join("\n"));
}

#[test]
fn no_never_term_is_written() {
    let mut failures = Vec::new();
    for fixture in FIXTURES {
        let w = written(fixture);
        for (term, why) in NEVER {
            if w.text.contains(&format!("<{}>", full(term))) {
                failures.push(format!("the {fixture:?} build writes {term}, listed as never written: {}", why.reason()));
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// Every fixture's build, its narratives and build record included, conforms
/// to the shapes ontosys ships, checked inside ontosys: what a build writes is
/// what its shapes say, in every language and every input.
#[test]
fn every_fixture_build_conforms_to_the_shipped_shapes() {
    use ontosys::shapes::{validate, Data, Shapes, Verdict};
    let shapes = Shapes::shipped();
    let mut failures = Vec::new();
    for f in FIXTURES {
        let data = Data::read_ntriples(&[&written(f).text]).expect("a build reads as N-Triples");
        let r = validate(&shapes, &data);
        if r.verdict() != Verdict::Conforms || r.checks == 0 {
            failures.push(format!("{f:?}: {}", r.text(10)));
        }
    }
    assert!(failures.is_empty(), "builds that do not conform to their own shapes:\n{}", failures.join("\n"));
}
