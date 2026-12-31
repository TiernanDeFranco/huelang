use hue::{Session,Settings,native,VerificationStatus,target::{SourceOs,ExternalTarget,FirmwareTarget},ffi::CAbi};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering},io::Write,process::{Command,Stdio}};
struct Fixture(PathBuf);
impl Fixture {
 fn new(source:&str)->Self {
  static NEXT:AtomicUsize=AtomicUsize::new(0);
  let f=Self(std::env::temp_dir().join(format!("hue-console-provider-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
  fs::create_dir(&f.0).unwrap();f.write("main.hue",source);f
 }
 fn write(&self,file:&str,s:&str){fs::write(self.0.join(file),s).unwrap();}
 fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const HOST:&str=r#"
use std::io::stdio::{Console,write_text,write_error_text,ok,end_of_input};
use std::io::printing::{print,println};
fn main()->i32{
 let mut buf:[u8;1]=[99];
 let empty=Console::read(buf[0..0]);if empty.bytes!=0||empty.status!=ok()||buf[0]!=99{return 1;}
 let r=Console::read(&mut buf); #[assert(r.bytes<=buf.len())];
 if r.bytes!=1||buf[0]!=255||r.status!=ok(){return 2;}
 let raw:[u8;3]=[0,255,10];
 let wrote=Console::write_all(&raw);if wrote.bytes!=3||wrote.status!=ok(){return 3;}
 let text=write_text("hello ☃");if text.bytes!=9||text.status!=ok(){return 4;}
 let e=Console::write_error_all(&raw);if e.bytes!=3||e.status!=ok(){return 5;}
 let e=write_error_text("é🙂");if e.bytes!=6||e.status!=ok(){return 6;}
 let end=Console::read(&mut buf);if end.bytes!=0||end.status!=end_of_input(){return 7;}
 // Redirection preserves even invalid UTF-8 encoded-byte input, just as
 // the original native helper did. A real Windows text console can reject it.
 let enc=Console::write_encoded_utf8(&raw);if enc.bytes!=3||enc.status!=ok(){return 8;}
 let enc=Console::write_error_encoded_utf8(&raw);if enc.bytes!=3||enc.status!=ok(){return 9;}
 let print_status=#print["{}",'🙂'];if print_status!=0{return 10;}
 #println["{} {}",42,"ok"]
}
"#;
const MOCK:&str=r#"
use std::io::stdio::{Console,Transfer};
#[target(MockConsole)]
impl Console {
 fn read(out:&mut [u8])->Transfer {
  if out.len()==0{return Transfer{bytes:0,status:0};}
  out[0]=42;Transfer{bytes:1,status:4}
 }
 fn write_all(input:&[u8])->Transfer{
  if input.len()==0{return Transfer{bytes:0,status:0};}
  Transfer{bytes:1,status:3}
 }
 fn write_error_all(data:&[u8])->Transfer{Transfer{bytes:data.len(),status:0}}
 fn write_encoded_utf8(bytes:&[u8])->Transfer{
  if bytes.len()==0{return Transfer{bytes:0,status:0};}
  Transfer{bytes:0,status:4}
 }
 fn write_error_encoded_utf8(bytes:&[u8])->Transfer{
  if bytes.len()==0{return Transfer{bytes:0,status:0};}
  Transfer{bytes:0,status:2}
 }
}
"#;
const MOCK_APP:&str=r#"
use std::io::stdio::{Console,read,write_all,write_error_all,write_text,write_error_text};
use std::io::printing::{print,println};
use std::io::buffer::empty;use std::io::buffered_stdio::{refill,flush};
fn bounded(input:&[u8])->usize ens:[result<=input.len()] {let r=Console::write_all(input);r.bytes}
fn main()->i32{
 let mut b:[u8;3]=[9,9,9];
 let a=Console::read(&mut b); #[assert(a.bytes<=b.len())];
 if a.bytes!=1||a.status!=4||b[0]!=42||b[1]!=9{return 1;}
 let a=read(&mut b);if a.bytes!=1||a.status!=4||b[1]!=9{return 2;}
 let empty_read=read(b[0..0]);if empty_read.bytes!=0||empty_read.status!=0{return 3;}
 let a=Console::write_all(&b);let x=write_all(&b);
 if a.bytes!=1||a.status!=3||x.bytes!=1||x.status!=3||bounded(&b)!=1{return 4;}
 let a=Console::write_error_all(&b);let x=write_error_all(&b);
 if a.bytes!=3||a.status!=0||x.bytes!=3||x.status!=0{return 5;}
 let a=Console::write_encoded_utf8(&b);let x=write_text("abc");
 if a.bytes!=0||a.status!=4||x.bytes!=0||x.status!=4{return 6;}
 let a=Console::write_error_encoded_utf8(&b);let x=write_error_text("abc");
 if a.bytes!=0||a.status!=2||x.bytes!=0||x.status!=2{return 7;}
 let x=#print["{}",42];if x!=3{return 8;}
 let x=#println["{}",'🙂'];if x!=4{return 9;}
 let mut stream=empty(3);
 let r=refill(&mut stream,&mut b);
 if !r.buffer_ok||r.bytes!=1||r.status!=4||stream.len()!=1{return 10;}
 let r=refill(&mut stream,&mut b);
 if !r.buffer_ok||r.bytes!=1||r.status!=4||stream.len()!=2{return 11;}
 let w=flush(&mut stream,&b,false);
 if !w.buffer_ok||w.bytes!=1||w.status!=3||stream.len()!=1{return 12;}
 let w=flush(&mut stream,&b,true);
 if !w.buffer_ok||w.bytes!=1||w.status!=0||!stream.is_empty(){return 13;}
 0
}
"#;

#[test]
fn selected_console_keeps_typed_bounds_and_one_host_transport(){
 let f=Fixture::new(HOST);let mut s=Session::default();s.set_source_os(SourceOs::Windows);
 let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
 let source=native::emit(&checked).unwrap();
 assert_eq!(source.c_sources.iter().filter(|(path,_)|path.ends_with("io/stdio.c")).count(),1);
}
fn assert_missing(c:&hue::Check){
 assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("provider 'Console' has no implementation")),"{:#?}",c.diagnostics);
}
#[test]
fn unavailable_console_does_not_force_host_io_into_firmware_and_reachable_calls_fail(){
 let f=Fixture::new(r#"#[target(freestanding)] use std::io::stdio::{Console,write_all,ok};
fn hidden(){let data:[u8;1]=[65];let n=Console::write_all(&data);let m=write_all(&data);}
fn main()->i32{ok()}"#);
 let mut s=Session::default();s.set_firmware_target(Some(FirmwareTarget::X86_64Qemu));
 let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
 let id=c.project.functions.iter().position(|e|e.function.name=="hidden").unwrap();assert_eq!(c.summaries[id].status,VerificationStatus::Unavailable);
 let firmware=native::emit_firmware_c(&c,native::Optimizations::default()).unwrap();
 assert!(firmware.c_sources.is_empty()&&firmware.links.is_empty()&&firmware.foreign_units.is_empty());
 for source in [
  "#[target(freestanding)] use std::io::stdio::Console;fn main(){let data:[u8;1]=[65];let n=Console::write_all(&data);}",
  "#[target(freestanding)] use std::io::stdio::write_text;fn main(){let n=write_text(\"x\");}",
  "#[target(freestanding)] use std::io::printing::println;fn main()->i32{#println[\"{}\",42]}",
 ]{
  f.write("main.hue",source);assert_missing(&f.check(&mut s));
 }
}
fn mock_session(f:&Fixture)->Session{
 let mut target=ExternalTarget::new(CAbi::Win64);target.name=Some("MockConsole".into());
 target.capabilities.insert("io".into());
 target.modules.insert("adapter".into(),f.0.join("mock.hue"));
 let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(target);s
}
#[test]
fn mock_console_preserves_partial_status_aliases_and_caller_proof_no_host_c(){
 let f=Fixture::new(MOCK_APP);f.write("mock.hue",MOCK);
 let mut s=mock_session(&f);
 let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
 assert!(checked.runtime_entry_summary().unwrap().independently_verified());
 let source=native::emit(&checked).unwrap();assert!(source.c_sources.is_empty()&&source.foreign_units.is_empty()&&source.links.is_empty());
 let wrong=MOCK.replace("if input.len()==0{return Transfer{bytes:0,status:0};}","");
 assert_ne!(wrong,MOCK);f.write("mock.hue",&wrong);
 let bad=f.check(&mut s);assert!(bad.diagnostics.iter().any(|d|d.code=="HUE-M009"&&d.message.contains("Postcondition")),"{:#?}",bad.diagnostics);assert!(native::emit(&bad).is_err());
}
#[test]
#[ignore="requires packaged native Hue CLI"]
fn redirected_console_preserves_binary_utf8_and_print_macros_on_both_backends(){
 let f=Fixture::new(HOST);let cli=PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
 let mut stdout=vec![0,255,10];stdout.extend("hello ☃".as_bytes());stdout.extend([0,255,10]);stdout.extend("🙂42 ok\n".as_bytes());
 let mut stderr=vec![0,255,10];stderr.extend("é🙂".as_bytes());stderr.extend([0,255,10]);
 for backend in ["c","cranelift"]{for release in [false,true]{
   let exe=f.0.join(format!("{backend}-{release}.exe"));
   let mut cmd=Command::new(&cli);cmd.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&exe);if release{cmd.arg("--release");}
   let b=cmd.output().unwrap();assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
   let mut p=Command::new(&exe).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
   p.stdin.take().unwrap().write_all(&[255]).unwrap();let r=p.wait_with_output().unwrap();
   assert_eq!(r.status.code(),Some(0),"{backend}/{release}: {r:?}");
   assert_eq!(r.stdout,stdout);assert_eq!(r.stderr,stderr);
 }}
}
#[test]
#[ignore="requires explicit mock Windows C compiler"]
fn actual_custom_console_executable_routes_all_methods_without_host_streams(){
 let f=Fixture::new(MOCK_APP);f.write("mock.hue",MOCK);
 let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("local mock C compiler").replace('\\',"/");
 let quoted=serde_json::to_string(&cc).unwrap();
 f.write("target.toml",&format!(r#"format=1
name="MockConsole"
arch="x86_64"
abi="win64"
data_layout="llp64-le"
os="none"
environment="hosted"
backend="c"
capabilities=["io"]
entry="hue"
[modules]
adapter="mock.hue"
[toolchain]
cc=[{quoted},"--target=x86_64-w64-windows-gnu"]
linker=[{quoted},"--target=x86_64-w64-windows-gnu"]
"#));
 let cli=PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));let exe=f.0.join("mock.exe");
 let b=Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--target","target.toml","--release","--out"]).arg(&exe).output().unwrap();
 assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
 let r=Command::new(&exe).output().unwrap();assert_eq!(r.status.code(),Some(0),"{r:?}");assert!(r.stdout.is_empty()&&r.stderr.is_empty());
}

#[cfg(all(windows,target_arch="x86_64"))]
#[test]
#[ignore="requires bundled Windows Clang; headless, no real console"]
fn native_console_encoding_and_partial_progress_use_complete_scalars(){
 let f=Fixture::new("fn main(){}");
 let cli=PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
 let cc=std::env::var_os("HUE_TEST_CUSTOM_CC").map(PathBuf::from)
    .unwrap_or_else(||cli.parent().unwrap().join("libexec/llvm-mingw/bin/clang.exe"));
 let root=PathBuf::from(env!("CARGO_MANIFEST_DIR"));
 let exe=f.0.join("headless-console.exe");
 let b=Command::new(cc).args(["-std=c11","-Wall","-Wextra","-Werror","--target=x86_64-w64-windows-gnu","-I"])
    .arg(root.join("std/src/io")).arg(root.join("tests/fixtures/console_transport_headless.c"))
    .arg("-o").arg(&exe).output().unwrap();
 assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
 assert_eq!(Command::new(exe).status().unwrap().code(),Some(0));
}

#[cfg(all(target_os="macos",target_arch="aarch64"))]
#[test]
#[ignore="requires Apple Clang"]
fn macos_console_source_free_native_c(){
    let mut stdout=vec![0,255,10];stdout.extend("hello ☃".as_bytes());stdout.extend([0,255,10]);stdout.extend("🙂42 ok\n".as_bytes());
    let mut stderr=vec![0,255,10];stderr.extend("é🙂".as_bytes());stderr.extend([0,255,10]);
    let payload=[65,0,10,13,255,128,1,2,0,9,14,23,4,3,32,76,77,78,79,80,81,82,83,84,85,86,87];
    let formatted="Game: Hue; score=690; enabled=true\n{escaped}: 99 -42 99\n\n2/1/2\nlabel\n-9223372036854775808 18446744073709551615\ncafé\nHue: ☃ 1.25 0.5, repeat 1.25\n".as_bytes();
    for (name,source) in [("host",HOST),("buffered",include_str!("../examples/buffered_stdio/main.hue")),("printing",include_str!("../examples/printing/main.hue"))]{
        let f=Fixture::new(source);let runtime=f.0.join("runtime");fs::create_dir(&runtime).unwrap();
        for release in [false,true]{
            let out=runtime.join(format!("native-{release}"));
            let mut cmd=Command::new(env!("CARGO_BIN_EXE_hue"));cmd.current_dir(&f.0).args(["build","main.hue","--backend","c","--out"]).arg(&out);
            if release{cmd.arg("--release");}
            let b=cmd.output().unwrap();assert!(b.status.success(),"{}",String::from_utf8_lossy(&b.stderr));
        }
        fs::remove_file(f.0.join("main.hue")).unwrap();
        for release in [false,true]{
            let out=runtime.join(format!("native-{release}"));
            let cases:Vec<(&[u8],&[u8],&[u8])>=match name {
                "host"=>vec![(&[255],&stdout,&stderr)],
                "buffered"=>[&payload[..],&payload[..1],&payload[..0]].into_iter().map(|p|(p,p,&[69,0,10,255][..])).collect(),
                _=>vec![(&[],formatted,&[])],
            };
            for (input,expected_stdout,expected_stderr) in cases {
                let mut p=Command::new(&out).current_dir(&runtime).env_remove("HUE_STD_PATH").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
                p.stdin.take().unwrap().write_all(input).unwrap();
                let r=p.wait_with_output().unwrap();
                assert_eq!(r.status.code(),Some(0),"{name}/{release}: {r:?}");
                assert_eq!(r.stdout,expected_stdout);assert_eq!(r.stderr,expected_stderr);
            }
        }
    }
}
