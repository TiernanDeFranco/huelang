use super::{Binding, Loader, Symbol, Target};
use crate::{
    diag::{Diagnostic, ExpansionToken, ExpansionTrace, Related, Span},
    ffi::bindgen::{self, BindingKind, HeaderOptions},
    ir::Int,
    syntax::{self, ItemKind},
};
use std::{
    collections::{BTreeMap, BTreeSet},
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
    if imports.is_empty() {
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
    };
    // A physical header is parsed once with the effective project configuration.
    let mut parsed = BTreeMap::new();
    let mut shared = BTreeMap::new();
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
                bindgen::generate_import(
                    &ast,
                    &path,
                    &loader.sources.files[file].text,
                    loader.project.c_abi,
                )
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
                if let BindingKind::OpaqueRecord { tag } = &declaration.kind {
                    Some(tag.as_str())
                } else {
                    None
                }
            })
            .collect();
        for declaration in &generated.declarations {
            register(
                loader,
                module,
                import,
                file,
                declaration,
                &opaque_tags,
                renamed_binding(&declaration.name),
                &mut shared,
            );
        }
    }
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
    opaque_tags: &BTreeSet<&str>,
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
            (BindingKind::OpaqueRecord { tag }, Symbol::Definition(Target::CAlias(id)))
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
                    BindingKind::OpaqueRecord { tag } => Some(tag.as_str()),
                    _ => opaque_tags.get(declaration.source.as_str()).copied(),
                };
                let ty = if let Some(tag) = opaque_tag {
                    syntax::Type {
                        kind: syntax::TypeKind::COpaque {
                            tag: tag.into(),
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
