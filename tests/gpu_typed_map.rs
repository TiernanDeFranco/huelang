use hue::{Session,Settings,ir::{ExprKind,InstrKind},ShaderBackend,target::SourceOs};
use std::{fs,path::{Path,PathBuf},process::Command,sync::atomic::{AtomicUsize,Ordering}};

struct Scratch(PathBuf);
impl Scratch{fn new()->Self{static N:AtomicUsize=AtomicUsize::new(0);let p=std::env::temp_dir().join(format!("hue-typed-gpu-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));fs::create_dir(&p).unwrap();Self(p)}}
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const PREFIX:&str="use std::gpu;\n";
const MAIN:&str="@fn main()->i32{let mut s:i32=0;let k=#gpu::prepare_fn[kernel,8,&mut s];if k.is_null(){return 1;}gpu::close(k);0}";
fn check(session:&mut Session,p:&Path,body:&str)->hue::Check{
    fs::write(p,body).unwrap();session.check(p,Settings::default())
}
fn vulkan_session()->Session{
    let mut s=Session::default();s.set_source_os(SourceOs::Linux);s.set_shader_backend(ShaderBackend::Vulkan);s
}
fn artifact_list(c:&hue::Check)->Vec<Vec<u8>>{
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    fn visit(e:&hue::ir::Expr,bytes:&mut Vec<Vec<u8>>){
        match &e.kind{
            ExprKind::AssetBytes(b)=>bytes.push(b.to_vec()),
            ExprKind::Call(_,values,..)=>{for v in values{visit(v,bytes);}},
            _=>{}
        }
    }
    let mut bytes=Vec::new();
    for b in c.functions.iter().flat_map(|f|&f.blocks){
        for i in &b.instructions{
            if let InstrKind::Live(_,Some(e))|InstrKind::Eval(e)=&i.kind{
                visit(e,&mut bytes);
            }
        }
        if let hue::ir::Terminator::Return(e)=&b.end{visit(e,&mut bytes);}
    }
    bytes
}
fn artifact_bytes(c:&hue::Check)->Vec<u8>{
    let bytes=artifact_list(c);
    assert_eq!(bytes.len(),1,"expected one immutable GPU artifact");
    bytes.into_iter().next().unwrap()
}
fn artifact(c:&hue::Check)->Vec<u8>{
    let b=artifact_bytes(c);
    assert!(b.len()>=36);
    assert_eq!(&b[..4],b"HGM1");
    assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize,b.len()-16);
    assert_eq!(&b[16..20],&0x07230203u32.to_le_bytes());
    b
}
#[test]
fn typed_artifact_edit_rebind_and_target_invalidate() {
    let f=Scratch::new();let p=f.0.join("main.hue");let mut s=vulkan_session();
    let source=|constant|format!("{PREFIX}fn kernel(value:u32,index:u32)->u32{{value.wrapping_add({constant})}}\n{MAIN}");
    let original=artifact(&check(&mut s,&p,&source(1)));
    assert_eq!(artifact(&check(&mut s,&p,&source(1))),original);
    let edited=artifact(&check(&mut s,&p,&source(17)));
    assert_ne!(edited,original,"ordinary dormant CPU kernel edit must change GPU artifact");
    assert_eq!(artifact(&check(&mut s,&p,&source(1))),original);
    // No DXC invocation is needed to reject this not-yet-supported typed path.
    s.set_source_os(SourceOs::Windows);s.set_shader_backend(ShaderBackend::D3d12{dxc:f.0.join("absent-dxc")});
    let bad=check(&mut s,&p,&source(1));
    assert!(bad.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("not this target/backend")),"{:#?}",bad.diagnostics);
    s.set_source_os(SourceOs::Linux);s.set_shader_backend(ShaderBackend::Vulkan);
    assert_eq!(artifact(&check(&mut s,&p,&source(1))),original);
}
#[test]
fn typed_kernel_admission_is_fail_closed() {
    let f=Scratch::new();let p=f.0.join("main.hue");let mut s=vulkan_session();
    for (kernel,reason) in [
        ("fn kernel(value:i64,index:u32)->i64{value}","effect-free"),
        ("fn kernel(value:i32,index:u32)->u32{0}","effect-free"),
        ("fn kernel(value:f32,index:u32)->f32{value}","Metal floating-point profile"),
        ("fn kernel(value:u32,index:u32)->u32{value+1}","independently verify"),
        ("fn helper(x:u32)->u32{x} fn kernel(value:u32,index:u32)->u32{helper(value)}","effect-free"),
        ("fn kernel(value:u32,index:u32)->u32{let p=&value;*p}","effect-free"),
        ("fn kernel(value:u32,index:u32)->u32 req:[value<10]{value+1}","effect-free"),
        ("fn kernel(value:u32,index:u32)->u32{let mut v=value;if value==0{v=index;}v}","effect-free"),
        ("trusted ffi fn kernel(value:u32,index:u32)->u32 effects:[];","effect-free"),
        ("fn kernel<T:Copy>(value:T,index:u32)->T{value}","concrete ordinary"),
    ] {
        let c=check(&mut s,&p,&format!("{PREFIX}{kernel}\n{MAIN}"));
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains(reason)),"{kernel}: {:#?}",c.diagnostics);
    }
    let shadow=MAIN.replace("let mut s:i32=0;","let kernel:u32=7;let mut s:i32=0;");
    let c=check(&mut s,&p,&format!("{PREFIX}fn kernel(value:u32,index:u32)->u32{{value}} {shadow}"));
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("shadows")));
}
#[test]
fn gpu_kernel_uses_ordinary_namespace_even_with_same_named_macro(){
    let f=Scratch::new();let p=f.0.join("main.hue");let mut s=vulkan_session();
    let source=format!("{PREFIX}fn kernel(value:u32,index:u32)->u32{{value}} {MAIN}");
    let ordinary=artifact(&check(&mut s,&p,&source));
    let both=format!("{PREFIX}fn kernel(value:u32,index:u32)->u32{{value}} macro kernel {{($v:expr)=>{{$v}}}} {MAIN}");
    assert_eq!(artifact(&check(&mut s,&p,&both)),ordinary);
    let macro_only=format!("{PREFIX}macro kernel {{($v:expr)=>{{$v}}}} {MAIN}");
    let refused=check(&mut s,&p,&macro_only);
    assert!(refused.diagnostics.iter().any(|d|d.code=="HUE-R014"),"{:#?}",refused.diagnostics);
    let forged=format!("{PREFIX}fn kernel(value:u32,index:u32)->u32{{value}} macro bad {{()=>{{#std::gpu::kernel_bytes[kernel,64]}}}} fn main(){{let x=#bad[];}}");
    let refused=check(&mut s,&p,&forged);
    assert!(refused.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("belongs to std::gpu::prepare_fn")));
}
#[test]
fn checked_guarded_branch_gpu_artifact(){
    let f=Scratch::new();let p=f.0.join("main.hue");let mut s=vulkan_session();
    let guarded=format!("{PREFIX}fn kernel(value:u32,index:u32)->u32{{if value<4294967295{{return value+1;}}value}} {MAIN}");
    let bytes=artifact(&check(&mut s,&p,&guarded));
    assert!(bytes.len()>20);
    let bad=guarded.replace("value<4294967295","value<=4294967295");
    let c=check(&mut s,&p,&bad);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("independently verify")),"{:#?}",c.diagnostics);
    assert_eq!(artifact(&check(&mut s,&p,&guarded)),bytes);
}
#[test]
#[cfg(target_os="macos")]
#[ignore="requires native Apple Metal tools and real GPU"]
fn ordinary_typed_hue_gpu_metal_sourcefree_both_profiles(){
    let f=Scratch::new();
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let src=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gpu_typed_map/main.hue");
    let relocation=f.0.join("relocated");fs::create_dir(&relocation).unwrap();
    for release in [false,true] {
        let exe=f.0.join(if release{"release"}else{"dev"});
        let mut cmd=Command::new(&cli);cmd.arg("build").arg(&src).args(["--clean","--jobs","2","--backend","c","--out"]).arg(&exe);
        if release{cmd.arg("--release");}
        let r=cmd.output().unwrap();assert!(r.status.success(),"{}\n{}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
        let dest=relocation.join(exe.file_name().unwrap());fs::copy(exe,&dest).unwrap();
        assert_eq!(Command::new(dest).current_dir(&relocation).status().unwrap().code(),Some(0));
    }
}

#[test]
fn scalar_kind_matches_signature_and_edits_invalidate() {
    let f=Scratch::new();let p=f.0.join("main.hue");let mut s=vulkan_session();
    let source=|guard|format!("{PREFIX}fn kernel(value:i32,index:u32)->i32{{if value<{guard}{{return value+1;}}value}} {MAIN}");
    let original=artifact(&check(&mut s,&p,&source("2147483647")));
    assert_eq!(&original[4..8],&2u32.to_le_bytes());
    assert_eq!(artifact(&check(&mut s,&p,&source("2147483647"))),original);
    assert_ne!(artifact(&check(&mut s,&p,&source("2147483646"))),original);
    assert_eq!(artifact(&check(&mut s,&p,&source("2147483647"))),original);
    let unsafe_kernel=format!("{PREFIX}fn kernel(value:i32,index:u32)->i32{{value+1}} {MAIN}");
    let c=check(&mut s,&p,&unsafe_kernel);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("independently verify")),"{:#?}",c.diagnostics);
    let forged="use std::gpu; use std::gpu::vulkan; @fn main()->i32 {let mut s:i32=0;let bytes:[u8;36]=[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0];let k=vulkan::prepare_bytes@(&bytes,7,1,&mut s);if k.is_null(){return s;}gpu::close(k);0}";
    let c=check(&mut s,&p,forged);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("only available through")),"{:#?}",c.diagnostics);
}

