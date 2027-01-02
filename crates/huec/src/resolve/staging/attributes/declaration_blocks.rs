use std::{collections::HashMap, sync::Arc};

use crate::{
    diag::{Diagnostic, Sources, Span},
    macros::Expansion,
    syntax::{self, AllocationEffect, Block, Delimiter, Expr, ExprKind as E, Item, ItemKind,
        StmtKind as S, TokenTree, TypeKind},
};

use super::{
    GeneratedItem, Loader, MacroKind, Project, StandardItem, Target, MAX_INVOCATIONS,
    append_source, empty_expansion, error, generated_source_bytes, install, with_invocation,
};

#[derive(Clone)]
struct Declarations {
    output: Arc<Expansion>,
    single_record: bool,
    field_list: bool,
}

// Parser-lifted thread companions are not declarations supplied by the
// macro input's text. Builders transform authored token ranges, and the
// final output parse regenerates the companions from #threaded exactly once.
pub(super) fn thread_companion(item: &Item) -> bool {
    matches!(&item.kind, ItemKind::Function(function)
        if matches!(function.origin, syntax::FunctionOrigin::ThreadWorker(_) | syntax::FunctionOrigin::ThreadCopyBridge(_)))
}

pub(super) fn valid_thread_companions(items: &[Item]) -> bool {
    use syntax::FunctionOrigin;
    let mut workers = std::collections::BTreeSet::new();
    let mut bridges = std::collections::BTreeSet::new();
    for item in items.iter().filter(|item| thread_companion(item)) {
        let ItemKind::Function(function) = &item.kind else { unreachable!() };
        if !item.visibility.is_private() { return false; }
        match function.origin {
            FunctionOrigin::ThreadWorker(id) => {
                if function.ffi.is_some() || function.foreign.is_some() || !workers.insert(id) { return false; }
            }
            FunctionOrigin::ThreadCopyBridge(id) => {
                if !function.foreign.as_ref().is_some_and(|d| d.contract && d.trust.is_none())
                    || !function.ffi.as_ref().is_some_and(|i| i.abi == syntax::FfiAbi::C
                        && i.symbol.as_deref() == Some("hue_std_thread_dispatch_copy")
                        && i.library.is_none() && !i.export && !i.trusted_caller)
                    || !bridges.insert(id)
                { return false; }
            }
            FunctionOrigin::Authored => unreachable!("filtered parser companions"),
        }
    }
    bridges.is_subset(&workers)
}

fn authored_items(items: &[Item]) -> impl Iterator<Item=&Item> {
    items.iter().filter(|item| !thread_companion(item))
}

pub(super) fn allowed_block_declaration(item: &Item) -> bool {
    match &item.kind {
        ItemKind::Function(function) => function.foreign.is_none(),
        ItemKind::Struct(_) | ItemKind::Enum(_) | ItemKind::Trait(_) |
        ItemKind::Impl(_) | ItemKind::InherentImpl(_) | ItemKind::TypeAlias { .. } => true,
        ItemKind::Attributed { item, .. } => allowed_block_declaration(item),
        _ => false,
    }
}

