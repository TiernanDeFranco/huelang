use hue::{native,Session,Settings,ShaderBackend,target::SourceOs};
use std::{env,fs,path::{Path,PathBuf},process::Command,time::SystemTime};
struct Scratch(PathBuf);
impl Scratch {
    fn new()->Self{
        let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let f=Self(env::temp_dir().join(format!("hue-render-resident-{}-{stamp}",std::process::id())));
        fs::create_dir(&f.0).unwrap();f
    }
}
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

const SOURCE:&str=r#"
use std::render;
use std::render::compute;
@fn main()->i32 {
    let mut status:i32=0;
    let d=#render::open_offscreen[0,0,&mut status];
    if d.is_null(){return 1;}
    let mut limits=compute::ResidentLimits{max_bindings:0,max_storage_bytes:0,max_workgroup_size:0,max_workgroups:0,max_pipelines:0,max_dispatches_per_frame:0};
    let got=compute::resident_limits(d,&mut limits);
    if got!=0{render::shutdown(d);return got;}
    let initial:[u8;4]=[1,2,3,4];
    let mut b:render::Buffer=0;
    let created=compute::create_storage@(d,compute::storage_read_write(),4,&initial,&mut b);
    if created!=0{render::shutdown(d);return created;}
    let artifact:[u32;8]=[0,0,0,0,0,0,0,0];
    let mut p:render::Pipeline=0;
    let ready=compute::create_pipeline@(d,&artifact,&mut p);
    if ready!=0{render::destroy_buffer(d,b);render::shutdown(d);return ready;}
    let handles:[render::Buffer;1]=[b];
    if render::begin_frame@(d)==0 {
        let result=compute::dispatch_buffers(d,p,&handles,1);
        render::end_frame(d);
        if result!=0{compute::destroy_pipeline(d,p);render::destroy_buffer(d,b);render::shutdown(d);return result;}
    }
    compute::destroy_pipeline(d,p);render::destroy_buffer(d,b);render::shutdown(d);0
}
"#;
#[test]
fn resident_handle_and_allocation_contracts(){
    let root=Scratch::new();let file=root.0.join("main.hue");
    fs::write(&file,SOURCE).unwrap();
    let mut s=Session::default();
    for (os,backend) in [(SourceOs::Windows,ShaderBackend::Vulkan),(SourceOs::Linux,ShaderBackend::Vulkan),
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("unused-dxc")}),
        (SourceOs::Macos,ShaderBackend::Metal)]{
        s.set_source_os(os);s.set_shader_backend(backend);
        let check=s.check(&file,Settings::default());
        assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        let native=native::emit(&check).unwrap();
        let units=native.units.join("\n");
        for symbol in ["hue_compute_resident_limits","hue_compute_create_storage","hue_compute_create_pipeline",
                       "hue_compute_dispatch_buffers","hue_compute_destroy_pipeline"]{assert!(units.contains(symbol),"{symbol}");}
        assert!(native.c_sources.iter().any(|(p,_)|p.ends_with("hue_compute.c")));
    }
    fs::write(&file,SOURCE.replace("let got=compute::resident_limits","render::shutdown(d); let got=compute::resident_limits")).unwrap();
    let closed=s.check(&file,Settings::default());assert!(!closed.diagnostics.is_empty());assert!(native::emit(&closed).is_err());
    fs::write(&file,SOURCE.replace("compute::create_storage@(","compute::create_storage(")).unwrap();
    let missing=s.check(&file,Settings::default());assert!(missing.diagnostics.iter().any(|d|d.code=="HUE-T018"),"{:#?}",missing.diagnostics);
    fs::write(&file,SOURCE.replace("compute::create_storage@(d,compute::storage_read_write(),4,&initial,&mut b)","noalloc(d)")+
        "\nfn noalloc(d:render::Device)->i32 effects:[BorrowHandle(d,render::shutdown)] { let bytes:[u8;4]=[1,2,3,4]; let mut out:render::Buffer=0; compute::create_storage@(d,compute::storage_read_write(),4,&bytes,&mut out) }").unwrap();
    let ordinary=s.check(&file,Settings::default());assert!(ordinary.diagnostics.iter().any(|d|d.code=="HUE-M018"),"{:#?}",ordinary.diagnostics);
}

#[test]
#[ignore="requires an explicit installed native C compiler, no GPU needed"]
fn native_resident_abi_mock(){
    let root=Scratch::new();let shader=root.0.join("map.huesl");
    fs::write(&shader,r#"
struct Row { pos:vec2f, color:vec4f, age:u32, }
@group(0) @binding(0) var<storage,read> seed:array<Row,35>;
@group(0) @binding(1) var<storage,read_write> moved:array<Row,35>;
@compute @workgroup_size(7) fn advance(@builtin(global_invocation_id) id:vec3u) {
    if id.x >= 35u { return; }
    let input=seed[id.x];
    moved[id.x]=Row(input.pos+vec2f(0.25,0.5),input.color,input.age+1u);
}
"#).unwrap();
    let (report,bytes)=hue::shader_artifact(&shader,&root.0).unwrap();
    assert_eq!(report["artifact"],"HCR1");let packet=root.0.join("map.hcr");fs::write(&packet,&bytes).unwrap();
    let repo=Path::new(env!("CARGO_MANIFEST_DIR"));let input=repo.join("tests/fixtures/rhi/resident-abi.c");
    let include=repo.join("std/src/render/native");let output=root.0.join(if cfg!(windows){"mock.exe"}else{"mock"});
    let result=if cfg!(windows){
        Command::new(env::var_os("HUE_TEST_MSVC_CL").unwrap_or_else(||"cl.exe".into()))
            .current_dir(&root.0).args(["/nologo","/TC","/std:c11","/W4","/WX","/O2","/MT","/D_CRT_SECURE_NO_WARNINGS","/I"])
            .arg(include).arg(input).arg(format!("/Fe{}",output.display())).output().unwrap()
    }else{
        Command::new(env::var_os("HUE_TEST_CC").unwrap_or_else(||"cc".into())).current_dir(&root.0)
            .args(["-std=c11","-Wall","-Wextra","-Werror","-O2","-I"]).arg(include).arg(input).arg("-o").arg(&output).output().unwrap()
    };
    assert!(result.status.success(),"{}\n{}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    let run=Command::new(output).arg(packet).output().unwrap();
    assert!(run.status.success(),"{}\n{}",String::from_utf8_lossy(&run.stdout),String::from_utf8_lossy(&run.stderr));
    assert!(String::from_utf8_lossy(&run.stdout).contains("PASS resident v10 exact old tables"));
}
