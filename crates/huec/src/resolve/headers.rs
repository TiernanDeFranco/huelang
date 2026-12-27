use super::{Binding, Loader, Symbol, Target};
use crate::{
    diag::{Diagnostic, ExpansionToken, ExpansionTrace, Related, Span},
    ffi::bindgen::{self, BindingKind, HeaderOptions},
    ir::Int,
    syntax::{self, ItemKind},
};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

#[derive(Debug, serde::Serialize)]
pub struct HeaderBinding {
    pub module: usize,
    pub name: String,
    pub kind: &'static str,
    pub declaration: String,
    pub origin: Span,
    pub import: Span,
    pub generated: bool,
}

#[derive(Debug)]
pub struct HeaderFunction {
    pub declaration: syntax::Function,
    pub origin: Span,
}

#[derive(Debug)]
pub struct HeaderRecord {
    pub declaration: syntax::StructDecl,
    pub origin: Span,
}

pub(super) fn load(loader: &mut Loader<'_>, cli: &HeaderOptions) {
    let imports: Vec<_> = loader
        .project
        .c_modules
        .iter()
        .flat_map(|(&module, config)| {
            config
                .headers
                .iter()
                .map(move |(path, span)| (module, path.clone(), *span))
        })
        .collect();
    if imports.is_empty() && cli.contracts.is_empty() {
        return;
    }

    let config = &loader.project.c_build;
    let options = HeaderOptions {
        include_dirs: config
            .includes
            .iter()
            .chain(&cli.include_dirs)
            .cloned()
            .collect(),
        defines: config
            .defines
            .iter()
            .map(Into::into)
            .chain(cli.defines.iter().cloned())
            .collect(),
        release: cli.release,
        clang: cli.clang.clone(),
        external: cli.external.clone(),
        contracts: cli.contracts.clone(),
    };
    // A physical header is parsed once with the effective project configuration.
    let mut parsed = BTreeMap::new();
    let mut shared = BTreeMap::new();
    let mut contract_hits = BTreeMap::<String, (usize, Span)>::new();
    let mut renamed_symbols = BTreeMap::<usize, BTreeMap<String, Binding>>::new();
    for (id, entry) in loader.project.functions.iter().enumerate() {
        let Some(interface) = &entry.function.ffi else {
            continue;
        };
        if let Some(symbol) = &interface.symbol
            && symbol != &entry.function.name
            && (entry.function.foreign.is_some() || interface.export)
        {
            renamed_symbols.entry(entry.module).or_default().insert(
                symbol.clone(),
                Binding {
                    symbol: Symbol::Definition(Target::Function(id)),
                    visibility: entry.visibility,
                    span: entry.span,
                },
            );
        }
    }
    for (module, path, import) in imports {
        let renamed = renamed_symbols.get(&module);
        let renamed_binding = |name: &str| renamed.and_then(|bindings| bindings.get(name)).copied();
        let entry = parsed.entry(path.clone()).or_insert_with(|| {
            let text = std::fs::read_to_string(&path).map_err(|e| e.to_string())?;
            let file = loader.sources.add(path.clone(), text);
            let result = (|| {
                let ast = bindgen::imported_ast_for_target(
                    &path,
                    loader.project.c_abi,
                    &options,
                    loader.project.firmware,
                )?;
                if loader.project.firmware.is_none() {
                    bindgen::generate_import_with_options(
                        &ast,
                        &path,
                        &loader.sources.files[file].text,
                        loader.project.c_abi,
                        &options,
                    )
                } else {
                    bindgen::generate_import(
                        &ast,
                        &path,
                        &loader.sources.files[file].text,
                        loader.project.c_abi,
                    )
                }
            })();
            Ok::<_, String>((file, result))
        });
        let (file, generated) = match entry {
            Ok((file, Ok(generated))) => (*file, generated),
            Ok((file, Err(message))) => {
                let at = clang_error_span(&loader.sources.files[*file].text, *file, &path, message)
                    .unwrap_or(import);
                let mut error = Diagnostic::error("HUE-F009", message.clone(), at);
                if at != import {
                    error.related.push(Related {
                        span: import,
                        message: "Header imported here".into(),
                    });
                }
                loader.diagnostics.push(error);
                continue;
            }
            Err(message) => {
                loader.diagnostics.push(Diagnostic::error(
                    "HUE-F009",
                    format!("Cannot read C header {}: {message}", path.display()),
                    import,
                ));
                continue;
            }
        };
        for issue in &generated.diagnostics {
            let origin = source_span(loader, file, issue.line, issue.column as usize, &issue.name);
            let mut diagnostic = Diagnostic::error("HUE-B001", issue.message.clone(), origin);
            diagnostic.related.push(Related {
                span: import,
                message: "Header imported here".into(),
            });
            if let Some(Binding {
                symbol: Symbol::Definition(Target::Function(id)),
                span,
                ..
            }) = renamed_binding(&issue.name).or_else(|| {
                loader.project.modules[module]
                    .names
                    .get(&issue.name)
                    .copied()
            }) && names_ffi_symbol(&loader.project.functions[id].function, &issue.name)
                && !generated
                    .declarations
                    .iter()
                    .any(|declaration| declaration.name == issue.name)
            {
                let mut error = Diagnostic::error(
                    "HUE-F010",
                    format!(
                        "Cannot validate foreign interface '{}' against this C header",
                        issue.name
                    ),
                    span,
                );
                error.related.push(Related {
                    span: origin,
                    message: issue.message.clone(),
                });
                error.help.push("Use a separately declared C wrapper with supported parameter and result types.".into());
                loader.diagnostics.push(error);
            }
            loader.project.c_header_diagnostics.push(diagnostic);
        }
        let opaque_tags = generated
            .declarations
            .iter()
            .filter_map(|declaration| {
                if let BindingKind::OpaqueRecord { tag, is_union } = &declaration.kind {
                    Some((tag.as_str(), *is_union))
                } else {
                    None
                }
            })
            .collect();
        let apply_contracts = loader.project.modules[module].root == 0;
        for declaration in &generated.declarations {
            let mut declaration = declaration.clone();
            if apply_contracts
                && matches!(&declaration.kind, BindingKind::Function)
                && let Some(contract) = cli.contracts.get(&declaration.name)
            {
                let origin = source_span(
                    loader,
                    file,
                    declaration.line,
                    declaration.column as usize,
                    &declaration.name,
                );
                let &(previous_file, previous) = &*contract_hits
                    .entry(declaration.name.clone())
                    .or_insert((file, origin));
                if previous_file != file {
                    let mut diagnostic = Diagnostic::error(
                        "HUE-F011",
                        format!(
                            "C contract '{}' matches more than one generated declaration",
                            declaration.name
                        ),
                        origin,
                    );
                    diagnostic.related.push(Related {
                        span: previous,
                        message: "Other declaration matched by this contract".into(),
                    });
                    loader.diagnostics.push(diagnostic);
                    continue;
                }
                let prior = renamed_binding(&declaration.name).or_else(|| {
                    loader.project.modules[module]
                        .names
                        .get(&declaration.name)
                        .copied()
                });
                if let Some(Binding {
                    symbol: Symbol::Definition(Target::Function(id)),
                    span,
                    ..
                }) = prior
                    && !loader.project.is_generated_c_function(id)
                {
                    loader.diagnostics.push(Diagnostic::error("HUE-F011", format!(
                        "C contract '{}' duplicates an explicit function declaration; choose one source of effects",
                        declaration.name), span));
                    continue;
                }
                match decorate_generated_function(&declaration.source, contract) {
                    Ok(source) => declaration.source = source,
                    Err(message) => {
                        loader.diagnostics.push(Diagnostic::error(
                            "HUE-F011",
                            format!(
                                "invalid reviewed C contract for '{}': {message}",
                                declaration.name
                            ),
                            origin,
                        ));
                        continue;
                    }
                }
            }
            register(
                loader,
                module,
                import,
                file,
                &declaration,
                &opaque_tags,
                renamed_binding(&declaration.name),
                &mut shared,
            );
        }
    }
    for name in cli.contracts.keys() {
        if !contract_hits.contains_key(name) {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-F011",
                format!("reviewed C contract '{name}' does not match a generated function"),
                Span::default(),
            ));
        }
    }
}

