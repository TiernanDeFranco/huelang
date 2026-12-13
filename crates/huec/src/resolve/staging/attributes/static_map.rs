use std::{collections::HashMap, fmt::Write};

use super::{
    Diagnostic, E, Expansion, Loader, Origin, Related, Span, Target, UnOp, Visibility,
    empty_expansion, error as attribute_error, syntax,
};

fn error(span: Span, message: &str) -> Box<Diagnostic> {
    Box::new(attribute_error(span, message))
}

const MAX_ENTRIES: usize = 32;
const MAX_KEY_BYTES: usize = 32;

pub(super) fn generate(
    loader: &Loader<'_>,
    attr: &syntax::Attribute,
    record: Option<usize>,
    module: usize,
) -> Result<(Expansion, Span), Box<Diagnostic>> {
    let Some(record) = record.map(|id| &loader.project.records[id]) else {
        return Err(error(attr.span, "#static_map must be attached to a record"));
    };
    let decl = &record.declaration;
    if !decl.generics.is_empty()
        || decl.capacity_param.is_some()
        || decl.c_layout
        || decl.fields.is_empty()
    {
        return Err(error(
            record.span,
            "#static_map requires a nonempty concrete Hue record without C layout",
        ));
    }
    let source = &loader.sources.files[attr.span.file].text;
    let args = attr.arguments.as_deref().unwrap_or_default();
    let (Some(first), Some(last)) = (args.first(), args.last()) else {
        return Err(error(
            attr.span,
            "use #static_map[ValueType, (\"key\", value), ...]",
        ));
    };
    let (parsed, diagnostics) = syntax::parse_call_arguments_range(
        attr.span.file,
        source,
        first.span().start,
        last.span().end,
    );
    let Some((head, entries)) = parsed
        .as_deref()
        .and_then(|v| v.split_first())
        .filter(|_| diagnostics.is_empty())
    else {
        return Err(error(
            attr.span,
            "use #static_map[ValueType, (\"key\", value), ...]",
        ));
    };
    let E::Path(ty) = &head.kind else {
        return Err(error(
            head.span,
            "#static_map requires a scalar or unit enum value type",
        ));
    };
    let is_scalar = matches!(ty.as_slice(), [ty] if matches!(ty.as_str(),
        "bool" | "char" | "i8" | "u8" | "i16" | "u16" | "i32" | "u32" | "i64" | "u64" | "usize" | "isize" | "f32" | "f64"));
    let unit_enum = if let Ok((Target::Record(id), _)) = loader.project.lookup(module, ty) {
        (loader.project.records[id].declaration.generics.is_empty()
            && loader.project.enums.get(&id).is_some_and(|variants| {
                !variants.is_empty() && variants.iter().all(|v| v.fields.is_empty())
            }))
        .then_some(id)
    } else {
        None
    };
    if !is_scalar && unit_enum.is_none() {
        return Err(error(
            head.span,
            "#static_map requires a scalar or unit enum value type",
        ));
    }
    if entries.len() > MAX_ENTRIES {
        return Err(error(attr.span, "#static_map supports at most 32 entries"));
    }
    let visibility = match record.visibility {
        Visibility::Private => "",
        Visibility::Package => "pkg ",
        Visibility::Export => "export ",
    };
    let mut seen = HashMap::new();
    let mut out = empty_expansion();
    let ty = ty.join("::");
    writeln!(out.text, "impl self::{} {{", decl.name).unwrap();
    writeln!(
        out.text,
        "{visibility}fn key_count(&self) -> usize {{ {} }}",
        entries.len()
    )
    .unwrap();
    writeln!(
        out.text,
        "{visibility}fn get(&self, key: &[u8]) -> Option<{ty}> {{"
    )
    .unwrap();
    for entry in entries {
        let E::Tuple(pair) = &entry.kind else {
            return Err(error(
                entry.span,
                "#static_map entries must be (\"key\", value) pairs",
            ));
        };
        let [key, value] = pair.as_slice() else {
            return Err(error(
                entry.span,
                "#static_map entries must be (\"key\", value) pairs",
            ));
        };
        let E::Text(text) = &key.kind else {
            return Err(error(key.span, "#static_map keys must be string literals"));
        };
        if text.len() > MAX_KEY_BYTES {
            return Err(error(
                key.span,
                "#static_map keys may be at most 32 UTF-8 bytes",
            ));
        }
        if let Some(first) = seen.insert(text, key.span) {
            let mut diag = error(key.span, "duplicate #static_map key");
            diag.related.push(Related {
                span: first,
                message: "first declaration of this key".into(),
            });
            return Err(diag);
        }
        let scalar_literal = matches!(
            value.kind,
            E::Int(_) | E::Float { .. } | E::Bool(_) | E::Char(_)
        ) || matches!(&value.kind, E::Unary(UnOp::Neg, inner) if matches!(inner.kind, E::Int(_) | E::Float { .. }));
        let valid = if let Some(id) = unit_enum {
            matches!(&value.kind, E::Path(path) if matches!(loader.project.lookup(module, path), Ok((Target::Variant(owner, _), _)) if owner == id))
        } else {
            scalar_literal
        };
        if !valid {
            return Err(error(
                value.span,
                "#static_map values must be scalar literals or unit variants of the declared enum",
            ));
        }
        // The emitted Hue source remains ordinary checked code. A length
        // test dominates every indexed byte read; a hit matches every byte.
        write!(out.text, "if key.len() == {}", text.len()).unwrap();
        for (index, byte) in text.bytes().enumerate() {
            write!(out.text, " && key[{index}] == {byte}").unwrap();
        }
        write!(out.text, " {{ let value: {ty} = ").unwrap();
        let start = out.text.len();
        out.text.push_str(&source[value.span.start..value.span.end]);
        out.origins.push(Origin {
            start,
            end: out.text.len(),
            source: value.span,
            from_definition: false,
        });
        writeln!(out.text, "; return Option::Some(value); }}").unwrap();
    }
    out.text.push_str("None\n}\n}\n");
    Ok((out, record.span))
}
