//! Native Darwin loopback only; no external addresses or desktop UI.
#![cfg(all(target_os = "macos",target_arch = "aarch64"))]
use std::{env,fs,path::{Path,PathBuf},process::{Command,Stdio},thread,time::{Duration,Instant,SystemTime}};

struct Scratch(PathBuf);
impl Scratch {
    fn new()->Self {
        static NEXT:std::sync::atomic::AtomicUsize=std::sync::atomic::AtomicUsize::new(0);
        let n=NEXT.fetch_add(1,std::sync::atomic::Ordering::Relaxed);
        let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let p=env::temp_dir().join(format!("hue-mac-net-{}-{stamp}-{n}",std::process::id()));
        fs::create_dir(&p).unwrap();Self(p)
    }
}
impl Drop for Scratch {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn run_bounded(cmd:&mut Command, label:&str){
    let mut child=cmd.stdout(Stdio::inherit()).stderr(Stdio::inherit()).spawn().unwrap();
    let deadline=Instant::now()+Duration::from_secs(15);
    loop {
        if let Some(status)=child.try_wait().unwrap(){assert!(status.success(),"{label}: {status}");return;}
        if Instant::now()>=deadline{let _=child.kill();let _=child.wait();panic!("{label}: timed out");}
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
#[ignore="requires Apple Silicon native C SDK and localhost sockets"]
fn macos_darwin_socket_provider_oracles(){
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch=Scratch::new();
    for source in ["tests/fixtures/net_provider.c","tests/fixtures/macos/net-darwin-oracle.c"]{
        for opt in ["-O0","-O2"]{
            let exe=scratch.0.join("oracle");
            let build=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-std=c17","-Wall","-Wextra","-Werror",opt])
                .arg(root.join(source)).arg("-o").arg(&exe).output().unwrap();
            assert!(build.status.success(),"{source}/{opt}: {build:?}");
            run_bounded(&mut Command::new(exe),&format!("{source}/{opt}"));
            println!("PASS Apple native C {source}/{opt}");
        }
    }
}

#[test]
#[ignore="requires Apple Silicon native C SDK and localhost sockets"]
fn macos_source_free_networking_dev_release(){
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let build=Scratch::new();let runtime=Scratch::new();
    let cache=build.0.join("cache");
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let mut artifacts=Vec::new();
    for name in ["net_loopback","net_ipv6_loopback","net_buffered","net_buffered_ipv6","net_readiness","net_timeouts","net_resolver","net-zero-capacity"]{
        let source=if name=="net-zero-capacity"{root.join("tests/fixtures/macos/net-zero-capacity.hue")}else{root.join("examples").join(name).join("main.hue")};
        let src_dir=build.0.join(name);fs::create_dir(&src_dir).unwrap();
        let entry=src_dir.join("main.hue");fs::copy(&source,&entry).unwrap();
        let audit=Command::new(&cli).env("HUE_STD_PATH",root.join("std")).args(["verify","--audit","--deny-unchecked","--json"]).arg(&entry).output().unwrap();
        let report:serde_json::Value=serde_json::from_slice(&audit.stdout).unwrap_or_else(|_|panic!("{name}: {audit:?}"));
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
            artifacts.push((name,profile,exe));
        }
    }
    // Remove our copied source and build cache before exercising executable
    // behavior. All fixtures are local loopback/numeric addresses or localhost.
    drop(build);
    for (name,profile,exe) in artifacts {
        for _ in 0..4 {
            run_bounded(Command::new(&exe).env_remove("HUE_STD_PATH").current_dir(&runtime.0),&format!("{name}/{profile}"));
        }
        println!("PASS source-free Apple C {name}/{profile}, 4 executions");
    }
}