#[test]
#[cfg(target_os="macos")]
#[ignore="requires native Apple Metal tools and real GPU"]
fn ordinary_typed_scalar_gpu_metal_sourcefree_both_profiles(){
    let f=Scratch::new();
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let src=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gpu_scalar_map/main.hue");
    let relocation=f.0.join("relocated");fs::create_dir(&relocation).unwrap();
    for release in [false,true] {
        let exe=f.0.join(if release{"release"}else{"dev"});
        let mut cmd=Command::new(&cli);cmd.arg("build").arg(&src).args(["--clean","--jobs","2","--backend","c","--out"]).arg(&exe);
        if release{cmd.arg("--release");}
        let r=cmd.output().unwrap();assert!(r.status.success(),"{}\n{}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
        let dest=relocation.join(exe.file_name().unwrap());fs::copy(exe,&dest).unwrap();
        assert_eq!(Command::new(dest).current_dir(&relocation).status().unwrap().code(),Some(0));
    }
}

#[test]
fn generic_map_uses_the_same_exact_slice_types() {
    let f=Scratch::new();let p=f.0.join("main.hue");let mut s=vulkan_session();
    let body=|input,output,input_value,output_value|format!(r#"{PREFIX}
fn kernel(value:i32,index:u32)->i32{{value}}
@fn main()->i32{{
    let mut status:i32=0;let k=#gpu::prepare_fn[kernel,2,&mut status];
    if k.is_null(){{return status;}}
    let i:[{input};2]=[{input_value},{input_value}];
    let mut o:[{output};2]=[{output_value},{output_value}];
    status=gpu::map(k,&i,&mut o);gpu::close(k);status
}}"#);
    let correct=check(&mut s,&p,&body("i32","i32","-1","0"));
    assert!(correct.diagnostics.is_empty(),"{:#?}",correct.diagnostics);
    for (i,o,a,b) in [("i32","u32","-1","0"),("u64","u64","1","0")]{
        let bad=check(&mut s,&p,&body(i,o,a,b));
        assert!(!bad.diagnostics.is_empty(),"invalid map accepted for {i}->{o}");
    }
}

#[test]
fn native16_typed_map_rejects_vulkan_profile(){
    let f=Scratch::new();let p=f.0.join("main.hue");let mut s=vulkan_session();
    for ty in ["u16","i16"]{
        let c=check(&mut s,&p,&format!("{PREFIX}fn kernel(value:{ty},index:u32)->{ty}{{value}} {MAIN}"));
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("native Metal integer profile")),"{:#?}",c.diagnostics);
    }
}

