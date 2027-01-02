use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::PathBuf,
    sync::Arc,
    time::Instant,
};

use crate::{
    diag::{Diagnostic, ExpansionToken, ExpansionTrace, Related, Sources, Span},
    macros::{self, Expansion},
    syntax::{self, Block, Expr, ExprKind as E, Function, MacroDecl, StmtKind as S, TokenTree},
};

use super::{Binding, ExpansionRecord, FunctionEntry, Loader, MacroEntry, MacroKind, Project, Symbol, Target};

mod attributes;
mod pattern_store;
pub(super) use attributes::{
    expand_declaration_macros, expand_record_attributes, register_strict_simd, specialize_inline_strings,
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
    let lend_interfaces = loader.project.functions.iter().enumerate().filter_map(|(id, entry)| {
        if entry.function.foreign.is_none() { return None; }
        let frame = entry.function.permissions.as_ref()?;
        let callback_name = frame.entries.iter().find_map(|effect| {
            let E::Call(callee, args, _) = &effect.kind else { return None; };
            if !matches!(&callee.kind, E::Path(path) if path.as_slice() == ["Lend"]) { return None; }
            let [callback, _environment] = args.as_slice() else { return None; };
            let E::Path(path) = &callback.kind else { return None; };
            let [name] = path.as_slice() else { return None; };
            Some(name.as_str())
        })?;
        let index = entry.function.params.iter().position(|param| param.name == callback_name)?;
        let syntax::TypeKind::Function { params, ret, .. } = &entry.function.params[index].ty.kind else { return None; };
        Some((id, LendInterface { module: entry.module, callback: index, params: params.clone(), ret: (**ret).clone() }))
    }).collect();
    let mut functions = std::mem::take(&mut loader.project.functions);
    let mut bound_functions = std::mem::take(&mut loader.project.bound_functions);
    let mut traits = std::mem::take(&mut loader.project.traits);
    let mut cache = loader.cache.as_mut().map(|cache| &mut cache.expansions);
    let mut scratch = ExpansionCache::default();
    let records = std::mem::take(&mut loader.project.expansions);
    let bytes = generated_source_bytes(&records, loader.sources);
    let attempts = records.len();
    // Assets read by explicit include paths are snapshotted in the same manifest.
    // Keep that mutable table separate while expansion borrows the resolved graph.
    let mut assets = std::mem::take(&mut loader.project.assets);
    let mut expander = Expander {
        project: &loader.project,
        assets: &mut assets,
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
        lend_interfaces,
        generated_callbacks: Vec::new(),
        capture_boundaries: Vec::new(),
        allow_lend_thunk: true,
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

    for (module, _, _, attribute) in &loader.attributes {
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
        generated_callbacks,
        ..
    } = expander;
    loader.project.assets = assets;
    loader.project.expansions = records;
    loader.project.expansion_cache_hits = hits;
    loader.project.persistent_expansion_hits = disk_hits;
    loader.project.expansion_cache_misses = misses;
    loader.project.parse_time += parse_time;
    for (module, function) in generated_callbacks {
        let id = functions.len();
        let span = function.header;
        loader.project.modules[module].names.insert(function.name.clone(), Binding {
            span, visibility: syntax::Visibility::Private, symbol: Symbol::Definition(Target::Function(id)),
        });
        functions.push(FunctionEntry { module, function, span, visibility: syntax::Visibility::Private,
            trait_contract: None, trait_allocation: None, trait_ensures: None, bound_instance: None });
    }
    loader.project.functions = functions;
    loader.project.bound_functions = bound_functions;
    loader.project.traits = traits;
    loader.capacity_uses.extend(capacity_uses);
}

#[derive(Clone)]
struct LendInterface {
    module: usize,
    callback: usize,
    params: Vec<syntax::Type>,
    ret: syntax::Type,
}

struct Expander<'a> {
    project: &'a Project,
    assets: &'a mut super::AssetInputs,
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
    lend_interfaces: HashMap<usize, LendInterface>,
    generated_callbacks: Vec<(usize, Function)>,
    capture_boundaries: Vec<usize>,
    allow_lend_thunk: bool,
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
                        | super::StandardItem::SyntaxDeclList
                        | super::StandardItem::SyntaxRecordBody
                        | super::StandardItem::SyntaxFunction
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
            match self.project.lookup_macro(module, &attribute.path) {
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
        let prior = self.allow_lend_thunk;
        self.allow_lend_thunk = function.generics.is_empty() && function.copy_generics.is_empty() && function.value_params.is_empty() && function.trait_bound.is_none();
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
        self.allow_lend_thunk = prior;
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
            E::StageInvoke { path, args, form, name_span, arguments_span, argument_imports } => {
                let path = std::mem::take(path);
                let args = std::mem::take(args);
                *expr = self.invoke(path, args, *form, *name_span, *arguments_span, std::mem::take(argument_imports), expr.span);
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
            E::Call(callee, arguments, _) => {
                self.expression(callee);
                let lender = if let E::Path(path) = &callee.kind {
                    if matches!(path.as_slice(), [name] if self.scopes.iter().rev().any(|scope| scope.contains(name))) { None }
                    else if let Ok((Target::Function(id), _)) = self.project.lookup(self.module, path) {
                        self.lend_interfaces.get(&id).cloned()
                    } else { None }
                } else { None };
                for (index, argument) in arguments.iter_mut().enumerate() {
                    if let Some(interface) = lender.as_ref().filter(|interface| interface.callback == index) {
                        self.capture_boundaries.push(self.scopes.len());
                        self.expression(argument);
                        self.capture_boundaries.pop();
                        if matches!(argument.kind, E::ArrowClosure { .. }) {
                            self.lend_thunk(argument, interface);
                        }
                    } else { self.expression(argument); }
                }
            }
            E::Method(callee, _, arguments, _) => {
                self.expression(callee);
                for argument in arguments { self.expression(argument); }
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
            E::ArrowClosure { params, body } => {
                self.scopes.push(params.iter().map(|param| param.name.clone()).collect());
                self.expression(body);
                self.scopes.pop();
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
            E::ValuePath { arguments, .. } | E::MixedValuePath { arguments, .. } => { for argument in arguments { self.expression(argument); } }
            E::RepeatLocal(name, count) => {
                if let Some(scope) = self.scopes.iter().rposition(|scope| scope.contains(name))
                    && self.capture_boundaries.iter().any(|boundary| scope < *boundary)
                {
                    self.error("HUE-X013", "native arrow callback captures an enclosing local; use its explicit environment parameter for now", expr.span);
                }
                self.expression(count);
            }
            E::Path(path) if !self.capture_boundaries.is_empty() => {
                if let [name] = path.as_slice() {
                    if let Some(scope) = self.scopes.iter().rposition(|scope| scope.contains(name))
                        && self.capture_boundaries.iter().any(|boundary| scope < *boundary)
                    {
                        self.error("HUE-X013", "native arrow callback captures an enclosing local; use its explicit environment parameter for now", expr.span);
                    }
                }
            }
            E::Int(_)
            | E::Float { .. }
            | E::Char(_)
            | E::Text(_)
            | E::AssetBytes { .. } | E::GpuKernelArtifact { .. }
            | E::Bool(_)
            | E::None
            | E::Path(_)
            | E::TraitMethodPath(_)
            | E::Layout(..)
            | E::FieldsOf(..)
            | E::Unit
            | E::Error => {}
        }
    }

    fn lend_thunk(&mut self, argument: &mut Expr, interface: &LendInterface) {
        let E::ArrowClosure { params, body } = &argument.kind else { return; };
        let span = argument.span;
        if !self.allow_lend_thunk {
            self.error("HUE-X013", "native lending arrow generation currently requires a concrete enclosing function", span);
            return;
        }
        if interface.module != self.module && !(matches!(&interface.ret.kind, syntax::TypeKind::Unit) || matches!(&interface.ret.kind, syntax::TypeKind::Named(path) if matches!(path.as_slice(), [name] if matches!(name.as_str(), "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" | "f32" | "f64"))))
        {
            self.error("HUE-X013", "native lending arrow result must be a concrete builtin scalar or unit across packages", span);
            return;
        }
        if params.len() != 2 || interface.params.len() != 2 || self.generated_callbacks.len() >= 256 {
            self.error("HUE-X013", "native lending arrows require two parameters and fit the bounded callback generation budget", span);
            return;
        }
        let types = params.iter().zip(&interface.params).map(|(param, inferred)| {
            if let Some(ty) = &param.ty { Some(ty.clone()) }
            else if interface.module == self.module { Some(inferred.clone()) }
            else { None }
        }).collect::<Option<Vec<_>>>();
        let Some(types) = types else {
            self.error("HUE-X013", "an imported native lending interface currently requires explicit arrow parameter types in the caller", span);
            return;
        };
        let arguments = params.iter().zip(types).map(|(p, ty)| syntax::Param {
            name: p.name.clone(), mutable: false, ty, span: p.span
        }).collect::<Vec<_>>();
        let path = |name: &str| Expr { kind: E::Path(vec![name.to_owned()]), span };
        let one = || Expr { kind: E::Int(1), span };
        let requirement = Expr { kind: E::Call(Box::new(path("Disjoint")),
            vec![path(&arguments[0].name), one(), path(&arguments[1].name), one()],
            syntax::AllocationEffect::Free), span };
        let block = match &body.kind {
            E::Block(block) => block.clone(),
            _ => Block { stmts: Vec::new(), tail: Some(body.clone()), span: body.span },
        };
        let name = format!("<lend-arrow:{}:{}:{}>", span.file, span.start, self.generated_callbacks.len());
        let function = Function {
            origin: syntax::FunctionOrigin::Authored,
            name: name.clone(), kind: syntax::FunctionKind::Runtime, allocation: syntax::AllocationEffect::Free,
            header: span, generics: Vec::new(), copy_generics: Vec::new(), value_params: Vec::new(),
            trait_bound: None, second_trait_bound: None, ffi: None, foreign: None, params: arguments, ret: Some(interface.ret.clone()),
            requires: vec![requirement], ensures: Vec::new(), permissions: None, cost: None,
            async_contract: None, runtime_requirement: None, body: Arc::new(block),
        };
        self.generated_callbacks.push((self.module, function));
        argument.kind = E::Path(vec![name]);
    }

    fn wrong_invocation_form(&mut self, path: &[String], arguments_span: Span, span: Span,
        macro_expected: bool, resolved_function: bool) -> Expr {
        let source = &self.sources.files[span.file].text;
        // Use authored spelling (local import aliases may have synthetic
        // resolved names). Delimiters are ASCII and carry their exact spans.
        let prefix = &source[span.start..arguments_span.start];
        let payload = &source[arguments_span.start+1..arguments_span.end-1];
        let (message, help) = if macro_expected {
            let prefix = prefix.trim_end();
            let prefix = prefix.strip_suffix('@').unwrap_or(prefix).trim_end();
            ("Macro invocations use square brackets, not parentheses",
             format!("Write {prefix}[{payload}] instead."))
        } else {
            let message = if resolved_function {
                "Ordinary compile-time function calls use parentheses, not square brackets"
            } else {
                "Square-bracket invocations require a macro; compile-time functions use parentheses"
            };
            let help = if payload.trim_start().starts_with(':') {
                format!("Write #{}(...) with ordinary value arguments; the bracketed block payload is macro syntax.", path.join("::"))
            } else {
                format!("Write {prefix}({payload}) instead for a compile-time function call.")
            };
            (message, help)
        };
        let mut diagnostic = Diagnostic::error("HUE-P001", message, span);
        diagnostic.help.push(help);
        self.diagnostics.push(diagnostic);
        Expr {kind:E::Error,span}
    }

    fn invoke(&mut self, path: Vec<String>, args: Vec<TokenTree>, form: syntax::StageInvocationForm,
        name_span: Span, arguments_span: Span, argument_imports: Vec<BTreeMap<String, (String, Span)>>, span: Span) -> Expr {
        let error = Expr {
            kind: E::Error,
            span,
        };
        let builtin = matches!(path.as_slice(), [root, module, query]
            if root == "std" && module == "syntax" &&
                matches!(query.as_str(), "field_count" | "field_is_i32" | "format_output" | "asset_len" | "asset_byte"))
            || matches!(path.as_slice(), [root,module,query] if root=="std" && module=="gpu" && query=="kernel_bytes")
            || matches!(path.as_slice(), [name] if name=="include");
        if builtin && form != syntax::StageInvocationForm::Macro {
            return self.wrong_invocation_form(&path, arguments_span, span, true, false);
        }
        if matches!(path.as_slice(), [root, module, query]
            if root == "std" && module == "syntax" && matches!(query.as_str(), "field_count" | "field_is_i32"))
        {
            return self.reflect(&path[2], args, span);
        }
        if matches!(path.as_slice(), [root, module, query]
            if root == "std" && module == "syntax" && query == "format_output")
        {
            return self.format_output(args, span);
        }
        if matches!(path.as_slice(), [root,module,query] if root=="std" && module=="gpu" && query=="kernel_bytes") {
            return self.gpu_kernel_query(args,span);
        }
        if matches!(path.as_slice(), [name] if name == "include") {
            return self.asset_query("include", args, span);
        }
        if matches!(path.as_slice(), [root, module, query]
            if root == "std" && module == "syntax" && matches!(query.as_str(), "asset_len" | "asset_byte"))
        {
            return self.asset_query(&path[2], args, span);
        }
        // Locals shadow ordinary staged calls, but are never macro bindings.
        let authored_name = &self.sources.files[name_span.file].text[name_span.start..name_span.end];
        let shadowed = path.len() == 1 && self.scopes.iter().rev().any(|scope| scope.contains(authored_name));
        let macro_id = match form {
            syntax::StageInvocationForm::Function(allocation) => {
                if shadowed {
                    self.error("HUE-X012", format!("local '{}' shadows this staged call", authored_name), span);
                    return error;
                }
                if self.project.lookup(self.module, &path).is_err()
                    && self.project.lookup_macro(self.module, &path).is_ok() {
                    return self.wrong_invocation_form(&path, arguments_span, span, true, false);
                }
                return self.ordinary_call(path, args, allocation, argument_imports, span);
            }
            syntax::StageInvocationForm::Macro => {
                match self.project.lookup_macro(self.module, &path) {
                    Ok((Target::Macro(id), _)) => id,
                    failed => {
                        let resolved_function = !shadowed && matches!(self.project.lookup(self.module, &path),
                            Ok((Target::Function(_) | Target::BoundFunction(_) | Target::ValueFunction(_)
                                | Target::Standard(..) | Target::ProviderMethod(..), _)));
                        if resolved_function {
                            return self.wrong_invocation_form(&path, arguments_span, span, false, true);
                        }
                        if let Err(message) = failed {
                            self.error("HUE-P001", format!("Cannot resolve macro invocation: {message}"), span);
                            return error;
                        }
                        return self.wrong_invocation_form(&path, arguments_span, span, false, false);
                    }
                }
            }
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

    /// Stateless syntax builder for source-authored formatting macros. All
    /// placeholders are resolved before generated syntax enters the normal
    /// checker. Arguments are bound once, in written order, before any I/O.
    fn format_output(&mut self, tokens: Vec<TokenTree>, span: Span) -> Expr {
        let error = Expr { kind: E::Error, span };
        if self.project.syntax_module.is_none() {
            self.error("HUE-X017", "format_output requires std::syntax", span);
            return error;
        }
        let Some(first) = tokens.first() else {
            self.error("HUE-X017", "expected a newline flag and literal format string", span);
            return error;
        };
        let (parsed, diagnostics) = syntax::parse_call_arguments_range(
            span.file, &self.sources.files[span.file].text,
            first.span().start, tokens.last().unwrap().span().end,
        );
        if !diagnostics.is_empty() {
            self.diagnostics.extend(diagnostics);
            return error;
        }
        let args = parsed.unwrap_or_default();
        let [Expr { kind: E::Bool(newline), .. }, Expr { kind: E::Text(format), span: format_span }, values @ ..] = args.as_slice() else {
            self.error("HUE-X017", "format_output requires a literal Boolean and a literal format string", span);
            return error;
        };
        if values.len() > 32 || format.len() > 16384 {
            self.error("HUE-X017", "format_output exceeds the bounded argument or literal limit", *format_span);
            return error;
        }
        // Store the parsed typed presenter, never a runtime format string.
        let mut pieces = Vec::<(String, Option<(usize, Option<(&str,usize,bool,bool)>)>)>::new();
        let mut literal = String::new();
        let mut chars = format.chars().peekable();
        let mut next = 0;
        let mut used = vec![false; values.len()];
        let mut named = Vec::<String>::new();
        while let Some(ch) = chars.next() {
            match ch {
                '{' if chars.peek() == Some(&'{') => { chars.next(); literal.push('{'); }
                '}' if chars.peek() == Some(&'}') => { chars.next(); literal.push('}'); }
                '{' => {
                    let mut field = String::new();
                    while chars.peek().is_some_and(|c| *c != '}') {
                        field.push(chars.next().unwrap());
                    }
                    if chars.next() != Some('}') {
                        self.error("HUE-X017", "unclosed format placeholder", *format_span);
                        return error;
                    }
                    let spec = if let Some((name, suffix)) = field.split_once(':') {
                        let mut spec = suffix;
                        let parsed = if spec.is_empty() {
                            None
                        } else {
                            let prefix = spec.starts_with('#');
                            if prefix { spec = &spec[1..]; }
                            let zero = spec.starts_with('0');
                            if zero { spec = &spec[1..]; }
                            let Some(kind) = spec.chars().last() else {
                                self.error("HUE-X017","expected a radix format x, X, b or o",*format_span);
                                return error;
                            };
                            let kind = match kind {
                                'x' => "LowerHex", 'X' => "UpperHex", 'b' => "Binary", 'o' => "Octal",
                                _ => {
                                    self.error("HUE-X017","unsupported format specifier; use x, X, b or o with optional #, zero padding and width",*format_span);
                                    return error;
                                }
                            };
                            let width_text = &spec[..spec.len()-1];
                            let width = if width_text.is_empty() { Some(0) } else if width_text.bytes().all(|b| b.is_ascii_digit()) { width_text.parse::<usize>().ok().filter(|&w| w<=128) } else { None };
                            let Some(width) = width else {
                                self.error("HUE-X017","radix format width must be a literal integer from 0 through 128",*format_span);
                                return error;
                            };
                            Some((kind,width,prefix,zero))
                        };
                        field=name.to_owned();
                        parsed
                    } else { None };
                    let index = if field.is_empty() {
                        let index = next; next += 1; index
                    } else if field.bytes().all(|c| c.is_ascii_digit()) {
                        match field.parse::<usize>() {
                            Ok(index) => index,
                            Err(_) => { self.error("HUE-X017", "format argument index is too large", *format_span); return error; }
                        }
                    } else if field.as_bytes().first().is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
                        && field.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        if !self.scopes.iter().rev().any(|scope| scope.contains(&field)) {
                            self.error("HUE-X017", format!("unknown format capture '{{{field}}}' in this scope"), *format_span);
                            return error;
                        }
                        if let Some(index) = named.iter().position(|name| name == &field) {
                            values.len() + index
                        } else {
                            if values.len() + named.len() >= 32 {
                                self.error("HUE-X017", "too many format arguments and named captures", *format_span);
                                return error;
                            }
                            let index = values.len() + named.len();
                            named.push(field.clone());
                            index
                        }
                    } else {
                        self.error("HUE-X017", "expected {}, a numeric positional placeholder or a named local before the optional format specification", *format_span);
                        return error;
                    };
                    if index >= values.len() && (field.is_empty() || field.bytes().all(|c| c.is_ascii_digit())) {
                        self.error("HUE-X017", "format placeholder has no corresponding argument", *format_span);
                        return error;
                    }
                    if index < values.len() { used[index] = true; }
                    pieces.push((std::mem::take(&mut literal), Some((index,spec))));
                    if pieces.len() > 64 {
                        self.error("HUE-X017", "too many format placeholders", *format_span);
                        return error;
                    }
                }
                '}' => { self.error("HUE-X017", "unmatched closing brace in format string", *format_span); return error; }
                _ => literal.push(ch),
            }
        }
        if used.iter().any(|used| !used) {
            self.error("HUE-X017", "unused format argument", *format_span);
            return error;
        }
        if *newline { literal.push('\n'); }
        pieces.push((literal, None));
        self.attempts += 1;
        if self.attempts > MAX_INVOCATIONS {
            self.error("HUE-X006", "format expansion exceeds invocation budget", span);
            return error;
        }
        // Do not capture a caller binding. The prefix is chosen against both
        // lexical names and the complete unexpanded input text.
        let input = &self.sources.files[span.file].text;
        let mut prefix = format!("__hue_format_{}", self.records.len());
        while input.contains(&prefix) || self.scopes.iter().any(|scope| scope.iter().any(|name| name.starts_with(&prefix))) {
            prefix.push('_');
        }
        let mut generated = String::from("{");
        let mut origins = Vec::new();
        for (i, arg) in values.iter().enumerate() {
            generated.push_str(&format!("let {prefix}_arg{i}=("));
            let start = generated.len();
            generated.push_str(&self.sources.files[arg.span.file].text[arg.span.start..arg.span.end]);
            origins.push(ExpansionToken {start,end:generated.len(),source:arg.span,from_definition:false});
            generated.push_str(");");
        }
        for (i, name) in named.iter().enumerate() {
            generated.push_str(&format!("let {prefix}_arg{}=(", values.len()+i));
            let start = generated.len();
            generated.push_str(name);
            origins.push(ExpansionToken {start,end:generated.len(),source:*format_span,from_definition:false});
            generated.push_str(");");
        }
        generated.push_str(&format!("let mut {prefix}_status=0;"));
        for (piece, index) in pieces {
            if !piece.is_empty() {
                generated.push_str(&format!("{prefix}_status=std::io::printing::write_literal_after({piece:?},{prefix}_status);"));
            }
            if let Some((index,spec))=index {
                if let Some((kind,width,alternate,zero))=spec {
                    generated.push_str(&format!("{prefix}_status=std::io::printing::write_radix_after({prefix}_arg{index},{prefix}_status,std::fmt::radix::RadixSpec{{kind:std::fmt::radix::RadixKind::{kind},width:{width},prefix:{alternate},zero:{zero}}});"));
                } else {
                    generated.push_str(&format!("{prefix}_status=std::io::printing::write_value_after({prefix}_arg{index},{prefix}_status);"));
                }
            }
        }
        generated.push_str(&format!("{prefix}_status}}"));
        if generated.len() > 65536 || generated.len() > MAX_PROJECT_OUTPUT - self.bytes {
            self.error("HUE-X006", "format expansion exceeds generated source budget", span);
            return error;
        }
        self.bytes += generated.len();
        let name = "std::syntax::format_output".to_owned();
        let file = self.sources.add_expansion(
            PathBuf::from(format!("<format output #{}>", self.records.len()+1)),
            generated, ExpansionTrace {name:name.clone(), invocation:span, definition:*format_span, input:None, token_origins:origins},
        );
        self.records.push(ExpansionRecord {name, invocation:span, definition:*format_span, generated_file:file});
        let (expanded, diagnostics, capacity_uses) = syntax::parse_staged_expression(file, &self.sources.files[file].text);
        self.diagnostics.extend(diagnostics);
        self.capacity_uses.extend(capacity_uses.into_iter().map(|site|(self.module,site)));
        let Some(mut expanded)=expanded else{return error;};
        self.expression(&mut expanded);
        expanded
    }

    fn asset_query(&mut self, query: &str, tokens: Vec<TokenTree>, span: Span) -> Expr {
        let error = Expr {
            kind: E::Error,
            span,
        };
        if (query != "include" && self.project.syntax_module.is_none()) || !self.project.is_entry_package(self.module) {
            self.error(
                "HUE-X016",
                "asset queries belong in the entry package; asset_len and asset_byte require std::syntax",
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
        if query == "include" {
            let (input, text) = match args.as_slice() {
                [input] => (input, false),
                [input, Expr { kind: E::Path(mode), .. }] if mode.as_slice() == ["text"] => (input, true),
                _ => {
                    self.error("HUE-X016", "expected #include[asset] or #include[asset, text]", span);
                    return error;
                }
            };
            if let E::Text(path) = &input.kind {
                if self.assets.by_path(path).is_none() {
                    // Only a literal directly authored in the user's entry package
                    // can introduce a file read. Generated macro code must use an
                    // already explicitly declared input; a dependency macro cannot
                    // guess paths inside a consumer's source tree.
                    if span.file != self.project.modules[self.module].file || !self.active.is_empty() {
                        self.error("HUE-X016", "generated includes require an asset already declared by project source", input.span);
                        return error;
                    }
                    let entry = &self.project.modules[0].path;
                    match self.assets.include(entry, path, input.span) {
                        Ok(()) => {}
                        Err(diagnostic) => { self.diagnostics.push(*diagnostic); return error; }
                    }
                }
            }
            let asset = match &input.kind {
                E::Path(path) if path.len() == 1 => self.assets.get(&path[0]),
                E::Text(path) => self.assets.by_path(path),
                _ => None,
            };
            let Some(asset) = asset else {
                self.error("HUE-X016", "include expects a declared asset name or literal entry-relative file path", input.span);
                return error;
            };
            if text && std::str::from_utf8(&asset.bytes).is_err() {
                self.error("HUE-X016", "included text is not valid UTF-8; omit text mode for arbitrary bytes", input.span);
                return error;
            }
            return Expr { kind: E::AssetBytes { bytes: asset.bytes.clone(), text }, span };
        }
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
            [name] => self.assets.get(name),
            _ => None,
        };
        let Some(asset) = asset else {
            self.error(
                "HUE-X016",
                "no matching root #[asset(name = \"file\")] declaration",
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

    fn gpu_kernel_query(&mut self,tokens:Vec<TokenTree>,span:Span)->Expr {
        let error=Expr{kind:E::Error,span};
        // The primitive is not a general source directive or arbitrary macro.
        let allowed=self.active.last().is_some_and(|(id,_)|{
            let m=&self.project.macros[*id];
            self.project.is_std_module(m.module)&&matches!(self.project.qualified_module(m.module).as_str(),"std::gpu"|"std::gpu::resident")
                &&matches!(&m.kind,MacroKind::Pattern(d) if d.name=="prepare_fn" ||
                    (matches!(d.name.as_str(),"prepare_packed8_fn"|"prepare_f16_bits_fn"|"prepare_wide128_fn")&&self.project.qualified_module(m.module)=="std::gpu::resident"))
        });
        if !allowed {
            self.error("HUE-R014","GPU kernel query belongs to std::gpu::prepare_fn or std::gpu::resident::prepare_fn / prepare_packed8_fn / prepare_f16_bits_fn / prepare_wide128_fn",span);return error;
        }
        let (Some(first),Some(last))=(tokens.first(),tokens.last()) else {
            self.error("HUE-R014","GPU prepare_fn expects a named ordinary function and literal workgroup size",span);return error;
        };
        let (parsed,errors)=syntax::parse_call_arguments_range(span.file,&self.sources.files[span.file].text,first.span().start,last.span().end);
        if !errors.is_empty(){self.diagnostics.extend(errors);return error;}
        let args=parsed.unwrap_or_default();
        let [Expr{kind:E::Path(path),..},Expr{kind:E::Int(width),..}]=args.as_slice() else {
            self.error("HUE-R014","GPU prepare_fn expects a named ordinary function and literal workgroup size",span);return error;
        };
        let Ok(width)=u32::try_from(*width) else {
            self.error("HUE-R014","GPU workgroup size must be 1..256",span);return error;
        };
        if !(1..=256).contains(&width) {
            self.error("HUE-R014","GPU workgroup size must be 1..256",span);return error;
        }
        if matches!(path.as_slice(),[name] if self.scopes.iter().rev().any(|scope|scope.contains(name))) {
            self.error("HUE-R014","A local value shadows this GPU kernel function",span);return error;
        }
        let resident=self.active.last().is_some_and(|(id,_)|self.project.qualified_module(self.project.macros[*id].module)=="std::gpu::resident");
        let packed8=resident&&self.active.last().is_some_and(|(id,_)|matches!(&self.project.macros[*id].kind,MacroKind::Pattern(d) if d.name=="prepare_packed8_fn"));
        let f16_bits=resident&&self.active.last().is_some_and(|(id,_)|matches!(&self.project.macros[*id].kind,MacroKind::Pattern(d) if d.name=="prepare_f16_bits_fn"));
        let wide128=resident&&self.active.last().is_some_and(|(id,_)|matches!(&self.project.macros[*id].kind,MacroKind::Pattern(d) if d.name=="prepare_wide128_fn"));
        Expr{kind:E::GpuKernelArtifact{path:path.clone(),width,resident,packed8,f16_bits,wide128},span}
    }

    fn ordinary_call(&mut self, path: Vec<String>, args: Vec<TokenTree>,
        allocation: syntax::AllocationEffect, argument_imports: Vec<BTreeMap<String, (String, Span)>>, span: Span) -> Expr {
        let mut arguments = if let (Some(first), Some(last)) = (args.first(), args.last()) {
            let start = Instant::now();
            let (parsed, errors) = syntax::parse_staged_call_arguments_range(
                span.file,
                &self.sources.files[span.file].text,
                first.span().start,
                last.span().end,
                argument_imports,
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
            kind: E::Call(target, arguments, allocation),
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
