use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant, SystemTime},
};

struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = env::temp_dir().join(format!(
            "hue-net-{}-{stamp}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn source(&self, code: &str) -> PathBuf {
        let p = self.0.join("main.hue");
        fs::write(&p, code).unwrap();
        p
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn verify(p: &Path) -> (bool, Value) {
    let out = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["verify", "--audit", "--deny-unchecked", "--json"])
        .arg(p)
        .output()
        .unwrap();
    (
        out.status.success(),
        serde_json::from_slice(&out.stdout).unwrap(),
    )
}
fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/net_loopback/main.hue")
}

#[test]
fn net_loopback_keeps_buffer_and_handle_contracts() {
    let (ok, report) = verify(&fixture());
    assert!(ok, "{}", report["diagnostics"]);
    assert_eq!(report["status"], "CONDITIONAL");
    assert_eq!(report["assumes_local_trust"], false);
    assert_eq!(report["audit"]["summary"]["unchecked_sites"], 0);
    assert_eq!(report["audit"]["summary"]["missing_contracts"], 0);
}

#[test]
fn net_handle_protocol_refuses_null_wrong_close_leak_and_use_after_close() {
    let scratch = Scratch::new();
    let prefix = "use std::net::{udp_bind, udp_close, tcp_close, udp_nonblocking, loopback_ipv4};\n@fn main() -> i32 { let mut status:i32=0; let socket=udp_bind@(loopback_ipv4(),0,&mut status); ";
    for suffix in [
        "udp_nonblocking(socket,1); if !socket.is_null(){udp_close(socket);} 0 }",
        "if socket.is_null(){return 0;} tcp_close(socket); 0 }",
        "if socket.is_null(){return 0;} 0 }",
        "if socket.is_null(){return 0;} udp_close(socket); udp_nonblocking(socket,1); 0 }",
        "if socket.is_null(){return 0;} udp_close(socket); udp_close(socket); 0 }",
    ] {
        let (ok, report) = verify(&scratch.source(&format!("{prefix}{suffix}")));
        assert!(!ok, "accepted {suffix}");
        let diags = report["diagnostics"].as_array().unwrap();
        assert!(
            diags.iter().any(|d| matches!(
                d["code"].as_str(),
                Some("HUE-F013" | "HUE-F014" | "HUE-F015")
            )),
            "{suffix}: {diags:?}"
        );
    }
}

#[test]
fn net_requires_host_capability_but_pure_helpers_are_freestanding() {
    let scratch = Scratch::new();
    let invalid = "#[target(freestanding)]\nuse std::net::{udp_bind,udp_close,loopback_ipv4}; @fn main()->i32 { let mut status:i32=0; let socket=udp_bind@(loopback_ipv4(),0,&mut status); if !socket.is_null(){udp_close(socket);} 0 }";
    let (ok, report) = verify(&scratch.source(invalid));
    assert!(!ok, "{report}");
    assert!(
        report["diagnostics"]
            .to_string()
            .contains("std::net requires a hosted"),
        "{report}"
    );
    let pure = "#[target(freestanding)]\nuse std::net::loopback_ipv4; fn main()->i32 { if loopback_ipv4()==2130706433 {0} else {1} }";
    let (ok, report) = verify(&scratch.source(pure));
    assert!(ok, "{}", report["diagnostics"]);
    assert_eq!(report["status"], "VERIFIED");
}

