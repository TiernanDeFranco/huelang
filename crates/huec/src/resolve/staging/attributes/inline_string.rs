//! Specialize the std inline storage algorithm to the declared byte extent.
//! Generated Hue goes through normal privacy, type, bounds and lifetime checks.
use super::{
    Diagnostic, Expansion, Loader, Span, TokenKind, TokenTree, TypeKind, Visibility,
    empty_expansion, error, syntax,
};
use std::fmt::Write;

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
            "use #inline_string[constructor_name]",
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
    if !(1..=4096).contains(n) {
        return Err(Box::new(error(
            bytes.span,
            "#inline_string supports 1 to 4096 bytes",
        )));
    }
    let access = match record.visibility {
        Visibility::Export => "export ",
        Visibility::Package => "pkg ",
        Visibility::Private => "",
    };
    let name = &decl.name;
    let zeroes = "0,".repeat(*n);
    let mut out = empty_expansion();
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
{access}fn {ctor}(input: &[u8]) -> Option<self::{name}> {{
    let used = input.len();
    if used > {n} {{ return None; }}
    if input.to_string() == None {{ return None; }}
    let mut bytes: [u8; {n}] = [{zeroes}];
    self::{ctor}__copy(bytes[0..used], input);
    self::{name} {{ bytes: bytes, used: used }}
}}
{access}fn {ctor}_from(input: string) -> Option<self::{name}> {{
    self::{ctor}(input.bytes())
}}
"#
    )
    .unwrap();
    Ok((out, record.span))
}
