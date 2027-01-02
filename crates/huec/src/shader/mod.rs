//! Compile an imported .huesl module into typed Hue data at module discovery.
//! Recheck the import graph on every load. Cache only validated shader programs.
mod compute;
pub(crate) mod hue_map_ir;
mod f16_bits;
mod wide128;
mod compact_builtin;
mod constants;
mod draw;
mod dxil;
mod export;
mod modules;
mod metal;
mod metal_storage;
mod metal_texture;
mod optimize;
mod push;
mod reachable_draw;
mod resident;
mod text;

pub use export::{shader_artifact, shader_artifact_reachable_draw};
pub use compact_builtin::indexed_compaction_artifact;
pub use dxil::{dxil_artifact, dxil_module, dxil_artifact_reachable_draw, dxil_module_reachable_draw};
pub use metal::{metal_artifact, metal_bindless_artifact, metal_artifact_reachable_draw};
use naga::{
    Binding, Handle, Module, ShaderStage, Type, TypeInner,
    back::spv,
    compact::{KeepUnused, compact},
    valid::{Capabilities, ModuleInfo, ValidationFlags, Validator},
};
use std::{collections::BTreeMap, error::Error, fmt::Write, path::{Path, PathBuf}, sync::Arc};
pub(crate) use text::ShaderError;
use text::Source;

// Bound retained shader text and generated Hue to 4 MiB per session. The
// generated string is also shared with the ordinary Hue parser cache.
const CACHE_ENTRIES: usize = 8;
const CACHE_ENTRY_BYTES: usize = 512 * 1024;

/// Explicit shader target, independent from CPU code generation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum ShaderBackend {
    #[default]
    Vulkan,
    D3d12 { dxc: PathBuf },
    Metal,
}

impl ShaderBackend {
    pub(crate) fn name(&self)->&'static str {match self{Self::Vulkan=>"vulkan",Self::D3d12{..}=>"d3d12",Self::Metal=>"metal"}}
    pub(crate) fn key(&self)->u8 {match self{Self::Vulkan=>0,Self::D3d12{..}=>1,Self::Metal=>2}}
}

pub(crate) struct DxcTarget {
    path: PathBuf,
    identity: String,
    companions: BTreeMap<&'static str,String>,
}

impl DxcTarget {
    pub(crate) fn new(path:&Path)->Result<Self,String>{
        let (identity,companions)=dxil::tool_identity(path)?;
        Ok(Self{path:path.to_owned(),identity,companions})
    }
}

#[derive(Default)]
pub(crate) struct ShaderCache {
    entries: Vec<(String, Arc<String>)>,
}

