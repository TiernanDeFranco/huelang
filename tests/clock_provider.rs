use hue::{Session,Settings,native,VerificationStatus,target::{SourceOs,ExternalTarget,FirmwareTarget},ffi::CAbi};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture {
 fn new(source:&str)->Self {
  static NEXT:AtomicUsize=AtomicUsize::new(0);
  let f=Self(std::env::temp_dir().join(format!("hue-clock-provider-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
  fs::create_dir(&f.0).unwrap();f.write("main.hue",source);f
 }
 fn write(&self,file:&str,s:&str){fs::write(self.0.join(file),s).unwrap();}
 fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const HOST:&str=r#"
use std::time::{Duration,clock};
use std::time::clock::Clock;
fn main()->i32{
 let a=Clock::now(); if a==None{return 1;}
 if !clock::sleep(Duration::micros(1500)){return 2;}
 let b=clock::now(); if b==None{return 3;}
 let a=a.inner();let b=b.inner();if b.ticks()<a.ticks(){return 4;}
 let utc=Clock::utc_now(); if utc==None{return 5;}
 let wall=utc.inner();if wall.as_millis()==0{return 6;}
 if Clock::sleep(Duration::nanos(4294967295000000)){return 7;}
 if clock::sleep(Duration::nanos(4294967294000001)){return 8;}
 if !Clock::sleep(Duration::zero()){return 9;}
 0
}
"#;
#[test]
fn existing_and_new_clock_api_share_selected_native_os_implementation(){
 let f=Fixture::new(HOST);
 let mut s=Session::default();s.set_source_os(SourceOs::Windows);
 let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
 let source=native::emit(&checked).unwrap();
 assert_eq!(source.c_sources.iter().filter(|(p,_)|p.ends_with("os/native.c")).count(),1);
}
#[test]
fn unused_clock_source_does_not_force_host_os_into_firmware_and_calls_fail(){
 let f=Fixture::new(r#"#[target(freestanding)] use std::time::clock::{Clock,now};fn hidden(){let x=Clock::now();let y=now();} fn main()->i32{0}"#);
 let mut s=Session::default();s.set_firmware_target(Some(FirmwareTarget::X86_64Qemu));
 let unused=f.check(&mut s);assert!(unused.diagnostics.is_empty(),"{:#?}",unused.diagnostics);
 let id=unused.project.functions.iter().position(|f|f.function.name=="hidden").unwrap();
 assert_eq!(unused.summaries[id].status,VerificationStatus::Unavailable);
 let source=native::emit_firmware_c(&unused,native::Optimizations::default()).unwrap();
 assert!(source.c_sources.is_empty()&&source.links.is_empty()&&source.foreign_units.is_empty());
 f.write("main.hue","#[target(freestanding)] use std::time::clock::now;fn main(){let x=now();}");
 let bad=f.check(&mut s);assert!(bad.diagnostics.iter().any(|d|d.message.contains("provider 'Clock' has no implementation")),"{:#?}",bad.diagnostics);
}
const MOCK:&str=r#"
use std::time::{Duration,Instant,UnixTime,instant_from_ticks,unix_from_millis};
use std::time::clock::Clock;
#[target(MockClock)]
impl Clock{
 fn now()->Option<Instant>{instant_from_ticks(123)}
 fn utc_now()->Option<UnixTime>{unix_from_millis(456)}
 fn sleep(delay:Duration)->bool{delay.is_zero()}
}
"#;
const MOCK_APP:&str=r#"
use std::time::{Duration,clock};use std::time::clock::Clock;
fn main()->i32{
 let a=Clock::now();let b=clock::now();let c=Clock::utc_now();let d=clock::utc_now();
 if a==None||b==None||c==None||d==None{return 1;}
 let a=a.inner();let b=b.inner();let c=c.inner();let d=d.inner();
 if a.ticks()!=123||b.ticks()!=123||c.as_millis()!=456||d.as_millis()!=456{return 2;}
 if !Clock::sleep(Duration::zero())||clock::sleep(Duration::millis(1)){return 3;}
 0
}
"#;
#[test]
fn custom_clock_is_pure_and_shared_by_old_and_new_names(){
 let f=Fixture::new(MOCK_APP);
 f.write("mock.hue",MOCK);
 let mut target=ExternalTarget::new(CAbi::Win64);target.name=Some("MockClock".into());target.modules.insert("clock_adapter".into(),f.0.join("mock.hue"));
 let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(target);
 let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
 assert!(checked.runtime_entry_summary().unwrap().independently_verified());
 let source=native::emit(&checked).unwrap();assert!(source.c_sources.is_empty()&&source.links.is_empty()&&source.foreign_units.is_empty());
}
#[test]
#[ignore="requires packaged native Hue CLI"]
fn real_windows_clock_provider_runs_on_both_backends(){
 let f=Fixture::new(HOST);let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
 for backend in ["c","cranelift"]{
  let out=f.0.join(format!("{backend}.exe"));
  let b=std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--backend",backend,"--release","--out"]).arg(&out).output().unwrap();
  assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
  assert_eq!(std::process::Command::new(&out).status().unwrap().code(),Some(0));
 }
}

#[test]
#[ignore="requires explicit local mock Windows C compiler"]
fn deterministic_custom_provider_runs_legacy_and_modern_api_in_same_binary(){
 let f=Fixture::new(MOCK_APP);f.write("mock.hue",MOCK);
 let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("local mock C compiler").replace('\\',"/");
 let quoted=serde_json::to_string(&cc).unwrap();
 let profile=format!(r#"format=1
name="MockClock"
arch="x86_64"
abi="win64"
data_layout="llp64-le"
os="none"
environment="hosted"
backend="c"
capabilities=["heap"]
entry="hue"
[modules]
clock_adapter="mock.hue"
[toolchain]
cc=[{quoted},"--target=x86_64-w64-windows-gnu"]
linker=[{quoted},"--target=x86_64-w64-windows-gnu"]
"#);
 f.write("target.toml",&profile);
 let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
 let out=f.0.join("mock.exe");
 let b=std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--target","target.toml","--release","--out"]).arg(&out).output().unwrap();
 assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
 assert_eq!(std::process::Command::new(&out).status().unwrap().code(),Some(0));
}
