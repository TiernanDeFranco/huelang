use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::Instant,
};

use crate::{
    diag::{Diagnostic, ExpansionToken, ExpansionTrace, Related, Sources, Span},
    macros::{self, Expansion},
    syntax::{self, Block, Expr, ExprKind as E, Function, MacroDecl, StmtKind as S, TokenTree},
};

use super::{ExpansionRecord, Loader, MacroEntry, MacroKind, Project, Target};

mod attributes;
mod pattern_store;
pub(super) use attributes::{
    expand_record_attributes, register_strict_simd, specialize_inline_strings,
};

const MAX_DEPTH: usize = 32;
const MAX_INVOCATIONS: usize = 4096;
const MAX_PROJECT_OUTPUT: usize = 2 * 1024 * 1024;

fn generated_source_bytes(records: &[ExpansionRecord], sources: &Sources) -> usize {
    records
        .iter()
        .map(|entry| sources.files[entry.generated_file].text.len())
        .sum()
}

#[derive(Default)]
pub(super) struct ExpansionCache {
    sites: HashMap<Span, CachedExpansion>,
    definitions: HashMap<Span, (Arc<MacroDecl>, Arc<macros::CompiledMacro>)>,
}

impl ExpansionCache {
    pub(super) fn entry_count(&self) -> usize {
        self.sites.len() + self.definitions.len()
    }
}

struct CachedExpansion {
    declaration: Arc<MacroDecl>,
    restored: bool,
    site: PatternSite,
}

#[derive(serde::Serialize, serde::Deserialize)]
struct PatternSite {
    macro_id: usize,
    prefix: Vec<String>,
    args: Vec<TokenTree>,
    output: Arc<Expansion>,
}

pub(super) fn expand_project(loader: &mut Loader<'_>) {
    if !loader.needs_staging && loader.project.macros.is_empty() && loader.attributes.is_empty() {
        if let Some(cache) = &mut loader.cache {
            cache.expansions = ExpansionCache::default();
        }
        return;
    }
    let disk = loader
        .syntax_cache
        .filter(|_| loader.cache.is_none())
        .and_then(|root| pattern_store::Snapshot::open(root, &loader.project, loader.sources));
    let mut functions = std::mem::take(&mut loader.project.functions);
    let mut bound_functions = std::mem::take(&mut loader.project.bound_functions);
    let mut traits = std::mem::take(&mut loader.project.traits);
    let mut cache = loader.cache.as_mut().map(|cache| &mut cache.expansions);
    let mut scratch = ExpansionCache::default();
    let records = std::mem::take(&mut loader.project.expansions);
    let bytes = generated_source_bytes(&records, loader.sources);
    let attempts = records.len();
    let mut expander = Expander {
        project: &loader.project,
        sources: loader.sources,
        diagnostics: &mut loader.diagnostics,
        cache: cache.take().unwrap_or(&mut scratch),
        prepared: HashMap::new(),
        scopes: Vec::new(),
        module: 0,
        active: Vec::new(),
        used: HashSet::new(),
        records,
        attempts,
        expression_depth: 0,
        hits: 0,
        disk_hits: 0,
        misses: 0,
        bytes,
        parse_time: std::time::Duration::ZERO,
        record_types: None,
        capacity_uses: Vec::new(),
    };
    for (id, entry) in loader.project.macros.iter().enumerate() {
        match &entry.kind {
            MacroKind::Pattern(declaration) => {
                let prepared = expander
                    .cache
                    .definitions
                    .get(&entry.span)
                    .filter(|(cached, _)| cached == declaration)
                    .map(|(_, compiled)| Arc::clone(compiled));
                let compiled = if let Some(compiled) = prepared {
                    compiled
                } else {
                    match macros::compile(declaration, entry.span) {
                        Ok(compiled) => {
                            let compiled = Arc::new(compiled);
                            expander.cache.definitions.insert(
                                entry.span,
                                (Arc::clone(declaration), Arc::clone(&compiled)),
                            );
                            compiled
                        }
                        Err(errors) => {
                            expander.diagnostics.extend(errors);
                            continue;
                        }
                    }
                };
                expander.prepared.insert(id, compiled);
            }
            MacroKind::Procedural(declaration) => expander.procedural_signature(entry, declaration),
        }
    }
    let definitions: HashSet<_> = expander
        .prepared
        .keys()
        .map(|&id| loader.project.macros[id].span)
        .collect();
    expander
        .cache
        .definitions
        .retain(|span, _| definitions.contains(span));
    // Always compile declarations and check their diagnostics first.
    if expander.diagnostics.is_empty()
        && let Some(snapshot) = &disk
    {
        snapshot.restore(expander.project, expander.cache);
    }
    // Expansion is intentionally after import resolution. Every expanded
    // declaration body then goes through ordinary semantic checking.
    if loader.needs_staging && expander.diagnostics.is_empty() {
        for entry in &mut functions {
            expander.module = entry.module;
            expander.function(&mut entry.function);
        }
        for entry in &mut bound_functions {
            expander.module = entry.module;
            expander.function(&mut entry.function);
        }
        for entry in &mut traits {
            expander.module = entry.module;
            for method in &mut entry.declaration.methods {
                expander.function(&mut method.function);
            }
        }
        for (module, _, _, implementation) in &mut loader.impls {
            expander.module = *module;
            for method in &mut implementation.methods {
                expander.function(&mut method.function);
            }
        }
    }

    for (module, _, attribute) in &loader.attributes {
        expander.attribute(*module, attribute);
    }
    expander
        .cache
        .sites
        .retain(|span, _| expander.used.contains(span));
    if expander.diagnostics.is_empty()
        && expander.disk_hits == 0
        && let Some(snapshot) = disk
    {
        snapshot.publish(expander.cache);
    }
    let Expander {
        disk_hits,
        records,
        hits,
        misses,
        parse_time,
        capacity_uses,
        ..
    } = expander;
    loader.project.expansions = records;
    loader.project.expansion_cache_hits = hits;
    loader.project.persistent_expansion_hits = disk_hits;
    loader.project.expansion_cache_misses = misses;
    loader.project.parse_time += parse_time;
    loader.project.functions = functions;
    loader.project.bound_functions = bound_functions;
    loader.project.traits = traits;
    loader.capacity_uses.extend(capacity_uses);
}