pub(crate) fn compile_module(
    path: &Path,
    module_root: &Path,
    mut cache: Option<&mut ShaderCache>,
    dxc: Option<&Result<DxcTarget,String>>,
    shared: Option<&Path>,
    use_metal: bool,
) -> Result<(Arc<String>, bool), ShaderError> {
    // Composition enforces visibility and package boundaries even on a hit.
    // Only successful output depends solely on these bytes. A diagnostic
    // needs the current graph's file names and source mappings.
    let source = modules::compose(path, module_root)?;
    let dxc=dxc.map(|result|result.as_ref().map_err(|message| source.error(0,message.clone()))).transpose()?;
    // Include target, toolchain and resource ABI in the cache identity. The source
    // content is still composed on each check; no stale cross-backend reuse.
    let metal_identity=if use_metal {Some(metal::tool_identity().map_err(|message|source.error(0,message))?)}else{None};
    let lookup=if let Some(identity)=&metal_identity {
        format!("metal:stage_packet_v1_checked_storage_compute_v1_checked_texload_v2_logicaland_v1:{identity}\0{}",source.text)
    }else if let Some(dxc)=dxc {
        format!("dxil:sm60_table_4096_4096_2048_v1:typed_f32_constants_v1:emitted_binding_names_v1:fixed_compute_hdc1_v1:resident_compute_hcr1_v1:{}:{:?}\0{}",dxc.identity,dxc.companions,source.text)
    }else{format!("spirv\0{}",source.text)};
    if let Some(cache) = &mut cache
        && let Some(index) = cache
            .entries
            .iter()
            .position(|(key, _)| *key == lookup)
    {
        let entry = cache.entries.remove(index);
        let generated = Arc::clone(&entry.1);
        cache.entries.push(entry);
        return Ok((generated, true));
    }
    // Shared compiler cache is trusted local disposable data, as with the
    // syntax/object caches. Version, compiler identity, exact graph and selected
    // tool identity form the key. Generated Hue is still parsed/type-checked.
    let disk=shared.and_then(|root| {
        let mut hash=blake3::Hasher::new();
        hash.update(b"hue-shader-module-v1\0");
        hash.update(env!("HUE_PROOF_BUILD").as_bytes());
        hash.update(lookup.as_bytes());
        let key=hash.finalize().to_hex().to_string();
        let store=crate::blob_cache::Store::open_limited(root,"shaders-v1","huesh",crate::cache_limits::SHADERS).ok()?;
        Some((store,key))
    });
    if let Some(generated)=disk.as_ref().and_then(|(store,key)|store.restore(key))
        .filter(|bytes|bytes.len()<=16*1024*1024).and_then(|bytes|String::from_utf8(bytes).ok()) {
        return Ok((Arc::new(generated),true));
    }
    let key =
        (cache.is_some() && lookup.len() <= CACHE_ENTRY_BYTES).then_some(lookup);
    let compiled=if let Some(identity)=&metal_identity {
        metal::imported_module(path,module_root,&source.text,identity).map_err(|message|source.error(0,message))
    }else if let Some(dxc)=dxc {
        dxil::imported_module(path,module_root,&dxc.path,&source.text,&dxc.identity,&dxc.companions)
            .map_err(|message|source.error(0,message))
    }else{compile_source(source)};
    let output = compiled.map_err(|mut error| {
        error.message = modules::diagnostic_names(&error.message);
        error
    })?;
    if let Some((store,key))=disk.as_ref(){
        if output.len()<=16*1024*1024 { let _=store.store(key,output.as_bytes()); }
    }
    // Whitespace or an unused helper can change without affecting the emitted
    // program. Preserve the shared parser text in that case too.
    let generated = cache
        .as_ref()
        .and_then(|cache| {
            cache
                .entries
                .iter()
                .rev()
                .find(|(_, text)| text.as_str() == output)
        })
        .map_or_else(|| Arc::new(output), |(_, text)| Arc::clone(text));
    if let (Some(cache), Some(key)) = (cache, key)
        && key.capacity() + generated.capacity() <= CACHE_ENTRY_BYTES
    {
        if cache.entries.len() == CACHE_ENTRIES {
            cache.entries.remove(0);
        }
        cache.entries.push((key, Arc::clone(&generated)));
    }
    Ok((generated, false))
}

fn compile_source(source: Source) -> Result<String, ShaderError> {
    let specialized = constants::specialize(source)?;
    if let Some(kernel) = compute::compile(&specialized)? {
        return Ok(kernel.hue);
    }
    let Graphics {
        lowered,
        values,
        native,
        fallback,
        layout_id,
    } = graphics(specialized)?;
    let fallback = fallback.as_ref().unwrap_or(&native);
    let mut output = String::from("use std::render::AutoBind;\n");
    writeln!(output, "pub fn layout_id() -> u64 {{ {layout_id} }}").unwrap();
    emit_graphics(&mut output, &lowered, values, &native, fallback);
    Ok(output)
}

struct Graphics {
    lowered: draw::Lowered,
    values: push::Layout,
    native: Stages,
    fallback: Option<Stages>,
    layout_id: u64,
}

fn graphics(specialized: Source) -> Result<Graphics, ShaderError> {
    graphics_with_reachable_draw(specialized, false)
}
fn graphics_with_reachable_draw(specialized: Source, reachable: bool) -> Result<Graphics, ShaderError> {
    let source=if reachable { reachable_draw::project(specialized)? } else {specialized};
    let (lowered, values) = push::lower(source)?;
    let native = compile_stages(&lowered.bindless, &lowered.native_storage_aliases)?;
    let fallback = if lowered.bindings.is_empty() {
        None
    } else {
        Some(compile_stages(&lowered.fallback, &[])?)
    };
    if fallback.as_ref().is_some_and(|fallback|fallback.depth_only != native.depth_only) {
        return Err(lowered.fallback.error(0,"shader variants disagree about color vs depth-only output"));
    }
    let layout_id = export::layout_id(
        &lowered.bindings,
        &values,
        fallback.as_ref().unwrap_or(&native),
    );
    Ok(Graphics {
        lowered,
        values,
        native,
        fallback,
        layout_id,
    })
}

