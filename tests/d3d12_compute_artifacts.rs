#![cfg(windows)]
use hue::{Check,Session,Settings,ShaderBackend,target::SourceOs,syntax::{ExprKind,StmtKind}};
use std::{env,fs,path::{Path,PathBuf},time::SystemTime};
struct Scratch(PathBuf);
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn words(check:&Check)->Vec<u32>{
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let body=&check.project.functions.iter().find(|f|f.function.name=="compute_spirv").unwrap().function.body;
    let expression=body.tail.as_deref().or_else(||body.stmts.last().and_then(|s|match &s.kind{StmtKind::Return(Some(value))=>Some(value),_=>None}));
    let Some(ExprKind::Array(values))=expression.map(|x|&x.kind)else{panic!("expected embedded words")};
    values.iter().map(|v|match v.kind{ExprKind::Int(x)=>u32::try_from(x).unwrap(),_=>panic!("expected literal word")}).collect()
}
#[test]
#[ignore="requires explicit installed DXC and adjacent SDK companion DLLs; no GPU needed"]
fn checked_d3d12_compute_packet_and_warm_target_import(){
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let temp=Scratch(env::temp_dir().join(format!("hue-d3d12-compute-artifact-{}-{stamp}",std::process::id())));fs::create_dir(&temp.0).unwrap();
    let dxc=PathBuf::from(env::var_os("HUE_TEST_DXC").expect("explicit DXC"));
    let map=temp.0.join("map.huesl");
    let source="@compute @workgroup_size(7) fn transform(value:u32,index:u32)->u32 { let a=value*3u+index; return a^(a>>16u); }";
    fs::write(&map,source).unwrap();
    let artifact=temp.0.join("map.hdx");let module=temp.0.join("map_native.hue");
    let r=hue::dxil_artifact(&map,&temp.0,&artifact,&dxc).unwrap();
    assert_eq!(r["artifact"],"HDC1");assert_eq!(r["kind"],"compute");assert_eq!(r["workgroup_size"],7);
    assert_eq!(r["dxil_input_binding"],true);assert_eq!(r["stages"][0]["profile"],"cs_6_0");
    let bytes=fs::read(&artifact).unwrap();assert_eq!(&bytes[..4],b"HDC1");assert_eq!(&bytes[20..24],b"DXBC");
    let packet:Vec<u32>=bytes.chunks_exact(4).map(|v|u32::from_le_bytes(v.try_into().unwrap())).collect();
    assert_eq!(&packet[..5],&[0x31434448,(bytes.len()-20) as u32,7,1,0]);
    let generated=hue::dxil_module(&map,&temp.0,&module,&dxc).unwrap();assert_eq!(generated["artifact"],"Hue module");
    fs::write(temp.0.join("main.hue"),"use pkg::map; fn main()->u32 { let data=map::compute_spirv(); data[0] }").unwrap();
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    s.set_shared_proof_cache_path(temp.0.join("cache/proofs-v1.json"));
    s.set_shader_backend(ShaderBackend::D3d12{dxc:dxc.clone()});
    let root=temp.0.join("main.hue");
    assert_eq!(words(&s.check(&root,Settings::default())),packet);
    assert_eq!(words(&s.check(&root,Settings::default())),packet);
    s.set_shader_backend(ShaderBackend::Vulkan);
    let portable=words(&s.check(&root,Settings::default()));assert_eq!(portable[0],0x07230203);
    s.set_shader_backend(ShaderBackend::D3d12{dxc:dxc.clone()});
    assert_eq!(words(&s.check(&root,Settings::default())),packet);
    // Both paths consume the same checked map, including valid maps whose
    // unused input DXC can eliminate. Keep the canonical fixed ABI.
    fs::write(&map,"@compute @workgroup_size(1) fn transform(value:u32,index:u32)->u32 { return 42u; }").unwrap();
    let r=hue::dxil_artifact(&map,&temp.0,&artifact,&dxc).unwrap();assert_eq!(r["workgroup_size"],1);
    assert_eq!(r["dxil_input_binding"],false);
    let before=fs::read(&artifact).unwrap();
    assert!(hue::dxil_artifact_reachable_draw(&map,&temp.0,&artifact,&dxc).is_err());
    assert_eq!(fs::read(&artifact).unwrap(),before);
    fs::write(&map,"@compute @workgroup_size(257) fn transform(value:u32,index:u32)->u32 {return value+index;}").unwrap();
    assert!(hue::dxil_artifact(&map,&temp.0,&artifact,&dxc).is_err());
    assert_eq!(fs::read(&artifact).unwrap(),before);
    fs::write(&map,source).unwrap();
    assert_eq!(words(&s.check(&root,Settings::default())),packet);
    // Standalone generated .hue exposes the identical packet independently.
    fs::write(temp.0.join("main.hue"),"use pkg::map_native; fn main()->u32 { let data=map_native::compute_spirv(); data[0] }").unwrap();
    assert_eq!(words(&s.check(&root,Settings::default())),packet);
}