#[test]
#[cfg(target_os="macos")]
#[ignore="requires installed Apple Metal shader compiler"]
fn native16_typed_artifacts_and_warm_edit(){
    let f=Scratch::new();let p=f.0.join("main.hue");let mut s=Session::default();
    s.set_source_os(SourceOs::Macos);s.set_shader_backend(ShaderBackend::Metal);
    let source=|limit|format!("{PREFIX}fn kernel(value:u16,index:u32)->u16{{if value<{limit}{{return value+1;}}value}} {MAIN}");
    let bytes=|c:&hue::Check,kind:u32|{
        let b=artifact_bytes(c);
        assert_eq!(&b[..4],b"HGM2");
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()),kind);
        assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize,b.len()-16);
        assert_eq!(&b[16..20],b"HMC1");
        b
    };
    let first=bytes(&check(&mut s,&p,&source(65535)),4);
    let edited=bytes(&check(&mut s,&p,&source(65534)),4);
    assert_ne!(first,edited,"warm body edit retained stale GPU artifact");
    let bad=source(65535).replace("value<65535","value<=65535");
    let c=check(&mut s,&p,&bad);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("independently verify")),"{:#?}",c.diagnostics);
    let signed=format!("{PREFIX}fn kernel(value:i16,index:u32)->i16{{if value<32767{{return value+1;}}value}} {MAIN}");
    bytes(&check(&mut s,&p,&signed),5);
    // One function, same width, two sealed preparation profiles in one
    // session: expanded convenience carrier HGM2 and packed resident HGM3.
    let both=|limit|format!("use std::gpu; use std::gpu::resident; fn kernel(value:u16,index:u32)->u16{{if value<{limit}{{return value+1;}}value}} @fn main()->i32{{let mut s:i32=0;let a=#gpu::prepare_fn[kernel,64,8,&mut s];if a.is_null(){{return 1;}}gpu::close(a);let d=resident::open@(&mut s);if d.is_null(){{return 2;}}let k=#resident::prepare_fn[d,kernel,64,&mut s];resident::close_device(d);if k.is_null(){{return 3;}}resident::close_kernel(k);0}}");
    let profile=|c:&hue::Check|{
        let mut list=artifact_list(c);
        assert_eq!(list.len(),2);
        list.sort_by_key(|a|a[..4].to_vec());
        assert_eq!(&list[0][..4],b"HGM2");assert_eq!(&list[1][..4],b"HGM3");
        for bytes in &list{
            assert_eq!(u32::from_le_bytes(bytes[4..8].try_into().unwrap()),4);
            assert_eq!(u32::from_le_bytes(bytes[8..12].try_into().unwrap()) as usize,bytes.len()-16);
            assert_eq!(&bytes[16..20],b"HMC1");
        }
        assert_ne!(&list[0][16..],&list[1][16..]);
        list
    };
    let a=profile(&check(&mut s,&p,&both(65535)));
    let b=profile(&check(&mut s,&p,&both(65534)));
    assert_ne!(a[0],b[0]);assert_ne!(a[1],b[1]);
    assert_eq!(a,profile(&check(&mut s,&p,&both(65535))));
    // Use actual selected Metal device, not a fake profile adapter, to
    // reject HGM2 and malformed/mislabeled HGM3 while accepting HGM3.
    let carrier=f.0.join("carrier.hgm2");let packed=f.0.join("packed.hgm3");
    fs::write(&carrier,&a[0]).unwrap();fs::write(&packed,&a[1]).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let exe=f.0.join("wire");
    let r=Command::new("/usr/bin/clang").args(["-O2","-fno-objc-arc"])
        .arg(root.join("tests/native/gpu_packed16_wire.m"))
        .arg(root.join("std/src/gpu/native/resident_metal.m"))
        .args(["-framework","Foundation","-framework","Metal","-o"]).arg(&exe).output().unwrap();
    assert!(r.status.success(),"{}",String::from_utf8_lossy(&r.stderr));
    assert_eq!(Command::new(&exe).arg(carrier).arg(packed).status().unwrap().code(),Some(0));
}