/// Attach only the reviewed foreign effects clause to a declaration emitted by
/// bindgen.  The generated parameter and result list stays byte-for-byte
/// intact.  A leading `@` selects Hue's may-allocate FFI interface.  Without
/// it the declaration uses the allocation-free interface.
fn decorate_generated_function(source: &str, contract: &str) -> Result<String, String> {
    let source = source
        .strip_prefix("pub ffi @fn ")
        .ok_or("generated declaration has an unexpected FFI shape")?;
    let source = source
        .trim()
        .strip_suffix(';')
        .map(str::trim_end)
        .ok_or("generated declaration has no terminating semicolon")?;
    let contract = contract.trim();
    let (marker, clauses) = if let Some(rest) = contract.strip_prefix('@') {
        if rest.is_empty() || !rest.chars().next().is_some_and(char::is_whitespace) {
            return Err("`@` must be followed by whitespace before the effects clause".into());
        }
        ("@fn", rest.trim_start())
    } else {
        ("fn", contract)
    };
    if !clauses.starts_with("effects:") {
        return Err("expected `effects: [...]` (optionally prefixed by `@`)".into());
    }
    if clauses.contains([';', '{', '}', '\0']) {
        return Err("contract may contain only one effects clause".into());
    }
    let list = clauses["effects:".len()..].trim();
    if !list.starts_with('[') || !list.ends_with(']') {
        return Err("effects contract must use a single bracketed list".into());
    }
    if list[1..list.len() - 1].contains('[') || list[1..list.len() - 1].contains(']') {
        return Err("nested effects lists are unsupported".into());
    }
    Ok(format!("pub trusted ffi {marker} {source} {clauses};\n"))
}

