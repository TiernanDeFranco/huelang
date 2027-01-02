//! Offline Metal graphics artifacts. The first supported ABI is a pulled
//! vertex/fragment pair with canonical draw data. Direct slots are the
//! portable fallback; optional Tier 2 tables use native binding-array lowering.
//! Portable u32 compute maps use their own fixed direct-buffer ABI; mesh is unsupported.
use super::{compute, constants, dxil, graphics, graphics_with_reachable_draw, modules, parse_module, checked, Source};
use naga::{back::msl, ShaderStage};
use serde_json::{Value, json};
use std::{fs, path::{Path, PathBuf}, process::Command};

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}
fn tool(args: &[&str]) -> Result<String, String> {
    let result = Command::new("/usr/bin/xcrun").args(["-sdk", "macosx"]).args(args)
        .output().map_err(|e| format!("Apple Metal SDK: {e}"))?;
    if !result.status.success() {
        return Err(format!("Apple Metal SDK: {}", String::from_utf8_lossy(&result.stderr)));
    }
    Ok(String::from_utf8_lossy(&result.stdout).into_owned())
}

pub fn metal_artifact(path: &Path, root: &Path, out: &Path) -> Result<Value, String> {
    metal_artifact_variant(path, root, out, false,false)
}
pub fn metal_bindless_artifact(path: &Path, root: &Path, out: &Path) -> Result<Value, String> {
    metal_artifact_variant(path, root, out, true,false)
}
pub fn metal_artifact_reachable_draw(path:&Path,root:&Path,out:&Path,bindless:bool)->Result<Value,String>{
    metal_artifact_variant(path,root,out,bindless,true)
}
fn metal_artifact_variant(path: &Path, root: &Path, out: &Path, bindless: bool, reachable:bool) -> Result<Value, String> {
    if !cfg!(target_os = "macos") { return Err("Metal offline compilation requires the Apple macOS SDK".into()); }
    if out.extension().is_none_or(|x| x != "metallib") { return Err("Metal output must be .metallib".into()); }
    let composed=modules::compose(path,root).map_err(|e|e.to_string())?;
    let graph_hash=blake3::hash(composed.text.as_bytes()).to_hex().to_string();
    let source=constants::specialize(composed).map_err(|e|e.to_string())?;
    if let Some(kernel)=compute::lower(&source).map_err(|e|e.to_string())?{
        if reachable{return Err("reachable draw reflection requires graphics".into());}
        let compute::LoweredCompute::Map(kernel)=kernel else{
            return Err("GPU-resident compute Metal emission is not yet supported".into());
        };
        if bindless{return Err("Metal portable compute uses direct storage buffers; bindless is unsupported".into());}
        return compute_artifact(&kernel,&graph_hash,out);
    }
    let g = graphics_with_reachable_draw(source,reachable).map_err(|e|e.to_string())?;
    if bindless && !g.lowered.native_storage_aliases.is_empty() {
        return Err("Metal mixed typed storage bindless unsupported; use direct storage".into());
    }
    if g.native.mesh.is_some() {
        return Err("Metal graphics currently supports vertex/fragment, not mesh stages".into());
    }
    let mut module = parse_module(&g.lowered.fallback).map_err(|e|e.to_string())?;
    // Metal and D3D12 use top-origin viewports. Preserve HueSL's canonical
    // positive-height Vulkan viewport by applying the same typed Y transform.
    dxil::normalize_vertex_y(&mut module)?;
    checked(&module,&g.lowered.fallback).map_err(|e|e.to_string())?;
    use naga::proc::{BoundsCheckPolicies, BoundsCheckPolicy::ReadZeroSkipWrite};
    let mut opts = msl::Options {
        lang_version: (2, 4), fake_missing_bindings: false,
        bounds_check_policies: BoundsCheckPolicies {
            index: ReadZeroSkipWrite, buffer: ReadZeroSkipWrite,
            image_load: ReadZeroSkipWrite, binding_array: ReadZeroSkipWrite,
        }, ..Default::default()
    };
    let mut resources = msl::BindingMap::new();
    let mut reflected = Vec::new();
    let mut buffer_size_slots = Vec::new();
    for (_, var) in module.global_variables.iter() {
        let Some(rb) = var.binding else { continue };
        let b = g.lowered.bindings.iter().find(|b| rb.group == 0 && rb.binding == u32::from(b.slot))
            .ok_or("Metal resource is not a reflected @draw binding")?;
        if b.slot >= 29 || b.offset != u32::from(b.slot)*4 {
            return Err("invalid Metal draw binding slot".into());
        }
        let target = match (&var.space, &module.types[var.ty].inner, b.kind) {
            (naga::AddressSpace::Storage { access }, _, 0) if *access == naga::StorageAccess::LOAD =>
                msl::BindTarget { buffer: Some(b.slot), ..Default::default() },
            (naga::AddressSpace::Handle, naga::TypeInner::Image {
                dim: naga::ImageDimension::D2, arrayed: false,
                class: naga::ImageClass::Sampled { kind: naga::ScalarKind::Float, multi: false }
            }, 1) => msl::BindTarget { texture: Some(b.slot), ..Default::default() },
            (naga::AddressSpace::Handle, naga::TypeInner::Sampler { comparison: false }, 2) =>
                msl::BindTarget { sampler: Some(msl::BindSamplerTarget::Resource(b.slot)), ..Default::default() },
            _ => return Err(format!("unsupported Metal binding {}", b.name)),
        };
        if module.types[var.ty].inner.needs_host_buffer_byte_size(&module.types) {
            // Naga emits one u32 byte-length for each runtime-sized global,
            // in module declaration order. Binding arrays are not accepted.
            if b.kind != 0 || matches!(module.types[var.ty].inner,naga::TypeInner::BindingArray { .. }) {
                return Err("unsupported Metal runtime-sized binding".into());
            }
            buffer_size_slots.push(b.slot);
        }
        // Naga's MSL runtime-array check assumes at least one element is
        // present (the WebGPU minimum binding-size contract). Publish that
        // minimum so the native host cannot bind an undersized range.
        let min_bytes = if b.kind == 0 { module.types[var.ty].inner.size(module.to_ctx()) } else { 0 };
        reflected.push(json!({"name":b.name,"slot":b.slot,"push_offset":b.offset,"resource_type":b.kind,"min_bytes":min_bytes}));
        resources.insert(rb, target);
    }
    let storage_native=bindless&&g.lowered.bindings.iter().any(|b|b.kind==0);
    let metal_storage_source=if storage_native{
        // The explicit guard helpers preserve read-zero, and Naga's Restrict
        // path keeps its own descriptor and dynamic-array clamps as defense
        // in depth. No unchecked writer policy is used.
        opts.bounds_check_policies.buffer=naga::proc::BoundsCheckPolicy::Restrict;
        Some(super::metal_storage::lower(&g.lowered.bindless,&g.lowered.bindings)?)
    }else{None};
    let texture_native=bindless&&super::metal_texture::needs_lowering(&g.lowered.bindless,&g.lowered.bindings);
    let metal_texture_source=if texture_native{
        Some(super::metal_texture::lower(metal_storage_source.as_ref().unwrap_or(&g.lowered.bindless),&g.lowered.bindings)?)
    }else{None};
    if bindless {
        if g.lowered.bindings.is_empty() {
            return Err("Metal bindless variant requires reflected draw resources".into());
        }
        let native_source=metal_texture_source.as_ref().or(metal_storage_source.as_ref()).unwrap_or(&g.lowered.bindless);
        module = parse_module(native_source).map_err(|e|if storage_native{
            format!("Metal storage bindless unsupported: {e}; use direct storage")
        }else{e.to_string()})?;
        if storage_native{super::metal_storage::validate(&module,&g.lowered.bindings)?;}
        if texture_native{
            super::metal_texture::validate(&module,&g.lowered.bindings)?;
            opts.bounds_check_policies.binding_array=naga::proc::BoundsCheckPolicy::Restrict;
        }
        dxil::normalize_vertex_y(&mut module)?;
        resources.clear();
        for (_, var) in module.global_variables.iter() {
            let Some(rb) = var.binding else { continue };
            let naga::TypeInner::BindingArray { base, size: naga::ArraySize::Constant(size) } = module.types[var.ty].inner else {
                return Err("Metal bindless variant requires canonical fixed binding arrays".into());
            };
            let supported = match (&var.space, &module.types[base].inner, rb.binding, size.get()) {
                (naga::AddressSpace::Storage { access }, naga::TypeInner::Struct{..}, 0, 512)
                    if storage_native && *access==naga::StorageAccess::LOAD => true,
                (naga::AddressSpace::Handle, naga::TypeInner::Image {
                    dim: naga::ImageDimension::D2, arrayed: false,
                    class: naga::ImageClass::Sampled { kind: naga::ScalarKind::Float, multi: false }
                }, 1, 256) => true,
                (naga::AddressSpace::Handle, naga::TypeInner::Sampler { comparison: false }, 2, 128) => true,
                _ => false,
            };
            if rb.group != 0 || !supported {
                return Err("unsupported Metal bindless heap shape".into());
            }
            // Naga emits its single-field argument-buffer wrapper for each
            // array. All three arrays are native Metal buffer arguments.
            resources.insert(rb, msl::BindTarget { buffer: Some(rb.binding as u8), ..Default::default() });
        }
    }
    if super::is_depth_only(&module)!=g.native.depth_only {
        return Err("Metal reflected graphics class differs from native fragment".into());
    }
    let info = checked(&module,if bindless {metal_texture_source.as_ref().or(metal_storage_source.as_ref()).unwrap_or(&g.lowered.bindless)} else {&g.lowered.fallback}).map_err(|e|e.to_string())?;
    let mut entries = Vec::new();
    for ep in &module.entry_points {
        if !matches!(ep.stage, ShaderStage::Vertex | ShaderStage::Fragment) {
            return Err("Metal graphics v1 requires vertex and fragment stages".into());
        }
        opts.per_entry_point_map.insert(ep.name.clone(), msl::EntryPointResources {
            resources: resources.clone(), immediates_buffer: Some(29),
            sizes_buffer: Some(30),
        });
    }
    let pipeline = msl::PipelineOptions { vertex_pulling_transform: false, ..Default::default() };
    let (msl_text, translation) = msl::write_string(&module, &info, &opts, &pipeline)
        .map_err(|e| e.to_string())?;
    for (ep, entry) in module.entry_points.iter().zip(translation.entry_point_names) {
        entries.push(json!({"stage": if ep.stage==ShaderStage::Vertex {"vertex"} else {"fragment"},
            "entry": entry.map_err(|e| format!("{e:?}"))?}));
    }
    let (bytes,version)=write_library(&msl_text,out)?;
    let mut report=json!({"kind":"graphics","backend":"metal","binding_model":if bindless {"tier2_argument_tables"} else {"direct"},
        "heap_capacities":if bindless {json!([512,256,128])} else {Value::Null},
        "draw_size":(g.lowered.bindings.len()+g.values.words.len())*4,
        "immediates_buffer":29,"sizes_buffer":30,"buffer_size_slots":buffer_size_slots,
        "bindings":reflected,"entries":entries,
        "layout_id":g.layout_id,"bytes":bytes.len(),"source_graph_blake3":graph_hash,
        "metal_tool_version":version.trim(),"artifact_blake3":blake3::hash(&bytes).to_hex().to_string()});
    if g.native.depth_only {report["graphics_class"]=json!("depth_only");}
    if reachable {report["draw_reflection"]=json!("entry_reachable_v1");}
    Ok(report)
}