#[test]
#[cfg(target_os="macos")]
#[ignore="requires real Apple Metal GPU"]
fn native16_metal_sourcefree_both_profiles(){
    let f=Scratch::new();
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let src=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gpu_native16_map/main.hue");
    let relocation=f.0.join("relocated");fs::create_dir(&relocation).unwrap();
    for release in [false,true] {
        let exe=f.0.join(if release{"release"}else{"dev"});
        let mut cmd=Command::new(&cli);cmd.arg("build").arg(&src).args(["--clean","--jobs","2","--backend","c","--out"]).arg(&exe);
        if release{cmd.arg("--release");}
        let r=cmd.output().unwrap();assert!(r.status.success(),"{}\n{}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
        let dest=relocation.join(exe.file_name().unwrap());fs::copy(exe,&dest).unwrap();
        assert_eq!(Command::new(dest).current_dir(&relocation).status().unwrap().code(),Some(0));
    }
}

#[test]
#[cfg(target_os="macos")]
fn native16_transport_transactional_mock(){
    let f=Scratch::new();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let exe=f.0.join("mock");
    let out=Command::new("/usr/bin/clang").args(["-std=c11","-O2","-I"])
        .arg(root.join("std/src/gpu/native")).arg(root.join("tests/native/gpu_map_native16_mock.c"))
        .arg("-o").arg(&exe).output().unwrap();
    assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));
    assert_eq!(Command::new(exe).status().unwrap().code(),Some(0));
}

#[test]
fn native64_convenience_path_rejects_without_backend_tools(){
    let f=Scratch::new();let p=f.0.join("main.hue");
    for backend in [ShaderBackend::Vulkan,ShaderBackend::Metal]{
        let mut s=Session::default();
        if matches!(backend,ShaderBackend::Metal){s.set_source_os(SourceOs::Macos);}
        else{s.set_source_os(SourceOs::Linux);}
        s.set_shader_backend(backend);
        let c=check(&mut s,&p,&format!("{PREFIX}fn kernel(value:u64,index:u32)->u64{{value}} {MAIN}"));
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("native Metal resident")),"{:#?}",c.diagnostics);
    }
}

