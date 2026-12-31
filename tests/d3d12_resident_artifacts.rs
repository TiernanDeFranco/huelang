#![cfg(windows)]
use hue::{Check,Session,Settings,ShaderBackend,syntax::{ExprKind,StmtKind}};
use std::{env,fs,path::{Path,PathBuf},process::Command,time::SystemTime};
struct Scratch(PathBuf);
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn words(check:&Check)->Vec<u32>{
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let body=&check.project.functions.iter().find(|f|f.function.name=="compute_artifact").unwrap().function.body;
    let expression=body.tail.as_deref().or_else(||body.stmts.last().and_then(|s|match &s.kind{StmtKind::Return(Some(value))=>Some(value),_=>None}));
    let Some(ExprKind::Array(values))=expression.map(|v|&v.kind)else{panic!("expected embedded resident packet")};
    values.iter().map(|v|match v.kind{ExprKind::Int(x)=>u32::try_from(x).unwrap(),_=>panic!("expected literal word")}).collect()
}
fn packet(bytes:&[u8])->Vec<u32>{bytes.chunks_exact(4).map(|v|u32::from_le_bytes(v.try_into().unwrap())).collect()}
#[test]
#[ignore="requires explicit installed SDK DXC and companion DLLs; compile-time proof only"]
fn d3d12_resident_packet_native_compiler_and_retarget(){
    let temp=Scratch(env::temp_dir().join(format!("hue-d3d12-resident-{}-{}",std::process::id(),SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos())));fs::create_dir(&temp.0).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/vulkan");
    let dxc=PathBuf::from(env::var_os("HUE_TEST_DXC").expect("explicit DXC"));
    let first=temp.0.join("kernel.huesl");let main=temp.0.join("main.hue");let artifact=temp.0.join("kernel.hcr");let standalone=temp.0.join("native.hue");
    let source=fs::read_to_string(root.join("resident-first.huesl")).unwrap();fs::write(&first,&source).unwrap();fs::write(&main,"use pkg::kernel; fn main()->u32 { let data=kernel::compute_artifact(); data[0] }").unwrap();
    let report=hue::dxil_artifact(&first,&temp.0,&artifact,&dxc).unwrap();assert_eq!(report["artifact"],"HCR1");assert_eq!(report["backend"],"d3d12");assert_eq!(report["workgroup_size"],7);assert_eq!(report["dispatch_extent"],35);
    assert_eq!(report["bindings"][0]["stride"],48);assert_eq!(report["bindings"][1]["min_bytes"],1680);
    let bytes=fs::read(&artifact).unwrap();let code=packet(&bytes);assert_eq!(&code[..6],&[0x31524348,1,2,7,35,2]);assert_eq!(&bytes[88..92],b"DXBC");
    let (vulkan_report,vulkan)=hue::shader_artifact(&first,&temp.0).unwrap();assert_eq!(vulkan_report["backend"],"vulkan");let vw=packet(&vulkan);assert_eq!(&vw[8..22],&code[8..22]);assert_eq!(vw[2],1);assert_eq!(vw[22],0x07230203);
    let stage=temp.0.join("resident.dxil");fs::write(&stage,&bytes[88..]).unwrap();let run=Command::new(&dxc).arg("-dumpbin").arg(&stage).output().unwrap();assert!(run.status.success(),"{}",String::from_utf8_lossy(&run.stderr));let text=String::from_utf8_lossy(&run.stdout);assert!(text.contains("NumThreads=(7,1,1)")||text.contains("NumThreads=(7, 1, 1)"),"{text}");for offset in ["48","16","32"]{assert!(text.lines().any(|line|line.contains("i32")&&(line.contains("mul ")||line.contains("add ")||line.contains("or ")||line.contains("BufferLoad")||line.contains("BufferStore"))&&line.split(|c:char|c.is_ascii_whitespace()||c==','||c=='('||c==')').any(|v|v==offset)),"missing address operand {offset}: {text}");}
    let mut s=Session::default();s.set_shared_proof_cache_path(temp.0.join("cache/proofs.json"));s.set_shader_backend(ShaderBackend::D3d12{dxc:dxc.clone()});assert_eq!(words(&s.check(&main,Settings::default())),code);assert_eq!(words(&s.check(&main,Settings::default())),code);
    s.set_shader_backend(ShaderBackend::Vulkan);assert_eq!(words(&s.check(&main,Settings::default())),vw);s.set_shader_backend(ShaderBackend::D3d12{dxc:dxc.clone()});assert_eq!(words(&s.check(&main,Settings::default())),code);
    assert!(hue::dxil_artifact(&first,&temp.0,&temp.0.join("wrong.hdx"),&dxc).is_err());
    assert!(hue::dxil_artifact_reachable_draw(&first,&temp.0,&artifact,&dxc).is_err());
    fs::write(&first,source.replace("moved[id.x]","moved[id.x+1u]")).unwrap();assert!(hue::dxil_artifact(&first,&temp.0,&artifact,&dxc).is_err());assert_eq!(fs::read(&artifact).unwrap(),bytes);assert!(!s.check(&main,Settings::default()).diagnostics.is_empty());
    fs::write(&first,source.replace("Row(input.pos+vec2f(0.25,0.5),input.color,input.age+1u)","Row(vec2f(0.25,0.5),vec4f(0.0),1u)")).unwrap();
    let missing=hue::dxil_artifact(&first,&temp.0,&artifact,&dxc).unwrap_err();assert!(missing.contains("invalid or missing resident compute binding reflection"),"{missing}");assert_eq!(fs::read(&artifact).unwrap(),bytes);
    fs::write(&first,&source).unwrap();assert_eq!(words(&s.check(&main,Settings::default())),code);
    // No fake runtime execution: standalone import embeds the actual packet.
    hue::dxil_module(&first,&temp.0,&standalone,&dxc).unwrap();fs::write(&main,"use pkg::native; fn main()->u32 { let data=native::compute_artifact(); data[0] }").unwrap();assert_eq!(words(&s.check(&main,Settings::default())),code);
    let second=temp.0.join("second.huesl");fs::copy(root.join("resident-second.huesl"),&second).unwrap();let report=hue::dxil_artifact(&second,&temp.0,&temp.0.join("second.hcr"),&dxc).unwrap();assert_eq!(report["workgroup_size"],8);
    for (name,source,stride) in [
        ("vec3",r#"@group(0) @binding(0) var<storage,read> src:array<vec3f,35>;
@group(0) @binding(1) var<storage,read_write> dst:array<vec3f,35>;
@compute @workgroup_size(7) fn advance(@builtin(global_invocation_id) id:vec3u) {
    if id.x >= 35u { return; } dst[id.x]=src[id.x]+vec3f(1.0,2.0,3.0); }"#,16),
        ("padded",r#"struct Padded { value:vec3f, @align(16) age:u32, }
@group(0) @binding(0) var<storage,read> src:array<Padded,35>;
@group(0) @binding(1) var<storage,read_write> dst:array<Padded,35>;
@compute @workgroup_size(7) fn advance(@builtin(global_invocation_id) id:vec3u) {
    if id.x >= 35u { return; } let input=src[id.x]; dst[id.x].value=input.value+vec3f(1.0,2.0,3.0); dst[id.x].age=input.age+1u; }"#,32),
    ]{
        let shader=temp.0.join(format!("{name}.huesl"));fs::write(&shader,source).unwrap();let path=temp.0.join(format!("{name}.hcr"));
        let native=hue::dxil_artifact(&shader,&temp.0,&path,&dxc).unwrap();let (portable,v)=hue::shader_artifact(&shader,&temp.0).unwrap();
        assert_eq!(native["bindings"],portable["bindings"]);assert_eq!(native["bindings"][0]["stride"],stride);
        let n=packet(&fs::read(path).unwrap());assert_eq!(&n[8..22],&packet(&v)[8..22]);
    }
    println!("PASS compiled native DXIL resident HCR1 backend2, exact record offsets, unchanged Vulkan ABI, warm retarget/edit/recover, no runtime claim");
}
