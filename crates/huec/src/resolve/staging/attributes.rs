use std::{collections::HashMap, fmt::Write, sync::Arc};

use crate::{
    diag::{Diagnostic, ExpansionToken, ExpansionTrace, Related, Sources, Span},
    ir::Type,
    macros::{Expansion, Origin},
    reflection::{RecordShape, RecordTypes},
    syntax::{
        self, AllocationEffect, BinOp, Block, Expr, ExprKind as E, ItemKind, ProceduralMacro,
        StmtKind as S, TokenKind, TokenTree, TypeKind, UnOp, Visibility,
    },
};

use super::super::{SimdAdd, StandardItem};
use super::{
    ExpansionRecord, Loader, MAX_INVOCATIONS, MAX_PROJECT_OUTPUT, MacroKind, Project, Target,
    generated_source_bytes,
};

mod declaration_blocks;
pub(in crate::resolve) use declaration_blocks::expand_declaration_macros;
use declaration_blocks::{allowed_block_declaration, thread_companion, valid_thread_companions};
mod inline_string;
mod static_map;
pub(in crate::resolve) use inline_string::specialize_inline_strings;

// Gate the first lowering on a small, exact grammar. The ordinary Hue body
// still runs through type checking and the verifier before either backend.
pub(in crate::resolve) fn register_strict_simd(
    loader: &mut Loader<'_>,
    id: Option<usize>,
    attr: &syntax::Attribute,
) {
    let plan = id.and_then(|id| simd_plan(&loader.project.functions[id].function));
    let width_ok = matches!(attr.arguments.as_deref(),
        Some([TokenTree::Token { kind: TokenKind::Integer, text, .. }]) if text == "4");
    match (id, plan, width_ok) {
        (Some(id), Some(plan), true)
            if !loader.project.ape
                && loader.project.firmware.is_none()
                && cfg!(all(target_arch = "x86_64", any(windows, target_os = "linux")))
                && matches!(loader.project.source_os, crate::target::SourceOs::Windows | crate::target::SourceOs::Linux) =>
        {
            if loader.project.simd_adds.insert(id, (plan, attr.span)).is_some() {
                loader.diagnostics.push(error(attr.span, "duplicate #simd directive"));
            }
        }
        (_, Some(_), true) => loader.diagnostics.push(error(
            attr.span,
            "#[simd(4)] requires a hosted x64 Windows or Linux build",
        )),
        _ => loader.diagnostics.push(error(
            attr.span,
            "#[simd(4)] requires a plain f32 add kernel: the fixed-array for loop or a slice-ref while loop starting at zero, guarded by i < out.len(), with out[i] = a[i] + b[i] or out[i] = out[i] + src[i], then i += 1",
        )),
    }
}

fn simd_plan(function: &syntax::Function) -> Option<SimdAdd> {
    if function.kind != syntax::FunctionKind::Runtime
        || function.allocation != AllocationEffect::Free
        || !function.generics.is_empty()
        || function.ffi.is_some()
        || function.foreign.is_some()
        || function
            .ret
            .as_ref()
            .is_some_and(|ret| ret.kind != TypeKind::Unit)
        || function.body.tail.is_some()
    {
        return None;
    }
    let view = |ty: &syntax::Type, writable| {
        matches!(&ty.kind,
        TypeKind::Pointer { mutable, inner } if *mutable == writable
            && matches!(&inner.kind, TypeKind::Slice(item)
                if matches!(&item.kind, TypeKind::Named(path) if path.as_slice() == ["f32"])))
    };
    match function.params.as_slice() {
        [a, b, out] if view(&a.ty, false) && view(&b.ty, false) && view(&out.ty, true) => {
            simd_slice_loop(function, &a.name, &b.name, &out.name).then_some(SimdAdd::Slices)
        }
        [src, out] if view(&src.ty, false) && view(&out.ty, true) => {
            // One view supplies both the read and the write of the same lane.
            // The verifier still requires the separate source to be disjoint.
            simd_slice_loop(function, &out.name, &src.name, &out.name)
                .then_some(SimdAdd::InPlaceSlice)
        }
        _ => simd_extent(function).map(SimdAdd::Array),
    }
}

fn simd_slice_loop(function: &syntax::Function, a: &str, b: &str, out: &str) -> bool {
    let [init, loop_stmt] = function.body.stmts.as_slice() else {
        return false;
    };
    let S::Let {
        name: i,
        mutable: true,
        ty: Some(ty),
        init: Some(init),
    } = &init.kind
    else {
        return false;
    };
    if !matches!(&ty.kind, TypeKind::Named(path) if path.as_slice() == ["usize"])
        || !matches!(init.kind, E::Int(0))
    {
        return false;
    }
    let S::While {
        condition,
        invariants,
        body,
    } = &loop_stmt.kind
    else {
        return false;
    };
    let named = |expr: &Expr, param: &str| matches!(&expr.kind, E::Path(path) if path.as_slice() == [param]);
    let len = |expr: &Expr| matches!(&expr.kind, E::Method(base, name, args, _) if named(base, out) && name == "len" && args.is_empty());
    if !matches!(&condition.kind, E::Binary(BinOp::Lt, index, bound) if named(index, i) && len(bound))
        || !invariants.is_empty()
        || body.tail.is_some()
    {
        return false;
    }
    let [store, step] = body.stmts.as_slice() else {
        return false;
    };
    let (S::Expr(store), S::Expr(step)) = (&store.kind, &step.kind) else {
        return false;
    };
    let E::Assign(syntax::AssignOp::Set, dest, value) = &store.kind else {
        return false;
    };
    let E::Binary(BinOp::Add, lhs, rhs) = &value.kind else {
        return false;
    };
    let indexed = |expr: &Expr, param| matches!(&expr.kind, E::Index(base, index) if named(base, param) && named(index, i));
    indexed(dest, out)
        && indexed(lhs, a)
        && indexed(rhs, b)
        && matches!(&step.kind, E::Assign(syntax::AssignOp::Add, counter, one)
            if named(counter, i) && matches!(one.kind, E::Int(1)))
}

fn simd_extent(function: &syntax::Function) -> Option<u32> {
    let f32_extent = |ty: &syntax::Type| match &ty.kind {
        TypeKind::InlineArray(item, extent) if matches!(&item.kind, TypeKind::Named(path) if path.as_slice() == ["f32"]) => {
            u32::try_from(*extent)
                .ok()
                .filter(|n| (4..=1_048_576).contains(n))
        }
        _ => None,
    };
    let [left, right, out] = function.params.as_slice() else {
        return None;
    };
    let size = f32_extent(&left.ty)?;
    let TypeKind::Pointer {
        mutable: true,
        inner,
    } = &out.ty.kind
    else {
        return None;
    };
    if f32_extent(&right.ty) != Some(size) || f32_extent(inner) != Some(size) {
        return None;
    }

    let [
        syntax::Stmt {
            kind:
                S::ForRange {
                    name,
                    start,
                    end,
                    invariants,
                    body,
                    staged: false,
                },
            ..
        },
    ] = function.body.stmts.as_slice()
    else {
        return None;
    };
    if !matches!(start.kind, E::Int(0))
        || !matches!(end.kind, E::Int(n) if n == u128::from(size))
        || !invariants.is_empty()
        || body.tail.is_some()
    {
        return None;
    }
    let [
        syntax::Stmt {
            kind: S::Expr(expr),
            ..
        },
    ] = body.stmts.as_slice()
    else {
        return None;
    };
    let E::Assign(syntax::AssignOp::Set, dest, operation) = &expr.kind else {
        return None;
    };
    let E::Binary(BinOp::Add, lhs, rhs) = &operation.kind else {
        return None;
    };
    let named = |expr: &Expr, expected: &str| matches!(&expr.kind, E::Path(path) if path.as_slice() == [expected]);
    let indexed = |expr: &Expr, param: &str, deref| {
        let E::Index(base, index) = &expr.kind else {
            return false;
        };
        named(index, name)
            && if deref {
                matches!(&base.kind, E::Unary(UnOp::Deref, value) if named(value, param))
            } else {
                named(base, param)
            }
    };
    (indexed(dest, &out.name, true)
        && indexed(lhs, &left.name, false)
        && indexed(rhs, &right.name, false))
    .then_some(size)
}

