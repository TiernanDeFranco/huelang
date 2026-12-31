use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = env::temp_dir().join(format!(
            "hue-process-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
    fn source(&self, text: &str) -> PathBuf {
        let p = self.0.join("main.hue");
        fs::write(&p, text).unwrap();
        p
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/process_child/main.hue")
}
fn verify(p: &Path) -> (bool, Value) {
    let r = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["verify", "--audit", "--deny-unchecked", "--json"])
        .arg(p)
        .output()
        .unwrap();
    (
        r.status.success(),
        serde_json::from_slice(&r.stdout).unwrap(),
    )
}
#[test]
fn process_example_preserves_handle_lifetime_and_explicit_trust() {
    let (ok, r) = verify(&fixture());
    assert!(ok, "{}", r["diagnostics"]);
    assert_eq!(r["status"], "CONDITIONAL");
    assert_eq!(r["audit"]["summary"]["unchecked_sites"], 0);
    assert_eq!(r["audit"]["summary"]["missing_contracts"], 0);
}
#[test]
fn process_rejects_null_leaks_and_use_after_release() {
    let s = Scratch::new();
    let prefix = "use std::ffi::CStr; use std::process::{spawn,poll,wait,close,ExitStatus}; @fn main()->i32 {let empty:[u8;1]=[0];let mut status:i32=0; let c=spawn@(CStr::literal(\"./child.exe\"),empty[0..0],&mut status); let mut ex=ExitStatus{kind:0,code:0}; ";
    for suffix in [
        "poll(c,&mut ex); if !c.is_null(){close(c);} 0 }",
        "if c.is_null(){return 0;} 0 }",
        "if c.is_null(){return 0;} close(c); wait(c,&mut ex); 0 }",
        "if c.is_null(){return 0;} close(c); close(c); 0 }",
    ] {
        let (ok, r) = verify(&s.source(&format!("{prefix}{suffix}")));
        assert!(!ok, "{suffix}: {r}");
        assert!(
            r["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|d| matches!(
                    d["code"].as_str(),
                    Some("HUE-F013" | "HUE-F014" | "HUE-F015")
                )),
            "{r}"
        );
    }
}
#[test]
fn process_native_calls_require_host_but_constants_do_not() {
    let s = Scratch::new();
    let (ok, r) = verify(
        &s.source("#[target(freestanding)] use std::process::running; fn main()->i32{running()}"),
    );
    assert!(ok, "{r}");
    let(ok,r)=verify(&s.source("#[target(freestanding)] use std::ffi::CStr; use std::process::{spawn,close}; @fn main()->i32{let dummy:[u8;1]=[0];let mut status:i32=0;let c=spawn@(CStr::literal(\"./child\"),dummy[0..0],&mut status);if !c.is_null(){close(c);}0}"));
    assert!(
        !ok && r["diagnostics"].to_string().contains("std::process"),
        "{r}"
    );
}
#[test]
#[ignore = "requires native host compiler and packaged Hue CLI"]
fn process_native_argument_and_lifetime_oracle_both_backends() {
    let s = Scratch::new();
    let cli = PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let cc = env::var_os("HUE_TEST_EXTERNAL_CC").unwrap_or_else(|| "cc".into());
    let mut cmd = Command::new(cc);
    if cfg!(windows) {
        cmd.args(["--target=x86_64-w64-windows-gnu", "-municode"]);
    }
    let helper = fixture().with_file_name("helper.c");
    let built = cmd
        .arg(helper)
        .args(["-Wall", "-Wextra", "-Werror", "-o"])
        .arg(s.0.join("process-argv-helper.exe"))
        .output()
        .unwrap();
    assert!(built.status.success(), "{built:?}");
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let exe =
                s.0.join(format!("{backend}-{release}{}", env::consts::EXE_SUFFIX));
            let mut cmd = Command::new(&cli);
            cmd.current_dir(&s.0)
                .arg("build")
                .arg(fixture())
                .args(["--backend", backend, "--out"])
                .arg(&exe)
                .arg("--json");
            if release {
                cmd.arg("--release");
            }
            let output = cmd.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert_eq!(
                Command::new(exe).current_dir(&s.0).status().unwrap().code(),
                Some(0),
                "{backend} release={release}"
            );
        }
    }
}

