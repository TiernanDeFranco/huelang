mod conversion;

use std::{
    collections::{BTreeMap, HashMap},
    fmt::Write,
};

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
            "use #[static_map(ValueType, (\"key\", value), ...)]",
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
            "use #[static_map(ValueType, (\"key\", value), ...)]",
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
        Visibility::Export => "pub ",
    };
    let mut seen = HashMap::new();
    let mut pairs = Vec::new();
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
        "{visibility}fn get_bytes(&self, key: &[u8]) -> Option<{ty}> {{"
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
        pairs.push((text.as_str(), key.span, value.span));
    }
    // Group by byte length first. Each case proves all of its accesses.
    let mut groups = BTreeMap::<usize, Vec<Entry>>::new();
    for &entry in &pairs {
        groups.entry(entry.0.len()).or_default().push(entry);
    }
    for (len, group) in groups {
        writeln!(out.text, "if key.len() == {len} {{").unwrap();
        if let Some(plan) = perfect_hash(&group) {
            emit_plan(&mut out, &ty, source, &plan);
        } else {
            for entry in group {
                emit_entry(&mut out, &ty, source, entry);
            }
        }
        out.text.push_str("}\n");
    }
    out.text.push_str("None\n}\n");
    writeln!(
        out.text,
        "{visibility}fn get(&self, key: string) -> Option<{ty}> {{ self.get_bytes(key.bytes()) }}"
    )
    .unwrap();
    if loader.project.target == crate::resolve::TargetKind::Hosted
        || loader.project.slot_provider().is_some()
    {
        conversion::emit(&mut out, visibility, &ty, source, &pairs);
    }
    out.text.push_str("}\n");
    Ok((out, record.span))
}

type Entry<'a> = (&'a str, Span, Span);

struct Plan<'a> {
    offsets: Vec<usize>,
    factor: usize,
    modulus: usize,
    slots: Vec<(usize, Entry<'a>)>,
}

fn perfect_hash<'a>(entries: &[Entry<'a>]) -> Option<Plan<'a>> {
    if entries.len() < 4 {
        return None;
    }
    search_hash(entries)
}

fn search_hash<'a>(entries: &[Entry<'a>]) -> Option<Plan<'a>> {
    // A bit per position where two keys differ. Pick the offset that
    // separates most remaining pairs, breaking ties by lowest offset.
    let mut differences = Vec::new();
    for (i, a) in entries.iter().enumerate() {
        for b in &entries[..i] {
            differences.push(
                a.0.bytes()
                    .zip(b.0.bytes())
                    .enumerate()
                    .fold(0u32, |mask, (i, (x, y))| mask | (u32::from(x != y) << i)),
            );
        }
    }
    let mut offsets = Vec::new();
    while !differences.is_empty() {
        let offset = (0..entries[0].0.len()).rev().max_by_key(|i| {
            differences
                .iter()
                .filter(|mask| **mask & (1 << i) != 0)
                .count()
        })?;
        let bit = 1 << offset;
        if !differences.iter().any(|mask| mask & bit != 0) {
            return None;
        }
        offsets.push(offset);
        differences.retain(|mask| mask & bit == 0);
    }
    // No runtime slot array. Larger moduli cost only an immediate operand.
    // The largest intermediate (4092 * 65 + 255) fits every Hue usize.
    for modulus in [257, 1021, 4093] {
        for factor in (3..=65).step_by(2) {
            let mut slots = entries
                .iter()
                .map(|&entry| {
                    let hash = offsets.iter().fold(0, |h, &i| {
                        (h * factor + usize::from(entry.0.as_bytes()[i])) % modulus
                    });
                    (hash, entry)
                })
                .collect::<Vec<_>>();
            slots.sort_unstable_by_key(|e| e.0);
            if slots.windows(2).all(|pair| pair[0].0 != pair[1].0) {
                return Some(Plan {
                    offsets,
                    factor,
                    modulus,
                    slots,
                });
            }
        }
    }
    None
}

fn emit_plan(out: &mut Expansion, ty: &str, source: &str, plan: &Plan<'_>) {
    writeln!(out.text, "let mut slot: usize = 0;").unwrap();
    for offset in &plan.offsets {
        writeln!(
            out.text,
            "slot = (slot * {} + usize(key[{offset}])) % {};",
            plan.factor, plan.modulus
        )
        .unwrap();
    }
    emit_tree(out, ty, source, &plan.slots);
}

fn emit_tree(out: &mut Expansion, ty: &str, source: &str, slots: &[(usize, Entry<'_>)]) {
    if let [(_, entry)] = slots {
        // Nonmembers may reach any leaf. Recheck every byte even on a hash hit.
        emit_entry(out, ty, source, *entry);
        return;
    }
    let (left, right) = slots.split_at(slots.len() / 2);
    writeln!(out.text, "if slot < {} {{", right[0].0).unwrap();
    emit_tree(out, ty, source, left);
    out.text.push_str("} else {\n");
    emit_tree(out, ty, source, right);
    out.text.push_str("}\n");
}

fn emit_entry(out: &mut Expansion, ty: &str, source: &str, (text, _, value): Entry<'_>) {
    if !text.is_empty() {
        out.text.push_str("if ");
        for (index, byte) in text.bytes().enumerate() {
            if index != 0 {
                out.text.push_str(" && ");
            }
            write!(out.text, "key[{index}] == {byte}").unwrap();
        }
        out.text.push_str(" { ");
    }
    write!(out.text, "let value: {ty} = ").unwrap();
    let start = out.text.len();
    out.text.push_str(&source[value.start..value.end]);
    out.origins.push(Origin {
        start,
        end: out.text.len(),
        source: value,
        from_definition: false,
    });
    out.text.push_str("; return Option::Some(value);\n");
    if !text.is_empty() {
        out.text.push_str("}\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn static_map_dispatch_cost() {
        // Compare bodies for the same input, excluding the common length guard.
        // Size is generated Hue bytes. Candidate count is for a full miss.
        let span = Span::new(0, 0, 1);
        for n in [2, 3, 4, 8, 16, 32] {
            let names: Vec<_> = (0..n).map(|i| format!("key{i:02}")).collect();
            let group: Vec<_> = names
                .iter()
                .map(|name| (name.as_str(), span, span))
                .collect();
            let mut linear = empty_expansion();
            for &entry in &group {
                emit_entry(&mut linear, "u8", "0", entry);
            }
            let plan = search_hash(&group).unwrap();
            assert_eq!(plan.slots.len(), n);
            assert!(plan.slots.windows(2).all(|p| p[0].0 < p[1].0));
            let mut hashed = empty_expansion();
            emit_plan(&mut hashed, "u8", "0", &plan);
            println!(
                "{n} keys: linear {} B, {n} candidates; hash {} B, {} byte probes, 1 candidate",
                linear.text.len(),
                hashed.text.len(),
                plan.offsets.len()
            );
            match perfect_hash(&group) {
                None => {
                    assert!(n < 4);
                    assert!(linear.text.len() < hashed.text.len());
                }
                Some(selected) => {
                    assert!(n >= 4);
                    let mut repeated = empty_expansion();
                    emit_plan(&mut repeated, "u8", "0", &selected);
                    assert_eq!(hashed.text, repeated.text);
                }
            }
        }
    }
}
