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

#[test]
#[ignore="requires installed DXC, Visual Studio x64 developer environment, D3D12 GPU/debug layer and portable CLI"]
fn native_d3d12_compute_fixed_map_and_public_fallback(){
    use std::process::{Command,Output};
    fn ok(out:Output,stage:&str)->Output{
        assert!(out.status.success(),"{stage}: {:?}\n{}\n{}",out.status.code(),String::from_utf8_lossy(&out.stdout),String::from_utf8_lossy(&out.stderr));out
    }
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let temp=Scratch(env::temp_dir().join(format!("hue-d3d12-compute-native-{}-{stamp}",std::process::id())));fs::create_dir(&temp.0).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let fixture=root.join("tests/fixtures/d3d12");let native=root.join("std/src/render/native");
    let dxc=PathBuf::from(env::var_os("HUE_TEST_DXC").expect("explicit DXC"));let map=temp.0.join("map.huesl");
    fs::write(&map,"@compute @workgroup_size(7) fn transform(value:u32,index:u32)->u32 { let a=value*3u+index; return a^(a>>16u); }").unwrap();
    let artifact=temp.0.join("map.hdx");let raster=temp.0.join("raster.hdx");
    hue::dxil_artifact(&map,&temp.0,&artifact,&dxc).unwrap();
    hue::dxil_artifact(&fixture.join("offscreen_factory.huesl"),&fixture,&raster,&dxc).unwrap();
    let cl=env::var_os("HUE_TEST_MSVC_CL").unwrap_or_else(||"cl.exe".into());
    let core=temp.0.join("oracle.obj");let witness=temp.0.join("witness-provider.obj");let provider=temp.0.join("provider.obj");let exe=temp.0.join("compute-native.exe");
    ok(Command::new(&cl).current_dir(&temp.0).args(["/nologo","/c","/TC","/std:c11","/W4","/WX","/O2","/MT","/D_CRT_SECURE_NO_WARNINGS","/I"])
        .arg(&native).arg(fixture.join("compute-gpu.c")).arg(format!("/Fo{}",core.display())).output().unwrap(),"native compute oracle");
    // Test-only TU observes private queue/allocator state and executes the
    // same completion template against a deterministic fake queue.
    ok(Command::new(&cl).current_dir(&temp.0).args(["/nologo","/c","/TP","/std:c++20","/EHsc","/O2","/MT","/I"])
        .arg(&native).arg(fixture.join("compute-provider-oracle.cpp")).arg(format!("/Fo{}",witness.display())).output().unwrap(),"actual provider plus private queue test");
    ok(Command::new(&cl).current_dir(&temp.0).arg("/nologo").arg(&core).arg(&witness).arg(format!("/Fe{}",exe.display()))
        .args(["/link","d3d12.lib","dxgi.lib","dxguid.lib","user32.lib"]).output().unwrap(),"native compute link");
    let run=ok(Command::new(&exe).args([&artifact,&raster]).output().unwrap(),"real fixed u32 GPU dispatch and raster controls");
    let text=String::from_utf8_lossy(&run.stdout);
    assert!(text.contains("PASS fixed map completion fake queue")&&text.contains("PASS same graphics queue gated before compute")&&
        text.contains("PASS native D3D12 fixed compute 300 exact u32 outputs, width7, 70 sRGB raster pixels, validation=0"),"{text}");
    assert!(!String::from_utf8_lossy(&run.stderr).contains("D3D12 validation ERROR"));println!("{text}");
    // Separately build the ordinary provider, without the test-only helpers.
    ok(Command::new(&cl).current_dir(&temp.0).args(["/nologo","/c","/TP","/std:c++20","/EHsc","/O2","/MT","/I"])
        .arg(&native).arg(native.join("rhi_d3d12.cpp")).arg(format!("/Fo{}",provider.display())).output().unwrap(),"ordinary compute provider");
    let dll=temp.0.join("hue_d3d12.dll");let def=native.join("hue_d3d12.def");
    ok(Command::new(&cl).current_dir(&temp.0).arg("/nologo").arg("/LD").arg(&provider)
        .args(["/link","d3d12.lib","dxgi.lib","dxguid.lib","user32.lib"])
        .arg(format!("/OUT:{}",dll.display())).arg(format!("/IMPLIB:{}",temp.0.join("hue_d3d12.lib").display())).arg(format!("/DEF:{}",def.display())).output().unwrap(),"ordinary provider DLL");
    let dlltool=env::var_os("HUE_TEST_DLLTOOL").unwrap_or_else(||"C:/msys64/mingw64/bin/dlltool.exe".into());
    ok(Command::new(dlltool).current_dir(&temp.0).arg("-d").arg(&def).args(["-D","hue_d3d12.dll","-l","libhue_d3d12.dll.a"]).output().unwrap(),"GNU provider import");
    let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("portable CLI"));
    for backend in ["c","cranelift"]{for profile in ["dev","release"]{
        let project=temp.0.join(format!("{backend}-{profile}-source"));fs::create_dir(&project).unwrap();
        fs::copy(&map,project.join("map.huesl")).unwrap();fs::copy(fixture.join("compute-main.hue"),project.join("main.hue")).unwrap();
        let output=temp.0.join(format!("{backend}-{profile}.exe"));
        let mut build=Command::new(&cli);build.current_dir(&project).env("HUE_STD_PATH",root.join("std"))
            .args(["build","main.hue","--shader-backend","d3d12","--dxc"]).arg(&dxc)
            .args(["--backend",backend,"--c-library-path"]).arg(&temp.0).args(["--jobs","2","--out"]).arg(&output);
        if profile=="release"{build.arg("--release");}
        ok(build.output().unwrap(),"public D3D12 compute build");
        fs::remove_dir_all(&project).unwrap();
        let run=ok(Command::new(output).current_dir(&temp.0).env("PATH","").env_remove("HUE_STD_PATH").output().unwrap(),"source-free D3D12 GPU and forced CPU map");
        assert!(!String::from_utf8_lossy(&run.stderr).contains("D3D12 validation ERROR"));
    }}
}