pub(in crate::resolve) fn expand_record_attributes(loader: &mut Loader<'_>) {
    let mut types = None;
    let mut bytes = generated_source_bytes(&loader.project.expansions, loader.sources);
    let mut count = loader.project.expansions.len();
    let mut default_records = std::collections::BTreeSet::new();
    for (module, record, function, mut attr) in std::mem::take(&mut loader.attributes) {
        if attr.path.as_slice() == ["inline_string"] {
            count += 1;
            if count > MAX_INVOCATIONS {
                loader.diagnostics.push(Diagnostic::error(
                    "HUE-X006",
                    "too many generated declarations",
                    attr.span,
                ));
                break;
            }
            match inline_string::generate(loader, &attr, record) {
                Ok((output, definition)) => install(
                    loader,
                    module,
                    record,
                    attr.span,
                    definition,
                    "inline_string".into(),
                    &output,
                    GeneratedItem::InlineString,
                    &mut bytes,
                ),
                Err(diagnostic) => loader
                    .diagnostics
                    .push(with_invocation(*diagnostic, attr.span)),
            }
            continue;
        }
        if attr.path.as_slice() == ["static_map"] {
            count += 1;
            if count > MAX_INVOCATIONS {
                loader.diagnostics.push(Diagnostic::error(
                    "HUE-X006",
                    "too many generated declarations",
                    attr.span,
                ));
                break;
            }
            match static_map::generate(loader, &attr, record, module) {
                Ok((output, definition)) => install(
                    loader,
                    module,
                    record,
                    attr.span,
                    definition,
                    "static_map".into(),
                    &output,
                    GeneratedItem::StaticMap,
                    &mut bytes,
                ),
                Err(diagnostic) => loader
                    .diagnostics
                    .push(with_invocation(*diagnostic, attr.span)),
            }
            continue;
        }
        if attr.path.as_slice() == ["soa"] {
            count += 1;
            if count > MAX_INVOCATIONS {
                loader.diagnostics.push(Diagnostic::error(
                    "HUE-X006",
                    "too many generated declarations",
                    attr.span,
                ));
                break;
            }
            match generate_soa(loader, &attr, record) {
                Ok((output, definition, storage)) => install(
                    loader,
                    module,
                    record,
                    attr.span,
                    definition,
                    "soa".into(),
                    &output,
                    GeneratedItem::Soa(storage),
                    &mut bytes,
                ),
                Err(diagnostic) => loader
                    .diagnostics
                    .push(with_invocation(*diagnostic, attr.span)),
            }
            continue;
        }
        // User-defined derives are ordinary typed record attributes. The
        // convention `derive_Name` avoids requiring the compiler to know a
        // serialization scheme or Perro type. Keep the registered standard
        // Serialize trait on its existing checked generator.
        let mut custom_derive = false;
        if attr.path.as_slice() == ["derive"] {
            if let Some(mut path) = derive_path(loader, &attr) {
                let canonical = ["std", "serialize", "Serialize"].map(str::to_owned);
                let builtin = matches!((loader.project.lookup(module, &canonical),loader.project.lookup(module, &path)),
                    (Ok((Target::Trait(a),_)),Ok((Target::Trait(b),_))) if a==b);
                if !builtin {
                    // Imports may rename a type. Resolve the canonical declaration
                    // before selecting its derive macro, not the alias spelling.
                    let identity = match loader.project.lookup(module,&path) {
                        Ok((Target::Trait(id),_)) => { let t=&loader.project.traits[id]; Some((t.module,t.declaration.name.clone())) },
                        Ok((Target::Record(id),_)) => { let r=&loader.project.records[id]; Some((r.module,r.declaration.name.clone())) },
                        _ => None,
                    };
                    if let Some((owner,name))=identity {
                        if let Some(mut canonical)=module_anchor(&loader.project,module,owner) {
                            canonical.push(format!("derive_{name}")); path=canonical;
                        } else { path.clear(); }
                    } else {
                        let last = path.last_mut().expect("nonempty derive path");
                        *last = format!("derive_{last}");
                    }
                    if matches!(loader.project.lookup_macro(module,&path),Ok((Target::Macro(_),_))) {
                        attr.path = path;
                        attr.arguments = Some(Vec::new());
                        custom_derive = true;
                    }
                }
            }
        }
        if attr.path.as_slice() == ["derive"] {
            count += 1;
            if count > MAX_INVOCATIONS {
                loader.diagnostics.push(Diagnostic::error(
                    "HUE-X006",
                    "too many generated declarations",
                    attr.span,
                ));
                break;
            }
            let types = types.get_or_insert_with(|| {
                let (types, errors) = RecordTypes::resolve(&loader.project);
                loader.diagnostics.extend(errors);
                types
            });
            match derive_serialize(loader, &attr, record, module, types) {
                Ok((output, definition)) => {
                    install(
                        loader,
                        module,
                        record,
                        attr.span,
                        definition,
                        "derive Serialize".into(),
                        &output,
                        GeneratedItem::Impl,
                        &mut bytes,
                    );
                }
                Err(diagnostic) => loader
                    .diagnostics
                    .push(with_invocation(diagnostic, attr.span)),
            }
            continue;
        }
        let Ok((Target::Macro(id), _)) = loader.project.lookup_macro(module, &attr.path) else {
            loader.attributes.push((module, record, function, attr));
            continue;
        };
        let role = if record.is_some() { StandardItem::SyntaxStruct } else { StandardItem::SyntaxFunction };
        let Some(id) = loader.project.macro_for_role(id, role) else {
            loader.diagnostics.push(error(attr.span, "macro has no corresponding attribute role"));
            continue;
        };
        let entry = &loader.project.macros[id];
        let MacroKind::Procedural(procedure) = &entry.kind else {
            loader.attributes.push((module, record, function, attr));
            continue;
        };
        // Empty declaration-list quotation is a typed metadata macro: no generated
        // runtime code, no name capture, but the resolved marker is available to tools.
        if let Some(target) = marker_target(&loader.project, entry.module, procedure) {
            if custom_derive { loader.diagnostics.push(error(attr.span,"a custom derive must generate an implementation, not only mark the declaration")); continue; }
            count += 1;
            if count > MAX_INVOCATIONS {
                loader.diagnostics.push(Diagnostic::error("HUE-X006", "too many declaration markers", attr.span));
                break;
            }
            if attr.arguments.as_ref().is_some_and(|args| !args.is_empty()) {
                loader.diagnostics.push(error(attr.span, "this declaration marker takes no arguments"));
                continue;
            }
            let target_span = match target {
                StandardItem::SyntaxStruct => record.map(|id| loader.project.records[id].span),
                StandardItem::SyntaxFunction => function.map(|id| loader.project.functions[id].span),
                _ => None,
            };
            let Some(target_span) = target_span else {
                loader.diagnostics.push(error(attr.span, "declaration marker is attached to the wrong declaration kind"));
                continue;
            };
            let name = format!("{}::{}", loader.project.qualified_module(entry.module), procedure.name);
            let markers = loader.project.declaration_markers.entry(target_span).or_default();
            if markers.iter().any(|marker| marker.name == name) {
                loader.diagnostics.push(error(attr.span, "duplicate declaration marker"));
                continue;
            }
            markers.push(super::super::DeclarationMarker { name, definition: entry.span, invocation: attr.span });
            continue;
        }
        let Some(named) = supported_signature(&loader.project, entry.module, procedure) else {
            loader.attributes.push((module, record, function, attr));
            continue;
        };
        count += 1;
        if count > MAX_INVOCATIONS {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-X006",
                "too many generated declarations",
                attr.span,
            ));
            break;
        }
        let definition = entry.span;
        let local_quote = entry.module == module;
        // Resolve an explicit definition-module anchor in the caller's graph.
        // No dependency is invented and ordinary visibility rules still apply.
        let definition_path=module_anchor(&loader.project,module,entry.module).map(|path|path.join("::"));
        if custom_derive && (named || record.is_none()) {
            loader.diagnostics.push(error(attr.span,"custom derives require a concrete record and a StructSyntax -> DeclListSyntax macro"));
            continue;
        }
        let name = if custom_derive { format!("derive {}",attr.path.join("::")) } else { attr.path.join("::") };
        let result = (|| {
            let id = record.ok_or_else(|| {
                error(
                    attr.span,
                    "this generator must be attached to a concrete record",
                )
            })?;
            let (text, span) = if named {
                let Some([TokenTree::Token { kind: TokenKind::Ident, text, span }]) =
                    attr.arguments.as_deref()
                else {
                    return Err(error(attr.span, "use one identifier argument for the generated function name"));
                };
                (text.as_str(), *span)
            } else {
                if attr.arguments.as_ref().is_some_and(|args| !args.is_empty()) {
                    return Err(error(attr.span, "this declaration-list attribute takes no arguments"));
                }
                ("", attr.span)
            };
            let types = types.get_or_insert_with(|| {
                let (types, errors) = RecordTypes::resolve(&loader.project);
                loader.diagnostics.extend(errors);
                types
            });
            let shape = types.get(&loader.project, id).ok_or_else(|| {
                error(
                    attr.span,
                    "record layout could not be resolved before expansion",
                )
            })?;
            let record_name = &loader.project.records[id].declaration.name;
            let mut cx = Eval {
                ident: text,
                ident_span: span,
                record_name,
                shape: &shape,
                sources: loader.sources,
                local_quote,
                definition_path: definition_path.as_deref(),
                steps: 4096,
            };
            let mut locals = HashMap::from([(procedure.params[0].name.as_str(), Value::Record)]);
            if named {
                locals.insert(procedure.params[1].name.as_str(), Value::Ident);
            }
            let (output, uses_defaults) = match cx.block(&procedure.body, &mut locals, true)? {
                Value::Decl(output) => (output, false),
                Value::DefaultDecl(output) if !named => (output, true),
                _ => return Err(error(procedure.body.span, "this macro must return declaration syntax")),
            };
            Ok((output, text.to_owned(), uses_defaults, id))
        })();
        let (output, expected, uses_defaults, record_id) = match result {
            Ok(result) => result,
            Err(diagnostic) => {
                loader
                    .diagnostics
                    .push(with_invocation(diagnostic, attr.span));
                continue;
            }
        };
        let canonical = format!("{}::{}", loader.project.qualified_module(entry.module), procedure.name);
        let before = loader.diagnostics.len();
        install(
            loader,
            module,
            record,
            attr.span,
            definition,
            name,
            &output,
            if named { GeneratedItem::Function(expected) } else if custom_derive { GeneratedItem::Derive } else { GeneratedItem::Declarations },
            &mut bytes,
        );
        if uses_defaults && loader.diagnostics.len() == before {
            default_records.insert(record_id);
            let target_span = loader.project.records[record_id].span;
            let markers = loader.project.declaration_markers.entry(target_span).or_default();
            markers.push(super::super::DeclarationMarker { name: canonical, definition, invocation: attr.span });
        }
    }
    for (id, record) in loader.project.records.iter().enumerate() {
        if default_records.contains(&id) { continue; }
        for field in record.declaration.fields.iter().filter(|field| field.default.is_some()) {
            loader.diagnostics.push(error(field.default.as_ref().unwrap().span,
                "#[default(...)] requires a verified default_constructor record attribute"));
        }
    }
}