#[test]
#[ignore = "requires native host sockets and matching installed C toolchain"]
fn native_net_loopback_runs_both_backends_and_profiles() {
    let scratch = Scratch::new();
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for backend in ["c", "cranelift"] {
        for profile in ["dev", "release"] {
            let exe = scratch
                .0
                .join(format!("{backend}-{profile}{}", env::consts::EXE_SUFFIX));
            let mut cmd = Command::new(&cli);
            cmd.arg("build")
                .arg(fixture())
                .args(["--backend", backend, "--clean", "--json", "--out"])
                .arg(&exe);
            if profile == "release" {
                cmd.arg("--release");
            }
            let built = cmd.output().unwrap();
            assert!(
                built.status.success(),
                "{backend}/{profile}: {}\n{}",
                String::from_utf8_lossy(&built.stdout),
                String::from_utf8_lossy(&built.stderr)
            );
            let mut child = Command::new(&exe)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            let deadline = Instant::now() + Duration::from_secs(8);
            loop {
                if let Some(status) = child.try_wait().unwrap() {
                    assert!(status.success(), "{backend}/{profile}: {status}");
                    break;
                }
                if Instant::now() > deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    panic!("{backend}/{profile}: loopback timed out");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
}

#[test]
fn unused_net_does_not_link_native_provider() {
    use hue::{Session, Settings, native};
    let scratch = Scratch::new();
    let source=scratch.source("use std::net::loopback_ipv4; fn main()->i32 { if loopback_ipv4()==2130706433 {0} else {1} }");
    let checked = Session::default().check(&source, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let emitted = native::emit_c(&checked, 1, native::Optimizations::default()).unwrap();
    assert!(
        emitted.links.is_empty()
            && emitted.c_sources.is_empty()
            && emitted.foreign_units.is_empty()
    );
}

#[test]
fn external_net_must_be_opted_in() {
    let scratch = Scratch::new();
    scratch.source("use std::net::{udp_bind,udp_close,loopback_ipv4}; @fn main()->i32 { let mut s:i32=0; let h=udp_bind@(loopback_ipv4(),0,&mut s); if !h.is_null(){udp_close(h);} 0 }");
    fs::write(
        scratch.0.join("hue.toml"),
        "name = \"net_fixture\"\nentry = \"main.hue\"\n",
    )
    .unwrap();
    let target = scratch.0.join("platform.toml");
    let descriptor = r#"
format = 1
name = "mock"
arch = "x86_64"
abi = "sysv64"
data_layout = "lp64-le"
os = "linux"
environment = "hosted"
backend = "c"
capabilities = ["heap"]
entry = "hue"
[toolchain]
cc = "no-such-compiler"
linker = "no-such-compiler"
"#;
    for (desc, allowed) in [
        (descriptor.to_owned(), false),
        (descriptor.replace("[\"heap\"]", "[\"heap\",\"net\"]"), true),
    ] {
        fs::write(&target, desc).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&scratch.0)
            .arg("verify")
            .arg(".")
            .arg("--target")
            .arg("platform.toml")
            .args(["--audit", "--json"])
            .output()
            .unwrap();
        let json: Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("{e}: {}", String::from_utf8_lossy(&out.stderr)));
        assert_eq!(out.status.success(), allowed, "{json}");
        if !allowed {
            assert!(
                json["diagnostics"]
                    .to_string()
                    .contains("'std::net' is unavailable"),
                "{json}"
            );
        }
    }
}


fn timeout_fixture()->PathBuf{
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/net_timeouts/main.hue")
}
#[test]
fn socket_timeouts_use_verified_live_protocol_handles(){
    let (ok,report)=verify(&timeout_fixture());
    assert!(ok,"{}",report["diagnostics"]);
    assert_eq!(report["status"],"CONDITIONAL");
    assert_eq!(report["assumes_local_trust"],false);
    assert_eq!(report["audit"]["summary"]["unchecked_sites"],0);
    let scratch=Scratch::new();
    let prefix="use std::net; @fn main(){let mut status:i32=0;let s=net::udp_bind@(net::loopback_ipv4(),0,&mut status);let mut ms:u32=0;";
    for suffix in [
        "net::udp_set_read_timeout(s,30);if !s.is_null(){net::udp_close(s);}}",
        "if s.is_null(){return;}net::tcp_set_write_timeout(s,30);net::udp_close(s);}",
        "if s.is_null(){return;}net::udp_close(s);net::udp_read_timeout(s,&mut ms);}",
    ]{
        let (ok,report)=verify(&scratch.source(&format!("{prefix}{suffix}")));
        assert!(!ok,"accepted {suffix}");
        assert!(report["diagnostics"].as_array().unwrap().iter().any(|d|matches!(d["code"].as_str(),Some("HUE-F013"|"HUE-F014"|"HUE-F015"))),"{report}");
    }
}
#[test]
#[ignore="requires native host sockets and matching installed C toolchain"]
fn native_socket_timeouts_run_both_backends_and_profiles(){
    let scratch=Scratch::new();
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for backend in ["c","cranelift"]{
        for profile in ["dev","release"]{
            let exe=scratch.0.join(format!("timeout-{backend}-{profile}{}",env::consts::EXE_SUFFIX));
            let mut cmd=Command::new(&cli);
            cmd.arg("build").arg(timeout_fixture()).args(["--backend",backend,"--clean","--json","--out"]).arg(&exe);
            if profile=="release"{cmd.arg("--release");}
            let built=cmd.output().unwrap();
            assert!(built.status.success(),"{backend}/{profile}: {} {}",String::from_utf8_lossy(&built.stdout),String::from_utf8_lossy(&built.stderr));
            let start=Instant::now();
            let mut child=Command::new(&exe).spawn().unwrap();
            loop{
                if let Some(status)=child.try_wait().unwrap(){
                    assert!(status.success(),"{backend}/{profile}: {status}");
                    let elapsed=start.elapsed();
                    assert!(elapsed>=Duration::from_millis(120),"four 40ms blocking receives did not wait: {elapsed:?}");
                    eprintln!("{backend}/{profile}: four timeout receives completed in {elapsed:?}");
                    break;
                }
                if start.elapsed()>Duration::from_secs(8){let _=child.kill();let _=child.wait();panic!("{backend}/{profile}: failed to return from timeout");}
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    }
}
const NET_BUFFERED_IPV4:&str=include_str!("../examples/net_buffered/main.hue");
const NET_BUFFERED_IPV6:&str=include_str!("../examples/net_buffered_ipv6/main.hue");
#[test]
fn net_buffered_macros_preserve_handle_protocol(){
    let scratch=Scratch::new();
    for source in [NET_BUFFERED_IPV4,NET_BUFFERED_IPV6]{
        let(ok,r)=verify(&scratch.source(source));assert!(ok,"{}",r["diagnostics"]);
        assert_eq!(r["assumes_local_trust"],false);assert_eq!(r["audit"]["summary"]["unchecked_sites"],0);
    }
    let prefix=r#"use std::net;use std::net::buffered::{refill,send};use std::io::buffer::empty;@fn main(){let mut status:i32=0;let s=net::udp_bind@(net::loopback_ipv4(),0,&mut status);if s.is_null(){return;}let mut cursor=empty(4);let mut bytes:[u8;4]=[0,0,0,0];"#;
    let(ok,r)=verify(&scratch.source(&format!("{prefix}let result=#refill[s,cursor,bytes];net::udp_close(s);}}")));
    assert!(!ok,"{r}");assert!(r["diagnostics"].to_string().contains("HUE-F014"),"{r}");
    let source=NET_BUFFERED_IPV4.replace("let pending=#refill[server,rx,received];","net::tcp_close(server);let pending=#refill[server,rx,received];");
    let(ok,r)=verify(&scratch.source(&source));assert!(!ok,"{r}");assert!(r["diagnostics"].to_string().contains("HUE-F014"),"{r}");
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn native_net_buffered_loopback_ipv4_ipv6(){
    let scratch=Scratch::new();
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for (family,source) in [("ipv4",NET_BUFFERED_IPV4),("ipv6",NET_BUFFERED_IPV6)]{for backend in ["c","cranelift"]{for release in [false,true]{
        let p=scratch.source(source);
        let exe=scratch.0.join(format!("{family}-{backend}-{release}{}",env::consts::EXE_SUFFIX));
        let mut build=Command::new(&cli);build.current_dir(&scratch.0).arg("build").arg(&p).args(["--backend",backend,"--out"]).arg(&exe).args(["--clean","--json"]);
        if release{build.arg("--release");}let result=build.output().unwrap();assert!(result.status.success(),"{result:?}");
        let result=Command::new(exe).current_dir(&scratch.0).output().unwrap();assert_eq!(result.status.code(),Some(0),"{family} {backend} {release}: {result:?}");
    }}}
}
