use std::fmt::Write;
use std::ops::Range;

use super::ShaderError;
use super::text::{Edit, Source, Token, is_ident, lex};

// Native set 0 layout shared with std/src/render/native/rhi_vulkan.c.
const MAX_DRAW_HANDLES: usize = 16;
const HANDLE_SLOT_MASK: u32 = 0xfff;
const BUFFER_CAPACITY: u32 = 512;
const TEXTURE_CAPACITY: u32 = 256;
const SAMPLER_CAPACITY: u32 = 128;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[repr(u8)]
enum Kind {
    Buffer = 0,
    Texture = 1,
    Sampler = 2,
}

pub(super) struct Binding {
    pub name: String,
    pub offset: u32,
    pub slot: u8,
    pub kind: u8,
}

/// Logical typed read-only views share the existing physical storage heap.
/// These temporary Naga coordinates exist only during checked native lowering;
/// the Vulkan writer maps them to set 0 binding 0, never to additional
/// descriptors. Exact generated names protect against accidental aliasing.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct NativeStorageAlias {
    pub name: String,
    pub binding: u32,
}

pub(super) struct Lowered {
    pub bindless: Source,
    pub fallback: Source,
    pub bindings: Vec<Binding>,
    pub native_storage_aliases: Vec<NativeStorageAlias>,
}

struct Resource<'source> {
    name: &'source str,
    kind: Kind,
    buffer_element: Option<String>,
    declaration: Range<usize>,
    attribute: Range<usize>,
}

pub(super) fn lower(source: Source) -> Result<Lowered, ShaderError> {
    lower_fields(source, "")
}

pub(super) fn lower_fields(source: Source, fields: &str) -> Result<Lowered, ShaderError> {
    let tokens = lex(&source)?;
    let resources = find_resources(&source, &tokens)?;
    if resources.is_empty() {
        let source = if fields.is_empty() {
            source
        } else {
            let end = source.text.len();
            source.edit(vec![Edit {
                range: end..end,
                text: push_declaration(0, fields),
            }])
        };
        return Ok(Lowered {
            fallback: source.edit(Vec::new()),
            bindless: source,
            bindings: Vec::new(),
            native_storage_aliases: Vec::new(),
        });
    }

    let mut fallback_edits = Vec::with_capacity(resources.len());
    let mut bindless_edits = Vec::with_capacity(resources.len());
    let mut bindings = Vec::with_capacity(resources.len());
    let mut native_references = Vec::with_capacity(resources.len());
    let mut buffer_elements: Vec<&str> = Vec::new();
    let mut has_texture = false;
    let mut has_sampler = false;

    for (slot, resource) in resources.iter().enumerate() {
        let heap = match resource.kind {
            Kind::Buffer => {
                let element = resource.buffer_element.as_deref().ok_or_else(||
                    source.error(resource.attribute.start, "missing @draw storage element type"))?;
                if let Some(heap) = buffer_elements.iter().position(|e| *e == element) {
                    heap
                } else {
                    let heap = buffer_elements.len();
                    buffer_elements.push(element);
                    heap
                }
            }
            Kind::Texture => { has_texture = true; 0 }
            Kind::Sampler => { has_sampler = true; 0 }
        };

        fallback_edits.push(Edit {
            range: resource.attribute.clone(),
            text: format!("@group(0) @binding({slot}) "),
        });
        bindless_edits.push(Edit {
            range: resource.declaration.clone(),
            text: String::new(),
        });
        bindings.push(Binding {
            name: public_resource_name(resource.name),
            offset: slot as u32 * 4,
            slot: slot as u8,
            kind: resource.kind as u8,
        });
        native_references.push(native_reference(resource.kind, slot, heap));
    }

    let mut declaration = 0;
    for (index, token) in tokens.iter().enumerate() {
        while resources
            .get(declaration)
            .is_some_and(|resource| resource.declaration.end <= token.start)
        {
            declaration += 1;
        }
        if resources
            .get(declaration)
            .is_some_and(|resource| resource.declaration.contains(&token.start))
            || (index > 0 && tokens[index - 1].text == ".")
        {
            continue;
        }
        if let Some(slot) = resources
            .iter()
            .position(|resource| resource.name == token.text)
        {
            bindless_edits.push(Edit {
                range: token.start..token.end,
                text: native_references[slot].clone(),
            });
        }
    }

    let enables_binding_array = tokens.iter().enumerate().any(|(index, token)| {
        token.text == "enable"
            && tokens[index + 1..]
                .iter()
                .take_while(|token| token.text != ";")
                .any(|token| token.text == "wgpu_binding_array")
    });
    if !enables_binding_array {
        bindless_edits.push(Edit {
            range: 0..0,
            text: "enable wgpu_binding_array;\n".into(),
        });
    }
    let mut declarations = push_declaration(resources.len(), fields);
    if !fields.is_empty() {
        fallback_edits.push(Edit {
            range: source.text.len()..source.text.len(),
            text: declarations.clone(),
        });
    }
    declarations.push_str(&native_declarations(
        &buffer_elements,
        has_texture,
        has_sampler,
    ));
    let native_storage_aliases = (1..buffer_elements.len()).map(|heap| NativeStorageAlias {
        name: native_buffer_name(heap),
        binding: native_buffer_binding(heap),
    }).collect();
    bindless_edits.push(Edit {
        range: source.text.len()..source.text.len(),
        text: declarations,
    });
    let bindless = source.edit(bindless_edits);
    let fallback = source.edit(fallback_edits);
    Ok(Lowered {
        bindless,
        fallback,
        bindings,
        native_storage_aliases,
    })
}

