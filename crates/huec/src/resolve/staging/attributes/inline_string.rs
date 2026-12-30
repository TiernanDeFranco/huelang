//! Specialize the std inline storage algorithm to the declared byte extent.
//! Generated Hue goes through normal privacy, type, bounds and lifetime checks.
use super::{
    Diagnostic, Expansion, GeneratedItem, Loader, MAX_INVOCATIONS, Span, StandardItem, Target,
    TokenKind, TokenTree, TypeKind, Visibility, empty_expansion, error, generated_source_bytes,
    install, syntax,
};
use crate::resolve::inline_string::{CAPACITIES, Instance, record_name};
use std::{collections::BTreeMap, fmt::Write};

pub(in crate::resolve) fn specialize_inline_strings(loader: &mut Loader<'_>) {
    if loader.capacity_uses.is_empty() || !loader.diagnostics.is_empty() {
        return;
    }
    let mut pending = BTreeMap::new();
    for (caller, site) in std::mem::take(&mut loader.capacity_uses) {
        if let [capacity] = site.values.as_slice()
            && CAPACITIES.contains(capacity)
            && !loader.project.inline_strings.contains_key(capacity)
            && let Ok((Target::Standard(StandardItem::InlineString, owner), _)) =
                loader.project.lookup(caller, &site.path)
        {
            pending.entry(*capacity).or_insert((owner, site.span));
        }
    }
    if pending.is_empty() {
        return;
    }
    let mut bytes = generated_source_bytes(&loader.project.expansions, loader.sources);
    for (capacity, (module, invocation)) in pending {
        if loader.project.expansions.len() >= MAX_INVOCATIONS {
            loader.diagnostics.push(Diagnostic::error(
                "HUE-X006",
                "too many generated declarations",
                invocation,
            ));
            break;
        }
        let definition = loader
            .project
            .standard_records
            .iter()
            .find(|entry| entry.module == module && entry.declaration.name == "InlineString")
            .expect("registered InlineString template")
            .span;
        let name = record_name(capacity);
        let ctor = format!("hue_inline_string_{capacity}_bytes");
        let mut out = empty_expansion();
        writeln!(
            out.text,
            "pub struct {name} {{ bytes: [u8; {capacity}], used: usize }}"
        )
        .unwrap();
        write_implementation(&mut out, &name, capacity, &ctor, "pub ");
        install(
            loader,
            module,
            None,
            invocation,
            definition,
            format!("InlineString<{capacity}>"),
            &out,
            GeneratedItem::InlineStringSpecialization,
            &mut bytes,
        );

        let project = &mut loader.project;
        let (Ok(record), Ok(from_bytes), Ok(from)) = (
            project.lookup_record(module, &["self".into(), name]),
            project.lookup_function(module, &["self".into(), ctor.clone()]),
            project.lookup_function(module, &["self".into(), format!("{ctor}_from")]),
        ) else {
            continue; // Installation reported its parse, budget or binding error.
        };
        project.inline_strings.insert(
            capacity,
            Instance {
                record,
                from_bytes,
                from,
            },
        );
    }
}

pub(super) fn generate(
    loader: &Loader<'_>,
    attr: &syntax::Attribute,
    record: Option<usize>,
) -> Result<(Expansion, Span), Box<Diagnostic>> {
    let Some(record) = record.map(|id| &loader.project.records[id]) else {
        return Err(Box::new(error(
            attr.span,
            "#inline_string must be attached to a record",
        )));
    };
    let [
        TokenTree::Token {
            kind: TokenKind::Ident,
            text: ctor,
            ..
        },
    ] = attr.arguments.as_deref().unwrap_or_default()
    else {
        return Err(Box::new(error(
            attr.span,
            "use #[inline_string(constructor_name)]",
        )));
    };
    let decl = &record.declaration;
    let shape_error = || {
        Box::new(error(
            record.span,
            "#inline_string requires private fields bytes: [u8; N], used: usize on a concrete Hue record",
        ))
    };
    let [bytes, used] = decl.fields.as_slice() else {
        return Err(shape_error());
    };
    let TypeKind::InlineArray(item, n) = &bytes.ty.kind else {
        return Err(shape_error());
    };
    if decl.c_layout
        || decl.capacity_param.is_some()
        || !decl.generics.is_empty()
        || bytes.name != "bytes"
        || used.name != "used"
        || !bytes.visibility.is_private()
        || !used.visibility.is_private()
        || !matches!(&item.kind, TypeKind::Named(path) if path.as_slice() == ["u8"])
        || !matches!(&used.ty.kind, TypeKind::Named(path) if path.as_slice() == ["usize"])
    {
        return Err(shape_error());
    }
    // Bound emitted literal size before creating the zero initializer.
    if !CAPACITIES.contains(n) {
        return Err(Box::new(error(
            bytes.span,
            "#inline_string supports 1 to 4096 bytes",
        )));
    }
    let access = match record.visibility {
        Visibility::Export => "pub ",
        Visibility::Package => "pkg ",
        Visibility::Private => "",
    };
    let name = &decl.name;
    let mut out = empty_expansion();
    write_implementation(&mut out, name, *n, ctor, access);
    Ok((out, record.span))
}

fn write_implementation(out: &mut Expansion, name: &str, n: usize, ctor: &str, access: &str) {
    let zeroes = "0,".repeat(n);
    write!(
        out.text,
        r#"impl self::{name} {{
    {access}fn capacity(&self) -> usize {{ {n} }}
    {access}fn byte_len(&self) -> usize {{ self.used }}
    {access}fn is_empty(&self) -> bool {{ self.used == 0 }}
    {access}fn byte_at(&self, index: usize) -> Option<u8> {{
        if index >= self.used || index >= {n} {{ return None; }}
        self.bytes[index]
    }}

    {access}fn as_bytes(&self) -> &[u8] {{
        let used = self.used;
        if used > {n} {{ return self.bytes[0..0]; }}
        self.bytes[0..used]
    }}
    {access}fn as_string(&self) -> string {{
        let used = self.used;
        if used > {n} {{ return ""; }}
        let bytes: &[u8] = self.bytes[0..used];
        bytes.to_string() ?? ""
    }}
}}
fn {ctor}__copy(dst: &mut [u8], src: &[u8])
    req: [dst.len() <= src.len(), Disjoint(dst, dst.len(), src, src.len())]
{{
    let mut i: usize = 0;
    while i < dst.len() {{
        dst[i] = src[i];
        i += 1;
    }}
}}
fn {ctor}__copy_record(input: &[u8]) -> Option<self::{name}> {{
    let used = input.len();
    if used > {n} {{ return None; }}
    let mut bytes: [u8; {n}] = [{zeroes}];
    self::{ctor}__copy(bytes[0..used], input);
    self::{name} {{ bytes: bytes, used: used }}
}}
{access}fn {ctor}(input: &[u8]) -> Option<self::{name}> {{
    if input.len() > {n} {{ return None; }}
    if input.to_string() == None {{ return None; }}
    self::{ctor}__copy_record(input)
}}
{access}fn {ctor}_from(input: string) -> Option<self::{name}> {{
    self::{ctor}__copy_record(input.bytes())
}}
"#
    )
    .unwrap();
}