// Publish only a complete SDK-produced MTLB. Both graphics and compute share
// this offline path; failure leaves a previous artifact untouched.
fn write_library(msl_text:&str,out:&Path)->Result<(Vec<u8>,String),String>{
    write_library_with_fp(msl_text,out,false)
}
fn write_library_with_fp(msl_text:&str,out:&Path,strict_fp:bool)->Result<(Vec<u8>,String),String>{
    let version = tool(&["metal", "--version"])?;
    let parent = out.parent().filter(|p|!p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let parent = parent.canonicalize().map_err(|e|e.to_string())?;
    let stamp=std::time::SystemTime::UNIX_EPOCH.elapsed().map_err(|e|e.to_string())?.as_nanos();
    let scratch=parent.join(format!(".hue-metal-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).map_err(|e|e.to_string())?;
    let scratch=Scratch(scratch);
    let msl=scratch.0.join("shader.metal");
    let air=scratch.0.join("shader.air");
    let lib=scratch.0.join("shader.metallib");
    fs::write(&msl, msl_text).map_err(|e|e.to_string())?;
    let text = |p: &Path| p.to_str().map(str::to_owned).ok_or("Metal work path is not UTF-8");
    if strict_fp {
        tool(&["metal","-std=macos-metal2.4","-fno-fast-math","-ffp-contract=off","-c",&text(&msl)?,"-o",&text(&air)?])?;
    }else {
        tool(&["metal","-std=macos-metal2.4","-c",&text(&msl)?,"-o",&text(&air)?])?;
    }
    tool(&["metallib",&text(&air)?,"-o",&text(&lib)?])?;
    let bytes=fs::read(&lib).map_err(|e|e.to_string())?;
    if bytes.len()>16*1024*1024 || !bytes.starts_with(b"MTLB") {
        return Err("invalid or oversized Metal library".into());
    }
    fs::rename(&lib,out).map_err(|e|e.to_string())?;
    Ok((bytes,version))
}

pub(super) fn compute_artifact(kernel:&compute::LoweredKernel,graph:&str,out:&Path)->Result<Value,String>{
    compute_artifact_raw(&kernel.module,&kernel.source,kernel.width,graph,out,false,false,false)
}
fn compute_artifact_raw(module:&naga::Module,source:&Source,width:u32,graph:&str,out:&Path,strict_fp:bool,native16:bool,native64:bool)->Result<Value,String>{
    use naga::proc::{BoundsCheckPolicies,BoundsCheckPolicy::ReadZeroSkipWrite};
    let caps=if native16{naga::valid::Capabilities::SHADER_INT16}else if native64{naga::valid::Capabilities::SHADER_INT64}else{naga::valid::Capabilities::empty()};
    let info=super::checked_profile(module,source,caps).map_err(|e|e.to_string())?;
    let ep=module.entry_points.first().ok_or("missing Metal compute entry")?;
    let mut resources=msl::BindingMap::new();
    let mut size_slots=Vec::new();
    for(_,var)in module.global_variables.iter(){
        let Some(rb)=var.binding else {continue};
        if rb.group!=0||rb.binding>1 || !matches!(var.space,naga::AddressSpace::Storage{..})
            || !module.types[var.ty].inner.needs_host_buffer_byte_size(&module.types){
            return Err("invalid Metal compute map binding".into());
        }
        resources.insert(rb,msl::BindTarget{buffer:Some(rb.binding as u8),mutable:rb.binding==1,..Default::default()});
        size_slots.push(rb.binding);
    }
    if ep.stage!=ShaderStage::Compute||size_slots!=[0,1]||ep.workgroup_size!=[width,1,1]{
        return Err("invalid Metal compute map reflection".into());
    }
    let mut opts=msl::Options{lang_version:(2,4),fake_missing_bindings:false,
        bounds_check_policies:BoundsCheckPolicies{index:ReadZeroSkipWrite,buffer:ReadZeroSkipWrite,
            image_load:ReadZeroSkipWrite,binding_array:ReadZeroSkipWrite},..Default::default()};
    opts.per_entry_point_map.insert(ep.name.clone(),msl::EntryPointResources{
        resources,immediates_buffer:Some(29),sizes_buffer:Some(30)});
    let (text,translation)=msl::write_string(module,&info,&opts,&msl::PipelineOptions{
        vertex_pulling_transform:false,..Default::default()}).map_err(|e|e.to_string())?;
    let entry=translation.entry_point_names.into_iter().next().ok_or("missing Metal compute entry name")?
        .map_err(|e|format!("{e:?}"))?;
    let(bytes,version)=write_library_with_fp(&text,out,strict_fp)?;
    Ok(json!({"kind":"compute","backend":"metal","binding_model":"direct","workgroup_size":width,
        "bindings":[{"slot":0,"access":"read"},{"slot":1,"access":"read_write"}],
        "immediates_buffer":29,"sizes_buffer":30,"buffer_size_slots":[0,1],
        "entries":[{"stage":"compute","entry":entry}],"bytes":bytes.len(),
        "source_graph_blake3":graph,"metal_tool_version":version.trim(),
        "artifact_blake3":blake3::hash(&bytes).to_hex().to_string()}))
}
pub(super) fn compute_packet(report:&Value,bytes:&[u8])->Result<Vec<u32>,String>{
    let entry=report["entries"][0]["entry"].as_str().ok_or("missing Metal compute entry")?;
    if entry.is_empty()||entry.len()>255||!entry.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_')
        ||bytes.len()>16*1024*1024||!bytes.starts_with(b"MTLB"){return Err("invalid Metal compute packet".into());}
    let width=report["workgroup_size"].as_u64().ok_or("missing Metal workgroup size")?;
    if !(1..=256).contains(&width){return Err("invalid Metal compute width".into());}
    // HMC1: magic, library bytes, entry bytes (NUL included), declared map
    // workgroup width, reserved zero. Entry and MTLB padded independently.
    let mut words=vec![0x31434d48,bytes.len() as u32,entry.len() as u32+1,width as u32,0];
    let mut name=entry.as_bytes().to_vec();name.push(0);
    for mut data in [name,bytes.to_vec()]{
        while data.len()%4!=0{data.push(0);}
        words.extend(data.chunks_exact(4).map(|b|u32::from_le_bytes(b.try_into().unwrap())));
    }
    Ok(words)
}

// The imported packet uses the same canonical Draw, pack and Program fields as
// the generic render::pipeline macro. The native bridge recognizes the packet
// magic and unwraps the library/entry metadata, never treating MTLB as SPIR-V.
pub(super) fn tool_identity() -> Result<String,String> {
    if !cfg!(target_os="macos") {return Err("Metal shader imports require the installed Apple macOS SDK".into());}
    let mut identity=tool(&["metal","--version"])?;
    identity.push_str(&tool(&["--show-sdk-path"])?);
    identity.push_str(&tool(&["--show-sdk-version"])?);
    for name in ["metal","metallib"]{
        let path=tool(&["--find",name])?;
        identity.push_str(path.trim());
        identity.push_str(&blake3::hash(&fs::read(path.trim()).map_err(|e|e.to_string())?).to_hex().to_string());
    }
    Ok(identity)
}
fn packet(report:&Value,bytes:&[u8],stage:&str,native:bool)->Result<Vec<u32>,String>{
    let entry=report["entries"].as_array().ok_or("Metal entries absent")?.iter()
        .find(|e|e["stage"]==stage).and_then(|e|e["entry"].as_str()).ok_or("Metal entry absent")?;
    if entry.len()>255||!entry.bytes().all(|b|b.is_ascii_alphanumeric()||b==b'_')||bytes.len()>16*1024*1024{return Err("invalid native shader packet".into());}
    let mut words=vec![0u32;37];
    words[0]=if native{0x31424d48}else{0x31544d48};words[1]=bytes.len() as u32;words[2]=entry.len() as u32+1;
    words[3]=report["draw_size"].as_u64().ok_or("missing draw size")? as u32;
    for b in report["bindings"].as_array().ok_or("missing Metal reflection")?{
        let slot=b["slot"].as_u64().ok_or("missing reflection slot")? as usize;
        if slot>=16{return Err("Metal reflection slot exceeds ABI".into());}
        words[4+slot]=b["min_bytes"].as_u64().ok_or("missing min bytes")? as u32;
    }
    let sizes=report["buffer_size_slots"].as_array().ok_or("missing Metal sizes")?;
    if sizes.len()>16{return Err("Metal sizes exceed ABI".into());}
    words[20]=sizes.len() as u32;
    for(i,v)in sizes.iter().enumerate(){words[21+i]=v.as_u64().ok_or("missing Metal size slot")? as u32;}
    let mut name=entry.as_bytes().to_vec();name.push(0);
    for mut data in [name,bytes.to_vec()] {
        while data.len()%4!=0 {data.push(0);}
        words.extend(data.chunks_exact(4).map(|b|u32::from_le_bytes(b.try_into().unwrap())));
    }
    Ok(words)
}
pub(super) fn typed_compute_words(module:&naga::Module,source:&Source,width:u32,graph:&str,strict_fp:bool,native16:bool,native64:bool)->Result<Vec<u32>,String>{
    let identity=tool_identity()?;
    let stamp=std::time::SystemTime::UNIX_EPOCH.elapsed().map_err(|e|e.to_string())?.as_nanos();
    let work=std::env::temp_dir().join(format!("hue-metal-typed-{}-{stamp}",std::process::id()));
    fs::create_dir(&work).map_err(|e|e.to_string())?;
    let work=Scratch(work);let path=work.0.join("typed.metallib");
    // The graph identity comes from exact current checked Hue IR, not source
    // tokens or the generated CPU implementation.
    let report=compute_artifact_raw(module,source,width,graph,&path,strict_fp,native16,native64)?;
    let data=fs::read(&path).map_err(|e|e.to_string())?;
    if tool_identity()?!=identity{return Err("Apple shader toolchain changed during typed kernel emission".into());}
    compute_packet(&report,&data)
}

pub(super) fn imported_module(path:&Path,root:&Path,source:&str,identity:&str)->Result<String,String>{
    use std::fmt::Write;
    let composed=modules::compose(path,root).map_err(|e|e.to_string())?;
    if composed.text!=source{return Err("Metal shader source changed during import".into());}
    let specialized=constants::specialize(composed).map_err(|e|e.to_string())?;
    let graph=blake3::hash(source.as_bytes()).to_hex().to_string();
    let stamp=std::time::SystemTime::UNIX_EPOCH.elapsed().map_err(|e|e.to_string())?.as_nanos();
    let work=std::env::temp_dir().join(format!("hue-metal-import-{}-{stamp}",std::process::id()));
    fs::create_dir(&work).map_err(|e|e.to_string())?;
    let work=Scratch(work);
    let path_direct=work.0.join("direct.metallib");
    if let Some(kernel)=compute::lower(&specialized).map_err(|e|e.to_string())?{
        let compute::LoweredCompute::Map(kernel)=kernel else{
            return Err("GPU-resident compute Metal emission is not yet supported".into());
        };
        let report=compute_artifact(&kernel,&graph,&path_direct)?;
        let data=fs::read(path_direct).map_err(|e|e.to_string())?;
        if tool_identity()?!=identity||modules::compose(path,root).map_err(|e|e.to_string())?.text!=source{
            return Err("Metal shader source or Apple toolchain changed during import".into());
        }
        let words=compute_packet(&report,&data)?;
        let result=compute::generated(kernel.cpu,kernel.width,&words);
        if result.len()>16*1024*1024{return Err("Metal shader module exceeds 16 MiB".into());}
        return Ok(result);
    }
    let g=graphics(specialized).map_err(|e|e.to_string())?;
    let direct=metal_artifact(path,root,&path_direct)?;
    if direct["source_graph_blake3"]!=graph||direct["layout_id"]!=g.layout_id{return Err("Metal shader source changed during import".into());}
    let data=fs::read(path_direct).map_err(|e|e.to_string())?;
    let storage_supported=if !g.lowered.native_storage_aliases.is_empty() {
        // The one typed storage argument-table lowering cannot alias
        // different element types. Keep the checked direct import only.
        false
    } else if g.lowered.bindings.iter().any(|b|b.kind==0){
        // Unsupported pointer/array shapes retain the portable direct variant.
        super::metal_storage::lower(&g.lowered.bindless,&g.lowered.bindings).ok().is_some_and(|source|
            parse_module(&source).ok().is_some_and(|module|
                checked(&module,&source).is_ok()&&super::metal_storage::validate(&module,&g.lowered.bindings).is_ok()))
    }else{true};
    let native=if !g.lowered.bindings.is_empty()&&storage_supported{
        let native_path=work.0.join("native.metallib");
        let report=metal_bindless_artifact(path,root,&native_path)?;
        for key in ["source_graph_blake3","layout_id","draw_size","bindings","buffer_size_slots"]{
            if report[key]!=direct[key]{return Err("Metal variant reflection or source changed during import".into());}
        }
        Some((report,fs::read(native_path).map_err(|e|e.to_string())?))
    }else{None};
    if tool_identity()?!=identity||modules::compose(path,root).map_err(|e|e.to_string())?.text!=source{
        return Err("Metal shader source or Apple toolchain changed during import".into());
    }
    let mut out=String::from("use std::render::AutoBind;\n");
    writeln!(out,"pub fn layout_id() -> u64 {{ {} }}",g.layout_id).unwrap();
    let mut fields=String::new();
    for (mode,report) in [("bindless",native.as_ref().map(|(r,b)|(r,b.as_slice()))),("fallback",Some((&direct,data.as_slice())))]{
        for stage in ["vertex","fragment"]{
            let words=if let Some((r,b))=report {packet(r,b,stage,mode=="bindless")?}else{Vec::new()};
            let stage=if g.native.depth_only{if stage=="vertex" {"depth_vertex"} else {"depth_fragment"}}else{stage};
            super::emit_words(&mut out,stage,mode,&words);
            writeln!(fields,"    pub {stage}_{mode}: [u32; {}],",words.len()).unwrap();
        }
    }
    super::emit_draw(&mut out,&g.lowered,&g.values);
    if g.native.depth_only {
        writeln!(out,"pub struct DepthProgram {{\n{fields}    pub bindings: [AutoBind; {}],\n    pub draw_size: u32,\n}}",g.lowered.bindings.len()).unwrap();
        out.push_str("pub fn program() -> DepthProgram { DepthProgram { depth_vertex_bindless: depth_vertex_bindless(), depth_fragment_bindless: depth_fragment_bindless(), depth_vertex_fallback: depth_vertex_fallback(), depth_fragment_fallback: depth_fragment_fallback(), bindings: bindings(), draw_size: draw_size() } }\n");
        if out.len()>16*1024*1024{return Err("Metal shader module exceeds 16 MiB".into());}
        return Ok(out);
    }
    writeln!(out,"pub struct Program {{\n{fields}    pub bindings: [AutoBind; {}],\n    pub draw_size: u32,\n}}",g.lowered.bindings.len()).unwrap();
    out.push_str("pub fn program() -> Program { Program { vertex_bindless: vertex_bindless(), fragment_bindless: fragment_bindless(), vertex_fallback: vertex_fallback(), fragment_fallback: fragment_fallback(), bindings: bindings(), draw_size: draw_size() } }\n");
    if out.len()>16*1024*1024{return Err("Metal shader module exceeds 16 MiB".into());}
    Ok(out)
}