struct Expander<'a> {
    project: &'a Project,
    sources: &'a mut Sources,
    diagnostics: &'a mut Vec<Diagnostic>,
    cache: &'a mut ExpansionCache,
    prepared: HashMap<usize, Arc<macros::CompiledMacro>>,
    scopes: Vec<HashSet<String>>,
    module: usize,
    active: Vec<(usize, Vec<TokenTree>)>,
    used: HashSet<Span>,
    records: Vec<ExpansionRecord>,
    attempts: usize,
    expression_depth: usize,
    hits: usize,
    disk_hits: usize,
    misses: usize,
    bytes: usize,
    parse_time: std::time::Duration,
    record_types: Option<crate::reflection::RecordTypes>,
    capacity_uses: Vec<(usize, syntax::CapacityUse)>,
}

impl Expander<'_> {
    fn error(&mut self, code: &str, message: impl Into<String>, span: Span) {
        self.diagnostics
            .push(Diagnostic::error(code, message, span));
    }

    fn procedural_signature(&mut self, entry: &MacroEntry, declaration: &syntax::ProceduralMacro) {
        let mut names = HashSet::new();
        let has_syntax_type = |ty: &syntax::Type| {
            let syntax::TypeKind::Named(path) = &ty.kind else {
                return false;
            };
            matches!(
                self.project.lookup_standard(entry.module, path),
                Some(
                    super::StandardItem::Syntax
                        | super::StandardItem::SyntaxStruct
                        | super::StandardItem::SyntaxIdent
                        | super::StandardItem::SyntaxDecl
                )
            )
        };
        let mut errors = Vec::new();
        for (position, param) in declaration.params.iter().enumerate() {
            if !names.insert(param.name.as_str()) {
                errors.push(Diagnostic::error(
                    "HUE-X013",
                    "duplicate procedural macro parameter",
                    param.span,
                ));
            }
            if param.variadic && position + 1 != declaration.params.len() {
                errors.push(Diagnostic::error(
                    "HUE-X013",
                    "a variadic syntax parameter must be last",
                    param.span,
                ));
            }
            if !has_syntax_type(&param.ty) {
                errors.push(Diagnostic::error(
                    "HUE-X013",
                    "a procedural macro parameter needs a resolved std::syntax type",
                    param.ty.span,
                ));
            }
        }
        if !has_syntax_type(&declaration.ret) {
            errors.push(Diagnostic::error(
                "HUE-X013",
                "a procedural macro must declare a resolved std::syntax result",
                declaration.ret.span,
            ));
        }
        self.diagnostics.extend(errors);
    }

    fn attribute(&mut self, module: usize, attribute: &syntax::Attribute) {
        let name = attribute.path.join("::");
        if name == "derive" {
            self.error(
                "HUE-X011",
                "derive requires a trait with a registered generator",
                attribute.span,
            );
        } else {
            match self.project.lookup(module, &attribute.path) {
                Ok((Target::Macro(id), _))
                    if matches!(self.project.macros[id].kind, MacroKind::Procedural(_)) =>
                {
                    let mut diagnostic = Diagnostic::error(
                        "HUE-X007",
                        format!("attribute macro '#{name}' requires the staged syntax evaluator"),
                        attribute.span,
                    );
                    diagnostic.related.push(Related {
                        span: self.project.macros[id].span,
                        message: "Procedural macro declared here".into(),
                    });
                    self.diagnostics.push(diagnostic);
                }
                Ok(_) => self.error(
                    "HUE-X008",
                    format!("'{name}' does not denote a procedural attribute macro"),
                    attribute.span,
                ),
                Err(error) => self.error(
                    "HUE-X008",
                    format!("cannot resolve attribute '#{name}': {error}"),
                    attribute.span,
                ),
            }
        }
    }

    fn function(&mut self, function: &mut Function) {
        self.scopes.push(
            function
                .params
                .iter()
                .map(|param| param.name.clone())
                .collect(),
        );
        for expr in &mut function.requires {
            self.expression(expr);
        }
        self.scopes.last_mut().unwrap().insert("result".into());
        for expr in &mut function.ensures {
            self.expression(expr);
        }
        if !function.params.iter().any(|param| param.name == "result") {
            self.scopes.last_mut().unwrap().remove("result");
        }
        if let Some(contract) = &mut function.async_contract {
            for expr in contract.suspend.iter_mut().chain(&mut contract.cancel) {
                self.expression(expr);
            }
        }
        self.block(Arc::make_mut(&mut function.body));
        self.scopes.pop();
    }

    fn block(&mut self, block: &mut Block) {
        self.scopes.push(HashSet::new());
        for statement in &mut block.stmts {
            match &mut statement.kind {
                S::Let { name, init, .. } => {
                    if let Some(value) = init {
                        self.expression(value);
                    }
                    self.scopes.last_mut().unwrap().insert(name.clone());
                }
                S::LetDestructure { pattern, init, .. } => {
                    self.expression(init);
                    self.scopes
                        .last_mut()
                        .unwrap()
                        .extend(pattern.bindings().map(str::to_owned));
                }
                S::Expr(expr)
                | S::Assert(expr)
                | S::Check(expr)
                | S::Trust(expr, _)
                | S::Return(Some(expr)) => self.expression(expr),
                S::UncheckedRead { name, value, .. } => {
                    self.expression(value);
                    self.scopes.last_mut().unwrap().insert(name.clone());
                }
                S::While {
                    condition,
                    invariants,
                    body,
                } => {
                    self.expression(condition);
                    for invariant in invariants {
                        self.expression(invariant);
                    }
                    self.block(body);
                }
                S::Loop { invariants, body } => {
                    for invariant in invariants {
                        self.expression(invariant);
                    }
                    self.block(body);
                }
                S::For {
                    binding,
                    iterable,
                    invariants,
                    body,
                } => {
                    self.expression(iterable);
                    for invariant in invariants {
                        self.expression(invariant);
                    }
                    let bindings = match binding {
                        syntax::ForBinding::Name(name) => HashSet::from([name.clone()]),
                        syntax::ForBinding::Product(pattern) => {
                            pattern.bindings().map(str::to_owned).collect()
                        }
                    };
                    self.scopes.push(bindings);
                    self.block(body);
                    self.scopes.pop();
                }
                S::ForFields { name, source, body } => {
                    self.expression(source);
                    self.scopes.push(HashSet::from([name.clone()]));
                    self.block(body);
                    self.scopes.pop();
                }
                S::ForRange {
                    name,
                    start,
                    end,
                    invariants,
                    body,
                    ..
                } => {
                    self.expression(start);
                    self.expression(end);
                    self.scopes.push(HashSet::from([name.clone()]));
                    for invariant in invariants {
                        self.expression(invariant);
                    }
                    self.block(body);
                    self.scopes.pop();
                }
                S::RequirementFailed
                | S::Return(None)
                | S::Break
                | S::Continue
                | S::Allocator(_) => {}
            }
        }
        if let Some(tail) = &mut block.tail {
            self.expression(tail);
        }
        self.scopes.pop();
    }

    fn expression(&mut self, expr: &mut Expr) {
        if !self.active.is_empty() && self.expression_depth >= 256 {
            self.error(
                "HUE-X006",
                "combined macro expression depth exceeded the frontend limit",
                expr.span,
            );
            expr.kind = E::Error;
            return;
        }
        self.expression_depth += 1;
        self.expression_inner(expr);
        self.expression_depth -= 1;
    }

    fn expression_inner(&mut self, expr: &mut Expr) {
        match &mut expr.kind {
            E::StageInvoke { path, args } => {
                let path = std::mem::take(path);
                let args = std::mem::take(args);
                *expr = self.invoke(path, args, expr.span);
            }
            E::Comptime(value)
            | E::Await(value)
            | E::Unary(_, value)
            | E::Field(value, _, _)
            | E::IsVariant(value, _) => self.expression(value),
            E::InlineC(block) => {
                if self.project.ape && !self.project.is_std_module(self.module) {
                    self.error(
                        "HUE-R008",
                        "target 'ape' does not support inline trusted C",
                        expr.span,
                    );
                    return;
                }
                self.scopes.push(block.captures.iter().cloned().collect());
                for requirement in &mut block.requires {
                    self.expression(requirement);
                }
                self.scopes
                    .last_mut()
                    .expect("C capture scope")
                    .insert("result".into());
                for guarantee in &mut block.ensures {
                    self.expression(guarantee);
                }
                self.scopes.pop();
            }
            E::Record(_, fields) => {
                for field in fields {
                    self.expression(&mut field.value);
                }
            }
            E::Tuple(values) | E::Array(values) | E::HeapArray(values) => {
                for value in values {
                    self.expression(value);
                }
            }
            E::Binary(_, left, right) | E::Assign(_, left, right) | E::Index(left, right) => {
                self.expression(left);
                self.expression(right);
            }
            E::Subslice { base, start, end } => {
                self.expression(base);
                self.expression(start);
                self.expression(end);
            }
            E::Call(callee, arguments, _) | E::Method(callee, _, arguments, _) => {
                self.expression(callee);
                for argument in arguments {
                    self.expression(argument);
                }
            }
            E::Quantified {
                binder,
                start,
                end,
                predicate,
            } => {
                self.expression(start);
                self.expression(end);
                self.scopes.push(HashSet::from([binder.clone()]));
                self.expression(predicate);
                self.scopes.pop();
            }
            E::Match(value, arms) => {
                self.expression(value);
                for arm in arms {
                    let scope = match &arm.pattern {
                        syntax::MatchPattern::Some(name) if name != "_" => {
                            HashSet::from([name.clone()])
                        }
                        syntax::MatchPattern::Variant { payload, .. } => {
                            payload.bindings().map(str::to_owned).collect()
                        }
                        _ => HashSet::new(),
                    };
                    self.scopes.push(scope);
                    self.expression(&mut arm.value);
                    self.scopes.pop();
                }
            }
            E::ComptimeBlock(block) | E::Block(block) => self.block(block),
            E::If {
                condition,
                then_block,
                else_expr,
                ..
            } => {
                self.expression(condition);
                self.block(then_block);
                if let Some(other) = else_expr {
                    self.expression(other);
                }
            }
            E::Quote(_) => {
                self.error(
                    "HUE-X007",
                    "quote constructs syntax and requires a procedural macro evaluator",
                    expr.span,
                );
                expr.kind = E::Error;
            }
            E::Int(_)
            | E::Float { .. }
            | E::Char(_)
            | E::Text(_)
            | E::Bool(_)
            | E::None
            | E::Path(_)
            | E::TraitMethodPath(_)
            | E::RepeatLocal(..)
            | E::Layout(..)
            | E::FieldsOf(..)
            | E::Unit
            | E::Error => {}
        }
    }

    fn invoke(&mut self, path: Vec<String>, args: Vec<TokenTree>, span: Span) -> Expr {
        let error = Expr {
            kind: E::Error,
            span,
        };
        if matches!(path.as_slice(), [root, module, query]
            if root == "std" && module == "syntax" && matches!(query.as_str(), "field_count" | "field_is_i32"))
        {
            return self.reflect(&path[2], args, span);
        }
        if matches!(path.as_slice(), [root, module, query]
            if root == "std" && module == "syntax" && matches!(query.as_str(), "asset_len" | "asset_byte"))
        {
            return self.asset_query(&path[2], args, span);
        }
        if matches!(path.as_slice(), [name] if self.scopes.iter().rev().any(|scope| scope.contains(name)))
        {
            self.error(
                "HUE-X012",
                format!("local '{}' shadows this staged call", path.join("::")),
                span,
            );
            return error;
        }
        let macro_id = match self.project.lookup(self.module, &path) {
            Ok((Target::Macro(id), _)) => id,
            _ => return self.ordinary_call(path, args, span),
        };
        let entry = &self.project.macros[macro_id];
        let MacroKind::Pattern(declaration) = &entry.kind else {
            let mut diagnostic = Diagnostic::error(
                "HUE-X007",
                format!(
                    "procedural macro '#{}' requires the staged syntax evaluator",
                    path.join("::")
                ),
                span,
            );
            diagnostic.related.push(Related {
                span: entry.span,
                message: "Procedural macro declared here".into(),
            });
            self.diagnostics.push(diagnostic);
            return error;
        };

        self.attempts += 1;
        if self.attempts > MAX_INVOCATIONS || self.active.len() >= MAX_DEPTH {
            self.error(
                "HUE-X006",
                "macro expansion exceeded the project invocation or nesting limit",
                span,
            );
            return error;
        }
        if self
            .active
            .iter()
            .any(|(active_id, input)| *active_id == macro_id && same_input(input, &args))
        {
            let mut diagnostic = Diagnostic::error(
                "HUE-X005",
                format!(
                    "recursive expansion of '#{}' repeated the same input",
                    path.join("::")
                ),
                span,
            );
            diagnostic.related.push(Related {
                span: entry.span,
                message: "Macro defined here".into(),
            });
            self.diagnostics.push(diagnostic);
            return error;
        }
        let declaration = Arc::clone(declaration);
        let prefix = self
            .project
            .qualified_module(entry.module)
            .split("::")
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let output = match self.expand(macro_id, entry, &declaration, &prefix, &args, span) {
            Ok(output) => output,
            Err(diagnostic) => {
                self.diagnostics.push(*diagnostic);
                return error;
            }
        };
        if output.text.len() > MAX_PROJECT_OUTPUT - self.bytes {
            self.error(
                "HUE-X006",
                "macro expansion exceeded the project's generated source budget",
                span,
            );
            return error;
        }
        self.bytes += output.text.len();
        let name = path.join("::");
        let virtual_path = PathBuf::from(format!("<macro {} #{}>", name, self.records.len() + 1));
        let file = self.sources.add_expansion(
            virtual_path,
            output.text.clone(),
            ExpansionTrace {
                name: name.clone(),
                invocation: span,
                definition: entry.span,
                input: None,
                token_origins: output
                    .origins
                    .iter()
                    .map(|origin| ExpansionToken {
                        start: origin.start,
                        end: origin.end,
                        source: origin.source,
                        from_definition: origin.from_definition,
                    })
                    .collect(),
            },
        );
        self.records.push(ExpansionRecord {
            name,
            invocation: span,
            definition: entry.span,
            generated_file: file,
        });
        let start = Instant::now();
        let (expanded, diagnostics, capacity_uses) =
            syntax::parse_staged_expression(file, &self.sources.files[file].text);
        self.parse_time += start.elapsed();
        self.diagnostics.extend(diagnostics);
        let Some(mut expanded) = expanded else {
            return error;
        };
        self.capacity_uses.extend(
            capacity_uses
                .into_iter()
                .map(|use_site| (self.module, use_site)),
        );
        self.active.push((macro_id, args));
        self.expression(&mut expanded);
        self.active.pop();
        expanded
    }

    fn asset_query(&mut self, query: &str, tokens: Vec<TokenTree>, span: Span) -> Expr {
        let error = Expr {
            kind: E::Error,
            span,
        };
        if self.project.syntax_module.is_none() || !self.project.is_entry_package(self.module) {
            self.error(
                "HUE-X016",
                "asset queries require std::syntax and belong in the entry package",
                span,
            );
            return error;
        }
        let args = if let Some(first) = tokens.first() {
            let (parsed, errors) = syntax::parse_call_arguments_range(
                span.file,
                &self.sources.files[span.file].text,
                first.span().start,
                tokens.last().unwrap().span().end,
            );
            if !errors.is_empty() {
                self.diagnostics.extend(errors);
                return error;
            }
            parsed.unwrap_or_default()
        } else {
            Vec::new()
        };
        let (path, index) = match (query, args.as_slice()) {
            (
                "asset_len",
                [
                    Expr {
                        kind: E::Path(path),
                        ..
                    },
                ],
            ) => (path, None),
            (
                "asset_byte",
                [
                    Expr {
                        kind: E::Path(path),
                        ..
                    },
                    Expr {
                        kind: E::Int(index),
                        ..
                    },
                ],
            ) => (path, Some(*index)),
            _ => {
                self.error(
                    "HUE-X016",
                    "expected an asset name and, for asset_byte, a literal byte index",
                    span,
                );
                return error;
            }
        };
        let asset = match path.as_slice() {
            [name] => self.project.assets.get(name),
            _ => None,
        };
        let Some(asset) = asset else {
            self.error(
                "HUE-X016",
                "no matching root #asset[name = \"file\"] declaration",
                args[0].span,
            );
            return error;
        };
        let value = if let Some(index) = index {
            let Some(byte) = usize::try_from(index).ok().and_then(|i| asset.bytes.get(i)) else {
                let mut diagnostic = Diagnostic::error(
                    "HUE-X016",
                    format!(
                        "asset byte index {index} is outside the {}-byte input",
                        asset.bytes.len()
                    ),
                    args[1].span,
                );
                diagnostic.status = Some("VIOLATION".into());
                diagnostic
                    .required
                    .push(format!("index < {}", asset.bytes.len()));
                diagnostic.related.push(Related {
                    span: asset.span,
                    message: "Input declared here".into(),
                });
                diagnostic
                    .help
                    .push("Use an index within the file, or correct the declared input.".into());
                self.diagnostics.push(diagnostic);
                return error;
            };
            u128::from(*byte)
        } else {
            asset.bytes.len() as u128
        };
        Expr {
            kind: E::Int(value),
            span,
        }
    }

    fn reflect(&mut self, query: &str, args: Vec<TokenTree>, span: Span) -> Expr {
        let error = Expr {
            kind: E::Error,
            span,
        };
        let Some(first) = args.first() else {
            self.error("HUE-X014", "record reflection needs a record name", span);
            return error;
        };
        let (parsed, errors) = syntax::parse_call_arguments_range(
            span.file,
            &self.sources.files[span.file].text,
            first.span().start,
            args.last().unwrap().span().end,
        );
        if !errors.is_empty() {
            self.diagnostics.extend(errors);
            return error;
        }
        let args = parsed.unwrap_or_default();
        let (path, index) = match (query, args.as_slice()) {
            (
                "field_count",
                [
                    Expr {
                        kind: E::Path(path),
                        ..
                    },
                ],
            ) => (path, None),
            (
                "field_is_i32",
                [
                    Expr {
                        kind: E::Path(path),
                        ..
                    },
                    Expr {
                        kind: E::Int(index),
                        ..
                    },
                ],
            ) => (path, Some(*index)),
            _ => {
                self.error(
                    "HUE-X014",
                    "expected a record name and, for field_is_i32, a literal field index",
                    span,
                );
                return error;
            }
        };
        let Ok(id) = self.project.lookup_record(self.module, path) else {
            self.error(
                "HUE-X014",
                "reflection needs a visible declared record",
                args[0].span,
            );
            return error;
        };
        if self.project.syntax_module.is_none() {
            self.error("HUE-X014", "reflection requires std::syntax", span);
            return error;
        }
        let types = self.record_types.get_or_insert_with(|| {
            let (types, diagnostics) = crate::reflection::RecordTypes::resolve(self.project);
            self.diagnostics.extend(diagnostics);
            types
        });
        let Some(shape) = types.get(self.project, id) else {
            self.error(
                "HUE-X014",
                "cannot query a record with an invalid layout",
                args[0].span,
            );
            return error;
        };
        let owner = self.project.records[id].module;
        let mut fields = shape
            .fields
            .iter()
            .filter(|field| self.project.visible(self.module, owner, field.visibility));
        let kind = if let Some(index) = index {
            let Some(field) = usize::try_from(index).ok().and_then(|i| fields.nth(i)) else {
                self.error(
                    "HUE-X014",
                    "field index is outside the visible record fields",
                    args[1].span,
                );
                return error;
            };
            E::Bool(*field.ty == crate::ir::Type::I32)
        } else {
            E::Int(fields.count() as u128)
        };
        Expr { kind, span }
    }

    fn ordinary_call(&mut self, path: Vec<String>, args: Vec<TokenTree>, span: Span) -> Expr {
        let mut arguments = if let (Some(first), Some(last)) = (args.first(), args.last()) {
            let start = Instant::now();
            let (parsed, errors) = syntax::parse_call_arguments_range(
                span.file,
                &self.sources.files[span.file].text,
                first.span().start,
                last.span().end,
            );
            self.parse_time += start.elapsed();
            if !errors.is_empty() {
                self.diagnostics.extend(errors);
                return Expr {
                    kind: E::Error,
                    span,
                };
            }
            parsed.unwrap_or_default()
        } else {
            Vec::new()
        };
        for argument in &mut arguments {
            self.expression(argument);
        }
        let target = Box::new(Expr {
            kind: E::Path(path),
            span,
        });
        let call = Expr {
            kind: E::Call(target, arguments, syntax::AllocationEffect::Free),
            span,
        };
        Expr {
            kind: E::Comptime(Box::new(call)),
            span,
        }
    }

    fn expand(
        &mut self,
        id: usize,
        entry: &MacroEntry,
        declaration: &Arc<MacroDecl>,
        prefix: &[String],
        args: &[TokenTree],
        invocation: Span,
    ) -> Result<Arc<Expansion>, Box<Diagnostic>> {
        self.used.insert(invocation);
        if let Some(cached) = self.cache.sites.get(&invocation)
            && cached.declaration == *declaration
            && cached.site.prefix == prefix
            && cached.site.args == args
        {
            self.hits += 1;
            self.disk_hits += usize::from(cached.restored);
            return Ok(Arc::clone(&cached.site.output));
        }
        self.misses += 1;
        let Some(compiled) = self.prepared.get(&id) else {
            return Err(Box::new(Diagnostic::error(
                "HUE-X002",
                "macro definition failed validation",
                entry.span,
            )));
        };
        let output = Arc::new(macros::expand_compiled(compiled, args, invocation, prefix)?);
        self.cache.sites.insert(
            invocation,
            CachedExpansion {
                declaration: Arc::clone(declaration),
                restored: false,
                site: PatternSite {
                    macro_id: id,
                    prefix: prefix.to_vec(),
                    args: args.to_vec(),
                    output: Arc::clone(&output),
                },
            },
        );
        Ok(output)
    }
}

fn same_input(left: &[TokenTree], right: &[TokenTree]) -> bool {
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(left, right)| match (left, right) {
                (
                    TokenTree::Token {
                        kind: a, text: x, ..
                    },
                    TokenTree::Token {
                        kind: b, text: y, ..
                    },
                ) => a == b && x == y,
                (
                    TokenTree::Group {
                        delimiter: a,
                        children: x,
                        ..
                    },
                    TokenTree::Group {
                        delimiter: b,
                        children: y,
                        ..
                    },
                ) => a == b && same_input(x, y),
                _ => false,
            })
}
