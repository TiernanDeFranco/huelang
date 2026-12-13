use super::{Expansion, Origin, Span};
use std::fmt::Write;

pub(super) fn emit(
    out: &mut Expansion,
    visibility: &str,
    ty: &str,
    source: &str,
    entries: &[(&str, Span, Span)],
) {
    let map = format!("std::collections::HashMap<{ty}>");
    writeln!(
        out.text,
        "{visibility}@fn to_hash_map(&self) -> Option<{map}> {{"
    )
    .unwrap();
    writeln!(
        out.text,
        "let mut map: {map} = std::collections::HashMap::new();"
    )
    .unwrap();

    for &(_, key, value) in entries {
        out.text.push_str("if !map.try_insert@(");
        mapped_expr(out, source, key);
        out.text.push_str(", ");
        mapped_expr(out, source, value);
        out.text.push_str(") { return None; }\n");
    }

    out.text.push_str("map\n}\n");
}

fn mapped_expr(out: &mut Expansion, text: &str, span: Span) {
    let start = out.text.len();
    out.text.push_str(&text[span.start..span.end]);
    out.origins.push(Origin {
        start,
        end: out.text.len(),
        source: span,
        from_definition: false,
    });
}
