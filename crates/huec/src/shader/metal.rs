//! Offline Metal graphics artifacts. The first supported ABI is a pulled
//! vertex/fragment pair with the canonical inline value payload, but no
//! resource arrays. Unsupported resources/mesh/compute fail explicitly.
use super::{constants, dxil, graphics, modules, parse_module, checked};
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
    if !cfg!(target_os = "macos") { return Err("Metal offline compilation requires the Apple macOS SDK".into()); }
    if out.extension().is_none_or(|x| x != "metallib") { return Err("Metal output must be .metallib".into()); }
    let source = constants::specialize(modules::compose(path,root).map_err(|e|e.to_string())?)
        .map_err(|e|e.to_string())?;
    let graph_hash = blake3::hash(source.text.as_bytes()).to_hex().to_string();
    let g = graphics(source).map_err(|e|e.to_string())?;
    if !g.lowered.bindings.is_empty() || g.native.mesh.is_some() {
        return Err("Metal graphics v1 supports inline draw values, not resource bindings or mesh stages".into());
    }
    let mut module = parse_module(&g.lowered.fallback).map_err(|e|e.to_string())?;
    // Metal and D3D12 use top-origin viewports. Preserve HueSL's canonical
    // positive-height Vulkan viewport by applying the same typed Y transform.
    dxil::normalize_vertex_y(&mut module)?;
    let info = checked(&module,&g.lowered.fallback).map_err(|e|e.to_string())?;
    let mut opts = msl::Options { lang_version: (2, 4), fake_missing_bindings: false, ..Default::default() };
    let mut entries = Vec::new();
    for ep in &module.entry_points {
        if !matches!(ep.stage, ShaderStage::Vertex | ShaderStage::Fragment) {
            return Err("Metal graphics v1 requires vertex and fragment stages".into());
        }
        opts.per_entry_point_map.insert(ep.name.clone(), msl::EntryPointResources {
            immediates_buffer: Some(29), ..Default::default()
        });
    }
    let pipeline = msl::PipelineOptions { vertex_pulling_transform: false, ..Default::default() };
    let (msl_text, translation) = msl::write_string(&module, &info, &opts, &pipeline)
        .map_err(|e| e.to_string())?;
    for (ep, entry) in module.entry_points.iter().zip(translation.entry_point_names) {
        entries.push(json!({"stage": if ep.stage==ShaderStage::Vertex {"vertex"} else {"fragment"},
            "entry": entry.map_err(|e| format!("{e:?}"))?}));
    }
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
    fs::write(&msl, &msl_text).map_err(|e|e.to_string())?;
    let text = |p: &Path| p.to_str().map(str::to_owned).ok_or("Metal work path is not UTF-8");
    tool(&["metal","-std=macos-metal2.4","-c",&text(&msl)?,"-o",&text(&air)?])?;
    tool(&["metallib",&text(&air)?,"-o",&text(&lib)?])?;
    let bytes=fs::read(&lib).map_err(|e|e.to_string())?;
    if bytes.len()>16*1024*1024 || !bytes.starts_with(b"MTLB") {
        return Err("invalid or oversized Metal library".into());
    }
    fs::rename(&lib,out).map_err(|e|e.to_string())?;
    Ok(json!({"kind":"graphics","backend":"metal","binding_model":"inline_values",
        "draw_size":g.values.words.len()*4,"immediates_buffer":29,"entries":entries,
        "layout_id":g.layout_id,"bytes":bytes.len(),"source_graph_blake3":graph_hash,
        "metal_tool_version":version.trim(),"artifact_blake3":blake3::hash(&bytes).to_hex().to_string()}))
}
