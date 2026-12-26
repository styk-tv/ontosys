//! # Graph Builder
//!
//! Transforms AST nodes into RDF triples following CodeOntology mappings.
//!
//! ## Ontology Mappings
//!
//! | Rust Construct | RDF Class              | Properties                    |
//! |----------------|------------------------|-------------------------------|
//! | struct         | code:Struct            | hasField, visibility          |
//! | enum           | code:Enum              | hasVariant, visibility        |
//! | trait          | code:Trait             | hasMethod, supertraits        |
//! | impl           | code:Implementation    | implements, forType           |
//! | fn             | co:Function            | hasParameter, returnType      |
//! | mod            | co:Module              | contains, visibility          |
//! | use            | code:Import            | importPath, importAlias       |

use crate::ontology::*;
use crate::parser::*;
use crate::pipeline::PipelineError;

/// Builder for constructing RDF graphs from AST nodes
pub struct GraphBuilder {
    project_id: String,
    triples: TripleSet,
    /// Files already given a File node
    files_emitted: std::collections::HashSet<String>,
    /// IRIs already minted for definitions, so two definitions never share one
    claimed: std::collections::HashSet<String>,
    /// The files the batches hold, when they keep the IRIs of different files apart: then a batch's claims are
    /// forgotten when it ends (see [`plan_batches`](Self::plan_batches))
    planned: Option<Planned>,
    /// Per file, the definitions that can hold another one (classes, impl
    /// blocks, traits, modules, functions), with their spans
    holders: std::collections::HashMap<String, Vec<Holder>>,
    /// IRIs that more than one definition would take (from a counting pass)
    shared: std::collections::HashSet<String>,
    /// In the counting pass: how many definitions take each IRI
    counting: Option<std::collections::HashMap<String, usize>>,
}

/// The files the batches of a build hold.
struct Planned {
    /// Each file's key, sorted
    keys: Vec<String>,
    /// Whether an earlier batch held it, by place in `keys`
    built: Vec<bool>,
}

/// The most of an initializer's text the graph keeps.
const INITIALIZER_MAX: usize = 4096;

/// A definition that can hold others: its name and where it starts and ends
/// (line, column).
struct Holder {
    name: String,
    start: (usize, usize),
    end: (usize, usize),
}

/// What an impl block is called: its trait (or `inherent`) and its type.
fn impl_name(node: &ImplNode) -> String {
    format!(
        "{}-for-{}",
        node.trait_name.as_deref().unwrap_or("inherent"),
        node.self_type.as_deref().unwrap_or("unknown")
    )
}

fn file_key(loc: &SourceLocation) -> String {
    loc.file.to_string_lossy().replace('\\', "/")
}

/// Every definition that can hold another, per file. A definition without a
/// known end holds nothing.
fn holders_of(nodes: &[AstNode]) -> std::collections::HashMap<String, Vec<Holder>> {
    fn add(out: &mut std::collections::HashMap<String, Vec<Holder>>, name: String, loc: Option<&SourceLocation>) {
        let Some(loc) = loc else { return };
        let Some(end_line) = loc.end_line else { return };
        out.entry(file_key(loc)).or_default().push(Holder {
            name,
            start: (loc.start_line, loc.start_column),
            end: (end_line, loc.end_column),
        });
    }
    fn walk(out: &mut std::collections::HashMap<String, Vec<Holder>>, nodes: &[AstNode]) {
        for node in nodes {
            match node {
                AstNode::Module(m) => {
                    add(out, m.name.clone(), m.location.as_ref());
                    walk(out, &m.items);
                }
                AstNode::Struct(s) => add(out, s.name.clone(), s.location.as_ref()),
                AstNode::Enum(e) => add(out, e.name.clone(), e.location.as_ref()),
                AstNode::Trait(t) => {
                    add(out, t.name.clone(), t.location.as_ref());
                    for item in &t.items {
                        if let TraitItem::Method(f) = item {
                            add(out, f.name.clone(), f.location.as_ref());
                        }
                    }
                }
                AstNode::Impl(i) => {
                    add(out, impl_name(i), i.location.as_ref());
                    for item in &i.items {
                        if let ImplItem::Method(f) = item {
                            add(out, f.name.clone(), f.location.as_ref());
                        }
                    }
                }
                AstNode::Function(f) => add(out, f.name.clone(), f.location.as_ref()),
                _ => {}
            }
        }
    }
    let mut out = std::collections::HashMap::new();
    walk(&mut out, nodes);
    out
}

impl GraphBuilder {
    pub fn new(project_id: impl Into<String>) -> Self {
        Self {
            project_id: project_id.into(),
            triples: TripleSet::new(),
            files_emitted: std::collections::HashSet::new(),
            claimed: std::collections::HashSet::new(),
            planned: None,
            holders: std::collections::HashMap::new(),
            shared: std::collections::HashSet::new(),
            counting: None,
        }
    }

    /// The parent for a top-level node: the file it was read from, so the same
    /// name defined in two files is two nodes. A node with no location hangs
    /// off the project.
    fn file_scope(&mut self, project_iri: &Iri, loc: Option<&SourceLocation>) -> Iri {
        let Some(loc) = loc else { return project_iri.clone() };
        let path = loc.file.to_string_lossy().replace('\\', "/");
        let iri = Iri::new(format!("{}/file/{}", project_iri.as_str(), iri_segment(&path)));
        if self.files_emitted.insert(path.clone()) {
            let language = language_of(&path);
            // Go names its tests: `_test.go`
            if language == "Go" && path.ends_with("_test.go") {
                self.triples.add(Triple::new(iri.clone(), OC.iri("isTest"), Literal::boolean(true)));
            }
            let file = File { iri: iri.clone(), path, language: language.to_string() };
            self.triples.extend(file.to_triples());
            self.triples.add(Triple::new(project_iri.clone(), containment::has_file(), iri.clone()));
        }
        iri
    }

    /// Make `iri` unique among definitions, never by line, so code that only
    /// moves within its file keeps its identity. An IRI one definition takes
    /// is kept. When several would take it, each is named by what holds it
    /// (`send~HTTPAdapter`, `cli~test_basic`, `new~inherent-for-Point`); one
    /// that nothing holds keeps the IRI; what is still shared (a getter and a
    /// setter, a redefinition) gets an ordinal in order of appearance (`~2`).
    fn claim(&mut self, iri: Iri, loc: Option<&SourceLocation>) -> Iri {
        let base = iri.as_str().to_string();
        if let Some(counts) = self.counting.as_mut() {
            let n = counts.entry(base.clone()).or_insert(0);
            *n += 1;
            return if *n == 1 { iri } else { Iri::new(format!("{base}~{n}")) };
        }
        let first = match loc.filter(|_| self.shared.contains(&base)).and_then(|l| self.holder_of(l)) {
            Some(holder) => format!("{base}~{}", iri_segment(&holder)),
            None => base,
        };
        let mut candidate = first.clone();
        let mut n = 2;
        while !self.claimed.insert(candidate.clone()) {
            candidate = format!("{first}~{n}");
            n += 1;
        }
        Iri::new(candidate)
    }

    /// Make `iri` unique for a definition whose holder is already in it (an
    /// impl, a module, a field, a variant...): a repeat of the name in one
    /// scope is told apart by order alone, the second `~2`.
    fn claim_in_scope(&mut self, iri: Iri) -> Iri {
        self.claim(iri, None)
    }

    /// The innermost definition that holds the one at `loc` (not itself).
    fn holder_of(&self, loc: &SourceLocation) -> Option<String> {
        let at = (loc.start_line, loc.start_column);
        self.holders
            .get(&file_key(loc))?
            .iter()
            .filter(|h| h.start != at && h.start <= at && at <= h.end)
            .max_by_key(|h| h.start)
            .map(|h| h.name.clone())
    }

    /// Build a graph from a collection of AST nodes
    pub fn build_from_ast(mut self, nodes: &[AstNode]) -> Result<TripleSet, PipelineError> {
        // A counting pass finds the IRIs that more than one definition would take.
        let mut probe = GraphBuilder::new(self.project_id.clone());
        probe.counting = Some(std::collections::HashMap::new());
        probe.emit(nodes, true)?;
        let counts = probe.counting.take().unwrap_or_default();
        self.shared = counts.into_iter().filter(|(_, n)| *n > 1).map(|(iri, _)| iri).collect();
        self.holders = holders_of(nodes);
        self.emit(nodes, true)?;
        Ok(self.triples)
    }