fn names_ffi_symbol(function: &syntax::Function, name: &str) -> bool {
    function.ffi.as_ref().is_some_and(|interface| {
        (function.foreign.is_some() || interface.export)
            && interface.symbol.as_deref().unwrap_or(&function.name) == name
    })
}

fn register(
    loader: &mut Loader<'_>,
    module: usize,
    import: Span,
    file: usize,
    declaration: &bindgen::Binding,
    opaque_tags: &BTreeMap<&str, bool>,
    renamed: Option<Binding>,
    shared: &mut BTreeMap<(usize, String), Target>,
) {
    let name = &declaration.name;
    let origin = source_span(
        loader,
        file,
        declaration.line,
        declaration.column as usize,
        name,
    );
    let prior = if matches!(declaration.kind, BindingKind::Function) {
        renamed.or_else(|| loader.project.modules[module].names.get(name).copied())
    } else {
        loader.project.modules[module].names.get(name).copied()
    };
    let key = (file, name.clone());
    let registration = if let Some(binding) = prior {
        match (&declaration.kind, binding.symbol) {
            (BindingKind::Function, Symbol::Definition(Target::Function(id)))
                if names_ffi_symbol(&loader.project.functions[id].function, name) =>
            {
                let Some(ItemKind::Function(signature)) =
                    item(loader, declaration, file, import, origin)
                else {
                    return;
                };
                loader
                    .project
                    .c_header_functions
                    .entry(id)
                    .or_default()
                    .push(HeaderFunction {
                        declaration: signature,
                        origin,
                    });
                Some(("function", loader.project.is_generated_c_function(id)))
            }
            (BindingKind::Record, Symbol::Definition(Target::Record(id))) => {
                let Some(ItemKind::Struct(record)) =
                    item(loader, declaration, file, import, origin)
                else {
                    return;
                };
                loader
                    .project
                    .c_header_records
                    .entry(id)
                    .or_default()
                    .push(HeaderRecord {
                        declaration: record,
                        origin,
                    });
                shared.entry(key).or_insert(Target::Record(id));
                Some(("record", false))
            }
            (BindingKind::OpaqueRecord { tag, .. }, Symbol::Definition(Target::CAlias(id)))
                if matches!(&loader.project.c_aliases[id].1, syntax::Type {
                kind: syntax::TypeKind::COpaque { tag: prior, .. }, span,
            } if prior == tag && span.file == file) =>
            {
                shared.entry(key).or_insert(Target::CAlias(id));
                Some(("opaque_record", true))
            }
            _ => {
                let mut error = Diagnostic::error(
                    "HUE-F009",
                    format!("C binding '{name}' conflicts with another declaration in this module"),
                    origin,
                );
                error.related.push(Related {
                    span: binding.span,
                    message: "Other declaration here".into(),
                });
                loader.diagnostics.push(error);
                None
            }
        }
    } else if let Some(&target) = shared.get(&key) {
        loader.project.modules[module].names.insert(
            name.clone(),
            Binding {
                symbol: Symbol::Definition(target),
                visibility: syntax::Visibility::Private,
                span: origin,
            },
        );
        Some((kind(&declaration.kind), true))
    } else {
        let target = match &declaration.kind {
            BindingKind::Constant { value, ty } => {
                let Some(ty) = int_type(ty) else {
                    return;
                };
                let id = loader.project.c_constants.len();
                loader.project.c_constants.push((module, ty, *value));
                Target::CConstant(id)
            }
            BindingKind::TypeAlias | BindingKind::OpaqueRecord { .. } => {
                let opaque_tag = match &declaration.kind {
                    BindingKind::OpaqueRecord { tag, is_union } => Some((tag.as_str(), *is_union)),
                    _ => opaque_tags
                        .get_key_value(declaration.source.as_str())
                        .map(|(&tag, &union)| (tag, union)),
                };
                let ty = if let Some((tag, is_union)) = opaque_tag {
                    syntax::Type {
                        kind: syntax::TypeKind::COpaque {
                            tag: tag.into(),
                            is_union,
                            header: loader.sources.files[file].path.clone().into(),
                        },
                        span: origin,
                    }
                } else {
                    let id = virtual_source(loader, declaration, file, import, origin);
                    let (ty, errors) = syntax::parse_type(id, &declaration.source);
                    loader.diagnostics.extend(errors);
                    let Some(ty) = ty else {
                        return;
                    };
                    ty
                };
                let id = loader.project.c_aliases.len();
                loader.project.c_aliases.push((module, ty));
                Target::CAlias(id)
            }
            BindingKind::Record | BindingKind::Function => {
                let Some(kind) = item(loader, declaration, file, import, origin) else {
                    return;
                };
                loader.discover(
                    module,
                    syntax::Module {
                        items: vec![syntax::Item {
                            visibility: syntax::Visibility::Private,
                            kind,
                            span: origin,
                        }],
                    },
                );
                let Some(Binding {
                    symbol: Symbol::Definition(target),
                    ..
                }) = loader.project.modules[module].names.get(name)
                else {
                    return;
                };
                if let Target::Function(id) = *target {
                    loader.project.c_generated_functions.insert(id);
                }
                *target
            }
        };
        loader.project.modules[module]
            .names
            .entry(name.clone())
            .or_insert(Binding {
                symbol: Symbol::Definition(target),
                visibility: syntax::Visibility::Private,
                span: origin,
            });
        shared.insert(key, target);
        Some((kind(&declaration.kind), true))
    };
    if let Some((kind, generated)) = registration {
        loader.project.c_bindings.push(HeaderBinding {
            module,
            name: name.clone(),
            kind,
            declaration: declaration.source.clone(),
            origin,
            import,
            generated,
        });
    }
}