pub(in crate::resolve) fn expand_declaration_macros(loader: &mut Loader<'_>) {
    let mut bytes = generated_source_bytes(&loader.project.expansions, loader.sources);
    let requests = std::mem::take(&mut loader.declaration_macros);
    for (count, (module, invocation)) in requests.into_iter().enumerate() {
        if count >= MAX_INVOCATIONS {
            loader.diagnostics.push(Diagnostic::error("HUE-X006", "too many declaration-block macros", invocation.span));
            break;
        }
        let Some([TokenTree::Group { delimiter: Delimiter::Brace, span, .. }]) =
            invocation.arguments.as_deref() else {
            loader.diagnostics.push(error(invocation.span, "declaration macros require one brace-delimited input block"));
            continue;
        };
        let Ok((Target::Macro(id), _)) = loader.project.lookup_macro(module, &invocation.path) else {
            loader.diagnostics.push(error(invocation.span, "cannot resolve declaration-block macro"));
            continue;
        };
        let Some(id) = loader.project.macro_for_role(id, StandardItem::SyntaxDeclList)
            .or_else(|| loader.project.macro_for_role(id, StandardItem::SyntaxRecordBody)) else {
            loader.diagnostics.push(error(invocation.span, "macro has no declaration-block role"));
            continue;
        };
        let entry = &loader.project.macros[id];
        let MacroKind::Procedural(procedure) = &entry.kind else {
            loader.diagnostics.push(error(invocation.span, "declaration-block macro must be a procedural macro"));
            continue;
        };
        let procedure = Arc::clone(procedure);
        let definition = entry.span;
        let definition_module = entry.module;
        let syntax_type = |ty: &syntax::Type| match &ty.kind {
            TypeKind::Named(path) => loader.project.lookup_standard(definition_module, path),
            _ => None,
        };
        let [param] = procedure.params.as_slice() else {
            loader.diagnostics.push(error(invocation.span, "declaration-block macro signature needs one DeclListSyntax input"));
            continue;
        };
        let role = syntax_type(&param.ty);
        let record_body = role == Some(StandardItem::SyntaxRecordBody);
        if param.variadic || !matches!(role, Some(StandardItem::SyntaxDeclList | StandardItem::SyntaxRecordBody))
            || syntax_type(&procedure.ret) != Some(StandardItem::SyntaxDeclList)
        {
            loader.diagnostics.push(error(invocation.span, "declaration-block macro needs DeclListSyntax or RecordBodySyntax input and DeclListSyntax output"));
            continue;
        }

        let input_span = Span::new(span.file, span.start + 1, span.end - 1);
        let input_text = &loader.sources.files[span.file].text[input_span.start..input_span.end];
        if input_text.len() > 64 * 1024 {
            loader.diagnostics.push(error(invocation.span, "declaration input exceeds source budget"));
            continue;
        }
        // Parse the original block's declarations using their original source
        // positions. This is a syntax value, not a string accepted unchecked.
        let (mut tokens, lex_errors) = syntax::lex(span.file, input_text);
        if !lex_errors.is_empty() {
            loader.diagnostics.push(error(invocation.span, "declaration block contains invalid tokens"));
            continue;
        }
        for token in &mut tokens {
            token.span.start += input_span.start;
            token.span.end += input_span.start;
        }
        let source = &loader.sources.files[span.file].text;
        let parsed = syntax::parse_declarations_for_project(&tokens, source, &loader.project);
        let authored = authored_items(&parsed.body.items).collect::<Vec<_>>();
        let single_record = parsed.errors.is_empty()
            && matches!(authored.as_slice(), [Item { kind: ItemKind::Struct(_), .. }]);
        let field_list = record_body && !single_record;
        if field_list {
            // Validate ordinary field syntax by parsing precisely one synthetic
            // record. The accepted output still copies the original tokens
            // and origins, never imports arbitrary declarations or source text.
            const PREFIX: &str = "struct HueRecordBody {\n";
            let wrapped = format!("{PREFIX}{input_text}\n}}");
            let (tokens, errors) = syntax::lex(span.file, &wrapped);
            let mut field_parse = syntax::parse_declarations_for_project(&tokens, &wrapped, &loader.project);
            field_parse.errors.extend(errors);
            if !field_parse.errors.is_empty() {
                let remap = |s: Span| Span::new(span.file,
                    input_span.start + s.start.saturating_sub(PREFIX.len()).min(input_text.len()),
                    input_span.start + s.end.saturating_sub(PREFIX.len()).min(input_text.len()));
                for mut diagnostic in field_parse.errors {
                    diagnostic.span = remap(diagnostic.span);
                    for related in &mut diagnostic.related { related.span = remap(related.span); }
                    loader.diagnostics.push(diagnostic);
                }
                continue;
            }
            if !matches!(field_parse.body.items.as_slice(), [Item { kind: ItemKind::Struct(record), .. }]
                if record.name == "HueRecordBody" && record.fields.len() <= 64)
            {
                loader.diagnostics.push(error(invocation.span, "record body needs one named struct or up to 64 ordinary typed fields"));
                continue;
            }
        } else {
            if !parsed.errors.is_empty() {
                loader.diagnostics.extend(parsed.errors);
                continue;
            }
            if authored.is_empty() || authored.len() > 64
                || !authored.iter().all(|item| allowed_block_declaration(item))
                || !valid_thread_companions(&parsed.body.items)
            {
                loader.diagnostics.push(error(invocation.span, "declaration block needs ordinary source declarations"));
                continue;
            }
        }
        let mut output = empty_expansion();
        append_source(&mut output, loader.sources, input_span);
        for origin in &mut output.origins { origin.from_definition = false; }
        let input = Declarations {
            output: Arc::new(output),
            single_record,
            field_list,
        };
        let mut evaluator = BlockEval {
            project: &loader.project,
            sources: loader.sources,
            definition_module,
            invocation_module: module,
            remaining: 256,
        };
        let mut bindings = HashMap::from([(param.name.as_str(), input)]);
        let generated = match evaluator.block(&procedure.body, &mut bindings, true) {
            Ok(value) => value,
            Err(diagnostic) => {
                loader.diagnostics.push(with_invocation(diagnostic, invocation.span));
                continue;
            }
        };
        if generated.field_list {
            loader.diagnostics.push(error(invocation.span, "a record field list must be converted to a declaration before returning it"));
            continue;
        }
        install(loader, module, None, invocation.span, definition, invocation.path.join("::"),
            &generated.output, GeneratedItem::ModuleDeclarations, &mut bytes);
    }
}

struct BlockEval<'a> {
    project: &'a Project,
    sources: &'a Sources,
    definition_module: usize,
    invocation_module: usize,
    remaining: usize,
}

