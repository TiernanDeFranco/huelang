//! Offline shader reports and compatible graphics pipeline reloads.
use super::{Stages, compute, constants, draw, graphics_with_reachable_draw, modules, push};
use naga::{AddressSpace, Module, TypeInner};
use serde_json::{Value, json};
use std::path::Path;

// Hash storage types structurally. Arena indices can change after editing a
// helper. Arrays of records must still invalidate a reload after a stride,
// field or offset change, even if their @draw handle has the same name.
pub(super) fn storage_signature(module: &Module) -> blake3::Hash {
    let mut hashes = Vec::<blake3::Hash>::new();
    for (_, ty) in module.types.iter() {
        let mut hash = blake3::Hasher::new();
        match &ty.inner {
            TypeInner::Array { base, size, stride } => {
                hash.update(format!("array:{size:?}:{stride}").as_bytes());
                hash.update(hashes[base.index()].as_bytes());
            }
            TypeInner::Struct { members, span } => {
                hash.update(format!("struct:{span}").as_bytes());
                for member in members {
                    hash.update(format!("{:?}:{}", member.name, member.offset).as_bytes());
                    hash.update(hashes[member.ty.index()].as_bytes());
                }
            }
            other => {
                hash.update(format!("{other:?}").as_bytes());
            }
        }
        hashes.push(hash.finalize());
    }
    let mut hash = blake3::Hasher::new();
    for (_, global) in module.global_variables.iter() {
        if matches!(global.space, AddressSpace::Storage { .. }) {
            hash.update(hashes[global.ty.index()].as_bytes());
        }
    }
    hash.finalize()
}

pub(super) fn layout_id(bindings: &[draw::Binding], values: &push::Layout, stages: &Stages) -> u64 {
    let mut hash = blake3::Hasher::new();
    if stages.depth_only { hash.update(b"HueSL.depth-only.draw.v1"); }
    else { hash.update(b"HueSL.draw.v1"); }
    hash.update(stages.storage.as_bytes());
    hash.update(&[u8::from(stages.mesh.is_some())]);
    for binding in bindings {
        hash.update(&[binding.slot, binding.kind]);
        hash.update(binding.name.as_bytes());
        hash.update(&[0]);
    }
    hash.update(values.fields.as_bytes());
    for word in &values.words {
        hash.update(word.as_bytes());
        hash.update(&[0]);
    }
    u64::from_le_bytes(hash.finalize().as_bytes()[..8].try_into().unwrap())
}

fn report(stage: &str, words: &[u32]) -> Value {
    let mut stream = &words[5..];
    let mut instructions = 0;
    while let Some(first) = stream.first() {
        let count = (first >> 16) as usize;
        if count == 0 || count > stream.len() {
            break;
        }
        instructions += 1;
        stream = &stream[count..];
    }
    json!({"stage": stage, "bytes": std::mem::size_of_val(words), "instructions": instructions})
}

fn bytes(words: &[u32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_le_bytes()).collect()
}

/// Compile with the same import, validation and specialization path as a Hue
/// build. Graphics produce an HSP1 development bundle. Compute produces SPIR-V.
pub fn shader_artifact(path: &Path, root: &Path) -> Result<(Value, Vec<u8>), String> {
    shader_artifact_mode(path,root,false)
}
pub fn shader_artifact_reachable_draw(path: &Path, root: &Path) -> Result<(Value, Vec<u8>), String> {
    shader_artifact_mode(path,root,true)
}
fn shader_artifact_mode(path: &Path, root: &Path, reachable: bool) -> Result<(Value, Vec<u8>), String> {
    let compile = || -> Result<_, super::ShaderError> {
        let source = constants::specialize(modules::compose(path, root)?)?;
        if let Some(kernel) = compute::compile(&source)? {
            if reachable {return Err(source.error(0,"reachable draw reflection requires graphics"));}
            if let Some(reflection)=kernel.resident{
                let mut value=reflection.report();
                value["stages"]=json!([report("compute",&kernel.words)]);
                return Ok((value,bytes(&reflection.packet(&kernel.words))));
            }
            return Ok((
                json!({"kind":"compute", "workgroup_size":kernel.width,
                "stages":[report("compute", &kernel.words)]}),
                bytes(&kernel.words),
            ));
        }
        let program = graphics_with_reachable_draw(source,reachable)?;
        let native = &program.native;
        let fallback = program.fallback.as_ref().unwrap_or(native);
        let bindings = &program.lowered.bindings;
        let layout = program.layout_id;
        let push_size = (bindings.len() + program.values.words.len()) as u32 * 4;
        let stages: [(&str, &[u32]); 6] = [
            ("vertex_bindless", &native.vertex),
            ("fragment_bindless", &native.fragment),
            ("vertex_fallback", &fallback.vertex),
            ("fragment_fallback", &fallback.fragment),
            ("mesh_bindless", native.mesh.as_deref().unwrap_or_default()),
            (
                "mesh_fallback",
                fallback.mesh.as_deref().unwrap_or_default(),
            ),
        ];
        let mut words = vec![
            if native.depth_only {0x31445348} else {0x31505348}, // HSD1 vs HSP1
            layout as u32,
            (layout >> 32) as u32,
            push_size,
            bindings.len() as u32,
            0,
        ];
        words.extend(stages.iter().map(|(_, code)| code.len() as u32));
        let mut resources = Vec::new();
        for binding in bindings {
            words.extend([binding.offset, binding.slot.into(), binding.kind.into()]);
            resources.push(json!({"name":binding.name,"offset":binding.offset,
                "kind":(["buffer","texture","sampler"][binding.kind as usize])}));
        }
        let mut stats = Vec::new();
        for (name, code) in stages {
            if !code.is_empty() {
                stats.push(report(name, code));
                words.extend_from_slice(code);
            }
        }
        let mut report=json!({"kind":"graphics", "layout_id":format!("{layout:016x}"),
                "draw_bytes":push_size, "resources":resources, "stages":stats});
        if native.depth_only { report["artifact"]=json!("HSD1"); report["graphics_class"]=json!("depth_only"); }
        if reachable {report["draw_reflection"]=json!("entry_reachable_v1");}
        Ok((report,bytes(&words)))
    };
    compile().map_err(|error| modules::diagnostic_names(&error.to_string()))
}