#[test]
#[cfg(target_os="macos")]
fn native64_resident_unproved_operations_reject(){
    let f=Scratch::new();let p=f.0.join("main.hue");
    let mut s=Session::default();s.set_source_os(SourceOs::Macos);s.set_shader_backend(ShaderBackend::Metal);
    let main="@fn main()->i32{let mut s:i32=0;let d=resident::open@(&mut s);if d.is_null(){return 1;}let k=#resident::prepare_fn[d,kernel,7,&mut s];resident::close_device(d);if k.is_null(){return 2;}resident::close_kernel(k);0}";
    for body in ["value+1","value.shl(1)","value.shr(64)"]{
        let c=check(&mut s,&p,&format!("use std::gpu::resident; fn kernel(value:u64,index:u32)->u64{{{body}}} {main}"));
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("independently verify")),"{body}: {:#?}",c.diagnostics);
    }
}

#[test]
#[cfg(target_os="macos")]
#[ignore="requires real Apple7+ Metal GPU and installed Apple shader compiler"]
fn native64_artifact_warm_edit_and_wire_profile(){
    let f=Scratch::new();let p=f.0.join("main.hue");
    let mut s=Session::default();s.set_source_os(SourceOs::Macos);s.set_shader_backend(ShaderBackend::Metal);
    let source=|k|format!("use std::gpu::resident; fn kernel(value:u64,index:u32)->u64{{value.wrapping_add({k})}} @fn main()->i32{{let mut s:i32=0;let d=resident::open@(&mut s);if d.is_null(){{return 1;}}let k=#resident::prepare_fn[d,kernel,64,&mut s];resident::close_device(d);if k.is_null(){{return 2;}}resident::close_kernel(k);0}}");
    let bytes=|c:&hue::Check|{
        let b=artifact_bytes(c);
        assert_eq!(&b[..4],b"HGM4");
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()),6);
        assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize,b.len()-16);
        assert_eq!(&b[16..20],b"HMC1");b
    };
    let a=bytes(&check(&mut s,&p,&source(1)));
    let b=bytes(&check(&mut s,&p,&source(17)));
    assert_ne!(a,b,"warm native64 shader edit retained stale artifact");
    assert_eq!(a,bytes(&check(&mut s,&p,&source(1))));
    let packet=f.0.join("native64.hgm4");fs::write(&packet,&a).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let exe=f.0.join("wire");
    let r=Command::new("/usr/bin/clang").args(["-O2","-fno-objc-arc"])
        .arg(root.join("tests/native/gpu_native64_wire.m"))
        .arg(root.join("std/src/gpu/native/resident_metal.m"))
        .args(["-framework","Foundation","-framework","Metal","-o"]).arg(&exe).output().unwrap();
    assert!(r.status.success(),"{}",String::from_utf8_lossy(&r.stderr));
    assert_eq!(Command::new(&exe).arg(packet).status().unwrap().code(),Some(0));
}

#[test]
fn packed8_explicit_profile_is_required_and_convenience_rejects(){
    let f=Scratch::new();let p=f.0.join("main.hue");
    for backend in [ShaderBackend::Vulkan,ShaderBackend::Metal]{
        let mut s=Session::default();
        if matches!(backend,ShaderBackend::Metal){s.set_source_os(SourceOs::Macos);}
        else{s.set_source_os(SourceOs::Linux);}
        s.set_shader_backend(backend);
        let c=check(&mut s,&p,&format!("{PREFIX}fn kernel(value:u8,index:u32)->u8{{value}} {MAIN}"));
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("prepare_packed8_fn")),"{:#?}",c.diagnostics);
    }
}

#[test]
#[cfg(target_os="macos")]
fn packed8_guarded_proof_and_wrong_profile_refusals(){
    let f=Scratch::new();let p=f.0.join("main.hue");
    let mut s=Session::default();s.set_source_os(SourceOs::Macos);s.set_shader_backend(ShaderBackend::Metal);
    let main="@fn main()->i32{let mut s:i32=0;let d=resident::open@(&mut s);if d.is_null(){return 1;}let k=#resident::prepare_packed8_fn[d,kernel,7,&mut s];resident::close_device(d);if k.is_null(){return 2;}resident::close_kernel(k);0}";
    for (kernel,why) in [
        ("fn kernel(value:u8,index:u32)->u8{value+1}","independently verify"),
        ("fn kernel(value:u8,index:u32)->u8{value.shl(1)}","independently verify"),
        ("fn kernel(value:u8,index:u32)->u8{value.shr(8)}","independently verify"),
        ("fn kernel(value:i8,index:u32)->i8{-value}","independently verify"),
        ("fn kernel(value:u32,index:u32)->u32{value}","prepare_packed8_fn"),
        ("fn kernel(value:f16,index:u32)->f16{value}","prepare_f16_bits_fn"),
    ]{
        let c=check(&mut s,&p,&format!("use std::gpu::resident; {kernel} {main}"));
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains(why)),"{kernel}: {:#?}",c.diagnostics);
    }
    let ordinary=main.replace("prepare_packed8_fn","prepare_fn");
    let c=check(&mut s,&p,&format!("use std::gpu::resident; fn kernel(value:u8,index:u32)->u8{{value}} {ordinary}"));
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("prepare_packed8_fn")),"{:#?}",c.diagnostics);
}