fn kind(binding: &BindingKind) -> &'static str {
    match binding {
        BindingKind::Record => "record",
        BindingKind::OpaqueRecord { .. } => "opaque_record",
        BindingKind::Function => "function",
        BindingKind::TypeAlias => "type_alias",
        BindingKind::Constant { .. } => "constant",
    }
}

fn item(
    loader: &mut Loader<'_>,
    binding: &bindgen::Binding,
    file: usize,
    import: Span,
    origin: Span,
) -> Option<ItemKind> {
    let id = virtual_source(loader, binding, file, import, origin);
    let (tokens, mut errors) = syntax::lex(id, &binding.source);
    let (mut parsed, parse_errors) = syntax::parse_tokens(&tokens, &binding.source);
    errors.extend(parse_errors);
    loader.diagnostics.extend(errors);
    parsed.items.pop().map(|item| item.kind)
}

fn virtual_source(
    loader: &mut Loader<'_>,
    binding: &bindgen::Binding,
    file: usize,
    import: Span,
    origin: Span,
) -> usize {
    let path = PathBuf::from(format!(
        "{}<binding:{}>",
        loader.sources.files[file].path.display(),
        binding.name
    ));
    loader.sources.add_expansion(
        path,
        binding.source.clone(),
        ExpansionTrace {
            name: format!("C binding {}", binding.name),
            invocation: import,
            definition: origin,
            input: None,
            token_origins: vec![ExpansionToken {
                start: 0,
                end: binding.source.len(),
                source: origin,
                from_definition: true,
            }],
        },
    )
}