enum GeneratedItem {
    Function(String),
    Declarations,
    Derive,
    ModuleDeclarations,
    Impl,
    Soa(String),
    StaticMap,
    InlineString,
    InlineStringSpecialization,
}

fn install(
    loader: &mut Loader<'_>,
    module: usize,
    record: Option<usize>,
    invocation: Span,
    definition: Span,
    name: String,
    output: &Expansion,
    kind: GeneratedItem,
    bytes: &mut usize,
) {
    if output.text.len() > 64 * 1024 || output.text.len() > MAX_PROJECT_OUTPUT - *bytes {
        loader.diagnostics.push(Diagnostic::error(
            "HUE-X006",
            "generated declaration exceeds the source budget",
            invocation,
        ));
        return;
    }
    *bytes += output.text.len();
    let file = loader.sources.add_expansion(
        format!(
            "<attribute {} #{}>",
            name,
            loader.project.expansions.len() + 1
        )
        .into(),
        output.text.clone(),
        ExpansionTrace {
            name: name.clone(),
            invocation,
            definition,
            input: record.map(|id| loader.project.records[id].span),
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
    let text = &loader.sources.files[file].text;
    let start = std::time::Instant::now();
    let (tokens, mut diagnostics) = syntax::lex(file, text);
    loader.project.lex_time += start.elapsed();
    let start = std::time::Instant::now();
    let mut parsed = syntax::parse_declarations_for_project(&tokens, text, &loader.project);
    diagnostics.extend(parsed.errors);
    loader.needs_staging |= parsed.has_staging;
    loader.project.parse_time += start.elapsed();
    loader.project.expansions.push(ExpansionRecord {
        name,
        invocation,
        definition,
        generated_file: file,
    });
    if !diagnostics.is_empty() {
        loader.diagnostics.extend(diagnostics);
        return;
    }
    if !valid_thread_companions(&parsed.body.items) {
        loader.diagnostics.push(error(invocation, "invalid parser-generated thread companions"));
        return;
    }
    // Validate the macro's actual declaration shape without counting its
    // parser-lifted worker/bridge pairs as authored declarations. Keep all
    // companions for discovery once, alongside the final generated methods.
    let (mut authored, companions): (Vec<_>, Vec<_>) = std::mem::take(&mut parsed.body.items)
        .into_iter().partition(|item| !thread_companion(item));
    let valid = match (kind, authored.as_mut_slice()) {
        (GeneratedItem::Function(expected), [item]) => matches!(&item.kind,
                ItemKind::Function(function) if function.name == expected
                    && function.foreign.is_none()),
        // Declaration-list macros are additive. They cannot inject imports,
        // project directives, foreign declarations or recursively staged items.
        // Generated types, traits and implementations use the normal resolver,
        // coherence checks and verifier just like authored declarations.
        (GeneratedItem::ModuleDeclarations, items) => !items.is_empty() && items.len() <= 64
            && items.iter().all(allowed_block_declaration),
        (GeneratedItem::Derive, items) => !items.is_empty() && items.len() <= 32
            && items.iter().any(|item| matches!(item.kind,ItemKind::Impl(_)))
            && items.iter().all(|item| match &item.kind {
                ItemKind::Function(function) => function.foreign.is_none(),
                ItemKind::Struct(_) | ItemKind::Trait(_) | ItemKind::Impl(_) | ItemKind::InherentImpl(_) => true,
                _ => false,
            }),
        (GeneratedItem::Declarations, items) => !items.is_empty() && items.len() <= 128
            && items.iter().all(|item| match &item.kind {
                ItemKind::Function(function) => function.foreign.is_none(),
                ItemKind::Struct(_) | ItemKind::Trait(_) | ItemKind::Impl(_)
                | ItemKind::InherentImpl(_) => true,
                _ => false,
            }),
        (GeneratedItem::Soa(expected), [storage, methods]) => {
            matches!(&storage.kind, ItemKind::Struct(record) if record.name == expected)
                && matches!(&methods.kind, ItemKind::InherentImpl(_))
        }
        (GeneratedItem::InlineString, [methods, copy, copy_record, bytes, text]) => {
            matches!(methods.kind, ItemKind::InherentImpl(_))
                && matches!(copy.kind, ItemKind::Function(_))
                && matches!(copy_record.kind, ItemKind::Function(_))
                && matches!(bytes.kind, ItemKind::Function(_))
                && matches!(text.kind, ItemKind::Function(_))
        }
        (GeneratedItem::InlineStringSpecialization, [record, methods, copy, copy_record, bytes, text]) => {
            matches!(record.kind, ItemKind::Struct(_))
                && matches!(methods.kind, ItemKind::InherentImpl(_))
                && matches!(copy.kind, ItemKind::Function(_))
                && matches!(copy_record.kind, ItemKind::Function(_))
                && matches!(bytes.kind, ItemKind::Function(_))
                && matches!(text.kind, ItemKind::Function(_))
        }
        (GeneratedItem::StaticMap, [item]) => matches!(item.kind, ItemKind::InherentImpl(_)),
        (GeneratedItem::Impl, [item]) if matches!(item.kind, ItemKind::Impl(_)) => {
            // Coherence diagnostics point at the handwritten derive.
            // Its method body retains the expansion spans for proof errors.
            item.span = invocation;
            true
        }
        _ => false,
    };
    if !valid {
        loader.diagnostics.push(error(
            invocation,
            "the generator did not emit the expected declaration",
        ));
        return;
    }
    authored.extend(companions);
    parsed.body.items = authored;
    loader.path_requests.extend(
        super::super::modules::qualified_paths(&tokens, text)
            .into_iter()
            .map(|path| (module, path)),
    );
    loader.capacity_uses.extend(
        parsed
            .capacity_uses
            .into_iter()
            .map(|use_site| (module, use_site)),
    );
    loader.discover(module, parsed.body);
}

fn generate_soa(
    loader: &Loader<'_>,
    attr: &syntax::Attribute,
    record: Option<usize>,
) -> Result<(Expansion, Span, String), Box<Diagnostic>> {
    let fail = |span, message| Box::new(Diagnostic::error("HUE-X014", message, span));
    let Some(record) = record.map(|id| &loader.project.records[id]) else {
        return Err(fail(attr.span, "#soa must be attached to a record"));
    };
    let [
        TokenTree::Token {
            kind: TokenKind::Ident,
            text: storage,
            ..
        },
        TokenTree::Token {
            kind: TokenKind::Comma,
            ..
        },
        TokenTree::Token {
            kind: TokenKind::Integer,
            text: size,
            span: size_span,
        },
    ] = attr.arguments.as_deref().unwrap_or_default()
    else {
        return Err(fail(attr.span, "use #[soa(StorageName, capacity)]"));
    };
    let Ok(capacity) = size.parse::<u32>() else {
        return Err(fail(*size_span, "#soa needs a positive decimal capacity"));
    };
    if capacity == 0 {
        return Err(fail(*size_span, "#soa needs a positive decimal capacity"));
    }
    let declaration = &record.declaration;
    if !declaration.generics.is_empty()
        || declaration.capacity_param.is_some()
        || declaration.c_layout
        || declaration.fields.is_empty()
    {
        return Err(fail(
            record.span,
            "#soa requires a nonempty, concrete Hue record without C layout",
        ));
    }
    let visibility = |visibility| match visibility {
        Visibility::Private => "",
        Visibility::Package => "pkg ",
        Visibility::Export => "pub ",
    };
    let mut output = empty_expansion();
    let contents = &mut output.text;
    let access = visibility(record.visibility);
    let row = &declaration.name;
    writeln!(contents, "{access}struct {storage} {{").unwrap();
    for field in &declaration.fields {
        let TypeKind::Named(path) = &field.ty.kind else {
            return Err(fail(
                field.span,
                "#soa currently requires primitive scalar fields",
            ));
        };
        let [scalar] = path.as_slice() else {
            return Err(fail(
                field.span,
                "#soa currently requires primitive scalar fields",
            ));
        };
        if !matches!(
            scalar.as_str(),
            "bool"
                | "char"
                | "i8"
                | "i16"
                | "i32"
                | "i64"
                | "isize"
                | "u8"
                | "u16"
                | "u32"
                | "u64"
                | "usize"
                | "f32"
                | "f64"
        ) {
            return Err(fail(
                field.span,
                "#soa currently requires primitive scalar fields",
            ));
        }
        writeln!(
            contents,
            "    {}{}: [{scalar}; {capacity}],",
            visibility(field.visibility),
            field.name
        )
        .unwrap();
    }
    writeln!(contents, "}}\nimpl self::{storage} {{").unwrap();
    writeln!(
        contents,
        "    {access}fn get_row(&self, index: usize) -> self::{row}\n        req: [index < {capacity}]\n    {{\n        self::{row} {{"
    )
    .unwrap();
    for field in &declaration.fields {
        writeln!(contents, "            {0}: self.{0}[index],", field.name).unwrap();
    }
    contents.push_str("        }\n    }\n");
    writeln!(
        contents,
        "    {access}fn set_row(&mut self, index: usize, value: self::{row})\n        req: [index < {capacity}]\n    {{"
    )
    .unwrap();
    for field in &declaration.fields {
        writeln!(contents, "        self.{0}[index] = value.{0};", field.name).unwrap();
    }
    contents.push_str("    }\n}\n");
    Ok((output, record.span, storage.clone()))
}

fn module_anchor(project:&Project,caller:usize,definition:usize)->Option<Vec<String>> {
    let root=project.modules[definition].root;
    let owner=project.modules[caller].root;
    let mut candidates=Vec::new();
    if root==owner { candidates.push(vec!["pkg".to_owned()]); }
    else if project.is_std_module(definition) { candidates.push(vec!["std".to_owned()]); }
    else {
        for (name,package) in &project.extern_packages {
            if *package==root { candidates.push(vec!["dep".to_owned(),name.clone()]); }
        }
    }
    // Exact module identity and normal dependency visibility govern this path.
    candidates.into_iter().find_map(|mut path| {
        path.extend(project.module_path(definition));
        if matches!(project.lookup(caller,&path),Ok((Target::Module(id),_)) if id==definition) {Some(path)}else{None}
    })
}

fn derive_path(loader: &Loader<'_>, attr: &syntax::Attribute) -> Option<Vec<String>> {
    let args=attr.arguments.as_deref()?;
    let (first,last)=(args.first()?,args.last()?);
    let (expressions,diagnostics)=syntax::parse_call_arguments_range(attr.span.file,
        &loader.sources.files[attr.span.file].text,first.span().start,last.span().end);
    if !diagnostics.is_empty(){return None;}
    let expressions=expressions?;
    match expressions.as_slice(){[Expr{kind:E::Path(path),..}] if !path.is_empty()=>Some(path.clone()),_=>None}
}

fn derive_serialize(
    loader: &Loader<'_>,
    attr: &syntax::Attribute,
    record: Option<usize>,
    module: usize,
    types: &RecordTypes,
) -> Result<(Expansion, Span), Diagnostic> {
    let no_generator = |span| {
        let mut diagnostic = Diagnostic::error(
            "HUE-X011",
            "derive requires a trait with a registered generator",
            span,
        );
        diagnostic
            .help
            .push("Import std::serialize::Serialize or name it directly in the derive.".into());
        diagnostic
    };
    let args = attr.arguments.as_deref().unwrap_or_default();
    let (Some(first), Some(last)) = (args.first(), args.last()) else {
        return Err(no_generator(attr.span));
    };
    let (expressions, diagnostics) = syntax::parse_call_arguments_range(
        attr.span.file,
        &loader.sources.files[attr.span.file].text,
        first.span().start,
        last.span().end,
    );
    let Some(expressions) = expressions.filter(|_| diagnostics.is_empty()) else {
        return Err(no_generator(attr.span));
    };
    let [
        Expr {
            kind: E::Path(path),
            span,
        },
    ] = expressions.as_slice()
    else {
        return Err(no_generator(attr.span));
    };
    let canonical = ["std", "serialize", "Serialize"].map(str::to_owned);
    let Ok((Target::Trait(registered), _)) = loader.project.lookup(module, &canonical) else {
        return Err(no_generator(*span));
    };
    if !matches!(loader.project.lookup(module, path), Ok((Target::Trait(id), _)) if id == registered)
    {
        return Err(no_generator(*span));
    }
    let id = record.ok_or_else(|| {
        error(
            attr.span,
            "Serialize can only be derived for a concrete record",
        )
    })?;
    let shape = types.get(&loader.project, id).ok_or_else(|| {
        error(
            attr.span,
            "record layout could not be resolved before deriving Serialize",
        )
    })?;
    let name = &loader.project.records[id].declaration.name;
    let mut output = empty_expansion();
    writeln!(
        output.text,
        "impl std::serialize::Serialize for self::{name} {{"
    )
    .unwrap();
    writeln!(
        output.text,
        "    fn serialize(self, out: &mut [i32]) -> std::result::WriteResult {{"
    )
    .unwrap();
    write_words(&mut output, &shape, "self", "        ", attr.span)?;
    output.text.push_str("    }\n}\n");
    Ok((output, loader.project.traits[registered].span))
}

fn marker_target(project: &Project, module: usize, proc: &ProceduralMacro) -> Option<StandardItem> {
    let [input] = proc.params.as_slice() else { return None; };
    if input.variadic { return None; }
    let (TypeKind::Named(input), TypeKind::Named(ret)) = (&input.ty.kind, &proc.ret.kind) else { return None; };
    if project.lookup_standard(module, ret) != Some(StandardItem::SyntaxDeclList) { return None; }
    let target = project.lookup_standard(module, input)?;
    if !matches!(target, StandardItem::SyntaxStruct | StandardItem::SyntaxFunction) { return None; }
    // Deliberately recognize only an authored empty quote, not arbitrary ignored bodies.
    let quote = match (proc.body.stmts.as_slice(), proc.body.tail.as_deref()) {
        ([], Some(Expr { kind: E::Quote(quote), .. })) => quote,
        ([stmt], None) => match &stmt.kind {
            S::Return(Some(Expr { kind: E::Quote(quote), .. })) => quote,
            _ => return None,
        },
        _ => return None,
    };
    (quote.tokens.is_empty() && quote.interpolations.is_empty()).then_some(target)
}

fn supported_signature(project: &Project, module: usize, proc: &ProceduralMacro) -> Option<bool> {
    let syntax_type = |ty: &syntax::Type| match &ty.kind {
        TypeKind::Named(path) => project.lookup_standard(module, path),
        _ => None,
    };
    match proc.params.as_slice() {
        [input, name] if !input.variadic && !name.variadic && input.name != name.name
            && syntax_type(&input.ty) == Some(StandardItem::SyntaxStruct)
            && syntax_type(&name.ty) == Some(StandardItem::SyntaxIdent)
            && syntax_type(&proc.ret) == Some(StandardItem::SyntaxDecl) => Some(true),
        [input] if !input.variadic
            && syntax_type(&input.ty) == Some(StandardItem::SyntaxStruct)
            && syntax_type(&proc.ret) == Some(StandardItem::SyntaxDeclList) => Some(false),
        _ => None,
    }
}

fn error(span: Span, message: impl Into<String>) -> Diagnostic {
    Diagnostic::error("HUE-X014", message, span)
}

fn with_invocation(mut diagnostic: Diagnostic, span: Span) -> Diagnostic {
    if diagnostic.span != span {
        diagnostic.related.push(Related {
            span,
            message: "Attribute invoked here".into(),
        });
    }
    diagnostic
}

fn empty_expansion() -> Expansion {
    Expansion {
        text: String::new(),
        origins: Vec::new(),
    }
}

fn write_words(
    output: &mut Expansion,
    shape: &RecordShape<'_>,
    value: &str,
    indent: &str,
    origin: Span,
) -> Result<(), Diagnostic> {
    let words = || {
        shape
            .fields
            .iter()
            .filter_map(|field| field.serialization.index.map(|index| (index, field)))
    };
    let count = words().count();
    if count != 0 {
        writeln!(output.text, "{indent}if out.len() < {count} {{ return std::result::buffer_too_small({count}, out.len()); }}").unwrap();
    }
    for (i, field) in words() {
        if *field.ty != Type::I32 {
            return Err(error(
                field.span,
                "the i32 serializer requires every field to resolve to i32 unless it is skipped",
            ));
        }
        output.text.push_str(indent);
        let start = output.text.len();
        writeln!(output.text, "out[{i}] = {value}.{};", field.name).unwrap();
        output.origins.push(Origin {
            start,
            end: output.text.len(),
            source: field.span,
            from_definition: false,
        });
    }
    let start = output.text.len();
    writeln!(output.text, "{indent}std::result::written({count})").unwrap();
    output.origins.push(Origin {
        start,
        end: output.text.len(),
        source: origin,
        from_definition: true,
    });
    Ok(())
}

#[derive(Clone)]
enum Value {
    Record,
    Ident,
    RecordIdent,
    DefinitionPath(String),
    FieldIdent(usize),
    FieldType(usize),
    FieldBinding(usize),
    Fragment(Arc<Expansion>),
    WireName(usize),
    Bool(bool),
    Int(u128),
    Decl(Arc<Expansion>),
    DefaultDecl(Arc<Expansion>),
}

struct Eval<'a> {
    ident: &'a str,
    ident_span: Span,
    record_name: &'a str,
    shape: &'a RecordShape<'a>,
    sources: &'a Sources,
    local_quote: bool,
    definition_path: Option<&'a str>,
    steps: usize,
}

impl Eval<'_> {
    fn step(&mut self, span: Span) -> Result<(), Diagnostic> {
        self.steps = self.steps.checked_sub(1).ok_or_else(|| {
            Diagnostic::error(
                "HUE-X006",
                "attribute evaluation exceeded its step budget",
                span,
            )
        })?;
        Ok(())
    }

    fn block<'a>(
        &mut self,
        block: &'a Block,
        locals: &mut HashMap<&'a str, Value>,
        top: bool,
    ) -> Result<Value, Diagnostic> {
        for (i, statement) in block.stmts.iter().enumerate() {
            self.step(statement.span)?;
            match &statement.kind {
                S::Let {
                    name,
                    mutable: false,
                    ty: None,
                    init: Some(expr),
                } => {
                    let value = self.eval(expr, locals)?;
                    locals.insert(name, value);
                }
                S::Return(Some(expr))
                    if top && i + 1 == block.stmts.len() && block.tail.is_none() =>
                {
                    return self.eval(expr, locals);
                }
                _ => {
                    return Err(error(
                        statement.span,
                        "attribute evaluation supports immutable lets and a final result",
                    ));
                }
            }
        }
        let result = block
            .tail
            .as_deref()
            .ok_or_else(|| error(block.span, "attribute block needs a value"))?;
        self.eval(result, locals)
    }

    fn eval<'a>(
        &mut self,
        expr: &'a Expr,
        locals: &mut HashMap<&'a str, Value>,
    ) -> Result<Value, Diagnostic> {
        self.step(expr.span)?;
        match &expr.kind {
            E::Bool(value) => Ok(Value::Bool(*value)),
            E::Int(value) => Ok(Value::Int(*value)),
            E::Path(path) if path.len() == 1 => locals
                .get(path[0].as_str())
                .cloned()
                .ok_or_else(|| error(expr.span, "unknown attribute value")),
            E::Block(block) => self.block(block, &mut locals.clone(), false),
            E::If {
                condition,
                then_block,
                else_expr,
                ..
            } => match self.eval(condition, locals)? {
                Value::Bool(true) => self.block(then_block, &mut locals.clone(), false),
                Value::Bool(false) => self.eval(
                    else_expr
                        .as_ref()
                        .ok_or_else(|| error(expr.span, "attribute if needs an else branch"))?,
                    locals,
                ),
                _ => Err(error(
                    condition.span,
                    "attribute condition must be a Boolean",
                )),
            },
            E::Unary(UnOp::Not, inner) => match self.eval(inner, locals)? {
                Value::Bool(value) => Ok(Value::Bool(!value)),
                _ => Err(error(expr.span, "expected a Boolean operand")),
            },
            E::Binary(op, left, right) => {
                let left = self.eval(left, locals)?;
                match (&left, op) {
                    (Value::Bool(false), BinOp::And) => return Ok(Value::Bool(false)),
                    (Value::Bool(true), BinOp::Or) => return Ok(Value::Bool(true)),
                    _ => {}
                }
                let right = self.eval(right, locals)?;
                comparison(*op, left, right)
                    .map(Value::Bool)
                    .ok_or_else(|| {
                        error(
                            expr.span,
                            "attribute binary expression needs supported scalar operands",
                        )
                    })
            }
            E::IsVariant(..) => Err(error(
                expr.span,
                "the bounded attribute evaluator does not support enum variant tests",
            )),
            E::Method(receiver, name, args, AllocationEffect::Free) => {
                if !matches!(self.eval(receiver, locals)?, Value::Record) {
                    return Err(error(receiver.span, "reflection requires the input record"));
                }
                match (name.as_str(), args.as_slice()) {
                    ("field_count", []) => Ok(Value::Int(self.shape.fields.len() as u128)),
                    ("name", []) => Ok(Value::RecordIdent),
                    (
                        "field_is_i32" | "field_name" | "field_is_serialized" | "field_wire_name" | "field_type" | "field_binding",
                        [index],
                    ) => {
                        let Value::Int(n) = self.eval(index, locals)? else {
                            return Err(error(index.span, "field index must be an integer"));
                        };
                        let i = usize::try_from(n)
                            .ok()
                            .filter(|&i| i < self.shape.fields.len())
                            .ok_or_else(|| {
                                error(index.span, "field index is outside the record")
                            })?;
                        let field = &self.shape.fields[i];
                        match name.as_str() {
                            "field_name" => Ok(Value::FieldIdent(i)),
                            "field_type" => Ok(Value::FieldType(i)),
                            "field_binding" => Ok(Value::FieldBinding(i)),
                            "field_is_serialized" => Ok(Value::Bool(!field.serialization.skipped)),
                            "field_wire_name" if field.serialization.skipped => {
                                Err(error(index.span, "a skipped field has no wire name"))
                            }
                            "field_wire_name" => Ok(Value::WireName(i)),
                            _ => Ok(Value::Bool(*field.ty == Type::I32)),
                        }
                    }
                    _ => Err(error(expr.span, "unsupported record reflection operation")),
                }
            }
            E::Call(callee, args, AllocationEffect::Free) if matches!(&callee.kind, E::Path(path) if path.as_slice() == ["std", "syntax", "concat_declarations"]) =>
            {
                let [left, right] = args.as_slice() else {
                    return Err(error(expr.span, "concat_declarations expects two declaration lists"));
                };
                let unpack = |value| match value {
                    Value::Decl(output) => Some((output, false)),
                    Value::DefaultDecl(output) => Some((output, true)),
                    _ => None,
                };
                let (a, a_default) = unpack(self.eval(left, locals)?)
                    .ok_or_else(|| error(left.span, "expected declaration syntax"))?;
                let (b, b_default) = unpack(self.eval(right, locals)?)
                    .ok_or_else(|| error(right.span, "expected declaration syntax"))?;
                if a.text.len().checked_add(b.text.len()).and_then(|len| len.checked_add(1)).is_none_or(|len| len > 64 * 1024) {
                    return Err(error(expr.span, "combined declaration output exceeds source budget"));
                }
                let mut output = (*a).clone();
                if !output.text.ends_with('\n') { output.text.push('\n'); }
                let shift = output.text.len();
                output.text.push_str(&b.text);
                output.origins.extend(b.origins.iter().cloned().map(|mut origin| {
                    origin.start += shift;
                    origin.end += shift;
                    origin
                }));
                Ok(if a_default || b_default { Value::DefaultDecl(Arc::new(output)) } else { Value::Decl(Arc::new(output)) })
            }
            E::Call(callee, args, AllocationEffect::Free) if matches!(&callee.kind, E::Path(path) if path.as_slice() == ["std", "syntax", "c_repr_record"]) =>
            {
                let [record] = args.as_slice() else {
                    return Err(error(expr.span, "c_repr_record expects one record"));
                };
                if !matches!(self.eval(record, locals)?, Value::Record) {
                    return Err(error(expr.span, "c_repr_record expects the input record"));
                }
                self.c_repr_record(expr.span).map(|output| Value::Decl(Arc::new(output)))
            }
            E::Call(callee, args, AllocationEffect::Free) if matches!(&callee.kind, E::Path(path) if path.as_slice() == ["std", "syntax", "default_constructor"]) =>
            {
                let [record] = args.as_slice() else {
                    return Err(error(expr.span, "default_constructor expects one record"));
                };
                if !matches!(self.eval(record, locals)?, Value::Record) {
                    return Err(error(expr.span, "default_constructor expects the input record"));
                }
                self.default_constructor(expr.span).map(|output| Value::DefaultDecl(Arc::new(output)))
            }
            E::Call(callee, args, AllocationEffect::Free) if matches!(&callee.kind, E::Path(path) if path.as_slice() == ["std", "syntax", "i32_writer"]) =>
            {
                let [record, name] = args.as_slice() else {
                    return Err(error(
                        expr.span,
                        "i32_writer expects a record and a function name",
                    ));
                };
                if !matches!(self.eval(record, locals)?, Value::Record)
                    || !matches!(self.eval(name, locals)?, Value::Ident)
                {
                    return Err(error(
                        expr.span,
                        "i32_writer expects the input record and name",
                    ));
                }
                self.writer(expr.span)
                    .map(|output| Value::Decl(Arc::new(output)))
            }
            E::Call(callee,args,AllocationEffect::Free) if matches!(&callee.kind,E::Path(path) if path.as_slice()==["std","syntax","definition_module"]) => {
                if !args.is_empty(){return Err(error(expr.span,"definition_module takes no arguments"));}
                self.definition_path.map(|path|Value::DefinitionPath(path.to_owned())).ok_or_else(||error(expr.span,"macro definition module is not visible through the caller's package graph"))
            }
            E::Call(callee,args,AllocationEffect::Free) if matches!(&callee.kind,E::Path(path) if path.as_slice()==["std","syntax","for_fields"]) => {
                let [record,Expr{kind:E::Path(binder),..},Expr{kind:E::Quote(template),..}]=args.as_slice()
                    else{return Err(error(expr.span,"for_fields expects a record, index binder and a quotation"));};
                let [binder]=binder.as_slice() else{return Err(error(expr.span,"field index binder must be one identifier"));};
                if !matches!(self.eval(record,locals)?,Value::Record){
                    return Err(error(expr.span,"for_fields expects the input record"));
                }
                if self.shape.fields.len()>64{return Err(error(expr.span,"for_fields supports at most 64 fields"));}
                let mut out=empty_expansion();
                for i in 0..self.shape.fields.len(){
                    self.step(expr.span)?;
                    let mut current=locals.clone();
                    current.insert(binder.as_str(),Value::Int(i as u128));
                    let part=self.quote(template,&mut current)?;
                    if out.text.len().checked_add(part.text.len()).and_then(|n|n.checked_add(1)).is_none_or(|n|n>64*1024){
                        return Err(error(expr.span,"field fragment exceeds source budget"));
                    }
                    let shift=out.text.len();
                    out.text.push_str(&part.text);out.text.push('\n');
                    out.origins.extend(part.origins.into_iter().map(|mut o|{o.start+=shift;o.end+=shift;o}));
                }
                Ok(Value::Fragment(Arc::new(out)))
            }
            E::Call(callee,args,AllocationEffect::Free) if matches!(&callee.kind,E::Path(path) if path.as_slice()==["std","syntax","quote_in_target"]) => {
                let [Expr{kind:E::Quote(quote),..}]=args.as_slice() else{return Err(error(expr.span,"quote_in_target expects one declaration quotation"));};
                self.quote(quote,locals).map(|output|Value::Decl(Arc::new(output)))
            }
            E::Quote(quote) if self.local_quote => self
                .quote(quote, locals)
                .map(|output| Value::Decl(Arc::new(output))),
            E::Quote(_) => Err(error(
                expr.span,
                "quoted declarations currently require the attribute to be defined in the record's module",
            )),
            _ => Err(error(
                expr.span,
                "expression is outside the bounded attribute evaluator",
            )),
        }
    }

    fn c_repr_record(&self, origin: Span) -> Result<Expansion, Diagnostic> {
        // A scalar mirror is a distinct C-ABI value. Codecs do not transmute
        // or assume the record's private layout. Invariants require a checked
        // decoder, and are deliberately excluded in this first generator.
        if self.shape.has_invariants {
            return Err(error(self.shape.span, "c_repr_record requires a record without invariants; use a checked custom CRepr decoder"));
        }
        let mut output = empty_expansion();
        let name = self.record_name;
        let native = format!("Native_{name}");
        let scalar = |field: &crate::reflection::FieldShape<'_>| match field.ty {
            Type::Bool => Some("u8".to_owned()),
            Type::Int(int) if matches!(int.bits, 8 | 16 | 32 | 64) => Some(field.ty.to_string()),
            Type::CFloat(32) => Some("f32".to_owned()),
            Type::CFloat(64) => Some("f64".to_owned()),
            _ => None,
        };
        writeln!(output.text, "#[abi(C)] pub struct {native} {{").unwrap();
        for field in &self.shape.fields {
            let ty = scalar(field).ok_or_else(|| error(field.span,
                "c_repr_record currently supports integer, float and bool fields only"))?;
            let start = output.text.len();
            writeln!(output.text, "    pub {}: {ty},", field.name).unwrap();
            output.origins.push(Origin { start, end: output.text.len(), source: field.span, from_definition: false });
        }
        writeln!(output.text, "}}
 pub fn c_encode_{name}(value: self::{name}) -> self::{native} {{").unwrap();
        for (i, field) in self.shape.fields.iter().enumerate() {
            if *field.ty == Type::Bool {
                writeln!(output.text, "    let b{i}: u8 = if value.{} {{ 1 }} else {{ 0 }};", field.name).unwrap();
            }
        }
        writeln!(output.text, "    self::{native} {{").unwrap();
        for (i, field) in self.shape.fields.iter().enumerate() {
            let value = if *field.ty == Type::Bool { format!("b{i}") } else { format!("value.{}", field.name) };
            writeln!(output.text, "      {}: {value},", field.name).unwrap();
        }
        writeln!(output.text, "    }}
 }}
 pub fn c_decode_{name}(raw: self::{native}) -> Option<self::{name}> {{").unwrap();
        for field in &self.shape.fields {
            if *field.ty == Type::Bool {
                writeln!(output.text, "    if raw.{} > 1 {{ return None; }}", field.name).unwrap();
            }
        }
        writeln!(output.text, "    Option::Some(self::{name} {{").unwrap();
        for field in &self.shape.fields {
            let value = if *field.ty == Type::Bool { format!("raw.{} == 1", field.name) } else { format!("raw.{}", field.name) };
            writeln!(output.text, "      {}: {value},", field.name).unwrap();
        }
        writeln!(output.text, "    }})
 }}
 pub fn c_inactive_{name}() -> self::{native} {{ self::{native} {{").unwrap();
        for field in &self.shape.fields {
            let zero = if matches!(field.ty, Type::CFloat(_)) { "0.0" } else { "0" };
            writeln!(output.text, "      {}: {zero},", field.name).unwrap();
        }
        writeln!(output.text, "    }} }}
 impl std::ffi::CRepr for self::{name} {{
   type Repr = self::{native};
   fn to_c(self) -> Repr {{ c_encode_{name}(self) }}
   fn from_c(raw: Repr) -> Option<Self> {{ c_decode_{name}(raw) }}
   fn inactive_c() -> Repr {{ c_inactive_{name}() }}
 }}").unwrap();
        output.origins.push(Origin { start: 0, end: output.text.len(), source: origin, from_definition: true });
        Ok(output)
    }

    fn default_constructor(&self, origin: Span) -> Result<Expansion, Diagnostic> {
        let mut output = empty_expansion();
        writeln!(output.text, "pub fn default_{}() -> self::{} {{ self::{} {{", self.record_name, self.record_name, self.record_name).unwrap();
        for field in &self.shape.fields {
            let start = output.text.len();
            write!(output.text, "    {}: ", field.name).unwrap();
            output.origins.push(Origin { start, end: output.text.len(), source: field.span, from_definition: false });
            if let Some(expr) = field.default {
                let first = output.origins.len();
                append_source(&mut output, self.sources, expr.span);
                for token in &mut output.origins[first..] { token.from_definition = false; }
            } else {
                let zero = match field.ty {
                    Type::Bool => "false",
                    Type::CFloat(_) => "0.0",
                    Type::Int(_) => "0",
                    Type::Option(_) => "None",
                    Type::Unit => "()",
                    _ => return Err(error(field.span, "field needs an explicit #[default(...)] expression")),
                };
                let start = output.text.len();
                output.text.push_str(zero);
                output.origins.push(Origin { start, end: output.text.len(), source: field.span, from_definition: false });
            }
            output.text.push_str(",\n");
        }
        let start = output.text.len();
        output.text.push_str("} }\n");
        output.origins.push(Origin { start, end: output.text.len(), source: origin, from_definition: true });
        Ok(output)
    }

    fn writer(&self, origin: Span) -> Result<Expansion, Diagnostic> {
        let mut output = empty_expansion();
        writeln!(
            output.text,
            "pub fn {}(value: self::{}, out: &mut [i32]) -> std::result::WriteResult\n{{",
            self.ident, self.record_name
        )
        .unwrap();
        write_words(&mut output, self.shape, "value", "    ", origin)?;
        output.text.push_str("}\n");
        Ok(output)
    }

    fn quote<'a>(
        &mut self,
        quote: &'a syntax::Quotation,
        locals: &mut HashMap<&'a str, Value>,
    ) -> Result<Expansion, Diagnostic> {
        let mut output = Expansion {
            text: String::new(),
            origins: Vec::new(),
        };
        if let (Some(first), Some(last)) = (quote.tokens.first(), quote.tokens.last()) {
            let mut from = first.span();
            for interpolation in &quote.interpolations {
                append_source(
                    &mut output,
                    self.sources,
                    Span::new(from.file, from.start, interpolation.span.start),
                );
                let start = output.text.len();
                let (source, from_definition) =
                    match self.eval(&interpolation.expression, locals)? {
                        Value::Ident => {
                            output.text.push_str(self.ident);
                            (self.ident_span, false)
                        }
                        Value::RecordIdent => {
                            output.text.push_str(self.record_name);
                            (self.shape.span, false)
                        }
                        Value::DefinitionPath(path) => { output.text.push_str(&path); (interpolation.span,true) }
                        Value::FieldIdent(i) => {
                            let field = &self.shape.fields[i];
                            output.text.push_str(field.name);
                            (field.span, false)
                        }
                        Value::FieldType(i) => {
                            let field=&self.shape.fields[i];
                            let before=output.origins.len();
                            append_source(&mut output,self.sources,field.type_span);
                            for origin in &mut output.origins[before..]{origin.from_definition=false;}
                            from.start=interpolation.span.end;
                            continue;
                        }
                        Value::FieldBinding(i)=>{
                            write!(output.text,"__hue_field_{i}").unwrap();
                            (interpolation.span,true)
                        }
                        Value::Fragment(fragment)=>{
                            if output.text.len().checked_add(fragment.text.len()).is_none_or(|n|n>64*1024){
                                return Err(error(interpolation.span,"interpolated field fragment exceeds source budget"));
                            }
                            let shift=output.text.len();
                            output.text.push_str(&fragment.text);
                            output.origins.extend(fragment.origins.iter().cloned().map(|mut o|{o.start+=shift;o.end+=shift;o}));
                            from.start=interpolation.span.end;
                            continue;
                        }
                        Value::WireName(i) => {
                            let field = &self.shape.fields[i];
                            let name = field.serialization.wire_name.expect("visible wire field");
                            write!(output.text, "{name:?}").unwrap();
                            (field.span, false)
                        }
                        Value::Int(n) => {
                            write!(output.text, "{n}").unwrap();
                            (interpolation.span, true)
                        }
                        Value::Bool(b) => {
                            write!(output.text, "{b}").unwrap();
                            (interpolation.span, true)
                        }
                        _ => {
                            return Err(error(
                                interpolation.span,
                                "quote expects an identifier, wire name, or scalar interpolation",
                            ));
                        }
                    };
                output.origins.push(Origin {
                    start,
                    end: output.text.len(),
                    source,
                    from_definition,
                });
                from.start = interpolation.span.end;
            }
            append_source(
                &mut output,
                self.sources,
                Span::new(from.file, from.start, last.span().end),
            );
        }
        Ok(output)
    }
}

fn append_source(output: &mut Expansion, sources: &Sources, span: Span) {
    if span.start < span.end {
        let start = output.text.len();
        let source = &sources.files[span.file].text;
        output.text.push_str(&source[span.start..span.end]);
        let (tokens, _) = syntax::lex(span.file, &source[span.start..span.end]);
        output.origins.extend(
            tokens
                .into_iter()
                .filter(|token| token.span.start < token.span.end)
                .map(|token| {
                    let from = token.span.start;
                    let to = token.span.end;
                    Origin {
                        start: start + from,
                        end: start + to,
                        source: Span::new(span.file, span.start + from, span.start + to),
                        from_definition: true,
                    }
                }),
        );
    }
}

fn comparison(op: BinOp, left: Value, right: Value) -> Option<bool> {
    Some(match (left, right) {
        (Value::Int(a), Value::Int(b)) => match op {
            BinOp::Eq => a == b,
            BinOp::Ne => a != b,
            BinOp::Lt => a < b,
            BinOp::Le => a <= b,
            BinOp::Gt => a > b,
            BinOp::Ge => a >= b,
            _ => return None,
        },
        (Value::Bool(a), Value::Bool(b)) => match op {
            BinOp::Eq => a == b,
            BinOp::Ne => a != b,
            BinOp::And => a && b,
            BinOp::Or => a || b,
            _ => return None,
        },
        _ => return None,
    })
}