    /// The triples of one batch of files, taken in the order a build of all of them takes them: batches given in
    /// turn give together the triples [`build_from_ast`](Self::build_from_ast) gives for all their nodes, the
    /// project's own triples with the first batch only. Each file's nodes are all in one batch. The IRIs claimed are
    /// kept across batches, unless [`plan_batches`](Self::plan_batches) found they need not be; a definition's IRI is
    /// its file's, so the counting pass of a batch sees every definition that could take it. A top-level node with no
    /// location would hang off the project, where definitions of other batches could take its IRI, so it is refused.
    pub fn build_batch(&mut self, nodes: &[AstNode], first: bool) -> Result<TripleSet, PipelineError> {
        if nodes.iter().any(|n| n.location().is_none()) {
            return Err(PipelineError::BuildError(format!("{}: a definition with no location cannot be built in batches", self.project_id)));
        }
        let mut here = Vec::new();
        if let Some(plan) = &self.planned {
            for file in nodes.iter().filter_map(|n| n.location().map(file_key)) {
                let why = match plan.keys.binary_search(&file) {
                    Ok(at) if !plan.built[at] => {
                        here.push(at);
                        continue;
                    }
                    Ok(_) => "was in an earlier batch",
                    Err(_) => "is not one of the files planned for the batches",
                };
                return Err(PipelineError::BuildError(format!("{}: {file} {why}", self.project_id)));
            }
        }
        let mut probe = GraphBuilder::new(self.project_id.clone());
        probe.counting = Some(std::collections::HashMap::new());
        probe.emit(nodes, true)?;
        let counts = probe.counting.take().unwrap_or_default();
        self.shared = counts.into_iter().filter(|(_, n)| *n > 1).map(|(iri, _)| iri).collect();
        self.holders = holders_of(nodes);
        self.emit(nodes, first)?;
        if let Some(plan) = self.planned.as_mut() {
            for at in here {
                plan.built[at] = true;
            }
            self.claimed.clear();
            self.files_emitted.clear();
        }
        Ok(std::mem::take(&mut self.triples))
    }