impl BlockEval<'_> {
    fn step(&mut self, span: Span) -> Result<(), Diagnostic> {
        self.remaining = self.remaining.checked_sub(1)
            .ok_or_else(|| error(span, "declaration-block macro exceeded its evaluation budget"))?;
        Ok(())
    }

    fn block<'a>(&mut self, body: &'a Block, locals: &mut HashMap<&'a str, Declarations>, top: bool) -> Result<Declarations, Diagnostic> {
        for (i, statement) in body.stmts.iter().enumerate() {
            self.step(statement.span)?;
            match &statement.kind {
                S::Let { name, mutable: false, ty: None, init: Some(expr) } => {
                    let value = self.eval(expr, locals)?;
                    locals.insert(name, value);
                }
                S::Return(Some(expr)) if top && i + 1 == body.stmts.len() && body.tail.is_none() => {
                    return self.eval(expr, locals);
                }
                _ => return Err(error(statement.span, "declaration-block macro supports immutable syntax bindings and a final result")),
            }
        }
        let result = body.tail.as_deref().ok_or_else(|| error(body.span, "declaration macro needs a declaration-list result"))?;
        self.eval(result, locals)
    }

    fn eval<'a>(&mut self, expr: &'a Expr, locals: &mut HashMap<&'a str, Declarations>) -> Result<Declarations, Diagnostic> {
        self.step(expr.span)?;
        match &expr.kind {
            E::Path(path) if path.len() == 1 => locals.get(path[0].as_str()).cloned()
                .ok_or_else(|| error(expr.span, "unknown declaration-block value")),
            E::Block(body) => self.block(body, &mut locals.clone(), false),
            E::Method(receiver, method, args, AllocationEffect::Free) if method == "single_struct" && args.is_empty() => {
                let value = self.eval(receiver, locals)?;
                if !value.single_record { return Err(error(expr.span, "expected exactly one concrete struct declaration")); }
                Ok(value)
            }
            E::Call(callee, args, AllocationEffect::Free) if matches!(&callee.kind, E::Path(path) if path.as_slice() == ["std", "syntax", "record_from_body"]) => {
                let [body, name] = args.as_slice() else { return Err(error(expr.span, "record_from_body takes a record body and a literal record name")); };
                let value = self.eval(body, locals)?;
                if value.single_record { return Ok(value); }
                if !value.field_list { return Err(error(body.span, "record_from_body needs one named struct or a validated record field list")); }
                let name_value = checked_name(name)?;
                if matches!(name_value, "pkg" | "std" | "dep" | "super") { return Err(error(name.span, "record name cannot be a reserved module path root")); }
                let mut output = empty_expansion();
                generated_text(&mut output, &format!("pub struct {name_value} {{\n"), name.span);
                append_expansion(&mut output, &value.output, expr.span)?;
                generated_text(&mut output, "\n}\n", name.span);
                Ok(Declarations { output: Arc::new(output), single_record: true, field_list: false })
            }
            E::Call(callee, args, AllocationEffect::Free) if matches!(&callee.kind, E::Path(path) if path.as_slice() == ["std", "syntax", "concat_declarations"]) => {
                let [a, b] = args.as_slice() else { return Err(error(expr.span, "concat_declarations takes two lists")); };
                let left = self.eval(a, locals)?;
                let right = self.eval(b, locals)?;
                if left.field_list || right.field_list { return Err(error(expr.span, "convert record fields into a declaration before concatenating declarations")); }
                let mut output = empty_expansion();
                append_expansion(&mut output, &left.output, expr.span)?;
                output.text.push('\n');
                append_expansion(&mut output, &right.output, expr.span)?;
                Ok(Declarations { output: Arc::new(output), single_record: false, field_list: false })
            }
            E::Call(callee, args, AllocationEffect::Free) if matches!(&callee.kind, E::Path(path) if path.as_slice() == ["std", "syntax", "record_alias"] || path.as_slice() == ["std", "syntax", "record_default_alias"]) => {
                let [record, alias] = args.as_slice() else { return Err(error(expr.span, "record alias builders take one struct and a literal alias name")); };
                let value = self.eval(record, locals)?;
                let source_name = self.concrete_record_name(&value, record.span)?;
                let alias_name = checked_name(alias)?;
                if matches!(alias_name, "pkg" | "std" | "dep" | "super") { return Err(error(alias.span, "record alias cannot be a reserved module path root")); }
                let mut output = empty_expansion();
                if source_name != alias_name {
                    let E::Path(path) = &callee.kind else { unreachable!() };
                    let text = if path.last().is_some_and(|name| name == "record_default_alias") {
                        format!("fn default_{alias_name}() -> self::{alias_name} {{ self::default_{source_name}() }}\n")
                    } else {
                        format!("type {alias_name} = self::{source_name};\n")
                    };
                    generated_text(&mut output, &text, alias.span);
                }
                Ok(Declarations { output: Arc::new(output), single_record: false, field_list: false })
            }
            E::Call(callee, args, AllocationEffect::Free) if matches!(&callee.kind, E::Path(path) if path.as_slice() == ["std", "syntax", "c_layout_record"]) => {
                let [record] = args.as_slice() else { return Err(error(expr.span, "c_layout_record takes one concrete record declaration")); };
                let value = self.eval(record, locals)?;
                if !value.single_record { return Err(error(record.span, "c_layout_record needs exactly one struct")); }
                let mut output = empty_expansion();
                generated_text(&mut output, "#[abi(C)]\n", expr.span);
                append_expansion(&mut output, &value.output, expr.span)?;
                Ok(Declarations { output: Arc::new(output), single_record: true, field_list: false })
            }
            E::Call(callee, args, AllocationEffect::Free) if matches!(&callee.kind, E::Path(path) if path.as_slice() == ["std", "syntax", "annotate_record"]) => {
                let [record, attribute] = args.as_slice() else { return Err(error(expr.span, "annotate_record takes a declaration block and a procedural attribute name")); };
                let value = self.eval(record, locals)?;
                if !value.single_record { return Err(error(record.span, "annotate_record needs exactly one struct")); }
                let E::Path(path) = &attribute.kind else { return Err(error(attribute.span, "annotate_record needs a resolved macro path")); };
                let Ok((Target::Macro(id), visibility)) = self.project.lookup_macro(self.definition_module, path) else {
                    return Err(error(attribute.span, "cannot resolve procedural record attribute"));
                };
                let Some(id) = self.project.macro_for_role(id, StandardItem::SyntaxStruct) else { return Err(error(attribute.span, "macro has no record-attribute role")); };
                let entry = &self.project.macros[id];
                let MacroKind::Procedural(procedure) = &entry.kind else {
                    return Err(error(attribute.span, "annotate_record requires a procedural attribute"));
                };
                if !self.project.visible(self.invocation_module, entry.module, visibility) {
                    return Err(error(attribute.span, "generated attribute must be visible at the invocation"));
                }
                let root = self.project.modules[entry.module].root;
                let caller_root = self.project.modules[self.invocation_module].root;
                let mut canonical = if root == caller_root {
                    vec!["pkg".to_owned()]
                } else if self.project.std_root == Some(root) {
                    vec!["std".to_owned()]
                } else {
                    vec!["dep".to_owned(), self.project.modules[root].name.clone()]
                };
                canonical.extend(self.project.module_path(entry.module));
                canonical.push(procedure.name.clone());
                let mut output = empty_expansion();
                output.text = format!("#[{}]\n", canonical.join("::"));
                output.origins.push(crate::macros::Origin {
                    start: 0, end: output.text.len(), source: attribute.span, from_definition: true,
                });
                append_expansion(&mut output, &value.output, expr.span)?;
                Ok(Declarations { output: Arc::new(output), single_record: false, field_list: false })
            }
            E::Call(callee, args, AllocationEffect::Free) if matches!(&callee.kind, E::Path(path) if path.as_slice() == ["std", "syntax", "contextual_first_argument"] || path.as_slice() == ["std", "syntax", "contextual_typed_argument"]) => {
                let [body, arity, rest @ ..] = args.as_slice() else {
                    return Err(error(expr.span, "contextual argument builder takes a function block, short-form arity and resolved macro paths"));
                };
                let E::Path(path) = &callee.kind else { unreachable!() };
                let typed = path.last().is_some_and(|name| name == "contextual_typed_argument");
                let (context, macros) = if typed {
                    let [ty, macros @ ..] = rest else { return Err(error(expr.span, "contextual_typed_argument requires a concrete context type")); };
                    let E::Path(type_path) = &ty.kind else { return Err(error(ty.span, "context type must be a resolved concrete type path")); };
                    let syntax_ty = syntax::Type { kind: TypeKind::Named(type_path.clone()), span: ty.span };
                    let key = self.context_type_key(self.definition_module, &syntax_ty, 0)
                        .ok_or_else(|| error(ty.span, "unsupported or unresolved contextual type"))?;
                    let name = self.concrete_type_name(ty)?;
                    (Some((key,name)),macros)
                } else { (None,rest) };
                let E::Int(arity) = arity.kind else { return Err(error(arity.span, "short-form arity must be a literal integer")); };
                if arity == 0 || arity > 16 || macros.is_empty() || macros.len() > 16 {
                    return Err(error(expr.span, "contextual macro argument count is outside 1..16"));
                }
                let mut targets = Vec::new();
                for wanted in macros {
                    let E::Path(path) = &wanted.kind else { return Err(error(wanted.span, "expected a resolved macro path")); };
                    let Ok((Target::Macro(id), visibility)) = self.project.lookup_macro(self.definition_module, path) else {
                        return Err(error(wanted.span, "cannot resolve contextual macro"));
                    };
                    let entry = &self.project.macros[id];
                    if !self.project.visible(self.invocation_module, entry.module, visibility) {
                        return Err(error(wanted.span, "contextual macro is not visible at invocation"));
                    }
                    targets.push(id);
                }
                let value = self.eval(body, locals)?;
                self.contextual_first_argument(&value, arity as usize, &targets, context.as_ref(), expr.span)
            }
            E::Call(callee,args,AllocationEffect::Free) if matches!(&callee.kind,E::Path(path) if path.as_slice()==["std","syntax","function_type_aliases"])=>{
                let [body,prefix,skip]=args.as_slice() else{return Err(error(expr.span,"function_type_aliases takes a function block, identifier prefix and leading argument count"));};
                let prefix=checked_name(prefix)?;
                let E::Int(skip)=skip.kind else{return Err(error(skip.span,"skip count must be a literal integer"));};
                if skip>16{return Err(error(expr.span,"skip count exceeds 16"));}
                let value=self.eval(body,locals)?;
                self.function_type_aliases(&value,&prefix,skip as usize,expr.span)
            }
            E::Call(callee, args, AllocationEffect::Free) if matches!(&callee.kind, E::Path(path) if path.as_slice() == ["std", "syntax", "inherent_methods"]) => {
                let [body, receiver, rest @ ..] = args.as_slice() else { return Err(error(expr.span, "inherent_methods takes a function block, local receiver name and optional receiver mode")); };
                let (mode, rest) = receiver_mode(rest)?;
                if !rest.is_empty() { return Err(error(expr.span, "inherent_methods takes at most one receiver mode")); }
                let value = self.eval(body, locals)?;
                let target = checked_name(receiver)?;
                self.wrap_methods(&value, &format!("impl {target} {{\n"), mode, expr.span)
            }
            E::Call(callee, args, AllocationEffect::Free) if matches!(&callee.kind, E::Path(path) if path.as_slice() == ["std", "syntax", "trait_methods"]) => {
                let [body, trait_path, receiver, type_arguments @ ..] = args.as_slice() else { return Err(error(expr.span, "trait_methods takes a function block, resolved trait, local receiver name, optional receiver mode and concrete trait type arguments")); };
                let (mode, type_arguments) = receiver_mode(type_arguments)?;
                let value = self.eval(body, locals)?;
                let target = checked_name(receiver)?;
                let E::Path(path) = &trait_path.kind else { return Err(error(trait_path.span, "trait_methods needs a resolved trait path")); };
                let Ok((Target::Trait(id), visibility)) = self.project.lookup(self.definition_module, path) else {
                    return Err(error(trait_path.span, "cannot resolve generated implementation trait"));
                };
                let entry = &self.project.traits[id];
                if !self.project.visible(self.invocation_module, entry.module, visibility) {
                    return Err(error(trait_path.span, "generated implementation trait is not visible at invocation"));
                }
                let root = self.project.modules[entry.module].root;
                let caller_root = self.project.modules[self.invocation_module].root;
                let mut canonical = if root == caller_root {
                    vec!["pkg".to_owned()]
                } else if self.project.std_root == Some(root) {
                    vec!["std".to_owned()]
                } else {
                    vec!["dep".to_owned(), self.project.modules[root].name.clone()]
                };
                canonical.extend(self.project.module_path(entry.module));
                canonical.push(entry.declaration.name.clone());
                if type_arguments.len() != entry.declaration.generics.len() {
                    return Err(error(expr.span, "generated trait implementation requires exactly its declared concrete type arguments"));
                }
                let mut trait_name = canonical.join("::");
                if !type_arguments.is_empty() {
                    let types = type_arguments.iter().map(|argument| self.concrete_type_name(argument)).collect::<Result<Vec<_>, _>>()?;
                    trait_name.push('<');
                    trait_name.push_str(&types.join(", "));
                    trait_name.push('>');
                }
                self.wrap_methods(&value, &format!("impl {trait_name} for {target} {{\n"), mode, expr.span)
            }
            E::Quote(quote) => {
                let mut output = empty_expansion();
                if let (Some(first), Some(last)) = (quote.tokens.first(), quote.tokens.last()) {
                    let mut from = first.span();
                    for interpolation in &quote.interpolations {
                        self.quote_text(&mut output, Span::new(from.file, from.start, interpolation.span.start))?;
                        let value = self.eval(&interpolation.expression, locals)?;
                        append_expansion(&mut output, &value.output, interpolation.span)?;
                        from.start = interpolation.span.end;
                    }
                    self.quote_text(&mut output, Span::new(from.file, from.start, last.span().end))?;
                }
                Ok(Declarations { output: Arc::new(output), single_record: false, field_list: false })
            }
            _ => Err(error(expr.span, "expression is outside the bounded declaration-block evaluator")),
        }
    }

    fn concrete_type_name(&self, argument: &Expr) -> Result<String, Diagnostic> {
        let E::Path(path) = &argument.kind else {
            return Err(error(argument.span, "generated trait type argument must name a concrete type"));
        };
        if matches!(path.as_slice(), [name] if matches!(name.as_str(), "bool" | "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" | "f32" | "f64")) {
            return Ok(path[0].clone());
        }
        let Ok((target, visibility)) = self.project.lookup(self.definition_module, path) else {
            return Err(error(argument.span, "cannot resolve generated trait type argument"));
        };
        let (owner, name) = match target {
            Target::Record(id) => {
                let record = &self.project.records[id];
                if !record.declaration.generics.is_empty() || record.declaration.capacity_param.is_some() {
                    return Err(error(argument.span, "generated trait argument must be a concrete record or alias"));
                }
                (record.module, record.declaration.name.clone())
            }
            Target::TypeAlias(id) => {
                let (module, name, _) = &self.project.type_aliases[id];
                (*module, name.clone())
            }
            _ => return Err(error(argument.span, "generated trait argument must be a concrete record or alias")),
        };
        if !self.project.visible(self.invocation_module, owner, visibility) {
            return Err(error(argument.span, "generated trait type argument is not visible at invocation"));
        }
        let root = self.project.modules[owner].root;
        let caller_root = self.project.modules[self.invocation_module].root;
        let mut path = if root == caller_root {
            vec!["pkg".to_owned()]
        } else if self.project.std_root == Some(root) {
            vec!["std".to_owned()]
        } else {
            vec!["dep".to_owned(), self.project.modules[root].name.clone()]
        };
        path.extend(self.project.module_path(owner));
        path.push(name);
        Ok(path.join("::"))
    }

    fn concrete_record_name(&self, value: &Declarations, span: Span) -> Result<String, Diagnostic> {
        if !value.single_record { return Err(error(span, "record alias builder needs exactly one concrete struct")); }
        let source = &value.output.text;
        let (tokens, errors) = syntax::lex(span.file, source);
        if !errors.is_empty() { return Err(error(span, "invalid record alias input")); }
        let parsed = syntax::parse_declarations_for_project(&tokens, source, &self.project);
        let [Item { kind: ItemKind::Struct(record), .. }] = parsed.body.items.as_slice() else {
            return Err(error(span, "record alias builder needs one ordinary struct"));
        };
        if !parsed.errors.is_empty() || !record.generics.is_empty() || record.capacity_param.is_some() {
            return Err(error(span, "record alias builder currently accepts concrete nongeneric structs only"));
        }
        Ok(record.name.clone())
    }

    // A generic declaration builder, not a special case for any engine.
    // Snapshot the first parameter's Copy pointee at entry using a fresh local
    // and insert a reference to it only into calls with the exact short arity
    // and the nominated resolved macro identity. The normal verifier checks
    // the copy, lifetime and generated calls. A nested local named like the
    // context parameter cannot capture the fresh generated identifier.
    // Resolve closed nominal/generic type identity (including transparent aliases)
    // in the declaring module. Never compare user spelling or record size.
    fn context_type_key(&self, module: usize, ty: &syntax::Type, depth: usize) -> Option<String> {
        if depth >= 32 { return None; }
        match &ty.kind {
            TypeKind::Named(path) => {
                if let Some((owner, alias)) = self.project.lookup_alias(module, path) {
                    return self.context_type_key(owner, alias, depth + 1);
                }
                if matches!(path.as_slice(), [name] if matches!(name.as_str(), "bool" | "char" | "i8" | "i16" | "i32" | "i64" | "isize" | "u8" | "u16" | "u32" | "u64" | "usize" | "f32" | "f64")) {
                    return Some(path[0].clone());
                }
                let (Target::Record(id), _) = self.project.lookup(module,path).ok()? else { return None; };
                Some(format!("record:{id}"))
            }
            TypeKind::Generic(path,args) => {
                let (Target::Record(id), _) = self.project.lookup(module,path).ok()? else { return None; };
                let keys = args.iter().map(|a| self.context_type_key(module,a,depth+1)).collect::<Option<Vec<_>>>()?;
                Some(format!("record:{id}<{}>",keys.join(",")))
            }
            _ => None,
        }
    }

    fn contextual_parameter(&self, module: usize, ty: &syntax::Type, key: &str, depth: usize) -> bool {
        if depth >= 32 { return false; }
        if let TypeKind::Named(path) = &ty.kind {
            if let Some((owner, alias)) = self.project.lookup_alias(module,path) {
                return self.contextual_parameter(owner,alias,key,depth+1);
            }
        }
        if let TypeKind::Pointer { inner, .. } = &ty.kind {
            return self.context_type_key(module,inner,depth+1).as_deref() == Some(key);
        }
        false
    }

    fn contextual_first_argument(&self, body: &Declarations, arity: usize, targets: &[usize], context: Option<&(String,String)>, span: Span) -> Result<Declarations, Diagnostic> {
        use syntax::TokenKind as K;
        let source = &body.output.text;
        let (tokens, errors) = syntax::lex(span.file, source);
        if !errors.is_empty() { return Err(error(span, "invalid contextual macro block tokens")); }
        let parsed = syntax::parse_declarations_for_project(&tokens, source, &self.project);
        if !parsed.errors.is_empty() || !valid_thread_companions(&parsed.body.items) { return Err(error(span, "contextual macro builder requires an ordinary function declaration block")); }
        let mut output = empty_expansion();
        let mut cursor = 0;
        for (index, item) in authored_items(&parsed.body.items).enumerate() {
            let ItemKind::Function(function) = &item.kind else { return Err(error(span, "contextual macro builder accepts functions only")); };
            let mut sites = Vec::new();
            for (i, token) in tokens.iter().enumerate() {
                if token.kind != K::Hash || token.span.start < function.body.span.start || token.span.end > function.body.span.end { continue; }
                let mut j = i + 1;
                let mut path = Vec::new();
                while let Some(part) = tokens.get(j).filter(|part| part.kind == K::Ident) {
                    path.push(source[part.span.start..part.span.end].to_owned());
                    j += 1;
                    if !tokens.get(j).is_some_and(|sep| sep.kind == K::PathSep) { break; }
                    j += 1;
                }
                if path.is_empty() || !tokens.get(j).is_some_and(|open| open.kind == K::LBracket) { continue; }
                let Ok((Target::Macro(id), _)) = self.project.lookup_macro(self.invocation_module, &path) else { continue; };
                if !targets.contains(&id) { continue; }
                let mut depth = 0usize;
                let mut commas = 0usize;
                let mut contains_argument = false;
                let mut last_is_comma = false;
                let mut closed = false;
                for part in tokens.iter().skip(j + 1) {
                    if part.span.end > function.body.span.end { break; }
                    match part.kind {
                        K::RBracket if depth == 0 => { closed = true; break; }
                        K::LBracket | K::LBrace | K::LParen => { contains_argument = true; last_is_comma = false; depth += 1; }
                        K::RBracket | K::RBrace | K::RParen => { if depth == 0 { break; } depth -= 1; last_is_comma = false; }
                        K::Comma if depth == 0 => { commas += 1; last_is_comma = true; }
                        _ => { contains_argument = true; last_is_comma = false; }
                    }
                }
                let actual = if contains_argument { commas + usize::from(!last_is_comma) } else { 0 };
                if closed && actual == arity { sites.push(tokens[j].span.end); }
            }
            if sites.is_empty() && context.is_none() { continue; }
            let fresh = |base: String| {
                let mut name = base;
                while tokens.iter().any(|token| token.kind == K::Ident && source[token.span.start..token.span.end] == name) {
                    name.push('_');
                }
                name
            };
            let alias = fresh(format!("__hue_contextual_argument_{index}"));
            let parameter_name = if let Some((key, name)) = context {
                let candidates = function.params.iter().filter(|p| self.contextual_parameter(self.invocation_module,&p.ty,key,0)).collect::<Vec<_>>();
                match candidates.as_slice() {
                    [parameter] => parameter.name.clone(),
                    [] => {
                        let supplied = fresh(format!("__hue_contextual_parameter_{index}"));
                        let open = tokens.iter().find(|tok| tok.kind == K::LParen && tok.span.start >= function.header.start && tok.span.end <= function.header.end)
                            .ok_or_else(|| error(span, "cannot locate contextual parameter list"))?;
                        append_range(&mut output,&body.output,cursor,open.span.end,span)?;
                        generated_text(&mut output,&format!("{supplied}: &mut {name}{}", if function.params.is_empty() { "" } else { ", " }),span);
                        cursor = open.span.end;
                        supplied
                    }
                    _ => return Err(error(span, "ambiguous contextual reference: more than one parameter has the requested type")),
                }
            } else {
                let Some(parameter) = function.params.first() else {
                    return Err(error(span, "short contextual macro requires a first reference parameter"));
                };
                if !matches!(parameter.ty.kind, TypeKind::Pointer { .. }) {
                    return Err(error(span, "short contextual macro requires a first reference parameter to a Copy context"));
                }
                parameter.name.clone()
            };
            if sites.is_empty() { continue; }
            let open = tokens.iter().find(|tok| tok.kind == K::LBrace && tok.span.start == function.body.span.start)
                .ok_or_else(|| error(span, "cannot locate contextual method body"))?;
            append_range(&mut output, &body.output, cursor, open.span.end, span)?;
            generated_text(&mut output, &format!(" let {alias} = *{parameter_name}; "), span);
            cursor = open.span.end;
            for site in sites {
                append_range(&mut output, &body.output, cursor, site, span)?;
                generated_text(&mut output, &format!("&{alias}, "), span);
                cursor = site;
            }
        }
        append_range(&mut output, &body.output, cursor, source.len(), span)?;
        if output.text.len() > 64 * 1024 { return Err(error(span, "contextual macro expansion exceeds source budget")); }
        Ok(Declarations { output: Arc::new(output), single_record: false, field_list: false })
    }

    // Export exact authored parameter/return syntax for public functions in
    // an additive macro expansion. Aliases are ordinary verified declarations,
    // not serialized type names parsed by a downstream build tool.
    fn function_type_aliases(&self,body:&Declarations,prefix:&str,skip:usize,span:Span)->Result<Declarations,Diagnostic>{
        let source=&body.output.text;
        let (tokens,errors)=syntax::lex(span.file,source);
        if !errors.is_empty(){return Err(error(span,"invalid function alias block tokens"));}
        let parsed=syntax::parse_declarations_for_project(&tokens, source, &self.project);
        if !parsed.errors.is_empty() || !valid_thread_companions(&parsed.body.items){return Err(error(span,"function_type_aliases requires ordinary functions"));}
        let mut output=empty_expansion();
        for item in authored_items(&parsed.body.items){
            let ItemKind::Function(function)=&item.kind else{return Err(error(span,"function_type_aliases accepts functions only"));};
            if item.visibility.is_private(){continue;}
            if !function.generics.is_empty()||!function.value_params.is_empty()||function.params.len()<skip||function.params.len()>32 {
                return Err(error(span,"function type aliases require a bounded concrete signature and valid skip count"));
            }
            for (index,param) in function.params.iter().skip(skip).enumerate(){
                generated_text(&mut output,&format!("type {prefix}{}_arg_{index} = ",function.name),span);
                append_range(&mut output,&body.output,param.ty.span.start,param.ty.span.end,span)?;
                generated_text(&mut output,";\n",span);
            }
            generated_text(&mut output,&format!("type {prefix}{}_result = ",function.name),span);
            if let Some(ret)=&function.ret{append_range(&mut output,&body.output,ret.span.start,ret.span.end,span)?;}else{generated_text(&mut output,"()",span);}
            generated_text(&mut output,";\n",span);
        }
        if output.text.len()>64*1024{return Err(error(span,"generated function aliases exceed source budget"));}
        Ok(Declarations{output:Arc::new(output),single_record:false,field_list:false})
    }

    fn wrap_methods(&self, body: &Declarations, prefix: &str, receiver: &str, span: Span) -> Result<Declarations, Diagnostic> {
        let source = &body.output.text;
        let (tokens, errors) = syntax::lex(span.file, source);
        if !errors.is_empty() { return Err(error(span, "invalid method block tokens")); }
        let parsed = syntax::parse_declarations_for_project(&tokens, source, &self.project);
        if !parsed.errors.is_empty() || authored_items(&parsed.body.items).next().is_none()
            || !valid_thread_companions(&parsed.body.items) {
            return Err(error(span, "method builder expects an ordinary function declaration block"));
        }
        let mut output = empty_expansion();
        generated_text(&mut output, prefix, span);
        let mut cursor = 0;
        for item in authored_items(&parsed.body.items) {
            let ItemKind::Function(function) = &item.kind else {
                return Err(error(span, "method builder accepts functions only"));
            };
            if function.foreign.is_some() || function.ffi.is_some() || function.kind != syntax::FunctionKind::Runtime
                || function.async_contract.is_some() || !function.generics.is_empty() || !function.value_params.is_empty()
                || function.params.iter().any(|p| p.name == "self") {
                return Err(error(span, "method builder requires ordinary nongeneric receiver-free functions"));
            }
            let open = tokens.iter().find(|tok| tok.kind == syntax::TokenKind::LParen
                && tok.span.start >= function.header.start && tok.span.end <= function.header.end)
                .ok_or_else(|| error(span, "cannot locate generated method parameter list"))?;
            let boundary = open.span.end;
            append_range(&mut output, &body.output, cursor, boundary, span)?;
            generated_text(&mut output, receiver, span);
            if !function.params.is_empty() { generated_text(&mut output, ", ", span); }
            cursor = boundary;
        }
        append_range(&mut output, &body.output, cursor, source.len(), span)?;
        generated_text(&mut output, "\n}", span);
        if output.text.len() > 64 * 1024 { return Err(error(span, "generated methods exceed source budget")); }
        Ok(Declarations { output: Arc::new(output), single_record: false, field_list: false })
    }

    fn quote_text(&self, output: &mut Expansion, span: Span) -> Result<(), Diagnostic> {
        if span.start < span.end {
            let text = &self.sources.files[span.file].text[span.start..span.end];
            // Across packages use captured syntax or resolved builders rather
            // than accidentally resolving definition-written names in caller scope.
            if self.definition_module != self.invocation_module && !text.trim().is_empty() {
                return Err(error(span, "cross-module declaration quotation requires captured syntax or resolved builders"));
            }
            if output.text.len() + text.len() > 64 * 1024 {
                return Err(error(span, "declaration quotation exceeds source budget"));
            }
            append_source(output, self.sources, span);
        }
        Ok(())
    }
}

