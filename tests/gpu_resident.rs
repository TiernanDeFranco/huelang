use std::{fs,path::{Path,PathBuf},process::Command,sync::atomic::{AtomicUsize,Ordering}};
struct Scratch(PathBuf);
impl Scratch {
    fn new()->Self {
        static N:AtomicUsize=AtomicUsize::new(0);
        let p=std::env::temp_dir().join(format!("hue-gpu-resident-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&p).unwrap();Self(p)
    }
}
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn cli()->PathBuf{
    std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")))
}
#[test]
#[cfg(target_os="macos")]
#[ignore="requires real unified-memory Metal device and Apple shader compiler"]
fn real_resident_compute_source_free_both_profiles(){
    let f=Scratch::new();let cli=cli();
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gpu_resident/main.hue");
    let relocated=f.0.join("relocated");fs::create_dir(&relocated).unwrap();
    for release in [false,true]{
        let exe=f.0.join(if release{"release"}else{"dev"});
        let mut cmd=Command::new(&cli);cmd.arg("build").arg(&source).args(["--clean","--jobs","2","--backend","c","--out"]).arg(&exe);
        if release{cmd.arg("--release");}
        let r=cmd.output().unwrap();assert!(r.status.success(),"{}\n{}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
        let dest=relocated.join(exe.file_name().unwrap());fs::copy(exe,&dest).unwrap();
        assert_eq!(Command::new(dest).current_dir(&relocated).status().unwrap().code(),Some(0));
    }
}
#[test]
#[cfg(target_os="macos")]
fn resident_handle_and_artifact_negatives(){
    let f=Scratch::new();let cli=cli();let src=f.0.join("main.hue");
    let start="use std::gpu::resident; @fn main()->i32 {let mut s:i32=0;let d=resident::open@(&mut s);if d.is_null(){return 1;}";
    let buf="let b=#resident::allocate[i32,d,2,&mut s];if b.is_null(){resident::close_device(d);return 2;}";
    for (suffix,expected) in [
        ("0}","HUE-F015"),
        ("resident::close_device(d);resident::close_device(d);0}","HUE-F014"),
        ("resident::close_buffer(d);0}","HUE-F014"),
        ("let b=#resident::allocate[f128,d,2,&mut s];resident::close_device(d);if b.is_null(){return 1;}resident::close_buffer(b);0}","HUE-"),
        ("let b=#resident::allocate[i32,d,2,&mut s];if b.is_null(){resident::close_device(d);return 2;}resident::close_buffer(b);let v:[i32;2]=[1,2];s=resident::upload(b,&v);resident::close_device(d);s}","HUE-F014"),
    ] {
        fs::write(&src,format!("{start}{suffix}")).unwrap();
        let r=Command::new(&cli).args(["verify","--clean","--json"]).arg(&src).output().unwrap();
        assert!(!r.status.success(),"{suffix}: {}",String::from_utf8_lossy(&r.stdout));
        let result:serde_json::Value=serde_json::from_slice(&r.stdout).unwrap();
        assert!(result["diagnostics"].as_array().unwrap().iter().any(|d|d["code"].as_str().unwrap_or("").starts_with(expected)),"{suffix}: {result}");
    }
    let forged=format!("{start} let bytes:[u8;4]=[0,0,0,0];let k=resident::prepare_bytes@(&bytes,d,7,&mut s);resident::close_device(d);if k.is_null(){{return 1;}}resident::close_kernel(k);0}}");
    fs::write(&src,forged).unwrap();
    let r=Command::new(&cli).args(["verify","--clean","--json"]).arg(&src).output().unwrap();
    assert!(!r.status.success());
    let result:serde_json::Value=serde_json::from_slice(&r.stdout).unwrap();
    assert!(result["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-R014"&&d["message"].as_str().unwrap_or("").contains("only available through")),"{result}");
    fs::write(&src,"fn k(v:u32,i:u32)->u32{v} fn main()->i32{let bytes=#std::gpu::kernel_bytes[k,7];0}").unwrap();
    let r=Command::new(&cli).args(["verify","--clean","--json"]).arg(&src).output().unwrap();
    assert!(!r.status.success());
    let result:serde_json::Value=serde_json::from_slice(&r.stdout).unwrap();
    assert!(result["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-R014"&&d["message"].as_str().unwrap_or("").contains("query belongs")),"{result}");
    // Same underlying pointer spelling must not bypass the buffer/device
    // protocol, nor leave an acquired child live after the caller exits.
    for suffix in [
        "resident::close_device(d);resident::close_device(b);0}",
        "resident::close_device(d);0}",
        "let input:[i32;2]=[1,2];s=resident::upload(d,&input);resident::close_buffer(b);resident::close_device(d);s}",
    ] {
        fs::write(&src,format!("{start}{buf}{suffix}")).unwrap();
        let r=Command::new(&cli).args(["verify","--clean","--json"]).arg(&src).output().unwrap();
        assert!(!r.status.success(),"{suffix}");
        let result:serde_json::Value=serde_json::from_slice(&r.stdout).unwrap();
        assert!(result["diagnostics"].as_array().unwrap().iter().any(|d|d["code"].as_str().unwrap_or("").starts_with("HUE-F01")),"{suffix}: {result}");
    }
}
#[test]
fn resident_mac_only_target_rejects_ordinary_calls(){
    let f=Scratch::new();let src=f.0.join("main.hue");
    fs::write(&src,"use std::gpu::resident; @fn main()->i32 {let mut s:i32=0;let d=resident::open@(&mut s);if d.is_null(){return 1;}resident::close_device(d);0}").unwrap();
    let mut session=hue::Session::default();session.set_source_os(hue::target::SourceOs::Linux);
    session.set_shader_backend(hue::ShaderBackend::Vulkan);
    let c=session.check(&src,hue::Settings::default());
    assert!(!c.diagnostics.is_empty(),"unsupported resident target accepted");
}

#[test]
#[cfg(target_os="macos")]
#[ignore="requires real unified-memory Apple7+ Metal GPU and Apple shader compiler"]
fn packed16_resident_exhaustive_sourcefree_both_profiles(){
    let f=Scratch::new();let cli=cli();
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gpu_packed16_resident/main.hue");
    let relocated=f.0.join("relocated");fs::create_dir(&relocated).unwrap();
    for release in [false,true]{
        let exe=f.0.join(if release{"packed-release"}else{"packed-dev"});
        let mut cmd=Command::new(&cli);cmd.arg("build").arg(&source).args(["--clean","--jobs","2","--backend","c","--out"]).arg(&exe);
        if release{cmd.arg("--release");}
        let r=cmd.output().unwrap();assert!(r.status.success(),"{}\n{}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
        let dest=relocated.join(exe.file_name().unwrap());fs::copy(exe,&dest).unwrap();
        assert_eq!(Command::new(dest).current_dir(&relocated).status().unwrap().code(),Some(0));
    }
}
#[test]
#[cfg(target_os="macos")]
#[ignore="requires real unified-memory Apple7+ Metal GPU and Apple shader compiler"]
fn native64_resident_edges_sourcefree_both_profiles(){
    let f=Scratch::new();let cli=cli();
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gpu_native64_resident/main.hue");
    let relocated=f.0.join("relocated");fs::create_dir(&relocated).unwrap();
    for release in [false,true]{
        let exe=f.0.join(if release{"native64-release"}else{"native64-dev"});
        let mut cmd=Command::new(&cli);cmd.arg("build").arg(&source).args(["--clean","--jobs","2","--backend","c","--out"]).arg(&exe);
        if release{cmd.arg("--release");}
        let r=cmd.output().unwrap();assert!(r.status.success(),"{}\n{}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
        let dest=relocated.join(exe.file_name().unwrap());fs::copy(exe,&dest).unwrap();
        assert_eq!(Command::new(dest).current_dir(&relocated).status().unwrap().code(),Some(0));
    }
}

#[test]
#[cfg(target_os="macos")]
#[ignore="requires real unified-memory Apple7+ Metal GPU and Apple shader compiler"]
fn packed8_resident_exhaustive_partial_sourcefree_both_profiles(){
    let f=Scratch::new();let cli=cli();
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gpu_packed8_resident/main.hue");
    let relocated=f.0.join("relocated");fs::create_dir(&relocated).unwrap();
    for release in [false,true]{
        let exe=f.0.join(if release{"packed8-release"}else{"packed8-dev"});
        let mut cmd=Command::new(&cli);cmd.arg("build").arg(&source).args(["--clean","--jobs","2","--backend","c","--out"]).arg(&exe);
        if release{cmd.arg("--release");}
        let r=cmd.output().unwrap();assert!(r.status.success(),"{}\n{}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
        let dest=relocated.join(exe.file_name().unwrap());fs::copy(exe,&dest).unwrap();
        assert_eq!(Command::new(dest).current_dir(&relocated).status().unwrap().code(),Some(0));
    }
}

#[test]
#[cfg(target_os="macos")]
#[ignore="requires real unified-memory Apple7+ Metal GPU and Apple shader compiler"]
fn f16_bits_resident_exhaustive_partial_sourcefree_both_profiles(){
    let f=Scratch::new();let cli=cli();
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gpu_f16_bits_resident/main.hue");
    let relocated=f.0.join("relocated");fs::create_dir(&relocated).unwrap();
    for release in [false,true]{
        let exe=f.0.join(if release{"f16-bits-release"}else{"f16-bits-dev"});
        let mut cmd=Command::new(&cli);cmd.arg("build").arg(&source).args(["--clean","--jobs","2","--backend","c","--out"]).arg(&exe);
        if release{cmd.arg("--release");}
        let r=cmd.output().unwrap();assert!(r.status.success(),"{}\n{}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
        let dest=relocated.join(exe.file_name().unwrap());fs::copy(exe,&dest).unwrap();
        assert_eq!(Command::new(dest).current_dir(&relocated).status().unwrap().code(),Some(0));
    }
}

#[test]
#[cfg(target_os="macos")]
#[ignore="requires real unified-memory Apple7+ Metal GPU and Apple shader compiler"]
fn wide128_resident_exhaustive_partial_sourcefree_both_profiles(){
    let f=Scratch::new();let cli=cli();
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gpu_wide128_resident/main.hue");
    let relocated=f.0.join("relocated");fs::create_dir(&relocated).unwrap();
    for release in [false,true]{
        let exe=f.0.join(if release{"wide128-release"}else{"wide128-dev"});
        let mut cmd=Command::new(&cli);cmd.arg("build").arg(&source).args(["--clean","--jobs","2","--backend","c","--out"]).arg(&exe);
        if release{cmd.arg("--release");}
        let r=cmd.output().unwrap();assert!(r.status.success(),"{}\n{}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
        let dest=relocated.join(exe.file_name().unwrap());fs::copy(exe,&dest).unwrap();
        assert_eq!(Command::new(dest).current_dir(&relocated).status().unwrap().code(),Some(0));
    }
}