    /// Name every file the batches will hold, before the first. Every IRI a definition claims begins with its
    /// file's IRI and a `/`, so when no two files share a key and no key is another's followed by `/`, a
    /// definition of one file can never take an IRI a definition of another took: the IRIs a batch claimed are
    /// then forgotten when it ends, and the set holds one batch's. The IRIs are the same either way. A repository
    /// keeps its files apart, unless a name holds a `\`, which reads as `/`; then the claims are kept across
    /// batches, as before. Returns whether they are forgotten. While they are, a batch is refused if it holds a
    /// file not named here, or one an earlier batch held.
    pub fn plan_batches<'a>(&mut self, files: impl IntoIterator<Item = &'a str>) -> bool {
        let mut keys: Vec<String> = files.into_iter().map(|f| f.replace('\\', "/")).collect();
        keys.sort_unstable();
        let shared = keys.windows(2).any(|w| w[0] == w[1]);
        let folder = keys.iter().any(|k| k.match_indices('/').any(|(at, _)| keys.binary_search_by(|x| x.as_str().cmp(&k[..at])).is_ok()));
        self.planned = (!shared && !folder).then(|| Planned { built: vec![false; keys.len()], keys });
        self.planned.is_some()
    }

    fn emit(&mut self, nodes: &[AstNode], with_project: bool) -> Result<(), PipelineError> {
        // Create the project entity
        let project = Project::new(&self.project_id, &self.project_id);
        if with_project {
            self.triples.extend(project.to_triples());
        }

        // Process each top-level AST node
        for node in nodes {
            let scope = self.file_scope(&project.iri, node.location());
            self.process_node(node, &scope)?;
        }
        Ok(())
    }

    fn process_node(&mut self, node: &AstNode, parent_iri: &Iri) -> Result<(), PipelineError> {
        match node {
            AstNode::Module(m) => self.process_module(m, parent_iri),
            AstNode::Use(u) => self.process_use(u, parent_iri),
            AstNode::Struct(s) => self.process_struct(s, parent_iri),
            AstNode::Enum(e) => self.process_enum(e, parent_iri),
            AstNode::Trait(t) => self.process_trait(t, parent_iri),
            AstNode::Impl(i) => self.process_impl(i, parent_iri),
            AstNode::Function(f) => self.process_function(f, parent_iri),
            AstNode::Const(c) => self.process_const(c, parent_iri),
            AstNode::Static(s) => self.process_static(s, parent_iri),
            AstNode::TypeAlias(t) => self.process_type_alias(t, parent_iri),
            AstNode::Macro(m) => self.process_macro(m, parent_iri),
            AstNode::FileDoc(d) => {
                // The parent of a top-level node is its file.
                self.triples.add(Triple::new(parent_iri.clone(), metadata::documentation(), Literal::string(&d.text)));
                Ok(())
            }
        }
    }

    fn process_module(&mut self, node: &ModuleNode, parent_iri: &Iri) -> Result<(), PipelineError> {
        let mut module = Module::new(parent_iri, &node.name)
            .with_visibility(convert_visibility(&node.visibility));
        module.iri = self.claim_in_scope(module.iri.clone());

        let module_iri = module.iri.clone();

        // A generated file says so in its header; the flag goes on the file.
        if node.is_generated {
            self.triples.add(Triple::new(parent_iri.clone(), OC.iri("isGenerated"), Literal::boolean(true)));
        }

        // Add type and basic triples
        self.triples.extend(module.to_triples());

        // Add containment relationship
        self.triples.add(Triple::new(
            parent_iri.clone(),
            containment::has_submodule(),
            module_iri.clone(),
        ));

        // Add documentation if present
        if let Some(doc) = &node.doc_comment {
            self.triples.add(Triple::new(
                module_iri.clone(),
                metadata::documentation(),
                Literal::string(doc),
            ));
        }

        // Add location if present
        if let Some(loc) = &node.location {
            self.add_location_triples(&module_iri, loc);
        }

        // Process child items
        for item in &node.items {
            self.process_node(item, &module_iri)?;
        }

        Ok(())
    }

    fn process_use(&mut self, node: &UseNode, parent_iri: &Iri) -> Result<(), PipelineError> {
        let mut import = Import::new(parent_iri, &node.path);
        // one statement importing several names is several imports
        if let Some(key) = &node.key {
            import.iri = Import::new(parent_iri, key).iri;
        }
        // a path imported twice in one file (two aliases, two cfg branches) is two imports
        import.iri = self.claim(import.iri.clone(), node.location.as_ref());
        let import_iri = import.iri.clone();

        self.triples.extend(import.to_triples());

        // Add containment
        self.triples.add(Triple::new(
            parent_iri.clone(),
            containment::has_import(),
            import_iri.clone(),
        ));

        // Add glob marker if present
        if node.is_glob {
            self.triples.add(Triple::new(
                import_iri.clone(),
                CODE.iri("isGlobImport"),
                Literal::boolean(true),
            ));
        }

        if let Some(name) = &node.imported_name {
            self.triples.add(Triple::new(import_iri.clone(), OC.iri("importedName"), Literal::string(name)));
        }
        if let Some(doc) = &node.doc_comment {
            self.triples.add(Triple::new(import_iri.clone(), metadata::documentation(), Literal::string(doc)));
        }

        // Add alias if present
        if let Some(alias) = &node.alias {
            self.triples.add(Triple::new(
                import_iri.clone(),
                CODE.iri("importAlias"),
                Literal::string(alias),
            ));
        }

        if let Some(loc) = &node.location {
            self.add_location_triples(&import_iri, loc);
        }

        Ok(())
    }

    fn process_struct(&mut self, node: &StructNode, parent_iri: &Iri) -> Result<(), PipelineError> {
        let mut strct = Struct::new(parent_iri, &node.name)
            .with_visibility(convert_visibility(&node.visibility));
        strct.iri = self.claim(strct.iri.clone(), node.location.as_ref());

        let struct_iri = strct.iri.clone();

        self.triples.extend(strct.to_triples());

        // Add containment
        self.triples.add(Triple::new(
            parent_iri.clone(),
            containment::has_struct(),
            struct_iri.clone(),
        ));

        // Add tuple struct marker
        if node.is_tuple {
            self.triples.add(Triple::new(
                struct_iri.clone(),
                CODE.iri("isTupleStruct"),
                Literal::boolean(true),
            ));
        }

        // Add unit struct marker
        if node.is_unit {
            self.triples.add(Triple::new(
                struct_iri.clone(),
                CODE.iri("isUnitStruct"),
                Literal::boolean(true),
            ));
        }

        // Process generics
        self.add_generics(&struct_iri, &node.generics);

        // Process fields
        for field in &node.fields {
            self.process_field(field, &struct_iri)?;
        }

        // Add documentation
        if let Some(doc) = &node.doc_comment {
            self.triples.add(Triple::new(
                struct_iri.clone(),
                metadata::documentation(),
                Literal::string(doc),
            ));
        }

        // Add attributes
        for attr in &node.attributes {
            self.add_attribute(&struct_iri, attr);
        }

        // Add location
        if let Some(loc) = &node.location {
            self.add_location_triples(&struct_iri, loc);
        }

        Ok(())
    }

    fn process_enum(&mut self, node: &EnumNode, parent_iri: &Iri) -> Result<(), PipelineError> {
        let mut enm = Enum::new(parent_iri, &node.name)
            .with_visibility(convert_visibility(&node.visibility));
        enm.iri = self.claim(enm.iri.clone(), node.location.as_ref());

        let enum_iri = enm.iri.clone();

        self.triples.extend(enm.to_triples());

        // Add containment
        self.triples.add(Triple::new(
            parent_iri.clone(),
            containment::has_enum(),
            enum_iri.clone(),
        ));

        // Process generics
        self.add_generics(&enum_iri, &node.generics);

        // Process variants
        for (idx, variant) in node.variants.iter().enumerate() {
            self.process_enum_variant(variant, &enum_iri, idx)?;
        }

        // Add documentation
        if let Some(doc) = &node.doc_comment {
            self.triples.add(Triple::new(
                enum_iri.clone(),
                metadata::documentation(),
                Literal::string(doc),
            ));
        }

        // Add location
        if let Some(loc) = &node.location {
            self.add_location_triples(&enum_iri, loc);
        }

        Ok(())
    }

    fn process_enum_variant(
        &mut self,
        variant: &EnumVariant,
        enum_iri: &Iri,
        index: usize,
    ) -> Result<(), PipelineError> {
        let variant_iri = self.claim_in_scope(Iri::new(format!("{}/variant/{}", enum_iri.as_str(), iri_segment(&variant.name))));

        // Type triple
        self.triples.add(Triple::new(
            variant_iri.clone(),
            rdf::type_(),
            CODE.iri("EnumVariant"),
        ));

        // Label
        self.triples.add(Triple::new(
            variant_iri.clone(),
            rdfs::label(),
            Literal::string(&variant.name),
        ));

        // Position
        self.triples.add(Triple::new(
            variant_iri.clone(),
            CODE.iri("variantIndex"),
            Literal::integer(index as i64),
        ));

        // Containment
        self.triples.add(Triple::new(
            enum_iri.clone(),
            CODE.iri("hasVariant"),
            variant_iri.clone(),
        ));

        // Discriminant
        if let Some(disc) = &variant.discriminant {
            self.triples.add(Triple::new(
                variant_iri.clone(),
                CODE.iri("discriminant"),
                Literal::string(disc),
            ));
        }

        // Documentation
        if let Some(doc) = &variant.doc_comment {
            self.triples.add(Triple::new(
                variant_iri.clone(),
                metadata::documentation(),
                Literal::string(doc),
            ));
        }

        if let Some(loc) = &variant.location {
            self.add_location_triples(&variant_iri, loc);
        }

        // Process variant fields
        for field in &variant.fields {
            self.process_field(field, &variant_iri)?;
        }

        Ok(())
    }

    fn process_trait(&mut self, node: &TraitNode, parent_iri: &Iri) -> Result<(), PipelineError> {
        let mut trt = Trait::new(parent_iri, &node.name)
            .with_visibility(convert_visibility(&node.visibility));
        trt.iri = self.claim(trt.iri.clone(), node.location.as_ref());

        let trait_iri = trt.iri.clone();

        // the type text as declared (a Go interface's `interface { … }`)
        if let Some(t) = &node.declared_type {
            self.triples.add(Triple::new(trait_iri.clone(), CODE.iri("aliasedType"), Literal::string(t)));
        }

        self.triples.extend(trt.to_triples());

        // Add containment
        self.triples.add(Triple::new(
            parent_iri.clone(),
            containment::has_trait(),
            trait_iri.clone(),
        ));

        // An unsafe trait is Rust's
        let language = node.location.as_ref().map(|l| language_of(&l.file.to_string_lossy()));
        if states_flag(language, "Rust", node.is_unsafe) {
            self.triples.add(Triple::new(trait_iri.clone(), CODE.iri("isUnsafe"), Literal::boolean(node.is_unsafe)));
        }

        // Add auto marker
        if node.is_auto {
            self.triples.add(Triple::new(
                trait_iri.clone(),
                CODE.iri("isAutoTrait"),
                Literal::boolean(true),
            ));
        }

        // Process supertraits
        for supertrait in &node.supertraits {
            self.triples.add(Triple::new(
                trait_iri.clone(),
                reference::extends(),
                Literal::string(supertrait), // Ideally would be an IRI
            ));
        }

        // Process generics
        self.add_generics(&trait_iri, &node.generics);

        // Process trait items
        for item in &node.items {
            match item {
                TraitItem::Method(f) => {
                    self.process_function(f, &trait_iri)?;
                }
                TraitItem::Field(f) => {
                    self.process_field(f, &trait_iri)?;
                }
                TraitItem::Type(t) => {
                    self.process_associated_type(t, &trait_iri)?;
                }
                TraitItem::Const(c) => {
                    self.process_const(c, &trait_iri)?;
                }
            }
        }

        // Add documentation
        if let Some(doc) = &node.doc_comment {
            self.triples.add(Triple::new(
                trait_iri.clone(),
                metadata::documentation(),
                Literal::string(doc),
            ));
        }

        // Add location
        if let Some(loc) = &node.location {
            self.add_location_triples(&trait_iri, loc);
        }

        Ok(())
    }

    fn process_impl(&mut self, node: &ImplNode, parent_iri: &Iri) -> Result<(), PipelineError> {
        // Named by what it implements, not by a processing-order counter, so the
        // IRI is stable across builds.
        let impl_id = iri_segment(&impl_name(node));
        let impl_iri = self.claim_in_scope(Iri::new(format!("{}/impl/{}", parent_iri.as_str(), impl_id)));

        // Type triple
        self.triples.add(Triple::new(
            impl_iri.clone(),
            rdf::type_(),
            CODE.iri("Implementation"),
        ));

        // Self type
        if let Some(self_type) = &node.self_type {
            self.triples.add(Triple::new(
                impl_iri.clone(),
                CODE.iri("forType"),
                Literal::string(self_type),
            ));
        }

        // Trait impl
        if let Some(trait_name) = &node.trait_name {
            self.triples.add(Triple::new(
                impl_iri.clone(),
                reference::implements(),
                Literal::string(trait_name),
            ));
        }

        // Unsafe
        if node.is_unsafe {
            self.triples.add(Triple::new(
                impl_iri.clone(),
                CODE.iri("isUnsafe"),
                Literal::boolean(true),
            ));
        }

        // Negative impl (! impl)
        if node.is_negative {
            self.triples.add(Triple::new(
                impl_iri.clone(),
                CODE.iri("isNegativeImpl"),
                Literal::boolean(true),
            ));
        }
        if let Some(doc) = &node.doc_comment {
            self.triples.add(Triple::new(impl_iri.clone(), metadata::documentation(), Literal::string(doc)));
        }

        // Process generics
        self.add_generics(&impl_iri, &node.generics);

        // Process impl items
        for item in &node.items {
            match item {
                ImplItem::Method(f) => {
                    self.process_function(f, &impl_iri)?;
                }
                ImplItem::Type(t) => {
                    self.process_associated_type(t, &impl_iri)?;
                }
                ImplItem::Const(c) => {
                    self.process_const(c, &impl_iri)?;
                }
            }
        }

        // Add location
        if let Some(loc) = &node.location {
            self.add_location_triples(&impl_iri, loc);
        }

        Ok(())
    }

    fn process_function(&mut self, node: &FunctionNode, parent_iri: &Iri) -> Result<(), PipelineError> {
        let mut func = Function::new(parent_iri, &node.name)
            .with_visibility(convert_visibility(&node.visibility));
        func.iri = self.claim(func.iri.clone(), node.location.as_ref());

        let func_iri = func.iri.clone();

        self.triples.extend(func.to_triples());

        // Add containment
        self.triples.add(Triple::new(
            parent_iri.clone(),
            containment::has_function(),
            func_iri.clone(),
        ));

        // Modifiers, each once, in the languages that have it: async in
        // Rust, Python, JavaScript and TypeScript; const and unsafe in Rust.
        let language = node.location.as_ref().map(|l| language_of(&l.file.to_string_lossy()));
        for (set, flag, languages) in [
            (node.is_async, "isAsync", &["Rust", "Python", "JavaScript", "TypeScript"][..]),
            (node.is_const, "isConst", &["Rust"][..]),
            (node.is_unsafe, "isUnsafe", &["Rust"][..]),
        ] {
            if languages.iter().any(|l| states_flag(language, l, set)) {
                self.triples.add(Triple::new(func_iri.clone(), CODE.iri(flag), Literal::boolean(set)));
            }
        }

        if node.is_extern {
            self.triples.add(Triple::new(
                func_iri.clone(),
                CODE.iri("isExtern"),
                Literal::boolean(true),
            ));
            if let Some(abi) = &node.abi {
                self.triples.add(Triple::new(
                    func_iri.clone(),
                    CODE.iri("abi"),
                    Literal::string(abi),
                ));
            }
        }

        // Return type
        if let Some(ret_type) = &node.return_type {
            self.triples.add(Triple::new(
                func_iri.clone(),
                reference::return_type(),
                Literal::string(ret_type),
            ));
        }

        // Process generics
        self.add_generics(&func_iri, &node.generics);

        // Process parameters
        for (index, param) in node.parameters.iter().enumerate() {
            self.process_parameter(param, index, &func_iri)?;
        }

        // Process function calls (call graph)
        for call in &node.body_calls {
            self.process_function_call(call, &func_iri)?;
        }

        // Add documentation
        if let Some(doc) = &node.doc_comment {
            self.triples.add(Triple::new(
                func_iri.clone(),
                metadata::documentation(),
                Literal::string(doc),
            ));
        }

        // Add attributes
        for attr in &node.attributes {
            self.add_attribute(&func_iri, attr);
        }

        // Add location
        if let Some(loc) = &node.location {
            self.add_location_triples(&func_iri, loc);
        }

        Ok(())
    }

    fn process_parameter(&mut self, param: &ParameterNode, index: usize, func_iri: &Iri) -> Result<(), PipelineError> {
        // Positional: the same signature yields the same IRIs in every build.
        let param_iri = Iri::new(format!("{}/param/{}", func_iri.as_str(), index));

        // Type triple
        self.triples.add(Triple::new(
            param_iri.clone(),
            rdf::type_(),
            CO.iri("Parameter"),
        ));

        // Name
        self.triples.add(Triple::new(
            param_iri.clone(),
            rdfs::label(),
            Literal::string(&param.name),
        ));

        // Containment
        self.triples.add(Triple::new(
            func_iri.clone(),
            containment::has_parameter(),
            param_iri.clone(),
        ));

        // Type annotation
        if let Some(ty) = &param.type_annotation {
            self.triples.add(Triple::new(
                param_iri.clone(),
                CODE.iri("typeAnnotation"),
                Literal::string(ty),
            ));
        }

        // Self parameter
        if param.is_self {
            self.triples.add(Triple::new(
                param_iri.clone(),
                CODE.iri("isSelfParameter"),
                Literal::boolean(true),
            ));
        }

        // Mutable
        if param.is_mutable {
            self.triples.add(Triple::new(
                param_iri.clone(),
                CODE.iri("isMutable"),
                Literal::boolean(true),
            ));
        }

        // Reference
        if param.is_reference {
            self.triples.add(Triple::new(
                param_iri.clone(),
                CODE.iri("isReference"),
                Literal::boolean(true),
            ));
        }

        Ok(())
    }

    fn process_function_call(&mut self, call: &FunctionCall, caller_iri: &Iri) -> Result<(), PipelineError> {
        // Create a call relationship
        self.triples.add(Triple::new(
            caller_iri.clone(),
            reference::calls(),
            Literal::string(&call.callee), // Ideally would resolve to an IRI
        ));

        Ok(())
    }

    fn process_field(&mut self, field: &FieldNode, parent_iri: &Iri) -> Result<(), PipelineError> {
        let mut field_entity = Field::new(parent_iri, &field.name)
            .with_visibility(convert_visibility(&field.visibility));
        field_entity.iri = self.claim_in_scope(field_entity.iri.clone());

        let field_iri = field_entity.iri.clone();

        self.triples.extend(field_entity.to_triples());

        // Containment
        self.triples.add(Triple::new(
            parent_iri.clone(),
            containment::has_field(),
            field_iri.clone(),
        ));

        // Type annotation
        if let Some(ty) = &field.type_annotation {
            self.triples.add(Triple::new(
                field_iri.clone(),
                CODE.iri("typeAnnotation"),
                Literal::string(ty),
            ));
        }

        // Embedded field (Go): named by its type
        if field.is_embedded {
            self.triples.add(Triple::new(
                field_iri.clone(),
                CODE.iri("isEmbedded"),
                Literal::boolean(true),
            ));
        }

        // Documentation
        if let Some(doc) = &field.doc_comment {
            self.triples.add(Triple::new(
                field_iri.clone(),
                metadata::documentation(),
                Literal::string(doc),
            ));
        }

        // Attributes (a Go struct tag)
        for attr in &field.attributes {
            self.add_attribute(&field_iri, attr);
        }

        if let Some(value) = &field.initializer {
            self.add_initializer(&field_iri, value);
        }

        if field.is_optional {
            self.triples.add(Triple::new(field_iri.clone(), OC.iri("isOptional"), Literal::boolean(true)));
        }

        if let Some(loc) = &field.location {
            self.add_location_triples(&field_iri, loc);
        }

        Ok(())
    }

    fn process_const(&mut self, node: &ConstNode, parent_iri: &Iri) -> Result<(), PipelineError> {
        let const_iri = self.claim(
            Iri::new(format!("{}/const/{}", parent_iri.as_str(), iri_segment(&node.name))),
            node.location.as_ref(),
        );

        // Type triple: a constant, or a module-level variable
        self.triples.add(Triple::new(
            const_iri.clone(),
            rdf::type_(),
            CODE.iri(if node.is_variable { "Variable" } else { "Constant" }),
        ));

        // Label
        self.triples.add(Triple::new(
            const_iri.clone(),
            rdfs::label(),
            Literal::string(&node.name),
        ));

        // Visibility
        self.triples.add(Triple::new(
            const_iri.clone(),
            CODE.iri("visibility"),
            Literal::string(visibility_to_string(&node.visibility)),
        ));

        // Type annotation
        if let Some(ty) = &node.type_annotation {
            self.triples.add(Triple::new(
                const_iri.clone(),
                CODE.iri("typeAnnotation"),
                Literal::string(ty),
            ));
        }

        // Documentation
        if let Some(doc) = &node.doc_comment {
            self.triples.add(Triple::new(
                const_iri.clone(),
                metadata::documentation(),
                Literal::string(doc),
            ));
        }

        if let Some(value) = &node.value {
            self.add_initializer(&const_iri, value);
        }

        if let Some(loc) = &node.location {
            self.add_location_triples(&const_iri, loc);
        }

        Ok(())
    }

    /// The text a value is initialized with, as written. Past
    /// `INITIALIZER_MAX` bytes it is cut (at a character boundary) and marked
    /// `initializerTruncated`, so a large table cannot swell the graph.
    fn add_initializer(&mut self, iri: &Iri, value: &str) {
        let mut end = value.len().min(INITIALIZER_MAX);
        while !value.is_char_boundary(end) {
            end -= 1;
        }
        self.triples.add(Triple::new(iri.clone(), OC.iri("initializer"), Literal::string(&value[..end])));
        if end < value.len() {
            self.triples.add(Triple::new(iri.clone(), OC.iri("initializerTruncated"), Literal::boolean(true)));
        }
    }

    fn process_static(&mut self, node: &StaticNode, parent_iri: &Iri) -> Result<(), PipelineError> {
        let static_iri = self.claim_in_scope(Iri::new(format!("{}/static/{}", parent_iri.as_str(), iri_segment(&node.name))));

        // Type triple
        self.triples.add(Triple::new(
            static_iri.clone(),
            rdf::type_(),
            CODE.iri("StaticVariable"),
        ));

        // Label
        self.triples.add(Triple::new(
            static_iri.clone(),
            rdfs::label(),
            Literal::string(&node.name),
        ));

        // Mutable
        if node.is_mutable {
            self.triples.add(Triple::new(
                static_iri.clone(),
                CODE.iri("isMutable"),
                Literal::boolean(true),
            ));
        }
        if let Some(doc) = &node.doc_comment {
            self.triples.add(Triple::new(static_iri.clone(), metadata::documentation(), Literal::string(doc)));
        }

        if let Some(loc) = &node.location {
            self.add_location_triples(&static_iri, loc);
        }

        Ok(())
    }

    fn process_type_alias(&mut self, node: &TypeAliasNode, parent_iri: &Iri) -> Result<(), PipelineError> {
        // two aliases of one name (cfg alternatives) are two nodes
        let alias_iri = self.claim(Iri::new(format!("{}/type/{}", parent_iri.as_str(), iri_segment(&node.name))), node.location.as_ref());

        // Type triple
        self.triples.add(Triple::new(
            alias_iri.clone(),
            rdf::type_(),
            CODE.iri("TypeAlias"),
        ));

        // Label
        self.triples.add(Triple::new(
            alias_iri.clone(),
            rdfs::label(),
            Literal::string(&node.name),
        ));

        // Aliased type
        self.triples.add(Triple::new(
            alias_iri.clone(),
            CODE.iri("aliasedType"),
            Literal::string(&node.aliased_type),
        ));

        // Its doc comment as written, marker lines included
        if let Some(doc) = &node.doc_comment {
            self.triples.add(Triple::new(alias_iri.clone(), metadata::documentation(), Literal::string(doc)));
        }

        for field in &node.fields {
            self.process_field(field, &alias_iri)?;
        }

        if let Some(loc) = &node.location {
            self.add_location_triples(&alias_iri, loc);
        }

        Ok(())
    }

    fn process_macro(&mut self, node: &MacroNode, parent_iri: &Iri) -> Result<(), PipelineError> {
        let macro_iri = self.claim_in_scope(Iri::new(format!("{}/macro/{}", parent_iri.as_str(), iri_segment(&node.name))));

        // Type triple
        self.triples.add(Triple::new(
            macro_iri.clone(),
            rdf::type_(),
            CODE.iri("Macro"),
        ));

        // Label
        self.triples.add(Triple::new(
            macro_iri.clone(),
            rdfs::label(),
            Literal::string(&node.name),
        ));

        // Macro kind
        if node.is_declarative {
            self.triples.add(Triple::new(
                macro_iri.clone(),
                CODE.iri("isDeclarativeMacro"),
                Literal::boolean(true),
            ));
        }

        if node.is_proc_macro {
            self.triples.add(Triple::new(
                macro_iri.clone(),
                CODE.iri("isProcMacro"),
                Literal::boolean(true),
            ));
        }

        if let Some(doc) = &node.doc_comment {
            self.triples.add(Triple::new(
                macro_iri.clone(),
                metadata::documentation(),
                Literal::string(doc),
            ));
        }

        if let Some(loc) = &node.location {
            self.add_location_triples(&macro_iri, loc);
        }

        Ok(())
    }

    fn process_associated_type(&mut self, node: &AssociatedType, parent_iri: &Iri) -> Result<(), PipelineError> {
        let type_iri = self.claim_in_scope(Iri::new(format!("{}/type/{}", parent_iri.as_str(), iri_segment(&node.name))));

        // Type triple
        self.triples.add(Triple::new(
            type_iri.clone(),
            rdf::type_(),
            CODE.iri("AssociatedType"),
        ));

        // Label
        self.triples.add(Triple::new(
            type_iri.clone(),
            rdfs::label(),
            Literal::string(&node.name),
        ));

        // Bounds
        for bound in &node.bounds {
            self.triples.add(Triple::new(
                type_iri.clone(),
                CODE.iri("typeBound"),
                Literal::string(bound),
            ));
        }

        // Default
        if let Some(default) = &node.default {
            self.triples.add(Triple::new(
                type_iri.clone(),
                CODE.iri("defaultType"),
                Literal::string(default),
            ));
        }

        if let Some(doc) = &node.doc_comment {
            self.triples.add(Triple::new(type_iri.clone(), metadata::documentation(), Literal::string(doc)));
        }

        // The trait or impl block that holds it, and where it sits
        self.triples.add(Triple::new(parent_iri.clone(), OC.iri("hasAssociatedType"), type_iri.clone()));
        if let Some(loc) = &node.location {
            self.add_location_triples(&type_iri, loc);
        }

        Ok(())
    }

    fn add_generics(&mut self, parent_iri: &Iri, generics: &[GenericParam]) {
        for (idx, generic) in generics.iter().enumerate() {
            let generic_iri = Iri::new(format!(
                "{}/generic/{}",
                parent_iri.as_str(),
                iri_segment(&generic.name)
            ));

            // Type triple
            let type_class = match generic.kind {
                GenericKind::Type => CODE.iri("TypeParameter"),
                GenericKind::Lifetime => CODE.iri("LifetimeParameter"),
                GenericKind::Const => CODE.iri("ConstParameter"),
            };

            self.triples.add(Triple::new(
                generic_iri.clone(),
                rdf::type_(),
                type_class,
            ));

            // Label
            self.triples.add(Triple::new(
                generic_iri.clone(),
                rdfs::label(),
                Literal::string(&generic.name),
            ));

            // Position
            self.triples.add(Triple::new(
                generic_iri.clone(),
                CODE.iri("position"),
                Literal::integer(idx as i64),
            ));

            // Containment
            self.triples.add(Triple::new(
                parent_iri.clone(),
                reference::has_type_parameter(),
                generic_iri.clone(),
            ));

            // Bounds
            for bound in &generic.bounds {
                self.triples.add(Triple::new(
                    generic_iri.clone(),
                    CODE.iri("typeBound"),
                    Literal::string(bound),
                ));
            }

            // Default
            if let Some(default) = &generic.default {
                self.triples.add(Triple::new(
                    generic_iri.clone(),
                    CODE.iri("defaultValue"),
                    Literal::string(default),
                ));
            }
        }
    }

    fn add_location_triples(&mut self, subject: &Iri, loc: &SourceLocation) {
        self.triples.add(Triple::new(
            subject.clone(),
            metadata::start_line(),
            Literal::integer(loc.start_line as i64),
        ));

        if let Some(end_line) = loc.end_line {
            self.triples.add(Triple::new(
                subject.clone(),
                metadata::end_line(),
                Literal::integer(end_line as i64),
            ));
        }

        self.triples.add(Triple::new(
            subject.clone(),
            metadata::start_column(),
            Literal::integer(loc.start_column as i64),
        ));

        self.triples.add(Triple::new(
            subject.clone(),
            metadata::file_path(),
            Literal::string(loc.file.to_string_lossy()),
        ));

        // The file it sits in, as a node: whatever holds the declaration, it
        // is never cut off from the project.
        let project_iri = Project::new(&self.project_id, &self.project_id).iri;
        let file = self.file_scope(&project_iri, Some(loc));
        self.triples.add(Triple::new(subject.clone(), containment::in_file(), file.clone()));

        // Where the doc comment itself sits
        if let Some((first, last)) = loc.doc_lines {
            self.triples.add(Triple::new(subject.clone(), OC.iri("docStartLine"), Literal::integer(first as i64)));
            self.triples.add(Triple::new(subject.clone(), OC.iri("docEndLine"), Literal::integer(last as i64)));
        }

        // The comment groups above the declaration's doc, nearest first: each
        // its own node, so its lines say how far it sits from the declaration.
        for (i, g) in loc.preceding.iter().enumerate() {
            let c = Iri::new(format!("{}/comment/{}", subject.as_str(), i + 1));
            self.triples.add(Triple::new(subject.clone(), OC.iri("precededBy"), c.clone()));
            self.triples.add(Triple::new(c.clone(), rdf::type_(), OC.iri("Comment")));
            self.triples.add(Triple::new(c.clone(), OC.iri("text"), Literal::string(&g.text)));
            self.triples.add(Triple::new(c.clone(), metadata::start_line(), Literal::integer(g.start_line as i64)));
            self.triples.add(Triple::new(c.clone(), metadata::end_line(), Literal::integer(g.end_line as i64)));
            self.triples.add(Triple::new(c.clone(), metadata::file_path(), Literal::string(loc.file.to_string_lossy())));
            self.triples.add(Triple::new(c, containment::in_file(), file.clone()));
        }
    }

    fn add_attribute(&mut self, subject: &Iri, attr: &str) {
        self.triples.add(Triple::new(
            subject.clone(),
            metadata::has_attribute(),
            Literal::string(attr),
        ));
    }
}