fn emit_graphics(
    output: &mut String,
    lowered: &draw::Lowered,
    values: push::Layout,
    native: &Stages,
    fallback: &Stages,
) {
    let mut fields = String::new();
    for (name, stages) in [("bindless", native), ("fallback", fallback)] {
        if let Some(mesh) = &stages.mesh {
            emit_words(output, "mesh", name, mesh);
            writeln!(fields, "    pub mesh_{name}: [u32; {}],", mesh.len()).unwrap();
        }
        for (stage, words) in [("vertex", &stages.vertex), ("fragment", &stages.fragment)] {
            let stage = if native.depth_only {
                if stage=="vertex" {"depth_vertex"} else {"depth_fragment"}
            }else{stage};
            emit_words(output, stage, name, words);
            writeln!(fields, "    pub {stage}_{name}: [u32; {}],", words.len()).unwrap();
        }
    }
    let count = lowered.bindings.len();
    emit_draw(output, lowered, &values);
    // Array lengths are part of the shader's Hue type. A named value keeps
    // all borrowed slices alive for the duration of the pipeline factory.
    if native.depth_only {
        writeln!(output, "pub struct DepthProgram {{\n{fields}    pub bindings: [AutoBind; {count}],\n    pub draw_size: u32,\n}}").unwrap();
        output.push_str("pub fn program() -> DepthProgram { DepthProgram { depth_vertex_bindless: depth_vertex_bindless(), depth_fragment_bindless: depth_fragment_bindless(), depth_vertex_fallback: depth_vertex_fallback(), depth_fragment_fallback: depth_fragment_fallback(), bindings: bindings(), draw_size: draw_size() } }\n");
        return;
    }
    writeln!(output, "pub struct Program {{\n{fields}    pub bindings: [AutoBind; {count}],\n    pub draw_size: u32,\n}}").unwrap();
    output.push_str("pub fn program() -> Program {\n    Program {\n");
    if native.mesh.is_some() {
        output.push_str("mesh_bindless: mesh_bindless(), mesh_fallback: mesh_fallback(),\n");
    }
    output.push_str(
        "
                vertex_bindless: vertex_bindless(), fragment_bindless: fragment_bindless(),
                vertex_fallback: vertex_fallback(), fragment_fallback: fragment_fallback(),
                bindings: bindings(), draw_size: draw_size(),
            }
        }\n",
    );
}

// Canonical reflected draw interface is independent of the GPU bytecode format.
fn emit_draw(output: &mut String, lowered: &draw::Lowered, values: &push::Layout) {
    let count = lowered.bindings.len();
    let words = count + values.words.len();
    writeln!(output, "pub fn draw_size() -> u32 {{ {} }}", words * 4).unwrap();
    writeln!(output, "pub fn bindings() -> [AutoBind; {count}] {{ [").unwrap();
    for binding in &lowered.bindings {
        writeln!(
            output,
            "AutoBind {{ push_offset: {}, slot: {}, resource_type: {} }},",
            binding.offset, binding.slot, binding.kind
        )
        .unwrap();
    }
    output.push_str("] }\n");
    let bindings = &lowered.bindings;
    if words != 0 {
        if !values.words.is_empty() {
            output.push_str(
                "use std::math::{Vec2, Vec3, Vec4, Mat3, Mat4};\nuse std::render::float_word;\n",
            );
        }
        output.push_str(
            "pub use std::render::bindings::{BufferHandle, TextureHandle, SamplerHandle, buffer, texture, sampler};\n",
        );
        output.push_str("pub struct Draw {\n");
        for binding in bindings {
            let ty = match binding.kind {
                0 => "BufferHandle",
                1 => "TextureHandle",
                2 => "SamplerHandle",
                _ => unreachable!(),
            };
            writeln!(output, "    pub {}: {ty},", binding.name).unwrap();
        }
        output.push_str(&values.fields);
        output.push_str("}\n");
        writeln!(output, "pub fn pack(draw: Draw) -> [u32; {words}] {{ [").unwrap();
        for binding in bindings {
            writeln!(output, "draw.{}.raw,", binding.name).unwrap();
        }
        for value in &values.words {
            writeln!(output, "{value},").unwrap();
        }
        output.push_str("] }\n");
    }
}