pub(super) fn public_resource_name(name: &str) -> String {
    let Some(rest) = name.strip_prefix("_huesl_") else {
        return name.to_owned();
    };
    let Some((module, public)) = rest.split_once('_') else {
        return name.to_owned();
    };
    if !module.is_empty() && module.bytes().all(|byte| byte.is_ascii_digit()) && is_ident(public) {
        public.to_owned()
    } else {
        name.to_owned()
    }
}

fn find_resources<'source>(
    source: &Source,
    tokens: &[Token<'source>],
) -> Result<Vec<Resource<'source>>, ShaderError> {
    let mut resources = Vec::new();
    let mut depth = 0usize;
    let mut index = 0;
    while let Some(token) = tokens.get(index) {
        match token.text {
            "{" => depth += 1,
            "}" => depth = depth.saturating_sub(1),
            "@" => match tokens.get(index + 1).map(|token| token.text) {
                Some("draw") => {
                    if depth != 0 {
                        return Err(
                            source.error(token.start, "@draw requires a module-scope variable")
                        );
                    }
                    if resources.len() == MAX_DRAW_HANDLES {
                        return Err(
                            source.error(token.start, "a shader supports up to 16 @draw handles")
                        );
                    }
                    let end = tokens[index + 2..]
                        .iter()
                        .position(|token| token.text == ";")
                        .map(|end| index + 2 + end)
                        .ok_or_else(|| {
                            source.error(token.start, "missing ';' after @draw variable")
                        })?;
                    let resource = parse_resource(source, &tokens[index..=end])?;
                    if resources
                        .iter()
                        .any(|other: &Resource<'_>| other.name == resource.name)
                    {
                        return Err(source.error(token.start, "duplicate @draw resource name"));
                    }
                    resources.push(resource);
                    index = end;
                }
                Some("group" | "binding") => {
                    return Err(source.error(
                        token.start,
                        "HueSL draw resources use @draw to assign their descriptor bindings",
                    ));
                }
                _ => {}
            },
            "var"
                if tokens.get(index + 1).is_some_and(|token| token.text == "<")
                    && tokens
                        .get(index + 2)
                        .is_some_and(|token| token.text == "immediate") =>
            {
                return Err(source.error(
                    token.start,
                    "HueSL assigns push-constant fields from @draw declarations",
                ));
            }
            _ => {}
        }
        index += 1;
    }
    Ok(resources)
}