// Helper functions

/// The language a file is read as, by its extension; `""` for none ontosys
/// builds with this builder.
fn language_of(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "rs" => "Rust",
        "py" => "Python",
        "ts" | "tsx" => "TypeScript",
        "js" | "jsx" | "mjs" | "cjs" => "JavaScript",
        "go" => "Go",
        _ => "",
    }
}

/// Whether a flag of `has` (the language that has it) is stated, `false`
/// included, for a node read as `language`. A node of no known language
/// states only what is set.
fn states_flag(language: Option<&str>, has: &str, set: bool) -> bool {
    match language {
        Some(l) if !l.is_empty() => l == has,
        _ => set,
    }
}

fn convert_visibility(vis: &crate::parser::Visibility) -> crate::ontology::Visibility {
    match vis {
        crate::parser::Visibility::Private => crate::ontology::Visibility::Private,
        crate::parser::Visibility::Public => crate::ontology::Visibility::Public,
        crate::parser::Visibility::Crate => crate::ontology::Visibility::Crate,
        crate::parser::Visibility::Super => crate::ontology::Visibility::Super,
        crate::parser::Visibility::Restricted(_) => crate::ontology::Visibility::Restricted(),
    }
}

fn visibility_to_string(vis: &crate::parser::Visibility) -> &'static str {
    match vis {
        crate::parser::Visibility::Private => "private",
        crate::parser::Visibility::Public => "pub",
        crate::parser::Visibility::Crate => "pub(crate)",
        crate::parser::Visibility::Super => "pub(super)",
        crate::parser::Visibility::Restricted(_) => "pub(in path)",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Batches of files given in turn give the triples one build of all of them gives, in the same order: names
    /// shared inside a file (two classes' `get`, a redefinition) are told apart within its batch, and the project's
    /// own triples come with the first batch only. A top-level node with no location is refused.
    #[test]
    fn batches_of_files_give_the_triples_of_one_build() {
        let parser = crate::parser::MultiLanguageParser::new().unwrap();
        let files = [
            ("a.py", "class A:\n    def get(self):\n        pass\n\nclass B:\n    def get(self):\n        pass\n\ndef f():\n    pass\n\ndef f():\n    pass\n"),
            ("b.py", "def f():\n    pass\n\nclass A:\n    def get(self):\n        pass\n"),
            ("c.go", "package c\n\ntype T struct{ X int }\n\nfunc (t T) Get() int { return t.X }\n"),
            ("d.rs", "pub struct P;\nimpl P { pub fn new() -> P { P } }\nimpl Default for P { fn default() -> P { P } }\n"),
        ];
        let parsed: Vec<Vec<AstNode>> = files.iter().map(|(p, src)| parser.parse_file(std::path::Path::new(p), src).unwrap()).collect();
        let all: Vec<AstNode> = parsed.iter().flatten().cloned().collect();
        let whole = GraphBuilder::new("p").build_from_ast(&all).unwrap();
        let mut batched = TripleSet::new();
        let mut b = GraphBuilder::new("p");
        for (i, nodes) in parsed.iter().enumerate() {
            batched.extend(b.build_batch(nodes, i == 0).unwrap().into_iter());
        }
        assert_eq!(batched.to_ntriples(), whole.to_ntriples());
        assert!(whole.to_ntriples().contains("get~A>"), "names shared in a file are told apart");
        let mut nowhere = all.iter().find(|n| matches!(n, AstNode::Function(_))).unwrap().clone();
        if let AstNode::Function(f) = &mut nowhere {
            f.location = None;
        }
        let err = GraphBuilder::new("p").build_batch(&[nowhere], true).unwrap_err().to_string();
        assert!(err.contains("a definition with no location cannot be built in batches"), "{err}");
    }

    /// Batches planned over files that keep apart forget their claims when each ends and give the triples of one
    /// build. Two files that read as one name, or a file that reads as another's folder, keep the claims across
    /// batches, so the second of two definitions that take one IRI is still told apart. A planned batch with a file
    /// not planned, or one an earlier batch held, is refused.
    #[test]
    fn planned_batches_forget_their_claims_when_files_keep_apart() {
        let parser = crate::parser::MultiLanguageParser::new().unwrap();
        let files = [
            ("a.py", "class A:\n    def get(self):\n        pass\n\ndef f():\n    pass\n\ndef f():\n    pass\n"),
            ("b/a.py", "def f():\n    pass\n"),
            ("c.rs", "pub struct P;\nimpl P { pub fn new() -> P { P } }\n"),
        ];
        let parsed: Vec<Vec<AstNode>> = files.iter().map(|(p, src)| parser.parse_file(std::path::Path::new(p), src).unwrap()).collect();
        let whole = GraphBuilder::new("p").build_from_ast(&parsed.concat()).unwrap();
        let mut b = GraphBuilder::new("p");
        assert!(b.plan_batches(files.iter().map(|(p, _)| *p)));
        let mut batched = TripleSet::new();
        for (i, nodes) in parsed.iter().enumerate() {
            batched.extend(b.build_batch(nodes, i == 0).unwrap().into_iter());
            assert!(b.claimed.is_empty() && b.files_emitted.is_empty(), "batch {i} forgot its claims");
        }
        assert_eq!(batched.to_ntriples(), whole.to_ntriples());
        assert!(whole.to_ntriples().contains("/fn/f~2>"), "a redefinition in one file is told apart");
        let err = b.build_batch(&parsed[0], false).unwrap_err().to_string();
        assert_eq!(err, "Graph build error: p: a.py was in an earlier batch");
        let mut other = GraphBuilder::new("p");
        assert!(other.plan_batches(["a.py"]));
        let err = other.build_batch(&parsed[1], true).unwrap_err().to_string();
        assert_eq!(err, "Graph build error: p: b/a.py is not one of the files planned for the batches");

        // `f/fn/g` in `x` and `g` in `x/fn/f` take one IRI.
        let f = |name: &str, file: &str| {
            AstNode::Function(FunctionNode {
                name: name.into(), visibility: crate::parser::Visibility::Public, generics: vec![], parameters: vec![],
                return_type: None, is_async: false, is_const: false, is_unsafe: false, is_extern: false, abi: None,
                body_calls: vec![], doc_comment: None, attributes: vec![], location: Some(SourceLocation::new(file, 1, 0, 1, 10)),
            })
        };
        let nodes = [f("f/fn/g", "x"), f("g", "x/fn/f")];
        let whole = GraphBuilder::new("p").build_from_ast(&nodes).unwrap();
        assert!(whole.to_ntriples().contains("/file/x/fn/f/fn/g~2>"), "the second is told apart");
        for planned in [["x", "x/fn/f"], ["x/fn/f", "x\\fn\\f"]] {
            let mut b = GraphBuilder::new("p");
            assert!(!b.plan_batches(planned), "{planned:?} do not keep apart");
            let mut batched = TripleSet::new();
            for (i, node) in nodes.iter().enumerate() {
                batched.extend(b.build_batch(std::slice::from_ref(node), i == 0).unwrap().into_iter());
            }
            assert!(!b.claimed.is_empty(), "the claims are kept");
            assert_eq!(batched.to_ntriples(), whole.to_ntriples());
        }
    }

    /// A flag is stated once, with its value, in the languages that have it:
    /// Rust's async, const and unsafe; async in Python, JavaScript and
    /// TypeScript; none in Go. A trait is unsafe only in Rust.
    #[test]
    fn a_function_carries_only_its_languages_flags() {
        let f = |name: &str, file: &str, (is_async, is_const, is_unsafe): (bool, bool, bool)| {
            AstNode::Function(FunctionNode {
                name: name.into(), visibility: crate::parser::Visibility::Public, generics: vec![], parameters: vec![],
                return_type: None, is_async, is_const, is_unsafe, is_extern: false, abi: None, body_calls: vec![],
                doc_comment: None, attributes: vec![], location: Some(SourceLocation::new(file, 1, 0, 1, 10)),
            })
        };
        let t = |name: &str, file: &str, is_unsafe: bool| {
            AstNode::Trait(TraitNode {
                declared_type: None, name: name.into(), visibility: crate::parser::Visibility::Public, generics: vec![],
                supertraits: vec![], items: vec![], is_unsafe, is_auto: false, doc_comment: None, attributes: vec![],
                location: Some(SourceLocation::new(file, 3, 0, 3, 10)),
            })
        };
        let nodes = vec![
            f("go", "a.rs", (true, false, false)),
            f("raw", "a.rs", (false, false, true)),
            f("plain", "a.rs", (false, false, false)),
            f("fetch", "b.py", (true, false, false)),
            f("sync", "b.py", (false, false, false)),
            f("run", "c.go", (false, false, false)),
            f("load", "d.ts", (false, false, false)),
            t("Raw", "a.rs", true),
            t("Plain", "a.rs", false),
            t("Reader", "c.go", false),
        ];
        let triples = GraphBuilder::new("p").build_from_ast(&nodes).unwrap();
        let flags = |s: &str| -> Vec<String> {
            let mut v: Vec<String> = triples
                .iter()
                .filter(|t| t.subject.to_string().ends_with(&format!("{s}>")))
                .filter(|t| ["isAsync", "isConst", "isUnsafe"].iter().any(|f| t.predicate.as_str().ends_with(f)))
                .map(|t| format!("{} {}", t.predicate.as_str().rsplit('/').next().unwrap(), t.object.to_string().split('"').nth(1).unwrap()))
                .collect();
            v.sort();
            v
        };
        assert_eq!(flags("a.rs/fn/go"), ["isAsync true", "isConst false", "isUnsafe false"]);
        assert_eq!(flags("a.rs/fn/raw"), ["isAsync false", "isConst false", "isUnsafe true"]);
        assert_eq!(flags("a.rs/fn/plain"), ["isAsync false", "isConst false", "isUnsafe false"]);
        assert_eq!(flags("b.py/fn/fetch"), ["isAsync true"]);
        assert_eq!(flags("b.py/fn/sync"), ["isAsync false"]);
        assert_eq!(flags("c.go/fn/run"), Vec::<String>::new());
        assert_eq!(flags("d.ts/fn/load"), ["isAsync false"]);
        assert_eq!(flags("a.rs/trait/Raw"), ["isUnsafe true"]);
        assert_eq!(flags("a.rs/trait/Plain"), ["isUnsafe false"]);
        assert_eq!(flags("c.go/trait/Reader"), Vec::<String>::new());
    }

    /// Every named node can be placed: file, lines (finding: constants, statics,
    /// type aliases and imports used to carry no location at all).
    #[test]
    fn every_named_node_carries_its_location() {
        let at = |line| Some(SourceLocation::new("pkg/mod.py", line, 0, line, 10));
        let nodes = vec![
            AstNode::Const(ConstNode { name: "LIMIT".into(), visibility: crate::parser::Visibility::Public, type_annotation: None,
                value: Some("10".into()), is_variable: false, doc_comment: None, location: at(3) }),
            AstNode::Const(ConstNode { name: "logger".into(), visibility: crate::parser::Visibility::Public, type_annotation: Some("Logger".into()),
                value: None, is_variable: true, doc_comment: None, location: at(4) }),
            AstNode::Static(StaticNode { name: "COUNTER".into(), visibility: crate::parser::Visibility::Public, type_annotation: None,
                is_mutable: true, doc_comment: None, location: at(5) }),
            AstNode::TypeAlias(TypeAliasNode { name: "Id".into(), visibility: crate::parser::Visibility::Public, generics: vec![],
                aliased_type: "u64".into(), doc_comment: None, location: at(6), fields: vec![] }),
            AstNode::Use(UseNode { path: "os.path".into(), alias: None, is_glob: false, visibility: crate::parser::Visibility::Private, location: at(1), imported_name: None, key: None, doc_comment: None }),
        ];
        let triples = GraphBuilder::new("p").build_from_ast(&nodes).unwrap();
        let facts = |label: &str| -> Vec<String> {
            let subject = triples.iter().find(|t| t.predicate.as_str().ends_with("rdf-schema#label") && t.object.to_string().contains(&format!("\"{}\"", label)))
                .unwrap_or_else(|| panic!("no node labelled {}", label)).subject.clone();
            triples.iter().filter(|t| t.subject == subject).map(|t| format!("{} {}", t.predicate.as_str().rsplit(['#', '/']).next().unwrap(), t.object)).collect()
        };
        for (label, line) in [("LIMIT", 3), ("logger", 4), ("COUNTER", 5), ("Id", 6)] {
            let f = facts(label);
            assert!(f.iter().any(|x| x.starts_with("filePath") && x.contains("pkg/mod.py")), "{} has no filePath: {:?}", label, f);
            assert!(f.iter().any(|x| x.starts_with("startLine") && x.contains(&line.to_string())), "{} has no startLine: {:?}", label, f);
        }
        assert!(facts("LIMIT").iter().any(|x| x.starts_with("type") && x.ends_with("Constant>")));
        assert!(facts("logger").iter().any(|x| x.starts_with("type") && x.ends_with("Variable>")), "a non-constant module binding is a Variable");
        let import_has_path = triples.iter().filter(|t| t.subject.to_string().contains("import")).any(|t| t.predicate.as_str().ends_with("filePath"));
        assert!(import_has_path, "imports carry their file");
    }

    /// A parser that does not know where a declaration ends leaves the end out
    /// rather than writing a one-line span (a consumer's measurement, 2026-11-07:
    /// 0 of 466 Rust declarations had endLine > startLine, from the line reader
    /// Rust has since been moved off). A known end is kept.
    #[test]
    fn unknown_ends_are_omitted_and_known_ends_kept() {
        let parser = crate::parser::MultiLanguageParser::new().unwrap();
        let mut nodes = parser.parse_file(std::path::Path::new("src/lib.rs"), "pub fn run() {\n    work();\n}\n").unwrap();
        nodes.extend(parser.parse_file(std::path::Path::new("pkg/conf.py"), "TABLE = {\n    'a': 1,\n}\n").unwrap());
        // a declaration whose start is known and whose end is not
        nodes.push(AstNode::Function(FunctionNode {
            name: "blind".into(),
            visibility: crate::parser::Visibility::Private,
            generics: vec![],
            parameters: vec![],
            return_type: None,
            is_async: false,
            is_const: false,
            is_unsafe: false,
            is_extern: false,
            abi: None,
            body_calls: vec![],
            doc_comment: None,
            attributes: vec![],
            location: Some(SourceLocation::start_only("src/other.rs", 4, 0, 10)),
        }));
        let triples = GraphBuilder::new("p").build_from_ast(&nodes).unwrap();
        let values = |label: &str, predicate: &str| -> Vec<String> {
            let subject = triples.iter().find(|t| t.predicate.as_str().ends_with("rdf-schema#label") && t.object.to_string().contains(&format!("\"{}\"", label)))
                .unwrap_or_else(|| panic!("no node labelled {}", label)).subject.clone();
            triples.iter().filter(|t| t.subject == subject && t.predicate.as_str().ends_with(predicate)).map(|t| t.object.to_string()).collect()
        };
        assert_eq!(values("blind", "/startLine").len(), 1, "the start is known");
        assert_eq!(values("blind", "/endLine"), Vec::<String>::new(), "an unknown end is omitted");
        let run_end = values("run", "/endLine");
        assert!(run_end.len() == 1 && run_end[0].starts_with("\"3\""), "Rust knows where run ends: {:?}", run_end);
        let table_end = values("TABLE", "/endLine");
        assert_eq!(table_end.len(), 1, "a multi-line module assignment knows its end: {:?}", table_end);
        assert!(table_end[0].starts_with("\"3\""), "{:?}", table_end);
    }

    /// Go is read by tree-sitter, so its declarations carry real spans; its
    /// struct fields, embedding and methods reach the graph.
    #[test]
    fn a_go_file_reaches_the_graph_with_language_fields_embedding_and_methods() {
        let src = "package demo\n\ntype Server struct {\n\tName string `json:\"name\"`\n\t*http.Client\n}\n\nfunc (s *Server) Start() error {\n\treturn nil\n}\n\nfunc (s *Server) Stop() {}\n";
        let nodes = crate::parser::MultiLanguageParser::new().unwrap().parse_file(std::path::Path::new("pkg/a.go"), src).unwrap();
        let triples = GraphBuilder::new("p").build_from_ast(&nodes).unwrap();
        let facts = |subject_suffix: &str| -> Vec<String> {
            triples.iter()
                .filter(|t| t.subject.to_string().trim_matches(|c| c == '<' || c == '>').ends_with(subject_suffix))
                .map(|t| format!("{} {}", t.predicate.as_str().rsplit(['#', '/']).next().unwrap(), t.object))
                .collect()
        };
        let has = |facts: &[String], what: &str| facts.iter().any(|f| f.contains(what));

        let file = facts("/file/pkg/a.go");
        assert!(has(&file, "language \"Go\""), "{:?}", file);

        let server = facts("/file/pkg/a.go/struct/Server");
        assert!(has(&server, "startLine \"3\"") && has(&server, "endLine \"6\""), "a real span: {:?}", server);

        let embedded = facts("/struct/Server/field/Client");
        assert!(has(&embedded, "isEmbedded \"true\""), "{:?}", embedded);
        assert!(has(&embedded, "typeAnnotation \"*http.Client\""), "{:?}", embedded);
        let tagged = facts("/struct/Server/field/Name");
        assert!(has(&tagged, "hasAttribute \"json:\\\"name\\\"\""), "a field's tag is an attribute: {:?}", tagged);
        assert!(!has(&tagged, "isEmbedded"), "{:?}", tagged);

        // Both methods hang off one implementation of Server, not two.
        let imp = facts("/impl/inherent-for-Server");
        assert!(has(&imp, "forType \"Server\""), "{:?}", imp);
        assert_eq!(imp.iter().filter(|f| f.starts_with("startLine")).count(), 1, "one start line: {:?}", imp);
        assert!(has(&facts("/impl/inherent-for-Server/fn/Start"), "endLine \"10\""));
        assert!(has(&facts("/impl/inherent-for-Server/fn/Stop"), "startLine \"12\""));
    }

    fn graph_of(files: &[(&str, &str)]) -> String {
        let parser = crate::parser::MultiLanguageParser::new().unwrap();
        let mut nodes = Vec::new();
        for (path, src) in files {
            nodes.extend(parser.parse_file(std::path::Path::new(path), src).unwrap());
        }
        GraphBuilder::new("p").build_from_ast(&nodes).unwrap().to_ntriples()
    }

    #[test]
    fn a_file_doc_is_stated_on_the_file_node() {
        let nt = graph_of(&[("src/lib.rs", "//! Top.\npub fn f() {}\n")]);
        assert!(nt.contains("/file/src/lib.rs> <http://example.org/code/documentation> \"Top.\""), "{nt}");
    }

    #[test]
    fn an_enum_variant_has_its_lines() {
        let nt = graph_of(&[("src/lib.rs", "pub enum E {\n    A,\n    B {\n        x: u8,\n    },\n}\n")]);
        assert!(nt.contains("/variant/B> <http://example.org/code/startLine> \"3\""), "{nt}");
        assert!(nt.contains("/variant/B> <http://example.org/code/endLine> \"5\""), "{nt}");
    }

    fn func_at(name: &str, file: &str, line: usize) -> AstNode {
        AstNode::Function(FunctionNode {
            name: name.to_string(), visibility: crate::parser::Visibility::Public, generics: vec![], parameters: vec![],
            return_type: None, is_async: false, is_const: false, is_unsafe: false, is_extern: false, abi: None,
            body_calls: vec![], doc_comment: None, attributes: vec![],
            location: Some(SourceLocation::new(file, line, 0, line + 3, 0)),
        })
    }

    /// Distinct entities of `class` (by IRI suffix) with the files they carry.
    fn nodes_of(triples: &TripleSet, class: &str) -> Vec<(String, Vec<String>)> {
        let rdf_type = "http://www.w3.org/1999/02/22-rdf-syntax-ns#type";
        let subjects: std::collections::BTreeSet<String> = triples.iter()
            .filter(|t| t.predicate.as_str() == rdf_type && t.object.to_string().ends_with(&format!("{}>", class)))
            .map(|t| t.subject.to_string())
            .collect();
        subjects.into_iter().map(|s| {
            let files: std::collections::BTreeSet<String> = triples.iter()
                .filter(|f| f.subject.to_string() == s && f.predicate.as_str().ends_with("filePath"))
                .map(|f| f.object.to_string()).collect();
            (s, files.into_iter().collect())
        }).collect()
    }

    /// Finding (sporaxis-91, lab-web, CK-dev): a function name defined in several
    /// files used to collapse into one node carrying all their locations.
    #[test]
    fn same_named_functions_in_different_files_are_distinct_nodes() {
        let nodes = vec![
            func_at("dispatch", "v1/dispatch_v2/service.py", 10),
            func_at("dispatch", "v2/bentoml-gateway/service.py", 11),
        ];
        let triples = GraphBuilder::new("p").build_from_ast(&nodes).unwrap();
        let fns = nodes_of(&triples, "Function");
        assert_eq!(fns.len(), 2, "one node per definition: {:?}", fns);
        for (iri, files) in &fns {
            assert_eq!(files.len(), 1, "{} carries one file, got {:?}", iri, files);
        }
    }

    /// The same name defined twice in one file (redefinition, nested helper)
    /// is still two definitions.
    #[test]
    fn same_named_functions_in_one_file_are_distinct_nodes() {
        let nodes = vec![func_at("render", "ui.js", 5), func_at("render", "ui.js", 90)];
        let triples = GraphBuilder::new("p").build_from_ast(&nodes).unwrap();
        assert_eq!(nodes_of(&triples, "Function").len(), 2);
    }

    /// A name defined twice in one scope is two definitions, whatever the
    /// kind: two impl blocks of a type, a static, a module or a variant under
    /// two `#[cfg]`s, a macro defined again, a class field assigned twice.
    /// Each is a node with one start line; the second is `~2`.
    #[test]
    fn a_name_defined_twice_in_one_scope_is_two_nodes() {
        let rs = "pub struct R;\n\
            impl TryFrom<u8> for R {\n    type Error = ();\n    fn try_from(_: u8) -> Result<Self, ()> { Ok(R) }\n}\n\
            impl TryFrom<u16> for R {\n    type Error = ();\n    fn try_from(_: u16) -> Result<Self, ()> { Ok(R) }\n}\n\
            #[cfg(unix)]\nstatic GLOBAL: u8 = 1;\n#[cfg(not(unix))]\nstatic GLOBAL: u8 = 2;\n\
            #[cfg(unix)]\nmod imp {}\n#[cfg(not(unix))]\nmod imp {}\n\
            macro_rules! twice { () => {} }\nmacro_rules! twice { () => {} }\n\
            pub enum E {\n    #[cfg(unix)]\n    A,\n    #[cfg(not(unix))]\n    A,\n}\n";
        let nt = graph_of(&[("src/lib.rs", rs), ("m.py", "class Foo:\n    name = 1\n    name = 2\n")]);
        let mut starts: std::collections::BTreeMap<&str, usize> = std::collections::BTreeMap::new();
        for l in nt.lines().filter(|l| l.contains(" <http://example.org/code/startLine> ")) {
            *starts.entry(l.split(' ').next().unwrap()).or_default() += 1;
        }
        let merged: Vec<_> = starts.iter().filter(|(_, n)| **n > 1).collect();
        assert!(merged.is_empty(), "one start line per node: {merged:#?}");
        for second in [
            "/file/src/lib.rs/impl/TryFrom-for-R~2>",
            "/file/src/lib.rs/impl/TryFrom-for-R~2/type/Error>",
            "/file/src/lib.rs/fn/try_from~TryFrom-for-R~2>",
            "/file/src/lib.rs/static/GLOBAL~2>",
            "/file/src/lib.rs/module/imp~2>",
            "/file/src/lib.rs/macro/twice~2>",
            "/file/src/lib.rs/enum/E/variant/A~2>",
            "/file/m.py/struct/Foo/field/name~2>",
        ] {
            assert!(starts.keys().any(|s| s.ends_with(second)), "{second} is a node: {:#?}", starts.keys().collect::<Vec<_>>());
        }
    }

    /// The identity of a node must not change when the same tree is built twice.
    #[test]
    fn node_iris_are_deterministic() {
        let nodes = vec![func_at("a", "x.py", 1), func_at("a", "y.py", 1), func_at("a", "x.py", 9)];
        let one = GraphBuilder::new("p").build_from_ast(&nodes).unwrap().to_ntriples();
        let two = GraphBuilder::new("p").build_from_ast(&nodes).unwrap().to_ntriples();
        assert_eq!(one, two);
    }

    /// Finding (all six builds on 2026-10-09): names and import statements are
    /// minted into IRIs as written, so a use-tree or a destructuring is not
    /// a valid N-Triples IRI.
    #[test]
    fn hostile_names_still_give_strict_n_triples() {
        let nodes = vec![
            func_at("files; try { files", "a.js", 1),
            func_at("[a, b]", "a.js", 2),
            func_at("pipe|bar<x>\"q\"`^", "dir with space/b.js", 3),
            AstNode::Use(UseNode { path: "anyhow::{Context, Result}".into(), alias: None, is_glob: false,
                visibility: crate::parser::Visibility::Private, location: Some(SourceLocation::new("src/main.rs", 1, 0, 1, 30)), imported_name: None, key: None, doc_comment: None }),
            AstNode::Use(UseNode { path: "json, sys, urllib.error".into(), alias: None, is_glob: false,
                visibility: crate::parser::Visibility::Private, location: Some(SourceLocation::new("tool.py", 1, 0, 1, 30)), imported_name: None, key: None, doc_comment: None }),
        ];
        let nt = GraphBuilder::new("my project").build_from_ast(&nodes).unwrap().to_ntriples();
        let bad = crate::ontology::strict_violations(&nt);
        assert!(bad.is_empty(), "{:?}", bad);
    }

    #[test]
    fn build_simple_graph() {
        let nodes = vec![
            AstNode::Struct(StructNode {
                name: "Point".to_string(),
                visibility: crate::parser::Visibility::Public,
                generics: vec![],
                fields: vec![],
                is_tuple: false,
                is_unit: false,
                doc_comment: Some("A 2D point".to_string()),
                attributes: vec!["#[derive(Debug)]".to_string()],
                location: None,
            }),
        ];

        let builder = GraphBuilder::new("test-project");
        let triples = builder.build_from_ast(&nodes).unwrap();

        assert!(!triples.is_empty());

        // Check that we have a struct type triple
        let has_struct = triples.iter().any(|t| {
            t.object.to_string().contains("Struct")
        });
        assert!(has_struct);
    }

    #[test]
    fn build_function_graph() {
        let nodes = vec![
            AstNode::Function(FunctionNode {
                name: "calculate".to_string(),
                visibility: crate::parser::Visibility::Public,
                generics: vec![GenericParam {
                    name: "T".to_string(),
                    kind: GenericKind::Type,
                    bounds: vec!["Clone".to_string()],
                    default: None,
                }],
                parameters: vec![
                    ParameterNode {
                        name: "x".to_string(),
                        type_annotation: Some("T".to_string()),
                        is_self: false,
                        is_mutable: false,
                        is_reference: false,
                    },
                ],
                return_type: Some("T".to_string()),
                is_async: true,
                is_const: false,
                is_unsafe: false,
                is_extern: false,
                abi: None,
                body_calls: vec![],
                doc_comment: None,
                attributes: vec![],
                location: None,
            }),
        ];

        let builder = GraphBuilder::new("test-project");
        let triples = builder.build_from_ast(&nodes).unwrap();

        // Check for async marker
        let has_async = triples.iter().any(|t| {
            t.predicate.as_str().contains("isAsync")
        });
        assert!(has_async);

        // Check for type parameter
        let has_type_param = triples.iter().any(|t| {
            t.object.to_string().contains("TypeParameter")
        });
        assert!(has_type_param);
    }

    #[test]
    fn an_enum_variant_keeps_its_doc() {
        let nt = graph_of(&[("src/lib.rs", "pub enum E {\n    /// The first.\n    A,\n    B,\n}\n")]);
        assert!(nt.contains("/variant/A> <http://example.org/code/documentation> \"The first.\""), "{nt}");
        assert!(!nt.contains("/variant/B> <http://example.org/code/documentation>"), "{nt}");
    }

    /// The doc of a use, a static, a tuple field, an impl and the associated
    /// types of a trait and an impl is stated on the node it documents.
    #[test]
    fn every_rust_item_kind_writes_its_doc() {
        let nt = graph_of(&[(
            "src/lib.rs",
            "/// The use.\nuse a::b;\n/// The static.\nstatic S: u8 = 1;\npub struct T(\n    /// Zero.\n    pub u8,\n);\npub trait Tr {\n    /// Its type.\n    type A;\n}\n/// The impl.\nimpl Tr for T {\n    /// Its type here.\n    type A = u8;\n}\n",
        )]);
        let doc = |tail: &str, text: &str| format!("{tail}> <http://example.org/code/documentation> \"{text}\"");
        for (tail, text) in [
            ("/import/a_b", "The use."),
            ("/static/S", "The static."),
            ("/struct/T/field/0", "Zero."),
            ("/trait/Tr/type/A", "Its type."),
            ("/impl/Tr-for-T", "The impl."),
            ("/impl/Tr-for-T/type/A", "Its type here."),
        ] {
            assert!(nt.contains(&doc(tail, text)), "{tail}: {nt}");
        }
    }
}