fn emit_words(output: &mut String, stage: &str, mode: &str, words: &[u32]) {
    writeln!(
        output,
        "pub fn {stage}_{mode}() -> [u32; {}] {{ [",
        words.len()
    )
    .unwrap();
    for row in words.chunks(12) {
        for word in row {
            write!(output, "{word},").unwrap();
        }
        output.push('\n');
    }
    output.push_str("] }\n");
}

struct Stages {
    depth_only: bool,
    storage: blake3::Hash,
    mesh: Option<Vec<u32>>,
    vertex: Vec<u32>,
    fragment: Vec<u32>,
}

fn checked(module: &Module, source: &Source) -> Result<ModuleInfo, ShaderError> {
    checked_profile(module, source, Capabilities::empty())
}
fn checked_profile(module: &Module, source: &Source, typed_caps: Capabilities) -> Result<ModuleInfo, ShaderError> {
    let caps = typed_caps | Capabilities::IMMEDIATES
        | Capabilities::MESH_SHADER
        | Capabilities::TEXTURE_AND_SAMPLER_BINDING_ARRAY
        | Capabilities::BUFFER_BINDING_ARRAY
        | Capabilities::STORAGE_BUFFER_BINDING_ARRAY;
    Validator::new(ValidationFlags::all(), caps)
        .validate(module)
        .map_err(|error| {
            let offset = error
                .spans()
                .find_map(|(span, _)| span.to_range())
                .map_or(0, |r| r.start);
            let mut message = error.to_string();
            let mut cause = error.source();
            while let Some(inner) = cause {
                write!(message, " — {inner}").unwrap();
                cause = inner.source();
            }
            source.error(offset, message)
        })
}

fn parse_module(source: &Source) -> Result<Module, ShaderError> {
    let module = naga::front::wgsl::parse_str(&source.text).map_err(|error| {
        let offset = error
            .labels()
            .find_map(|(span, _)| span.to_range())
            .map_or(0, |r| r.start);
        source.error(offset, error.message())
    })?;
    checked(&module, source)?;
    check_interface(&module, source)?;
    Ok(module)
}

fn compile_stages(source: &Source, aliases: &[draw::NativeStorageAlias]) -> Result<Stages, ShaderError> {
    let mut module = parse_module(source)?;
    let depth_only=is_depth_only(&module);
    optimize::specialize(&mut module);
    if is_depth_only(&module)!=depth_only {
        return Err(source.error(0,"specialization changed the graphics output class"));
    }
    // WGSL has stricter rules for constant operands, e.g. a runtime shift by
    // 32 is legal but the same literal shift is rejected. If the specialized
    // stage fails validation or emission, retry the already checked source.
    // Reparse on this rare path to avoid cloning a third module on every build.
    emit_stages(module, source, aliases).or_else(|_| emit_stages(parse_module(source)?, source, aliases))
}

fn emit_stages(mut module: Module, source: &Source, aliases: &[draw::NativeStorageAlias]) -> Result<Stages, ShaderError> {
    // Retain type checking for unused exports, but remove unused helpers and
    // constant names before compacting the separate per-stage artifacts.
    for (_, constant) in module.constants.iter_mut() {
        constant.name = None;
    }
    Ok(Stages {
        depth_only: is_depth_only(&module),
        storage: export::storage_signature(&module),
        mesh: if module
            .entry_points
            .iter()
            .any(|ep| ep.stage == ShaderStage::Mesh)
        {
            Some(write_stage_with_aliases(module.clone(), source, ShaderStage::Mesh, aliases)?)
        } else {
            None
        },
        vertex: write_stage_with_aliases(module.clone(), source, ShaderStage::Vertex, aliases)?,
        fragment: write_stage_with_aliases(module, source, ShaderStage::Fragment, aliases)?,
    })
}

type Locations = BTreeMap<u32, Handle<Type>>;

fn interface_error(source: &Source, stage: &str, message: impl Into<String>) -> ShaderError {
    let offset = text::lex(source).ok().and_then(|tokens| {
        tokens
            .windows(2)
            .find(|pair| pair[0].text == "@" && pair[1].text == stage)
            .map(|pair| pair[0].start)
    });
    source.error(offset.unwrap_or(0), message)
}

fn locations(module: &Module, ty: Handle<Type>, binding: Option<&Binding>, output: &mut Locations) {
    if let Some(Binding::Location { location, .. }) = binding {
        output.insert(*location, ty);
    } else if let TypeInner::Struct { members, .. } = &module.types[ty].inner {
        for member in members {
            locations(module, member.ty, member.binding.as_ref(), output);
        }
    }
}