fn parse_resource<'source>(
    source: &Source,
    tokens: &[Token<'source>],
) -> Result<Resource<'source>, ShaderError> {
    let start = tokens[0].start;
    let attribute = start..tokens[1].end;
    let declaration = start..tokens[tokens.len() - 1].end;
    let error = || source.error(start, "expected @draw var name: type;");

    let [var, body @ .., _semicolon] = &tokens[2..] else {
        return Err(error());
    };
    if var.text != "var" {
        return Err(error());
    }
    let storage = body.first().is_some_and(|token| token.text == "<");
    let body = if storage {
        match body {
            [open, space, close, rest @ ..]
                if open.text == "<" && space.text == "storage" && close.text == ">" =>
            {
                rest
            }
            [open, space, comma, access, close, rest @ ..]
                if open.text == "<"
                    && space.text == "storage"
                    && comma.text == ","
                    && access.text == "read"
                    && close.text == ">" =>
            {
                rest
            }
            _ => {
                return Err(source.error(
                    var.start,
                    "@draw buffer variables require var<storage, read>",
                ));
            }
        }
    } else {
        body
    };
    let [name, colon, resource_type @ ..] = body else {
        return Err(error());
    };
    if !is_ident(name.text) || colon.text != ":" || resource_type.is_empty() {
        return Err(error());
    }

    let (kind, buffer_element) = if storage {
        (Kind::Buffer, Some(storage_element(source, resource_type)?))
    } else {
        let kind = match resource_type {
            [token] if token.text == "sampler" => Kind::Sampler,
            [ty, open, sample, close]
                if ty.text == "texture_2d"
                    && open.text == "<"
                    && sample.text == "f32"
                    && close.text == ">" =>
            {
                Kind::Texture
            }
            _ => {
                return Err(source.error(
                    resource_type[0].start,
                    "@draw sampled resources require texture_2d<f32> or sampler",
                ));
            }
        };
        (kind, None)
    };
    Ok(Resource {
        name: name.text,
        kind,
        buffer_element,
        declaration,
        attribute,
    })
}