#[test]
#[cfg(target_os="macos")]
#[ignore="requires real Apple7+ Metal GPU and installed Apple shader compiler"]
fn packed8_artifact_warm_edit_and_physical_wire_profile(){
    let f=Scratch::new();let p=f.0.join("main.hue");
    let mut s=Session::default();s.set_source_os(SourceOs::Macos);s.set_shader_backend(ShaderBackend::Metal);
    let source=|k|format!("use std::gpu::resident; fn kernel(value:u8,index:u32)->u8{{value.wrapping_add({k})}} @fn main()->i32{{let mut s:i32=0;let d=resident::open@(&mut s);if d.is_null(){{return 1;}}let k=#resident::prepare_packed8_fn[d,kernel,64,&mut s];resident::close_device(d);if k.is_null(){{return 2;}}resident::close_kernel(k);0}}");
    let bytes=|c:&hue::Check|{
        let b=artifact_bytes(c);assert_eq!(&b[..4],b"HGM5");
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()),8);
        assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize,b.len()-16);
        assert_eq!(&b[16..20],b"HMC1");b
    };
    let a=bytes(&check(&mut s,&p,&source(1)));
    let b=bytes(&check(&mut s,&p,&source(17)));
    assert_ne!(a,b);assert_eq!(a,bytes(&check(&mut s,&p,&source(1))));
    // Same function, same width in one session must not reuse the opt-in
    // artifact through the ordinary preparation profile.
    let wrong=source(1).replace("prepare_packed8_fn","prepare_fn");
    let c=check(&mut s,&p,&wrong);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("prepare_packed8_fn")));
    let packet=f.0.join("packed8.hgm5");fs::write(&packet,&a).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let exe=f.0.join("wire");
    let r=Command::new("/usr/bin/clang").args(["-O2","-fno-objc-arc"])
        .arg(root.join("tests/native/gpu_packed8_wire.m"))
        .args(["-framework","Foundation","-framework","Metal","-o"]).arg(&exe).output().unwrap();
    assert!(r.status.success(),"{}",String::from_utf8_lossy(&r.stderr));
    assert_eq!(Command::new(&exe).arg(packet).status().unwrap().code(),Some(0));
}

#[test]
#[cfg(target_os="macos")]
fn f16_bits_wrong_profile_lookalike_and_arithmetic_refuse(){
    let f=Scratch::new();let p=f.0.join("main.hue");
    let mut s=Session::default();s.set_source_os(SourceOs::Macos);s.set_shader_backend(ShaderBackend::Metal);
    let main="@fn main()->i32{let mut s:i32=0;let d=resident::open@(&mut s);if d.is_null(){return 1;}let k=#resident::prepare_f16_bits_fn[d,kernel,7,&mut s];resident::close_device(d);if k.is_null(){return 2;}resident::close_kernel(k);0}";
    for kernel in [
        "#[abi(C)] struct Lookalike{raw:u16} fn kernel(value:Lookalike,index:u32)->Lookalike{value}",
        "fn fake_neg(value:f16)->f16{value} fn kernel(value:f16,index:u32)->f16{fake_neg(value)}",
        "fn kernel(value:u16,index:u32)->u16{value}",
        "fn kernel(value:f16,index:u32)->f16{value+value}",
        "fn kernel(value:f16,index:u32)->f16{value-value}",
        "fn kernel(value:f16,index:u32)->f16{value*value}",
        "fn kernel(value:f16,index:u32)->f16{value/value}",
    ]{
        let c=check(&mut s,&p,&format!("use std::gpu::resident; {kernel} {main}"));
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("F16 raw-bit GPU profile")),"{kernel}: {:#?}",c.diagnostics);
    }
    let ordinary=main.replace("prepare_f16_bits_fn","prepare_fn");
    let c=check(&mut s,&p,&format!("use std::gpu::resident; fn kernel(value:f16,index:u32)->f16{{value}} {ordinary}"));
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("prepare_f16_bits_fn")),"{:#?}",c.diagnostics);
}

