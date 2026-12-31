//! Map value declarations to std::math records. Resource handles form the
//! prefix in both variants, followed by naturally aligned WGSL values.
use super::{
    ShaderError, draw,
    text::{Edit, Source, lex},
};
use std::fmt::Write;

#[derive(Default)]
pub(super) struct Layout {
    pub fields: String,
    pub words: Vec<String>,
    // Exact composed identifiers in generated value_N member order. Not part of the ABI hash.
    pub value_names: Vec<String>,
}

pub(super) fn lower(source: Source) -> Result<(draw::Lowered, Layout), ShaderError> {
    let tokens = lex(&source)?;
    let mut values = Vec::new();
    let mut edits = Vec::new();
    for (i, pair) in tokens.windows(2).enumerate() {
        if pair[0].text != "@" || pair[1].text != "draw" {
            continue;
        }
        let Some([var, name, colon, ty, ..]) = tokens.get(i + 2..) else {
            continue;
        };
        if var.text != "var" || colon.text != ":" {
            continue;
        }
        let Some(end) = tokens[i + 5..].iter().position(|t| t.text == ";") else {
            continue;
        };
        let ty_text: String = tokens[i + 5..i + 5 + end].iter().map(|t| t.text).collect();
        let (hue, wgsl, columns, rows) = match ty_text.as_str() {
            "u32" => ("u32", "u32", 1, 1),
            "f32" => ("f32", "f32", 1, 1),
            "vec2f" | "vec2<f32>" => ("Vec2", "vec2f", 1, 2),
            "vec3f" | "vec3<f32>" => ("Vec3", "vec3f", 1, 3),
            "vec4f" | "vec4<f32>" => ("Vec4", "vec4f", 1, 4),
            "mat3x3f" | "mat3x3<f32>" => ("Mat3", "mat3x3f", 3, 3),
            "mat4x4f" | "mat4x4<f32>" => ("Mat4", "mat4x4f", 4, 4),
            _ => continue,
        };
        if values.len() == 32 {
            return Err(source.error(ty.start, "draw payload exceeds 128 bytes"));
        }
        let index = values.len();
        let range = pair[0].start..tokens[i + 5 + end].end;
        values.push((name.text, hue, wgsl, columns, rows, ty.start));
        for (at, token) in tokens.iter().enumerate() {
            if token.text == name.text
                && !range.contains(&token.start)
                && (at == 0 || tokens[at - 1].text != ".")
            {
                edits.push(Edit {
                    range: token.start..token.end,
                    text: format!("_huesl_push.value_{index}"),
                });
            }
        }
        edits.push(Edit {
            range,
            text: String::new(),
        });
    }
    if values.is_empty() {
        return Ok((draw::lower(source)?, Layout::default()));
    }
    let mut declarations = String::new();
    for (index, (_, _, wgsl, ..)) in values.iter().enumerate() {
        writeln!(declarations, "    value_{index}: {wgsl},").unwrap();
    }
    let lowered = draw::lower_fields(source.edit(edits), &declarations)?;
    let count = lowered.bindings.len();
    let mut result = Layout::default();
    result.value_names = values.iter().map(|(name, ..)| (*name).to_owned()).collect();
    let mut cursor = count;
    let mut align = 1;
    for (id, hue, _, cols, rows, offset) in values {
        let name = draw::public_resource_name(id);
        let row_align = if rows == 3 { 4 } else { rows };
        align = align.max(row_align);
        cursor = cursor.next_multiple_of(row_align);
        if cursor + cols * row_align > 32 {
            return Err(source.error(offset, "draw payload exceeds 128 bytes"));
        }
        result.words.resize(cursor - count, "0".into());
        writeln!(result.fields, "    pub {name}: {hue},").unwrap();
        for c in 0..cols {
            for r in 0..rows {
                let mut value = format!("draw.{name}");
                if cols > 1 {
                    write!(value, ".r{r}").unwrap();
                }
                if rows > 1 {
                    value.push('.');
                    value.push(['x', 'y', 'z', 'w'][if cols > 1 { c } else { r }]);
                }
                if hue != "u32" {
                    value = format!("float_word({value})");
                }
                result.words.push(value);
            }
            if cols > 1 && rows == 3 {
                result.words.push("0".into());
            }
        }
        cursor = count + result.words.len();
    }
    result
        .words
        .resize(cursor.next_multiple_of(align) - count, "0".into());

    Ok((lowered, result))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(input: &str) -> Source {
        Source::file("test.huesl".into(), input.into())
    }

    #[test]
    fn align_values_once_and_pack_std_math_columns() {
        let (shader, layout) = lower(source(
            "@draw var m: mat3x3f; @draw var image: texture_2d<f32>;
             @draw var tint: vec3f; @draw var opacity: f32;",
        ))
        .unwrap();
        assert_eq!(shader.bindings.len(), 1);
        assert_eq!(layout.words.len(), 19);
        assert_eq!(&layout.words[..3], &["0", "0", "0"]);
        assert_eq!(
            &layout.words[3..7],
            &[
                "float_word(draw.m.r0.x)",
                "float_word(draw.m.r1.x)",
                "float_word(draw.m.r2.x)",
                "0",
            ]
        );
        assert_eq!(layout.words[18], "float_word(draw.opacity)");
        for variant in [shader.bindless, shader.fallback] {
            let module = naga::front::wgsl::parse_str(&variant.text).unwrap();
            let (_, push) = module
                .global_variables
                .iter()
                .find(|(_, var)| var.space == naga::AddressSpace::Immediate)
                .unwrap();
            let naga::TypeInner::Struct { members, span } = &module.types[push.ty].inner else {
                panic!()
            };
            assert_eq!(*span, 80);
            assert_eq!(
                members.iter().map(|m| m.offset).collect::<Vec<_>>(),
                [0, 16, 64, 76]
            );
        }
    }

    #[test]
    fn reject_the_first_field_beyond_the_portable_limit() {
        let two = "@draw var a: mat4x4f; @draw var b: mat4x4f;";
        assert_eq!(lower(source(two)).unwrap().1.words.len(), 32);
        assert!(
            lower(source(&format!("{two} @draw var c: u32;")))
                .err()
                .unwrap()
                .message
                .contains("128 bytes")
        );
    }
}
