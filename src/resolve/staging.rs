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

const MAX_DEPTH: usize = 32;
const MAX_INVOCATIONS: usize = 4096;
const MAX_PROJECT_OUTPUT: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(super) struct ExpansionCache {
    sites: HashMap<Span, CachedExpansion>,
    definitions: HashMap<Span, (Arc<MacroDecl>, Arc<macros::CompiledMacro>)>,
}

struct CachedExpansion {
    declaration: Arc<MacroDecl>,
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
    let mut functions = std::mem::take(&mut loader.project.functions);
    let mut traits = std::mem::take(&mut loader.project.traits);
    let mut cache = loader.cache.as_mut().map(|cache| &mut cache.expansions);
    let mut scratch = ExpansionCache::default();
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
        records: Vec::new(),
        attempts: 0,
        expression_depth: 0,
        hits: 0,
        misses: 0,
        bytes: 0,
        parse_time: std::time::Duration::ZERO,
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
    // Expansion is intentionally after import resolution. Every expanded
    // declaration body then goes through ordinary semantic checking.
    if expander.diagnostics.is_empty() {
        for entry in &mut functions {
            expander.module = entry.module;
            expander.function(&mut entry.function);
        }
        for entry in &mut traits {
            expander.module = entry.module;
            for method in &mut entry.declaration.methods {
                expander.function(&mut method.function);
            }
        }
        for (module, _, implementation) in &mut loader.impls {
            expander.module = *module;
            for method in &mut implementation.methods {
                expander.function(&mut method.function);
            }
        }
    }

    for (module, attribute) in &loader.attributes {
        expander.attribute(*module, attribute);
    }
    expander
        .cache
        .sites
        .retain(|span, _| expander.used.contains(span));
    let Expander {
        records,
        hits,
        misses,
        parse_time,
        ..
    } = expander;
    loader.project.expansions = records;
    loader.project.expansion_cache_hits = hits;
    loader.project.expansion_cache_misses = misses;
    loader.project.parse_time += parse_time;
    loader.project.functions = functions;
    loader.project.traits = traits;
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
    misses: usize,
    bytes: usize,
    parse_time: std::time::Duration,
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
            self.project.lookup_standard(entry.module, path) == Some(super::StandardItem::Syntax)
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
                "derive requires a registered trait generator; derivation is planned",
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
        self.block(&mut function.body);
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
                S::Expr(expr) | S::Assert(expr) | S::Return(Some(expr)) => self.expression(expr),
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
                    name,
                    iterable,
                    invariants,
                    body,
                } => {
                    self.expression(iterable);
                    for invariant in invariants {
                        self.expression(invariant);
                    }
                    self.scopes.push(HashSet::from([name.clone()]));
                    self.block(body);
                    self.scopes.pop();
                }
                S::Return(None) | S::Break | S::Continue => {}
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
            E::Comptime(value) | E::Unary(_, value) => self.expression(value),
            E::Array(values) | E::HeapArray(values) => {
                for value in values {
                    self.expression(value);
                }
            }
            E::Binary(_, left, right) | E::Assign(_, left, right) | E::Index(left, right) => {
                self.expression(left);
                self.expression(right);
            }
            E::Call(callee, arguments) | E::Method(callee, _, arguments) => {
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
            E::ComptimeBlock(block) | E::Block(block) | E::Unsafe(block) => self.block(block),
            E::If {
                condition,
                then_block,
                else_expr,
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
            | E::Char(_)
            | E::Text(_)
            | E::Bool(_)
            | E::None
            | E::Path(_)
            | E::Unit
            | E::Error => {}
        }
    }

    fn invoke(&mut self, path: Vec<String>, args: Vec<TokenTree>, span: Span) -> Expr {
        let error = Expr {
            kind: E::Error,
            span,
        };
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
        let (expanded, diagnostics) =
            syntax::parse_expression(file, &self.sources.files[file].text);
        self.parse_time += start.elapsed();
        self.diagnostics.extend(diagnostics);
        let Some(mut expanded) = expanded else {
            return error;
        };
        self.active.push((macro_id, args));
        self.expression(&mut expanded);
        self.active.pop();
        expanded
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
            kind: E::Call(target, arguments),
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
            && cached.prefix == prefix
            && cached.args == args
        {
            self.hits += 1;
            return Ok(Arc::clone(&cached.output));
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
                prefix: prefix.to_vec(),
                args: args.to_vec(),
                output: Arc::clone(&output),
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