fn is_depth_only(module:&Module)->bool {
    module.entry_points.iter().any(|entry|entry.stage==ShaderStage::Fragment &&
        entry.function.result.is_none())
}

// A WGSL module can be valid in isolation while its entry points cannot form
// a pipeline. Enforce pulled vertices and either one RGBA color attachment
// or an actual void fragment with no output (depth-only).
fn check_interface(module: &Module, source: &Source) -> Result<(), ShaderError> {
    let entry = |stage| module.entry_points.iter().find(|ep| ep.stage == stage);
    let (Some(vertex), Some(fragment)) = (entry(ShaderStage::Vertex), entry(ShaderStage::Fragment))
    else {
        return Err(source.error(0, "expected one @vertex and one @fragment entry point"));
    };
    let mesh = entry(ShaderStage::Mesh);
    if module.entry_points.len() != 2 + usize::from(mesh.is_some()) {
        return Err(source.error(
            0,
            "a graphics shader requires exactly one @vertex and one @fragment entry point",
        ));
    }
    if !module.overrides.is_empty() {
        return Err(source.error(0, "pipeline overrides are unsupported; use a module const"));
    }
    let mut inputs = Locations::new();
    for arg in &vertex.function.arguments {
        locations(module, arg.ty, arg.binding.as_ref(), &mut inputs);
    }
    if !inputs.is_empty() {
        return Err(interface_error(
            source,
            "vertex",
            "vertex locations are unavailable; pull vertices from an @draw buffer",
        ));
    }
    let mut outputs = Locations::new();
    if let Some(result) = &vertex.function.result {
        locations(module, result.ty, result.binding.as_ref(), &mut outputs);
    }
    if let Some(mesh) = mesh {
        let info = mesh
            .mesh_info
            .as_ref()
            .ok_or_else(|| interface_error(source, "mesh", "missing mesh output"))?;
        if info.topology != naga::MeshOutputTopology::Triangles
            || !vertex
                .function
                .result
                .as_ref()
                .is_some_and(|result| result.ty == info.vertex_output_type)
        {
            return Err(interface_error(
                source,
                "mesh",
                "the mesh shader must emit triangles with the same vertex record as its @vertex fallback",
            ));
        }
    }
    for arg in &fragment.function.arguments {
        locations(module, arg.ty, arg.binding.as_ref(), &mut inputs);
    }
    for (location, ty) in inputs {
        if !outputs
            .get(&location)
            .is_some_and(|out| module.types[*out].inner == module.types[ty].inner)
        {
            return Err(interface_error(
                source,
                "fragment",
                format!(
                    "fragment input @location({location}) must match a vertex output of the same type"
                ),
            ));
        }
    }
    if fragment.function.result.is_none() {
        if mesh.is_some() {
            return Err(interface_error(source,"fragment","depth-only void fragments require a vertex pipeline; mesh stages are unsupported"));
        }
        return Ok(());
    }
    let mut colors = Locations::new();
    if let Some(result) = &fragment.function.result {
        locations(module, result.ty, result.binding.as_ref(), &mut colors);
    }
    if colors.len() != 1
        || !colors.get(&0).is_some_and(|ty| {
            matches!(
                module.types[*ty].inner,
                TypeInner::Vector {
                    size: naga::VectorSize::Quad,
                    scalar: naga::Scalar::F32
                }
            )
        })
    {
        return Err(interface_error(
            source,
            "fragment",
            "fragment output must be @location(0) vec4<f32> or exactly void for a depth-only pipeline",
        ));
    }
    Ok(())
}

// Compute and all existing internal users retain the original no-alias path.
fn write_stage(
    module: Module,
    source: &Source,
    stage: ShaderStage,
) -> Result<Vec<u32>, ShaderError> {
    write_stage_with_aliases(module, source, stage, &[])
}