fn append_expansion(output: &mut Expansion, value: &Expansion, span: Span) -> Result<(), Diagnostic> {
    let offset = output.text.len();
    if offset.checked_add(value.text.len()).is_none_or(|bytes| bytes > 64 * 1024) {
        return Err(error(span, "declaration splice exceeds source budget"));
    }
    output.text.push_str(&value.text);
    output.origins.extend(value.origins.iter().cloned().map(|mut origin| {
        origin.start += offset;
        origin.end += offset;
        origin
    }));
    Ok(())
}

fn receiver_mode(args: &[Expr]) -> Result<(&'static str, &[Expr]), Diagnostic> {
    let Some(first) = args.first() else { return Ok(("self", args)); };
    let E::Text(mode) = &first.kind else { return Ok(("self", args)); };
    let receiver = match mode.as_str() {
        "value" => "self",
        "shared" => "&self",
        "mut" => "&mut self",
        _ => return Err(error(first.span, "generated receiver mode must be value, shared, or mut")),
    };
    Ok((receiver, &args[1..]))
}

fn checked_name(expr: &Expr) -> Result<&str, Diagnostic> {
    let E::Text(name) = &expr.kind else { return Err(error(expr.span, "local receiver name must be a literal identifier")); };
    let (tokens, errors) = syntax::lex(expr.span.file, name);
    if !errors.is_empty() || !matches!(tokens.first(), Some(token) if token.kind == syntax::TokenKind::Ident && token.span.start == 0 && token.span.end == name.len())
        || name == "self" || name == "Self" {
        return Err(error(expr.span, "local receiver name must be a single ordinary identifier"));
    }
    Ok(name)
}

fn generated_text(output: &mut Expansion, text: &str, span: Span) {
    let start = output.text.len();
    output.text.push_str(text);
    output.origins.push(crate::macros::Origin { start, end: output.text.len(), source: span, from_definition: true });
}

fn append_range(output: &mut Expansion, value: &Expansion, start: usize, end: usize, span: Span) -> Result<(), Diagnostic> {
    if start > end || end > value.text.len() { return Err(error(span, "invalid declaration source range")); }
    let base = output.text.len();
    let slice = value.text.get(start..end).ok_or_else(|| error(span, "invalid declaration text boundary"))?;
    if base + slice.len() > 64 * 1024 { return Err(error(span, "generated declaration exceeds source budget")); }
    output.text.push_str(slice);
    for origin in &value.origins {
        let a = start.max(origin.start);
        let b = end.min(origin.end);
        if a >= b { continue; }
        let mut clipped = origin.clone();
        clipped.start = base + a - start;
        clipped.end = base + b - start;
        if origin.end - origin.start == origin.source.end - origin.source.start {
            clipped.source.start += a - origin.start;
            clipped.source.end = clipped.source.start + b - a;
        }
        output.origins.push(clipped);
    }
    Ok(())
}