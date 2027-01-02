use std::{fs,path::{Path,PathBuf},process::Command,sync::atomic::{AtomicUsize,Ordering}};

struct Scratch(PathBuf);
impl Scratch {
    fn new()->Self {
        static N:AtomicUsize=AtomicUsize::new(0);
        let p=std::env::temp_dir().join(format!("hue-gpu-map-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&p).unwrap();Self(p)
    }
}
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn cli()->PathBuf {
    std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")))
}
fn backend()->&'static str {if cfg!(target_os="macos"){"metal"}else{"vulkan"}}
fn source()->PathBuf{Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/gpu_map")}
const PREFIX:&str=r#"use std::gpu;
use std::gpu::kernels::square;
@fn main()->i32 {
 let mut s:i32=0;let k=#gpu::prepare[square,8,&mut s];if k.is_null(){return s;}
"#;
#[test]
#[cfg(any(target_os="macos",target_os="linux",windows))]
fn typed_kernel_handle_negatives() {
    let f=Scratch::new();let cli=cli();
    for (tail,code) in [
        ("0}", "HUE-F015"),
        ("let alias=k;gpu::close(k);let i:[u32;1]=[1];let mut o:[u32;1]=[0];gpu::map(alias,&i,&mut o)}","HUE-F014"),
        ("let i:[f32;1]=[1.0];let mut o:[i32;1]=[0];s=gpu::map(k,&i,&mut o);gpu::close(k);s}","HUE-T004"),
    ] {
        let p=f.0.join("main.hue");fs::write(&p,format!("{PREFIX}{tail}")).unwrap();
        let r=Command::new(&cli).args(["verify","--clean","--json","--shader-backend",backend()]).arg(&p).output().unwrap();
        assert!(!r.status.success(),"{}",String::from_utf8_lossy(&r.stdout));
        let result:serde_json::Value=serde_json::from_slice(&r.stdout).unwrap();
        assert!(result["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]==code),"{result}");
    }
}
#[test]
#[cfg(target_os="macos")]
#[ignore="requires actual Metal device and Apple native shader tools"]
fn real_metal_map_source_free_both_profiles() {
    let f=Scratch::new();let cli=cli();
    let build=f.0.join("build");fs::create_dir(&build).unwrap();
    let relocated=f.0.join("relocated");fs::create_dir(&relocated).unwrap();
    for release in [false,true] {
        let exe=build.join(if release{"release"}else{"dev"});
        let mut cmd=Command::new(&cli);
        cmd.arg("build").arg(source()).args(["--clean","--jobs","2","--backend","c","--shader-backend","metal","--out"]).arg(&exe);
        if release {cmd.arg("--release");}
        let r=cmd.output().unwrap();
        assert!(r.status.success(),"{}\n{}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
        let dest=relocated.join(exe.file_name().unwrap());fs::copy(exe,&dest).unwrap();
        assert_eq!(Command::new(dest).current_dir(&relocated).status().unwrap().code(),Some(0));
    }
}