fn int_type(name: &str) -> Option<Int> {
    let (prefix, bits) = name.split_at_checked(1)?;
    let signed = match prefix {
        "i" => true,
        "u" => false,
        _ => return None,
    };
    let bits = bits.parse().ok()?;
    matches!(bits, 8 | 16 | 32 | 64).then_some(Int { signed, bits })
}

fn source_span(loader: &Loader<'_>, file: usize, line: usize, column: usize, name: &str) -> Span {
    let text = &loader.sources.files[file].text;
    let start = line_offset(text, line, column);
    let mut end = (start + name.len()).min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    Span::new(file, start, end)
}

fn line_offset(text: &str, line: usize, column: usize) -> usize {
    let start = if line <= 1 {
        0
    } else {
        text.match_indices('\n')
            .nth(line - 2)
            .map_or(text.len(), |(offset, _)| offset + 1)
    };
    let mut offset = start
        .saturating_add(column.saturating_sub(1))
        .min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    offset
}

fn clang_error_span(text: &str, file: usize, header: &Path, message: &str) -> Option<Span> {
    let basename = header.file_name()?.to_str()?;
    for line in message.lines() {
        let Some((location, _)) = line.split_once(": error:") else {
            continue;
        };
        let Some((location, column)) = location.rsplit_once(':') else {
            continue;
        };
        let Some((path, line)) = location.rsplit_once(':') else {
            continue;
        };
        if !path.ends_with(basename) {
            continue;
        }
        let offset = line_offset(text, line.parse().ok()?, column.parse().ok()?);
        return Some(Span::new(file, offset, offset));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn generated(source: &str) -> String {
        decorate_generated_function(source, "effects: []").unwrap()
    }

    #[test]
    fn generated_contract_keeps_signature_and_adds_trusted_effects() {
        let source = generated("pub ffi @fn vendor_call(callback: fn(i32) -> i32) -> i32;\n");
        assert_eq!(
            source,
            "pub trusted ffi fn vendor_call(callback: fn(i32) -> i32) -> i32 effects: [];\n"
        );
    }

    #[test]
    fn allocating_contract_keeps_may_allocate_interface() {
        let source = decorate_generated_function(
            "pub ffi @fn create(value: i32) -> ^mut () ;\n",
            "@ effects: [Alloc, Acquire(close)]",
        )
        .unwrap();
        assert!(source.starts_with("pub trusted ffi @fn create(value: i32) -> ^mut ()"));
        assert!(source.contains("effects: [Alloc, Acquire(close)];"));
    }

    #[test]
    fn contract_cannot_inject_a_new_declaration() {
        let error = decorate_generated_function(
            "pub ffi @fn call(value: i32);\n",
            "effects: []; fn injected()",
        )
        .unwrap_err();
        assert!(error.contains("only one effects clause"), "{error}");
    }

    #[test]
    fn contract_requires_a_reviewed_effects_clause() {
        let error =
            decorate_generated_function("pub ffi @fn call(value: i32);\n", "scalar").unwrap_err();
        assert!(error.contains("effects"), "{error}");
    }
}
