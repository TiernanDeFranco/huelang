use hue::{Session, Settings, ShaderBackend, target::{ExternalTarget, SourceOs, FirmwareTarget}, resolve::TargetKind, ffi::CAbi};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering},process::Command};

struct Fixture(PathBuf);
impl Fixture {
    fn new()->Self{
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let path=std::env::temp_dir().join(format!("hue-shader-host-default-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();Self(path)
    }
    fn write(&self,name:&str,text:&str){fs::write(self.0.join(name),text).unwrap();}
    fn check(&self,session:&mut Session)->hue::Check{
        let checked=session.check(&self.0.join("main.hue"),Settings::default());
        assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
        checked
    }
    fn cli(&self,args:&[&str])->serde_json::Value{
        let result=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&self.0).args(args).arg("--json").output().unwrap();
        assert!(result.status.success(),"{}\n{}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
        let json:serde_json::Value=serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(json["ok"],true,"{json:#}");json
    }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn native_default()->ShaderBackend{
    if cfg!(all(target_os="macos",target_arch="aarch64")){ShaderBackend::Metal}else{ShaderBackend::Vulkan}
}
fn selected_paths(checked:&hue::Check, expected:&str, excluded:&str){
    assert!(checked.project.modules.iter().any(|m|m.path.ends_with(expected)));
    assert!(!checked.project.modules.iter().any(|m|m.path.ends_with(excluded)));
}

#[test]
fn native_default_reprojects_freestanding_and_preserves_explicit_sessions(){
    let f=Fixture::new();
    f.write("metal_value.hue","pub fn get()->i32{23}");
    f.write("portable_value.hue","pub fn get()->i32{17}");
    f.write("choice.hue",r#"
pub fn value()->i32{
    #if target_shader_backend("metal"){use pkg::metal_value::get;get()}
    #else{use pkg::portable_value::get;get()}
}
"#);
    let hosted="use choice; fn main()->i32{choice::value()}";
    let free="use choice; #[target(freestanding)] fn main()->i32{choice::value()}";
    let mut session=Session::default();
    session.set_shared_proof_cache_path(f.0.join("cache/proofs-v1.json"));
    f.write("main.hue",hosted);
    // Library callers' explicit and existing programmatic defaults stay the
    // portable Vulkan choice, even on ordinary Mac.
    let portable=f.check(&mut session);
    assert_eq!(portable.project.shader_backend,ShaderBackend::Vulkan);
    selected_paths(&portable,"portable_value.hue","metal_value.hue");
    session.use_native_shader_default();
    let wanted=native_default();
    let native=f.check(&mut session);
    assert_eq!(native.project.shader_backend,wanted);
    if wanted==ShaderBackend::Metal{selected_paths(&native,"metal_value.hue","portable_value.hue");}
    else{selected_paths(&native,"portable_value.hue","metal_value.hue");}
    // Same byte-identical imported module, warm session and persisted cache,
    // but the entry changes the environment. Never reuse the other branch.
    for _ in 0..2{
        f.write("main.hue",free);
        let bare=f.check(&mut session);
        assert_eq!(bare.project.target,TargetKind::Freestanding);
        assert_eq!(bare.project.source_os,SourceOs::Other);
        assert_eq!(bare.project.shader_backend,ShaderBackend::Vulkan);
        selected_paths(&bare,"portable_value.hue","metal_value.hue");
        f.write("main.hue",hosted);
        let restored=f.check(&mut session);
        assert_eq!(restored.project.shader_backend,wanted);
        if wanted==ShaderBackend::Metal{selected_paths(&restored,"metal_value.hue","portable_value.hue");}
    }
    f.write("main.hue","use choice; #[c_abi(sysv64)] fn main()->i32{choice::value()}");
    let foreign=f.check(&mut session);
    assert_eq!(foreign.project.shader_backend,ShaderBackend::Vulkan);
    selected_paths(&foreign,"portable_value.hue","metal_value.hue");
    f.write("main.hue",hosted);
    assert_eq!(f.check(&mut session).project.shader_backend,wanted);
    session.set_shader_backend(ShaderBackend::Vulkan);
    let explicit=f.check(&mut session);
    assert_eq!(explicit.project.shader_backend,ShaderBackend::Vulkan);
    selected_paths(&explicit,"portable_value.hue","metal_value.hue");
    session.set_shader_backend(ShaderBackend::Metal);
    f.write("main.hue",free);
    let explicit=f.check(&mut session);
    assert_eq!(explicit.project.shader_backend,ShaderBackend::Metal);
    selected_paths(&explicit,"metal_value.hue","portable_value.hue");
}

#[test]
fn default_does_not_select_host_gpu_for_a_local_external_or_firmware_target(){
    let f=Fixture::new();
    f.write("main.hue","fn main(){#[assert(target_shader_backend(\"vulkan\"))];}");
    let mut session=Session::default();
    session.use_native_shader_default();
    session.set_source_os(SourceOs::Macos);
    let mut profile=ExternalTarget::new(CAbi::AppleArm64);profile.name=Some("NativeExternal".into());
    session.set_external_target(profile);
    assert_eq!(f.check(&mut session).project.shader_backend,ShaderBackend::Vulkan);
    session.clear_external_target();
    session.set_firmware_target(Some(FirmwareTarget::X86_64Qemu));
    assert_eq!(f.check(&mut session).project.shader_backend,ShaderBackend::Vulkan);
}

#[test]
fn cli_host_default_and_manifest_profiles_follow_actual_target(){
    let f=Fixture::new();
    let expected=if native_default()==ShaderBackend::Metal{"metal"}else{"vulkan"};
    f.write("main.hue",&format!("fn main(){{#[assert(target_shader_backend(\"{expected}\"))];}}"));
    f.cli(&["check","main.hue"]);
    f.write("main.hue","fn main(){#[assert(target_shader_backend(\"vulkan\"))];}");
    f.cli(&["check","main.hue","--shader-backend","vulkan"]);
    f.write("main.hue","#[target(freestanding)] fn main(){#[assert(target_shader_backend(\"vulkan\"))];}");
    f.cli(&["check","main.hue","--repeat","2"]);
    f.write("main.hue","#[c_abi(sysv64)] fn main(){#[assert(target_shader_backend(\"vulkan\"))];}");
    f.cli(&["check","main.hue","--repeat","2"]);
    f.write("main.hue","fn main(){#[assert(target_shader_backend(\"vulkan\"))];}");
    f.write("hue.toml","name=\"profile_test\"\nentry=\"main.hue\"\n[build]\nenvironment=\"freestanding\"\n");
    f.cli(&["check"]);
    f.write("hue.toml","name=\"profile_test\"\nentry=\"main.hue\"\n[build]\ntarget=\"ape\"\n");
    if cfg!(target_os="macos"){
        let output=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&f.0).args(["check","--json"]).output().unwrap();
        assert!(!output.status.success());
        assert!(String::from_utf8_lossy(&output.stderr).contains("APE requires a Windows or Linux build host"));
    }else{f.cli(&["check"]);}
    // Even an explicitly registered Apple arm64 external profile is not
    // the ordinary native compiler default. It can opt in explicitly.
    f.write("hue.toml","name=\"profile_test\"\nentry=\"main.hue\"\n");
    f.write("profile.toml",r#"format=1
name="AppleExternal"
arch="aarch64"
abi="apple_arm64"
data_layout="lp64-le"
os="macos"
environment="hosted"
backend="c"
capabilities=[]
entry="hue"
[toolchain]
cc="mock-compiler-never-run"
linker="mock-linker-never-run"
"#);
    f.cli(&["check","--target","./profile.toml"]);
    f.write("main.hue","fn main(){#[assert(target_shader_backend(\"metal\"))];}");
    f.cli(&["check","--target","./profile.toml","--shader-backend","metal"]);
}


#[cfg(all(target_os="macos",target_arch="aarch64"))]
#[test]
#[ignore="requires installed Apple offline Metal SDK and native C compiler"]
fn implicit_metal_and_explicit_vulkan_keep_distinct_shader_packets_in_warm_cache(){
    let f=Fixture::new();
    let root=PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    fs::copy(root.join("tests/fixtures/metal/triangle.huesl"),f.0.join("quad.huesl")).unwrap();
    f.write("main.hue",r#"
use pkg::quad;
fn main()->i32{
    let p=quad::program();
    if p.vertex_fallback.len()==0 {return 1;}
    #if target_shader_backend("metal"){
        if p.vertex_fallback[0]==827608392 {42}else{2}
    } #else {
        #[assert(target_shader_backend("vulkan"))];
        if p.vertex_fallback[0]==119734787 {17}else{3}
    }
}
"#);
    let out=f.0.join("render-words");
    for (override_backend,expected) in [(None,42),(Some("vulkan"),17),(None,42),(Some("metal"),42)]{
        let mut args=vec!["build","main.hue","--backend","c","--jobs","2","--shared-cache","cache","--out","render-words"];
        if let Some(backend)=override_backend{args.extend(["--shader-backend",backend]);}
        f.cli(&args);
        assert_eq!(Command::new(&out).status().unwrap().code(),Some(expected));
    }
    // Standalone GPU artifact compilation has its existing default format.
    let shader=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&f.0).args(["shader","quad.huesl","--out","legacy.hsp"]).output().unwrap();
    assert!(shader.status.success(),"{}\n{}",String::from_utf8_lossy(&shader.stdout),String::from_utf8_lossy(&shader.stderr));
    let bundle=fs::read(f.0.join("legacy.hsp")).unwrap();
    assert!(bundle.starts_with(b"HSP"));
}