fn storage_element(source: &Source, resource_type: &[Token<'_>]) -> Result<String, ShaderError> {
    let error = || {
        source.error(
            resource_type[0].start,
            "@draw storage requires a runtime array<T>",
        )
    };
    let [array, open, element @ .., close] = resource_type else {
        return Err(error());
    };
    if array.text != "array" || open.text != "<" || element.is_empty() || close.text != ">" {
        return Err(error());
    }
    let mut depth = 0;
    for token in element {
        match token.text {
            "<" => depth += 1,
            ">" if depth == 0 => return Err(error()),
            ">" => depth -= 1,
            "," if depth == 0 => return Err(error()),
            _ => {}
        }
    }
    if depth != 0 {
        return Err(error());
    }
    Ok(element.iter().map(|token| token.text).collect())
}

fn native_buffer_name(heap: usize) -> String {
    if heap == 0 { "_huesl_buffers".into() } else { format!("_huesl_buffers_{heap}") }
}
fn native_buffer_type_name(heap: usize) -> String {
    if heap == 0 { "_huesl_buffer".into() } else { format!("_huesl_buffer_{heap}") }
}
fn native_buffer_binding(heap: usize) -> u32 {
    // Logical bindings 1/2 remain the exact texture/sampler heaps. Bound by
    // MAX_DRAW_HANDLES before lowering. The writer aliases only generated
    // logical storage bindings >=3 onto physical binding 0.
    if heap == 0 { 0 } else { heap as u32 + 2 }
}

fn native_reference(kind: Kind, slot: usize, heap: usize) -> String {
    let index = format!("_huesl_push.field_{slot} & {HANDLE_SLOT_MASK:#x}u");
    match kind {
        Kind::Buffer => format!("{}[{index}].items", native_buffer_name(heap)),
        Kind::Texture => format!("_huesl_textures[{index}]"),
        Kind::Sampler => format!("_huesl_samplers[{index}]"),
    }
}

fn push_declaration(handle_count: usize, fields: &str) -> String {
    let mut text = String::from("\nstruct _huesl_draw {\n");
    for slot in 0..handle_count {
        writeln!(text, "    field_{slot}: u32,").unwrap();
    }
    text.push_str(fields);
    text.push_str("}\nvar<immediate> _huesl_push: _huesl_draw;\n");
    text
}

fn native_declarations(
    buffer_elements: &[&str],
    has_texture: bool,
    has_sampler: bool,
) -> String {
    let mut text = String::new();
    for (heap, element) in buffer_elements.iter().enumerate() {
        let ty = native_buffer_type_name(heap);
        let name = native_buffer_name(heap);
        let binding = native_buffer_binding(heap);
        writeln!(text, "struct {ty} {{ items: array<{element}>, }}").unwrap();
        writeln!(
            text,
            "@group(0) @binding({binding}) var<storage, read> {name}: binding_array<{ty}, {BUFFER_CAPACITY}>;"
        ).unwrap();
    }
    if has_texture {
        writeln!(
            text,
            "@group(0) @binding(1) var _huesl_textures: binding_array<texture_2d<f32>, {TEXTURE_CAPACITY}>;"
        ).unwrap();
    }
    if has_sampler {
        writeln!(
            text,
            "@group(0) @binding(2) var _huesl_samplers: binding_array<sampler, {SAMPLER_CAPACITY}>;"
        )
        .unwrap();
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_source(text: &str) -> Source {
        Source::file("draw.huesl".into(), text.into())
    }

    #[test]
    fn handles_keep_source_order_with_one_native_heap_per_resource_kind() {
        let result = lower(test_source(
            "@draw var tex: texture_2d<f32>;
             @draw var<storage, read> positions: array<vec4<f32>>;
             @draw var<storage> previous: array<vec4<f32>>;
             fn sample_pos(index: u32) -> vec4<f32> { return positions[index] + previous[index]; }",
        ))
        .unwrap();

        let bindings: Vec<_> = result
            .bindings
            .iter()
            .map(|binding| {
                (
                    binding.name.as_str(),
                    binding.offset,
                    binding.slot,
                    binding.kind,
                )
            })
            .collect();
        assert_eq!(
            bindings,
            [
                ("tex", 0, 0, 1),
                ("positions", 4, 1, 0),
                ("previous", 8, 2, 0)
            ]
        );
        assert!(result.fallback.text.starts_with("@group(0) @binding(0)"));
        assert!(result.fallback.text.contains("@binding(2)  var<storage>"));
        assert!(
            result
                .fallback
                .text
                .contains("positions[index] + previous[index]")
        );
        assert!(
            result
                .bindless
                .text
                .starts_with("enable wgpu_binding_array;")
        );
        assert_eq!(
            result.bindless.text.matches("var<storage, read>").count(),
            1
        );
        assert!(
            result
                .bindless
                .text
                .contains("_huesl_push.field_1 & 0xfffu].items[index]")
        );
        assert!(
            result
                .bindless
                .text
                .contains("_huesl_push.field_2 & 0xfffu].items[index]")
        );
        assert!(!result.bindless.text.contains("@draw"));
    }

    #[test]
    fn mixed_storage_keeps_logical_types_and_reflected_slots() {
        let result = lower(test_source(
            "struct Rec { value: vec4u, }

             @draw var<storage, read> positions: array<f32>;
             @draw var image: texture_2d<f32>;
             @draw var<storage, read> ids: array<u32>;
             @draw var<storage, read> copy: array<u32>;
             @draw var<storage, read> records: array<Rec>;
             @draw var filtering: sampler;
             fn read(i:u32)->u32 { return bitcast<u32>(positions[i])+ids[i]+copy[i]+records[i].value.x; }",
        )).unwrap();
        assert_eq!(result.native_storage_aliases, [
            NativeStorageAlias { name: "_huesl_buffers_1".into(), binding: 3 },
            NativeStorageAlias { name: "_huesl_buffers_2".into(), binding: 4 },
        ]);
        assert!(result.bindless.text.contains("struct _huesl_buffer { items: array<f32>, }"));
        assert!(result.bindless.text.contains("struct _huesl_buffer_1 { items: array<u32>, }"));
        assert!(result.bindless.text.contains("struct _huesl_buffer_2 { items: array<Rec>, }"));
        assert!(result.bindless.text.contains("@binding(3) var<storage, read> _huesl_buffers_1"));
        assert!(result.bindless.text.contains("_huesl_buffers_1[_huesl_push.field_2 & 0xfffu].items[i]"));
        assert!(result.bindless.text.contains("_huesl_buffers_1[_huesl_push.field_3 & 0xfffu].items[i]"));
        assert!(result.bindless.text.contains("_huesl_buffers_2[_huesl_push.field_4 & 0xfffu].items[i]"));
        assert!(result.fallback.text.contains("@binding(2)  var<storage, read> ids: array<u32>;"));
        assert_eq!(result.bindings.iter().map(|b|(b.slot,b.offset,b.kind)).collect::<Vec<_>>(),
            vec![(0,0,0),(1,4,1),(2,8,0),(3,12,0),(4,16,0),(5,20,2)]);
    }

    #[test]
    fn rejects_fixed_draw_arrays_and_unmanaged_bindings() {
        for source in [
            "@draw var<storage, read> values: array<f32, 4>;",
            "@group(0) @binding(0) var image: texture_2d<f32>;",
            "var<immediate> data: u32;",
        ] {
            assert!(lower(test_source(source)).is_err(), "{source}");
        }
    }
}