fn write_stage_with_aliases(
    mut module: Module,
    source: &Source,
    stage: ShaderStage,
    aliases: &[draw::NativeStorageAlias],
) -> Result<Vec<u32>, ShaderError> {
    module.entry_points.retain(|entry| entry.stage == stage);
    module.entry_points[0].name = "main".into();
    // Naga 30's mesh epilogue and workgroup zero-initialization otherwise
    // synthesize two separate LocalInvocationIndex inputs (VUID 09658).
    // Supplying the input in IR lets both passes reuse it, including when
    // the application already declares it through an input structure.
    if stage == ShaderStage::Mesh {
        let binding = Some(Binding::BuiltIn(naga::BuiltIn::LocalInvocationIndex));
        let args = &mut module.entry_points[0].function.arguments;
        if !args.iter().any(|arg| {
            arg.binding == binding
                || matches!(&module.types[arg.ty].inner, TypeInner::Struct {members, ..}
                    if members.iter().any(|m| m.binding == binding))
        }) {
            let ty = module.types.insert(
                Type {
                    name: None,
                    inner: TypeInner::Scalar(naga::Scalar::U32),
                },
                naga::Span::UNDEFINED,
            );
            args.push(naga::FunctionArgument {
                name: None,
                ty,
                binding,
            });
        }
    }
    compact(&mut module, KeepUnused::No);
    let info = checked(&module, source)?;
    // Match the Vulkan viewport used by the RHI. Make debug/release output identical.
    let mut options = spv::Options {
        lang_version: (1, 6),
        flags: spv::WriterFlags::CLAMP_FRAG_DEPTH,
        fake_missing_bindings: false,
        ..Default::default()
    };
    let mut sampled_array = false;
    let mut storage_array = false;
    for (_, global) in module.global_variables.iter() {
        if let Some(binding) = global.binding {
            // Naga validates every typed logical binding normally. Only the
            // compiler-owned native @draw aliases may map to the same physical
            // Vulkan storage descriptor array. The Vulkan descriptor itself
            // is a byte range; read-only SPIR-V views keep their distinct
            // element types, strides and arrayLength operations.
            let physical_binding = if let Some(alias) = aliases.iter().find(|a|
                binding.group == 0 && binding.binding == a.binding)
            {
                let typed_heap = match module.types[global.ty].inner {
                    TypeInner::BindingArray { base, size: naga::ArraySize::Constant(count) }
                        if count.get() == 512 =>
                    {
                        matches!(&module.types[base].inner, TypeInner::Struct { members, .. }
                            if members.len()==1 && members[0].name.as_deref()==Some("items") &&
                               members[0].offset==0 &&
                               matches!(module.types[members[0].ty].inner,
                                   TypeInner::Array { size: naga::ArraySize::Dynamic, .. }))
                    }
                    _ => false,
                };
                if global.name.as_deref() != Some(alias.name.as_str()) ||
                   global.space != (naga::AddressSpace::Storage { access: naga::StorageAccess::LOAD }) ||
                   !typed_heap
                {
                    return Err(source.error(0, "invalid compiler-generated typed storage alias"));
                }
                0
            } else {
                binding.binding
            };
            options.binding_map.insert(
                binding,
                spv::BindingInfo {
                    descriptor_set: binding.group,
                    binding: physical_binding,
                    binding_array_size: None,
                },
            );
            if matches!(
                module.types[global.ty].inner,
                TypeInner::BindingArray { .. }
            ) {
                storage_array |= physical_binding == 0;
                sampled_array |= matches!(binding.binding, 1 | 2);
            }
        }
    }
    let pipeline = spv::PipelineOptions {
        shader_stage: stage,
        entry_point: "main".into(),
    };
    let mut words = spv::write_vec(&module, &info, &options, Some(&pipeline))
        .map_err(|error| source.error(0, format!("SPIR-V emission failed: {error}")))?;
    // Naga 30 omits the SPIR-V capabilities for dynamically uniform indexing.
    // Push-constant handles are uniform within a draw. Only declare arrays that
    // survive stage compaction (Vulkan standalone SPIR-V VUIDs 10128/10129).
    const OP_CAPABILITY: u32 = 0x0002_0011;
    const SAMPLED_IMAGE_ARRAY_DYNAMIC_INDEXING: u32 = 29;
    const STORAGE_BUFFER_ARRAY_DYNAMIC_INDEXING: u32 = 30;
    for (needed, capability) in [
        (sampled_array, SAMPLED_IMAGE_ARRAY_DYNAMIC_INDEXING),
        (storage_array, STORAGE_BUFFER_ARRAY_DYNAMIC_INDEXING),
    ] {
        if needed
            && !words[5..]
                .as_chunks::<2>()
                .0
                .iter()
                .take_while(|w| w[0] == OP_CAPABILITY)
                .any(|w| w[1] == capability)
        {
            words.splice(5..5, [OP_CAPABILITY, capability]);
        }
    }
    Ok(words)
}