#[test]
#[cfg(target_os="macos")]
fn f16_bits_altered_standard_helper_refuses(){
    fn copy_dir(from:&Path,to:&Path){
        fs::create_dir_all(to).unwrap();
        for entry in fs::read_dir(from).unwrap(){
            let entry=entry.unwrap();let dest=to.join(entry.file_name());
            if entry.file_type().unwrap().is_dir(){copy_dir(&entry.path(),&dest);}else{fs::copy(entry.path(),dest).unwrap();}
        }
    }
    let f=Scratch::new();let p=f.0.join("main.hue");
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let snapshot=f.0.join("custom-std");
    copy_dir(&root.join("std/src"),&snapshot);
    let num=snapshot.join("num.hue");
    let original=fs::read_to_string(&num).unwrap();
    let old="pub fn neg(&self)->Self {F16{raw:self.raw.bit_xor(32768)}}";
    assert_eq!(original.matches(old).count(),1);
    fs::write(&p,"use std::gpu::resident; fn kernel(value:f16,index:u32)->f16{-value} @fn main()->i32{let mut s:i32=0;let d=resident::open@(&mut s);if d.is_null(){return 1;}let k=#resident::prepare_f16_bits_fn[d,kernel,7,&mut s];resident::close_device(d);if k.is_null(){return 2;}resident::close_kernel(k);0}").unwrap();
    // A portable installation deliberately pins its shipped std and ignores
    // HUE_STD_PATH. Use the exact native test build, not that package, to
    // exercise the compiler’s supported custom-std path.
    let cli=PathBuf::from(env!("CARGO_BIN_EXE_hue"));
    let run=||Command::new(&cli).env("HUE_STD_PATH",&snapshot).args(["verify","--clean","--json"]).arg(&p).output().unwrap();
    let unchanged=run();
    assert!(unchanged.status.success(),"unchanged custom std failed: {}",String::from_utf8_lossy(&unchanged.stdout));
    fs::write(num,original.replace(old,"pub fn neg(&self)->Self {F16{raw:self.raw.bit_xor(32767)}}")).unwrap();
    let r=run();
    assert!(!r.status.success(),"altered helper unexpectedly prepared");
    let j:serde_json::Value=serde_json::from_slice(&r.stdout).unwrap();
    assert!(j["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-R014"&&d["message"].as_str().unwrap_or("").contains("helper body shape differs")),"{j}");
}

#[test]
#[cfg(target_os="macos")]
#[ignore="requires real Apple7+ Metal GPU and installed Apple shader compiler"]
fn f16_bits_artifact_warm_edit_and_nominal_wire_profile(){
    let f=Scratch::new();let p=f.0.join("main.hue");
    let mut s=Session::default();s.set_source_os(SourceOs::Macos);s.set_shader_backend(ShaderBackend::Metal);
    let source=|body|format!("use std::gpu::resident; fn kernel(value:f16,index:u32)->f16{{{body}}} @fn main()->i32{{let mut s:i32=0;let d=resident::open@(&mut s);if d.is_null(){{return 1;}}let k=#resident::prepare_f16_bits_fn[d,kernel,64,&mut s];resident::close_device(d);if k.is_null(){{return 2;}}resident::close_kernel(k);0}}");
    let bytes=|c:&hue::Check|{
        let b=artifact_bytes(c);assert_eq!(&b[..4],b"HGM6");
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()),10);
        assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize,b.len()-16);
        assert_eq!(&b[16..20],b"HMC1");b
    };
    let a=bytes(&check(&mut s,&p,&source("-value")));
    let b=bytes(&check(&mut s,&p,&source("value")));
    assert_ne!(a,b);assert_eq!(a,bytes(&check(&mut s,&p,&source("-value"))));
    let wrong=source("-value").replace("prepare_f16_bits_fn","prepare_fn");
    let c=check(&mut s,&p,&wrong);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("prepare_f16_bits_fn")));
    let packet=f.0.join("f16-bits.hgm6");fs::write(&packet,&a).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let exe=f.0.join("wire");
    let r=Command::new("/usr/bin/clang").args(["-O2","-fno-objc-arc"])
        .arg(root.join("tests/native/gpu_f16_bits_wire.m"))
        .args(["-framework","Foundation","-framework","Metal","-o"]).arg(&exe).output().unwrap();
    assert!(r.status.success(),"{}",String::from_utf8_lossy(&r.stderr));
    assert_eq!(Command::new(&exe).arg(packet).status().unwrap().code(),Some(0));
}