const CAPTURE_SOURCE:&str=r#"
use std::ffi::CStr;
use std::process::{capture,ExitStatus,ok,exited,output_limit,not_found,invalid_input};
@fn main()->i32{
    let mut output:[u8;8]=[99,99,99,99,99,99,99,99];
    let mut exit=ExitStatus{kind:99,code:99};let mut status:i32=99;
    let short:[u8;2]=[115,0];let long:[u8;2]=[108,0];let empty:[u8;1]=[0];
    let n=capture@(CStr::literal("./capture-helper.exe"),&short,&mut output,&mut exit,&mut status);
    #[assert(n<=output.len())];
    if n!=5||status!=ok()||exit.kind!=exited()||exit.code!=37||output[0]!=65||output[1]!=0||output[2]!=255||output[3]!=66||output[4]!=67||output[5]!=99{return 1;}
    let n=capture@(CStr::literal("./capture-helper.exe"),&long,output[0..3],&mut exit,&mut status);
    if n!=3||status!=output_limit()||exit.code!=37||output[0]!=65||output[1]!=0||output[2]!=255||output[3]!=66{return 2;}
    let n=capture@(CStr::literal("./capture-helper.exe"),&long,output[0..0],&mut exit,&mut status);
    if n!=0||status!=output_limit()||exit.code!=37||output[0]!=65{return 3;}
    let n=capture@(CStr::literal("./capture-helper.exe"),empty[0..0],&mut output,&mut exit,&mut status);
    if n!=0||status!=ok()||exit.code!=37||output[0]!=65{return 4;}
    let n=capture@(CStr::literal("./missing-exe.exe"),&short,&mut output,&mut exit,&mut status);
    if n!=0||status!=not_found()||output[0]!=65{return 5;}
    let n=capture@(CStr::literal("./capture-helper.exe"),short[0..1],&mut output,&mut exit,&mut status);
    if n!=0||status!=invalid_input()||output[0]!=65{return 6;}
    0
}
"#;
#[test]
fn capture_keeps_bounded_output_contract(){
    let s=Scratch::new();let (ok,r)=verify(&s.source(CAPTURE_SOURCE));assert!(ok,"{r}");
    assert_eq!(r["audit"]["summary"]["unchecked_sites"],0);
}
#[test]
#[ignore="requires packaged Hue CLI and native C toolchain"]
fn capture_drains_merged_binary_output_both_backends(){
    let s=Scratch::new();
    let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let cc=env::var_os("HUE_TEST_EXTERNAL_CC").unwrap_or_else(||"cc".into());
    let helper=s.0.join("capture.c");fs::write(&helper,r#"
#include <stdio.h>
#ifdef _WIN32
#include <fcntl.h>
#include <io.h>
#endif
int main(int argc,char **argv){
#ifdef _WIN32
    _setmode(_fileno(stdout),_O_BINARY);_setmode(_fileno(stderr),_O_BINARY);
#endif
    if(getchar()!=EOF)return 81;
    if(argc==1)return 37;
    unsigned char first[]={65,0,255};
    if(fwrite(first,1,3,stdout)!=3||fflush(stdout))return 82;
    if(fwrite("BC",1,2,stderr)!=2||fflush(stderr))return 83;
    if(argv[1][0]=='l'){
        unsigned char block[4096]={0};
        for(int i=0;i<256;i++)if(fwrite(block,1,sizeof(block),stdout)!=sizeof(block))return 84;
    }
    return 37;
}
"#).unwrap();
    let built=Command::new(cc).arg(&helper).args(["-Wall","-Wextra","-Werror","-o"]).arg(s.0.join("capture-helper.exe")).output().unwrap();
    assert!(built.status.success(),"{built:?}");
    let source=s.source(CAPTURE_SOURCE);
    for backend in ["c","cranelift"]{for release in [false,true]{
        let exe=s.0.join(format!("{backend}-{release}{}",env::consts::EXE_SUFFIX));
        let mut cmd=Command::new(&cli);cmd.current_dir(&s.0).arg("build").arg(&source).args(["--backend",backend,"--out"]).arg(&exe).arg("--clean").arg("--json");
        if release{cmd.arg("--release");}
        let output=cmd.output().unwrap();assert!(output.status.success(),"{output:?}");
        let mut child=Command::new(exe).current_dir(&s.0).spawn().unwrap();
        let start=std::time::Instant::now();
        let result=loop{
            if let Some(exit)=child.try_wait().unwrap(){break exit;}
            if start.elapsed()>std::time::Duration::from_secs(10){let _=child.kill();let _=child.wait();panic!("capture deadlock {backend} {release}");}
            std::thread::sleep(std::time::Duration::from_millis(10));
        };
        assert_eq!(result.code(),Some(0),"{backend} {release}");
    }}
}

const ARGUMENTS_SOURCE:&str=r#"
use std::process::arguments;
use std::process::environment::{ok,invalid_input,capacity_exceeded};
@fn main()->i32 {
    let mut status:i32=0;
    if arguments::count(&mut status)!=5||status!=ok(){return 1;}
    let mut bytes:[u8;16]=[99,99,99,99,99,99,99,99,99,99,99,99,99,99,99,99];
    let a=arguments::get(1,&mut bytes);
    if a.status!=ok()||a.bytes!=0||bytes[0]!=99{return 2;}
    let a=arguments::get(2,bytes[0..2]);
    if a.status!=capacity_exceeded()||a.bytes!=0||bytes[0]!=99{return 3;}
    let a=arguments::get(2,&mut bytes);
    if a.status!=ok()||a.bytes!=9||bytes[0]!=116||bytes[3]!=32||bytes[8]!=115||bytes[9]!=99{return 4;}
    let a=arguments::get(3,&mut bytes);
    if a.status!=ok()||a.bytes!=3||bytes[0]!=226||bytes[1]!=152||bytes[2]!=131{return 5;}
    let a=arguments::get(4,&mut bytes);
    if a.status!=ok()||a.bytes!=3||bytes[0]!=97||bytes[1]!=34||bytes[2]!=92{return 6;}
    let a=arguments::get(5,&mut bytes);
    if a.status!=invalid_input()||a.bytes!=0||bytes[0]!=97{return 7;}
    0
}
"#;
#[test]
fn arguments_verification_and_native_entry_scope(){
    let s=Scratch::new();
    let (ok,r)=verify(&s.source(ARGUMENTS_SOURCE));assert!(ok,"{r}");
    let (ok,r)=verify(&s.source("#[target(freestanding)] use std::process::arguments; fn main()->i32{let mut status:i32=0; let n=arguments::count(&mut status); 0}"));
    assert!(!ok,"{}",r["diagnostics"]);
}
#[test]
#[ignore="requires packaged Hue native host compiler"]
fn arguments_native_entry_unicode_and_empty_values(){
    let s=Scratch::new();
    let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let source=s.source(ARGUMENTS_SOURCE);
    for backend in ["c","cranelift"]{for release in [false,true]{
        let exe=s.0.join(format!("args-{backend}-{release}{}",env::consts::EXE_SUFFIX));
        let mut cmd=Command::new(&cli);cmd.current_dir(&s.0).arg("build").arg(&source).args(["--backend",backend,"--out"]).arg(&exe).arg("--clean").arg("--json");
        if release{cmd.arg("--release");}
        let output=cmd.output().unwrap();assert!(output.status.success(),"{output:?}");
        let result=Command::new(exe).args(["","two words","\u{2603}","a\"\\"]).current_dir(&s.0).status().unwrap();
        assert_eq!(result.code(),Some(0),"{backend} {release}");
        let pure=s.source("fn main()->i32{0}");
        let pure_exe=s.0.join(format!("pure-{backend}-{release}{}",env::consts::EXE_SUFFIX));
        let unused_exe=s.0.join(format!("unused-{backend}-{release}{}",env::consts::EXE_SUFFIX));
        for (code,artifact) in [("fn main()->i32{0}",&pure_exe),("use std::process::arguments; fn main()->i32{0}",&unused_exe)]{
            let path=s.source(code);let map=artifact.with_extension("map");
            let mut build=Command::new(&cli);build.current_dir(&s.0).arg("build").arg(path).args(["--backend",backend,"--out"]).arg(artifact).arg("--link-map").arg(&map).arg("--clean").arg("--json");
            if release{build.arg("--release");}
            let output=build.output().unwrap();assert!(output.status.success(),"{output:?}");
            let map=fs::read_to_string(map).unwrap();assert!(!map.contains("hue_process_args_init"));
        }
        assert_eq!(fs::metadata(pure_exe).unwrap().len(),fs::metadata(unused_exe).unwrap().len());
        fs::write(pure,ARGUMENTS_SOURCE).unwrap();
    }}
}

const STDIO_SOURCE:&str=r#"
use std::io::stdio;
fn main()->i32{
    let mut buf:[u8;1]=[99];
    let zero=stdio::read(buf[0..0]);
    if zero.bytes!=0||zero.status!=stdio::ok()||buf[0]!=99{return 1;}
    let expected:[u8;5]=[65,0,10,13,255];
    let mut i:usize=0;
    while i<5 inv:[i<=5]{
        let read=stdio::read(&mut buf);
        if read.bytes!=1||read.status!=stdio::ok()||buf[0]!=expected[i]{return 2;}
        let write=stdio::write_all(&buf);
        if write.bytes!=1||write.status!=stdio::ok(){return 3;}
        i+=1;
    }
    let end=stdio::read(&mut buf);
    if end.bytes!=0||end.status!=stdio::end_of_input(){return 4;}
    let error:[u8;4]=[69,0,10,255];
    let wrote=stdio::write_error_all(&error);
    if wrote.bytes!=4||wrote.status!=stdio::ok(){return 5;}
    let wrote=stdio::write_all(buf[0..0]);
    if wrote.bytes!=0||wrote.status!=stdio::ok(){return 6;}
    0
}
"#;
#[test]
fn stdio_verifies_bounds_and_rejects_freestanding_native_calls(){
    let s=Scratch::new();let (ok,r)=verify(&s.source(STDIO_SOURCE));assert!(ok,"{}",r["diagnostics"]);
    let (ok,r)=verify(&s.source("#[target(freestanding)] use std::io::stdio; fn main()->i32{let data:[u8;1]=[65];let w=stdio::write_all(&data);w.status}"));
    assert!(!ok,"{}",r["diagnostics"]);assert!(r["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-R017"&&d["message"].as_str().is_some_and(|m|m.contains("provider 'Console' has no implementation"))));
    let (ok,r)=verify(&s.source("#[target(freestanding)] use std::io::stdio; fn main()->i32{stdio::ok()}"));
    assert!(ok,"{}",r["diagnostics"]);
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn stdio_redirected_binary_input_output_and_error(){
    use std::io::Write;
    use std::process::Stdio;
    let s=Scratch::new();let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let source=s.source(STDIO_SOURCE);
    for backend in ["c","cranelift"]{for release in [false,true]{
        let exe=s.0.join(format!("stdio-{backend}-{release}{}",env::consts::EXE_SUFFIX));
        let mut build=Command::new(&cli);build.current_dir(&s.0).arg("build").arg(&source).args(["--backend",backend,"--out"]).arg(&exe).args(["--clean","--json"]);
        if release{build.arg("--release");}
        let result=build.output().unwrap();assert!(result.status.success(),"{result:?}");
        let mut child=Command::new(exe).current_dir(&s.0).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        child.stdin.take().unwrap().write_all(&[65,0,10,13,255]).unwrap();
        let result=child.wait_with_output().unwrap();
        assert_eq!(result.status.code(),Some(0),"{backend} {release} {result:?}");
        assert_eq!(result.stdout,[65,0,10,13,255]);assert_eq!(result.stderr,[69,0,10,255]);
    }}
}
const BUFFERED_STDIO_SOURCE:&str=include_str!("../examples/buffered_stdio/main.hue");
#[test]
fn buffered_stdio_verifies_and_rejects_freestanding(){
    let s=Scratch::new();
    let (ok,r)=verify(&s.source(BUFFERED_STDIO_SOURCE));
    assert!(ok,"{}",r["diagnostics"]);
    assert_eq!(r["status"],"CONDITIONAL");
    assert_eq!(r["audit"]["summary"]["unchecked_sites"],0);
    let (ok,r)=verify(&s.source(&format!("#[target(freestanding)]\n{BUFFERED_STDIO_SOURCE}")));
    assert!(!ok,"{}",r["diagnostics"]);
    assert!(r["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-R017"&&d["message"].as_str().is_some_and(|m|m.contains("provider 'Console' has no implementation"))),"{r}");
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn buffered_stdio_round_trips_partial_binary_transfers(){
    use std::io::Write;
    use std::process::Stdio;
    let s=Scratch::new();let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let source=s.source(BUFFERED_STDIO_SOURCE);
    let input=[65,0,10,13,255,128,1,2,0,9,14,23,4,3,32,76,77,78,79,80,81,82,83,84,85,86,87];
    for backend in ["c","cranelift"]{for release in [false,true]{
        let exe=s.0.join(format!("buffered-{backend}-{release}{}",env::consts::EXE_SUFFIX));
        let mut build=Command::new(&cli);build.current_dir(&s.0).arg("build").arg(&source).args(["--backend",backend,"--out"]).arg(&exe).args(["--clean","--json"]);
        if release{build.arg("--release");}
        let result=build.output().unwrap();assert!(result.status.success(),"{result:?}");
        for data in [&input[..],&input[..1],&input[..0]]{
            let mut child=Command::new(&exe).current_dir(&s.0).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
            child.stdin.take().unwrap().write_all(data).unwrap();
            let result=child.wait_with_output().unwrap();
            assert_eq!(result.status.code(),Some(0),"{backend} {release} {result:?}");
            assert_eq!(result.stdout,data);assert_eq!(result.stderr,[69,0,10,255]);
        }
    }}
}
#[cfg(windows)]
#[test]
#[ignore="requires packaged Hue native tools"]
fn buffered_stdio_retains_unwritten_bytes_on_closed_pipe(){
    use std::io::Write;
    use std::process::Stdio;
    let s=Scratch::new();let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let source=s.source(r#"
use std::io::buffer::empty;
use std::io::buffered_stdio::{refill,flush};
use std::io::stdio;
fn main()->i32{
    let mut b=empty(4);let mut data:[u8;4]=[0,0,0,0];
    let tr=refill(&mut b,&mut data);
    if !tr.buffer_ok||tr.bytes!=4||tr.status!=stdio::ok(){return 1;}
    let tr=flush(&mut b,&data,false);
    if !tr.buffer_ok{return 20;}
    if tr.status==stdio::ok()||tr.bytes!=0||b.len()!=4{return 21;}
    let direct=stdio::write_all(&data);
    if direct.status!=tr.status||direct.bytes!=0{return 22;}
    if data[0]!=7||data[1]!=0||data[2]!=255||data[3]!=11{return 3;}
    let tr=flush(&mut b,&data,true);
    if !tr.buffer_ok||tr.status!=stdio::ok()||tr.bytes!=4||!b.is_empty(){return 4;}
    0
}"#);
    for backend in ["c","cranelift"]{for release in [false,true]{
        let exe=s.0.join(format!("failed-flush-{backend}-{release}{}",env::consts::EXE_SUFFIX));
        let mut build=Command::new(&cli);build.current_dir(&s.0).arg("build").arg(&source).args(["--backend",backend,"--out"]).arg(&exe).args(["--clean","--json"]);
        if release{build.arg("--release");}
        let result=build.output().unwrap();assert!(result.status.success(),"{result:?}");
        let mut child=Command::new(&exe).current_dir(&s.0).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
        drop(child.stdout.take().unwrap()); // close reader before allowing the child to write
        child.stdin.take().unwrap().write_all(&[7,0,255,11]).unwrap();
        let result=child.wait_with_output().unwrap();
        assert_eq!(result.status.code(),Some(0),"{backend} {release} {result:?}");
        assert_eq!(result.stderr,[7,0,255,11]);
    }}
}
const PRINTING_SOURCE:&str=include_str!("../examples/printing/main.hue");
#[test]
fn printing_format_literal_validation_and_cache_edits(){
    use hue::{Session,Settings};
    let s=Scratch::new();
    let (ok,r)=verify(&s.source(PRINTING_SOURCE));
    assert!(ok,"{}",r["diagnostics"]);assert_eq!(r["audit"]["summary"]["unchecked_sites"],0);
    let prefix="use std::io::printing::println; fn main()->i32{";
    let f=s.source(&format!("{prefix} #println[\"{{}}\",1] }}"));
    let mut session=Session::default();
    assert!(session.check(&f,Settings::default()).diagnostics.is_empty());
    for wrong in [
        "#println[\"{}\"]",
        "#println[\"hello\",1]",
        "#println[\"{\",1]",
        "#println[\"}\"]",
        "#println[\"{:?}\",1]",
        "#println[\"{9}\",1]",
        "#println[\"{missing}\"]",
        "let pattern=\"{}\"; #println[pattern,1]",
    ] {
        let path=s.source(&format!("{prefix}{wrong}}}"));
        let warm=session.check(&path,Settings::default());
        let cold=Session::one_shot().check(&path,Settings::default());
        assert_eq!(warm.diagnostics,cold.diagnostics,"{wrong}");
        assert!(cold.diagnostics.iter().any(|d|d.code=="HUE-X017"),"{wrong}: {:#?}",cold.diagnostics);
    }
    let (ok,r)=verify(&s.source(&format!("#[target(freestanding)]\n{PRINTING_SOURCE}")));
    assert!(!ok,"{}",r["diagnostics"]);
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn printing_exact_stdout_on_both_backends(){
    let s=Scratch::new();let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let source=s.source(PRINTING_SOURCE);
    let expected="Game: Hue; score=690; enabled=true\n{escaped}: 99 -42 99\n\n2/1/2\nlabel\n-9223372036854775808 18446744073709551615\ncaf\u{e9}\nHue: \u{2603} 1.25 0.5, repeat 1.25\n";
    for backend in ["c","cranelift"]{for release in [false,true]{
        let exe=s.0.join(format!("printing-{backend}-{release}{}",env::consts::EXE_SUFFIX));
        let mut build=Command::new(&cli);
        build.current_dir(&s.0).arg("build").arg(&source).args(["--backend",backend,"--out"]).arg(&exe).args(["--clean","--json"]);
        if release{build.arg("--release");}
        let result=build.output().unwrap();assert!(result.status.success(),"{result:?}");
        let result=Command::new(exe).current_dir(&s.0).output().unwrap();
        assert_eq!(result.status.code(),Some(0),"{backend} {release} {result:?}");
        assert_eq!(result.stdout,expected.as_bytes());assert!(result.stderr.is_empty());
    }}
}
#[test]
#[cfg(windows)]
#[ignore="requires packaged Hue native tools"]
fn float_format_independent_ieee_roundtrip_oracle(){
    let s=Scratch::new();
    let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let clang=cli.parent().unwrap().join("libexec/llvm-mingw/bin/clang.exe");
    let base=Path::new(env!("CARGO_MANIFEST_DIR"));
    let exe=s.0.join("float-oracle.exe");
    let output=Command::new(clang)
        .args(["--target=x86_64-w64-windows-gnu","-std=c11","-O2","-Wall","-Wextra","-Werror"])
        .arg(base.join("std/src/fmt/float.c")).arg(base.join("tests/float_format_oracle.c"))
        .arg("-o").arg(&exe).output().unwrap();
    assert!(output.status.success(),"{output:?}");
    let result=Command::new(exe).output().unwrap();
    assert!(result.status.success(),"{result:?}");
    assert!(String::from_utf8_lossy(&result.stdout).contains("4118 IEEE round-trip and refusal cases passed"));
}
#[test]
fn unicode_character_to_integer_cast_proves_range(){
    let s=Scratch::new();
    let (ok,r)=verify(&s.source("fn code(c:char)->u32{u32(c)} fn main()->i32{let n=#code['\u{2603}'];if n==9731{0}else{1}}"));
    assert!(ok,"{}",r["diagnostics"]);
    let (ok,r)=verify(&s.source("fn narrow(c:char)->u8{u8(c)} fn main()->i32{0}"));
    assert!(!ok,"{}",r["diagnostics"]);assert!(r["diagnostics"].to_string().contains("HUE-M007"));
}

#[test]
#[cfg(windows)]
#[ignore="requires packaged Hue native tools and Python 3"]
fn printing_windows_console_matches_direct_wide_oracle(){
    let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let probe=Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/windows_unicode_stdio/probe.py");
    // In workspaces where the integration-test package is rooted here, use
    // the direct fixture path instead of its workspace-relative equivalent.
    let probe=if probe.is_file(){probe}else{Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/windows_unicode_stdio/probe.py")};
    let result=Command::new("python").arg("-B").arg(probe).arg(cli).output().unwrap();
    assert!(result.status.success(), "stdout={} stderr={}", String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    let stdout=String::from_utf8_lossy(&result.stdout);
    assert_eq!(stdout.matches("direct_wide_oracle").count(),4,"{stdout}");
}

#[test]
fn radix_format_syntax_and_typed_dispatch_reject_invalid_specs(){
    use hue::{Session,Settings};
    let s=Scratch::new();
    let valid=r#"use std::io::printing::println; fn main()->i32{let n:u32=42;#println["{n:#08x} {0:04b} {n:o}",7]}"#;
    let path=s.source(valid);
    let mut session=Session::default();
    let first=session.check(&path,Settings::default());
    assert!(first.diagnostics.is_empty(),"{:?}",first.diagnostics);
    for wrong in [
        valid.replace("#08x","#129x"),
        valid.replace("#08x","#08q"),
        valid.replace("#08x","#x1"),
        valid.replace("#08x","#0"),
        valid.replace("#08x","#08xx"),
    ]{
        let path=s.source(&wrong);
        let warm=session.check(&path,Settings::default());
        let cold=Session::one_shot().check(&path,Settings::default());
        assert_eq!(warm.diagnostics,cold.diagnostics);
        assert!(cold.diagnostics.iter().any(|d|d.code=="HUE-X017"),"{:?}",cold.diagnostics);
    }
    let (ok,report)=verify(&s.source(r#"use std::io::printing::println; fn main()->i32{#println["{:x}",true]}"#));
    assert!(!ok,"{report:#}");
}

#[test]
#[ignore="requires packaged Hue native tools"]
fn radix_printing_matches_rust_integer_oracle_on_both_backends(){
    let s=Scratch::new();
    let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let mut source=String::from("use std::io::printing::println;
");
    let mut calls=String::new();
    let mut expected=String::new();
    macro_rules! check_type {
        ($t:ty, [$($value:expr),*]) => {{
            let type_name=stringify!($t);
            source.push_str(&format!(r#"fn case_{type_name}(v:{type_name})->i32{{#println["{{v:x}}|{{v:X}}|{{v:#08x}}|{{v:12b}}|{{v:#o}}|{{v:#012X}}|{{v:064b}}|{{v:0128b}}"]}}"#));
            source.push('\n');
            for value in [$($value as $t),*] {
                calls.push_str(&format!("if case_{type_name}({value})!=0{{return 1;}}
"));
                expected.push_str(&format!("{value:x}|{value:X}|{value:#08x}|{value:12b}|{value:#o}|{value:#012X}|{value:064b}|{value:0128b}
"));
            }
        }};
    }
    check_type!(u8,[0,1,7,8,15,16,42,255]);
    check_type!(u16,[0,42,65535]);
    check_type!(u32,[0,42,u32::MAX]);
    check_type!(u64,[0,42,u64::MAX]);
    check_type!(i8,[i8::MIN,-42,-1,0,42,i8::MAX]);
    check_type!(i16,[i16::MIN,-1,0,42,i16::MAX]);
    check_type!(i32,[i32::MIN,-1,0,42,i32::MAX]);
    check_type!(i64,[i64::MIN,-1,0,42,i64::MAX]);
    source.push_str("fn bump(x:&mut i32)->i32{let old=*x;let new:i32=if old==0{1}else{2};*x=new;new}
fn main()->i32{");
    source.push_str(&calls);
    source.push_str(r#"let mut n:i32=0;let status=#println["{1:#06X} {0:04b} {1:x}",bump(&mut n),bump(&mut n)];if n!=2{return 2;}status}"#);
    expected.push_str(&format!("{:#06X} {:04b} {:x}
",2_i32,1_i32,2_i32));
    let source=s.source(&source);
    for backend in ["c","cranelift"]{for release in [false,true]{
        let exe=s.0.join(format!("radix-{backend}-{release}{}",env::consts::EXE_SUFFIX));
        let mut build=Command::new(&cli);
        build.current_dir(&s.0).arg("build").arg(&source).args(["--backend",backend,"--out"]).arg(&exe).args(["--clean","--json"]);
        if release{build.arg("--release");}
        let result=build.output().unwrap();assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stdout));
        let result=Command::new(exe).current_dir(&s.0).output().unwrap();
        assert_eq!(result.status.code(),Some(0),"{backend}/{release} {result:?}");
        assert_eq!(String::from_utf8(result.stdout).unwrap(),expected,"{backend}/{release}");
        assert!(result.stderr.is_empty());
    }}
}

#[test]
#[ignore="requires packaged Hue native tools"]
fn reflected_field_names_and_values_print_in_declaration_order(){
    let s=Scratch::new();
    let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
    let source=s.source(r#"
        use std::io::printing::println;
        struct Point { horizontal:i32, vertical:i32 }
        struct Light { on:bool, brightness:u32 }
        fn show<T: Copy>(value:T)->i32{
            #for field in fields_of[T] {
                #if field.is_copy() && !field.needs_drop() {
                    #if field.type_of() == bool {
                        let status = #println["{}: {} = boolean {}", field.index(), field.name(), field.get(value)];
                        if status!=0 { return 1; }
                    } #else {
                        let status = #println["{}: {} = {}", field.index(), field.name(), field.get(value)];
                        if status!=0 { return 1; }
                    }
                }
            }
            0
        }
        fn main()->i32{
            if show(Point{horizontal:13,vertical:29})!=0 {return 1;}
            show(Light{on:true,brightness:42})
        }
    "#);
    let expected="0: horizontal = 13\n1: vertical = 29\n0: on = boolean true\n1: brightness = 42\n";
    for backend in ["c","cranelift"]{for release in [false,true]{
        let exe=s.0.join(format!("reflection-{backend}-{release}{}",env::consts::EXE_SUFFIX));
        let mut build=Command::new(&cli);
        build.current_dir(&s.0).arg("build").arg(&source).args(["--backend",backend,"--out"]).arg(&exe).args(["--clean","--json"]);
        if release{build.arg("--release");}
        let result=build.output().unwrap();assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stdout));
        let result=Command::new(exe).current_dir(&s.0).output().unwrap();
        assert_eq!(result.status.code(),Some(0),"{backend}/{release} {result:?}");
        assert_eq!(String::from_utf8(result.stdout).unwrap(),expected,"{backend}/{release}");
        assert!(result.stderr.is_empty());
    }}
}
