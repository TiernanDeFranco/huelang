//! Native Apple Silicon codec proof using existing pinned vendor sources.
#![cfg(all(target_os = "macos",target_arch = "aarch64"))]
use std::{env,fs,path::{Path,PathBuf},process::{Command,Stdio},thread,time::{Duration,Instant,SystemTime}};
struct Scratch(PathBuf);
impl Scratch {
    fn new()->Self {
        static NEXT:std::sync::atomic::AtomicUsize=std::sync::atomic::AtomicUsize::new(0);
        let n=NEXT.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
        let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let p=env::temp_dir().join(format!("hue-mac-codecs-{}-{stamp}-{n}",std::process::id()));
        fs::create_dir(&p).unwrap();Self(p)
    }
}
impl Drop for Scratch {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn run_bounded(cmd:&mut Command,label:&str){
    let mut child=cmd.stdout(Stdio::inherit()).stderr(Stdio::inherit()).spawn().unwrap();
    let deadline=Instant::now()+Duration::from_secs(45);
    loop {
        if let Some(status)=child.try_wait().unwrap(){assert!(status.success(),"{label}: {status}");return;}
        if Instant::now()>=deadline {let _=child.kill();let _=child.wait();panic!("{label} timed out");}
        thread::sleep(Duration::from_millis(10));
    }
}
fn clang()->Command{let mut cmd=Command::new("/usr/bin/xcrun");cmd.args(["-sdk","macosx","clang","-std=c17"]);cmd}
fn check(cmd:&mut Command){let out=cmd.output().unwrap();assert!(out.status.success(),"{out:?}");}
#[test]
#[ignore="requires Apple Silicon C SDK including ASan/UBSan"]
fn macos_compression_independent_native_oracle(){
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let scratch=Scratch::new();
    for args in [
        vec!["-O0"],
        vec!["-O2"],
        vec!["-O1","-g","-fno-omit-frame-pointer","-fsanitize=address,undefined","-fno-sanitize-recover=all"],
    ]{
        let obj=scratch.0.join("oracle.o");
        // Strict warnings for our independent oracle. The pinned third-party
        // code is unmodified and instrumented too for the sanitizer profile.
        check(clang().args(&args).args(["-Wall","-Wextra","-Werror","-c"]).arg(root.join("tests/fixtures/macos/compression-oracle.c")).arg("-o").arg(&obj));
        let mut objects=vec![obj];
        for source in ["deflate_bridge.c","zstd_bridge.c","vendor/zstd/zstd.c"]{
            let object=scratch.0.join(format!("{}.o",objects.len()));
            check(clang().args(&args).arg("-c").arg(root.join("std/src/compress").join(source)).arg("-o").arg(&object));
            objects.push(object);
        }
        let exe=scratch.0.join("oracle");
        check(clang().args(&args).args(&objects).arg("-lz").arg("-o").arg(&exe));
        run_bounded(Command::new(&exe).env("ASAN_OPTIONS","abort_on_error=1:detect_leaks=0").env("UBSAN_OPTIONS","halt_on_error=1"),&format!("{args:?}"));
        println!("PASS Apple C independent oracle {args:?}");
    }
}
#[test]
#[ignore="requires Apple Silicon native C SDK"]
fn macos_compression_hue_source_free_dev_release(){
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let build=Scratch::new();let runtime=Scratch::new();
    let cache=build.0.join("cache");
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let mut artifacts=Vec::new();
    for (name,path) in [
        ("compression","examples/compression/main.hue"),
        ("stress-deflate","tests/fixtures/std_stress_ffi.hue"),
    ]{
        let src_dir=build.0.join(name);fs::create_dir(&src_dir).unwrap();
        let entry=src_dir.join("main.hue");fs::copy(root.join(path),&entry).unwrap();
        let audit=Command::new(&cli).env("HUE_STD_PATH",root.join("std")).args(["verify","--audit","--deny-unchecked","--json"]).arg(&entry).output().unwrap();
        let report:serde_json::Value=serde_json::from_slice(&audit.stdout).unwrap_or_else(|_|panic!("{audit:?}"));
        assert!(audit.status.success(),"{name}: {report:#}");
        assert_eq!(report["audit"]["summary"]["unchecked_sites"],0);
        assert_eq!(report["audit"]["summary"]["missing_contracts"],0);
        for profile in ["dev","release"]{
            let exe=runtime.0.join(format!("{name}-{profile}"));
            let mut cmd=Command::new(&cli);
            cmd.env("HUE_STD_PATH",root.join("std")).arg("build").arg(&entry)
                .args(["--backend","c","--jobs","2","--json","--out"]).arg(&exe).arg("--shared-cache").arg(&cache);
            if profile=="release"{cmd.arg("--release");}
            let output=cmd.output().unwrap();assert!(output.status.success(),"{name}/{profile}: {output:?}");
            let report:serde_json::Value=serde_json::from_slice(&output.stdout).unwrap();
            assert!(!report["trusted_c_interfaces"].as_array().unwrap().is_empty());
            artifacts.push((name,profile,exe));
        }
    }
    drop(build);
    for (name,profile,exe) in artifacts{
        run_bounded(Command::new(&exe).current_dir(&runtime.0).env_remove("HUE_STD_PATH"),&format!("{name}/{profile}"));
        println!("PASS Apple C source-free {name}/{profile}");
    }
}