#[test]
#[cfg(target_os="macos")]
fn wide128_nominal_wrong_profile_and_call_refusals(){
    let f=Scratch::new();let p=f.0.join("main.hue");
    let mut s=Session::default();s.set_source_os(SourceOs::Macos);s.set_shader_backend(ShaderBackend::Metal);
    let main="@fn main()->i32{let mut s:i32=0;let d=resident::open@(&mut s);if d.is_null(){return 1;}let k=#resident::prepare_wide128_fn[d,kernel,7,&mut s];resident::close_device(d);if k.is_null(){return 2;}resident::close_kernel(k);0}";
    for (kernel,why) in [
        ("#[abi(C)] struct Lookalike{lo:u64,hi:u64} fn kernel(v:Lookalike,index:u32)->Lookalike{v}","exact nominal"),
        ("fn kernel(v:u64,index:u32)->u64{v}","exact nominal"),
        ("fn kernel(v:f128,index:u32)->f128{v}","exact nominal"),
        ("fn kernel(v:u128,index:u32)->u128{v.wrapping_add(v)}","without contracts or calls"),
        ("fn kernel(v:u128,index:u32)->u128{v+v}","without contracts or calls"),
        ("fn kernel(v:i128,index:u32)->i128{v-v}","without contracts or calls"),
        ("fn kernel(v:u128,index:u32)->u128{v*v}","without contracts or calls"),
        ("fn kernel(v:u128,index:u32)->u128{v/v}","without contracts or calls"),
        ("use std::num; fn kernel(v:u128,index:u32)->u128{num::U128{lo:v.lo+1,hi:v.hi}}","independently verify"),
    ]{
        let c=check(&mut s,&p,&format!("use std::gpu::resident; {kernel} {main}"));
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains(why)),"{kernel}: {:#?}",c.diagnostics);
    }
    let ordinary=main.replace("prepare_wide128_fn","prepare_fn");
    let c=check(&mut s,&p,&format!("use std::gpu::resident; fn kernel(v:u128,index:u32)->u128{{v}} {ordinary}"));
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("prepare_wide128_fn")),"{:#?}",c.diagnostics);
}
#[test]
fn wide128_unsupported_backend_rejects(){
    let f=Scratch::new();let p=f.0.join("main.hue");
    let mut s=Session::default();s.set_source_os(SourceOs::Linux);s.set_shader_backend(ShaderBackend::Vulkan);
    let c=check(&mut s,&p,"use std::gpu::resident; fn kernel(v:u128,i:u32)->u128{v} @fn main()->i32{let mut s:i32=0;let d=resident::open@(&mut s);if d.is_null(){return 1;}let k=#resident::prepare_wide128_fn[d,kernel,7,&mut s];resident::close_device(d);if k.is_null(){return 2;}resident::close_kernel(k);0}");
    assert!(!c.diagnostics.is_empty());
}
#[test]
#[cfg(target_os="macos")]
#[ignore="requires real Apple7+ Metal GPU and installed Apple shader compiler"]
fn wide128_artifact_edit_and_nominal_wire(){
    let f=Scratch::new();let p=f.0.join("main.hue");
    let mut s=Session::default();s.set_source_os(SourceOs::Macos);s.set_shader_backend(ShaderBackend::Metal);
    let source=|body|format!("use std::num; use std::gpu::resident; fn kernel(value:u128,index:u32)->u128{{{body}}} @fn main()->i32{{let mut s:i32=0;let d=resident::open@(&mut s);if d.is_null(){{return 1;}}let k=#resident::prepare_wide128_fn[d,kernel,64,&mut s];resident::close_device(d);if k.is_null(){{return 2;}}resident::close_kernel(k);0}}");
    let bytes=|c:&hue::Check|{
        let b=artifact_bytes(c);assert_eq!(&b[..4],b"HGM7");
        assert_eq!(u32::from_le_bytes(b[4..8].try_into().unwrap()),11);
        assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()) as usize,b.len()-16);
        assert_eq!(&b[16..20],b"HMC1");b
    };
    let a=bytes(&check(&mut s,&p,&source("num::U128{lo:value.lo.bit_xor(1),hi:value.hi}")));
    let b=bytes(&check(&mut s,&p,&source("value")));
    assert_ne!(a,b);assert_eq!(a,bytes(&check(&mut s,&p,&source("num::U128{lo:value.lo.bit_xor(1),hi:value.hi}"))));
    let wrong=source("value").replace("prepare_wide128_fn","prepare_fn");
    let c=check(&mut s,&p,&wrong);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R014"&&d.message.contains("prepare_wide128_fn")));
    let packet=f.0.join("wide128.hgm7");fs::write(&packet,&a).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let exe=f.0.join("wire");
    let r=Command::new("/usr/bin/clang").args(["-O2","-fno-objc-arc"])
        .arg(root.join("tests/native/gpu_wide128_wire.m"))
        .args(["-framework","Foundation","-framework","Metal","-o"]).arg(&exe).output().unwrap();
    assert!(r.status.success(),"{}",String::from_utf8_lossy(&r.stderr));
    assert_eq!(Command::new(&exe).arg(packet).status().unwrap().code(),Some(0));
}
