use hue::{Session,Settings,VerificationStatus,native,ffi::CAbi,target::{ExternalTarget,SourceOs}};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};

const DECL:&str=r#"
pub provider Jobs{
    @fn start(worker:fn(u64)->u64,input:u64)->^mut () effects:[Start(worker),Dealloc,Acquire(Jobs::close)];
    fn wait(handle:^mut ())->u64 effects:[BorrowHandle(handle,Jobs::close),Dealloc];
    fn close(handle:^mut ()) effects:[Release(handle)];
}
"#;
const NATIVE:&str=r#"
use C "mock.c";
pub trusted ffi @fn start(worker:fn(u64)->u64,input:u64)->^mut () symbol:"mock_start" effects:[Start(worker),Dealloc,Acquire(close)];
pub trusted ffi fn wait(handle:^mut ())->u64 symbol:"mock_wait" effects:[BorrowHandle(handle,close),Dealloc];
pub trusted ffi fn close(handle:^mut ()) symbol:"mock_close" effects:[Release(handle)];
"#;
// Real local Win32 worker, never a synchronous stand-in or proprietary SDK.
// Null on input=0 models deterministic native acquisition failure. Both wait
// and close join the worker exactly once; close owns allocation release.
const C:&str=r#"
#include <stdint.h>
#include <stdlib.h>
#include <windows.h>
#include <process.h>
typedef uint64_t(*Worker)(uint64_t);
typedef struct Job{Worker work; uint64_t input,result; HANDLE thread;}Job;
static unsigned __stdcall run(void*raw){Job*j=raw;j->result=j->work(j->input);return 0;}
void *mock_start(Worker cb,uint64_t input){
    if(!input)return NULL;Job*j=malloc(sizeof(*j));if(!j)return NULL;
    j->work=cb;j->input=input;j->result=0;
    uintptr_t t=_beginthreadex(NULL,0,run,j,0,NULL);if(!t){free(j);return NULL;}
    j->thread=(HANDLE)t;return j;
}
static void joined(Job*j){if(j->thread){if(WaitForSingleObject(j->thread,INFINITE)!=WAIT_OBJECT_0||!CloseHandle(j->thread))abort();j->thread=NULL;}}
uint64_t mock_wait(void*raw){Job*j=raw;joined(j);return j->result;}
void mock_close(void*raw){Job*j=raw;joined(j);free(j);}
"#;
const WIN:&str=r#"#[target(Windows)] impl Jobs{use native_a::start as start;use native_a::wait as wait;use native_a::close as close;}"#;
const LINUX:&str=r#"#[target(Linux)] impl Jobs{use native_b::start as start;use native_b::wait as wait;use native_b::close as close;}"#;
const MISSING:&str=r#"#[target(Windows)] impl Jobs{unavailable start;unavailable wait;unavailable close;}"#;
const APP:&str=r#"
fn worker(value:u64)->u64{value}
@fn exercise(input:u64)->i32{
    let h=Jobs::start@(worker,input);
    if h.is_null(){return -1;}
    let alias=h;let a=Jobs::wait(h);let b=Jobs::wait(alias);Jobs::close(h);
    if a==42&&b==42{42}else{2}
}
@fn main()->i32{
    let result=exercise@(42);let failure=exercise@(0);
    let discarded=Jobs::start@(worker,17);if discarded.is_null(){return 3;}
    Jobs::close(discarded);
    if result==42&&failure==-1{42}else{1}
}
"#;
struct Fixture(PathBuf);
impl Fixture{
 fn new(source:&str)->Self{
  static NEXT:AtomicUsize=AtomicUsize::new(0);let stamp=std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
  let f=Self(std::env::temp_dir().join(format!("hue-thread-provider-{}-{stamp}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
  fs::create_dir(&f.0).unwrap();f.write("main.hue",source);
  for letter in ["a","b"]{
   f.write(&format!("native_{letter}.hue"),&NATIVE.replace("mock_",&format!("mock_{letter}_")).replace("mock.c",&format!("mock_{letter}.c")));
   f.write(&format!("mock_{letter}.c"),&C.replace("mock_",&format!("mock_{letter}_")));
  }f
 }
 fn write(&self,name:&str,source:&str){fs::write(self.0.join(name),source).unwrap();}
 fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn id(c:&hue::Check,path:&str)->usize{c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
fn rejected(c:&hue::Check,codes:&[&str]){
 assert!(c.diagnostics.iter().any(|d|codes.contains(&d.code.as_str())),"expected {codes:?}: {:#?}",c.diagnostics);assert!(native::emit(c).is_err());
}
fn selection(c:&hue::Check,module:&str){
 valid(c);assert!(c.assumes_foreign_contracts());
 for name in ["start","wait","close"]{
   let i=id(c,&format!("Jobs::{name}"));assert_eq!(i,id(c,&format!("{module}::{name}")));
   assert!(c.functions[i].signature.foreign.is_some());
 }
 let start=id(c,"Jobs::start");let wait=id(c,"Jobs::wait");let closer=id(c,"Jobs::close");
 let a=serde_json::to_value(c.functions[start].signature.permission_frame.as_ref().unwrap()).unwrap();
 let w=serde_json::to_value(c.functions[wait].signature.permission_frame.as_ref().unwrap()).unwrap();
 assert_eq!(a["started_callbacks"],serde_json::json!([0]));assert_eq!(a["deallocates"],true);assert_eq!(a["allocates"],true);
 assert_eq!(w["handle_borrows"][0]["closer"].as_u64(),Some(closer as u64));assert_eq!(w["deallocates"],true);assert_eq!(w["allocates"],false);
}
#[test]
fn selected_thread_start_uses_original_native_callback_and_close_identity_across_warm_targets(){
 let f=Fixture::new(&format!("{DECL}{WIN}{LINUX}{APP}"));let mut s=Session::default();s.set_proof_cache_path(f.0.join("proof.cache"));
 for (os,module,yes,no) in [(SourceOs::Windows,"native_a","mock_a.c","mock_b.c"),(SourceOs::Linux,"native_b","mock_b.c","mock_a.c"),(SourceOs::Windows,"native_a","mock_a.c","mock_b.c")]{
  s.set_source_os(os);let c=f.check(&mut s);selection(&c,module);let src=native::emit(&c).unwrap();
  assert!(src.c_sources.iter().any(|(path,_)|path.ends_with(yes)));assert!(!src.c_sources.iter().any(|(path,_)|path.ends_with(no)));
 }
 f.write("main.hue",&format!("{DECL}{}{LINUX}{APP}",WIN.replace("native_a","native_b")));selection(&f.check(&mut s),"native_b");
 f.write("main.hue",&format!("{DECL}{MISSING}fn main()->i32{{42}}"));let c=f.check(&mut s);valid(&c);
 for method in ["start","wait","close"]{let i=id(&c,&format!("Jobs::{method}"));assert_eq!(c.summaries[i].status,VerificationStatus::Unavailable);assert!(c.functions[i].signature.permission_frame.is_none()&&c.functions[i].signature.foreign.is_none());assert!(!c.summaries[i].independently_verified());}
 assert!(native::emit(&c).unwrap().c_sources.is_empty());
 f.write("main.hue",&format!("{DECL}{MISSING}{APP}"));let c=f.check(&mut s);rejected(&c,&["HUE-R017"]);
 let mut c=c;c.diagnostics.clear();assert!(native::emit(&c).is_err());
 f.write("main.hue",&format!("{DECL}{APP}"));rejected(&f.check(&mut s),&["HUE-R017"]);
}
#[test]
fn abstract_thread_effects_are_narrow_and_cannot_forge_callback_authority(){
 let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Windows);
 for bad in [
  DECL.replace("Start(worker),Dealloc,Acquire","Start(worker),Acquire"),
  DECL.replace("Start(worker),Dealloc,Acquire","Start(worker),Dealloc,Dealloc,Acquire"),
  DECL.replace("Start(worker),Dealloc,Acquire","Start(worker),Alloc,Dealloc,Acquire"),
  DECL.replace("Start(worker),Dealloc,Acquire","Spawn(worker),Dealloc,Acquire"),
  DECL.replace("Start(worker),Dealloc,Acquire","Dispatch(worker),Dealloc,Acquire"),
  DECL.replace("Start(worker),Dealloc,Acquire","Call(worker),Dealloc,Acquire"),
  DECL.replace("Start(worker)","Start(unknown)"),
  DECL.replace("Start(worker)","Start(input)"),
  DECL.replace("worker:fn(u64)->u64","worker:fn(&mut u64)->u64"),
  DECL.replace("input:u64","input:&u64"),
  DECL.replace("input:u64","input:fn(u64)->u64"),
  DECL.replace("BorrowHandle(handle,Jobs::close),Dealloc","Dealloc"),
  DECL.replace("fn wait(handle:^mut ())","fn wait(handle:^mut (),extra:u64)"),
  DECL.replace("fn wait(handle:^mut ())","@fn wait(handle:^mut ())"),
  DECL.replace("Acquire(Jobs::close)","Acquire(Another::close)"),
 ]{
  f.write("main.hue",&format!("{bad}fn main(){{}}"));let c=f.check(&mut s);rejected(&c,&["HUE-R017","HUE-F013","HUE-F011","HUE-F022","HUE-T041"]);
 }
 // A Dealloc wait alone is not a thread protocol. A distinct closer
 // must not borrow the authority of an otherwise valid Start family.
 for invalid in [
  r#"provider Jobs{fn wait(handle:^mut ())->u64 effects:[BorrowHandle(handle,Jobs::close),Dealloc];fn close(handle:^mut ()) effects:[Release(handle)];}"#.to_owned(),
  DECL.replace("BorrowHandle(handle,Jobs::close)","BorrowHandle(handle,Jobs::other)").replace("fn close(handle:^mut ()) effects:[Release(handle)];","fn close(handle:^mut ()) effects:[Release(handle)];fn other(handle:^mut ()) effects:[Release(handle)];"),
 ]{
  f.write("main.hue",&format!("{invalid}fn main(){{}}"));let c=f.check(&mut s);
  assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F013"&&d.message.contains("exact typed Release slot of a valid Start")),"{:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
 }
 // An unavailable Start slot still describes the same abstract family;
 // a selected native wait must bind a concrete Release but cannot grant
 // acquisition or callback authority to the missing Start.
 let partial=WIN.replace("use native_a::start as start;","unavailable start;");
 f.write("main.hue",&format!("{DECL}{partial}fn main(){{}}"));let c=f.check(&mut s);valid(&c);
 let start=id(&c,"Jobs::start");let wait=id(&c,"Jobs::wait");
 assert_eq!(c.summaries[start].status,VerificationStatus::Unavailable);assert!(c.functions[start].signature.permission_frame.is_none());assert!(c.functions[wait].signature.foreign.is_some());
 // A native import cannot omit Dealloc, lie about Start, or bind to the
 // other native close family merely because the pointer types are equal.
 for bad in [
  NATIVE.replace("Start(worker),Dealloc,Acquire(close)","Start(worker),Acquire(close)"),
  NATIVE.replace("Start(worker),Dealloc,Acquire(close)","Call(worker),Dealloc,Acquire(close)"),
  NATIVE.replace("BorrowHandle(handle,close),Dealloc","BorrowHandle(handle,close)"),
 ]{
  f.write("native_a.hue",&bad.replace("mock_","mock_a_").replace("mock.c","mock_a.c"));
  f.write("main.hue",&format!("{DECL}{WIN}fn main(){{}}"));rejected(&f.check(&mut s),&["HUE-F013","HUE-F022","HUE-R017"]);
 }
 f.write("native_a.hue",&NATIVE.replace("mock_","mock_a_").replace("mock.c","mock_a.c"));
 let missing=WIN.replace("use native_a::close as close;","unavailable close;");f.write("main.hue",&format!("{DECL}{missing}fn main(){{}}"));rejected(&f.check(&mut s),&["HUE-F013"]);
 let mixed=WIN.replace("native_a::close","native_b::close");f.write("main.hue",&format!("{DECL}{mixed}fn main(){{}}"));rejected(&f.check(&mut s),&["HUE-F013"]);
 let wrapper=WIN.replace("use native_a::start as start;","@fn start(worker:fn(u64)->u64,input:u64)->^mut (){native_a::start@(worker,input)}");f.write("main.hue",&format!("{DECL}{wrapper}fn main(){{}}"));rejected(&f.check(&mut s),&["HUE-R017"]);
}
#[test]
fn thread_worker_proof_and_native_handle_lifetime_survive_selection(){
 let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Windows);
 for (worker,expected) in [
  ("fn worker(n:u64)->u64 req:[n>0]{n}","HUE-F018"),
  ("trusted ffi fn worker(n:u64)->u64 effects:[];","HUE-F001"),
  ("fn worker(n:u64)->u64{trusted C(n)->u64 effects:[]{return n;}}","HUE-F018"),
  ("@fn worker(n:u64)->u64{n}","HUE-T004"),
  ("@fn worker(n:u64)->u64{let a=@[n];a[0]}","HUE-T004"),
  ("static mut shared:u64=42;fn worker(n:u64)->u64{shared}","HUE-F018"),
  ("static mut shared:u64=42;fn worker(n:u64)->u64{shared=n;n}","HUE-F018"),
  ("fn worker(n:&mut u64)->u64{*n}","HUE-T004"),
 ]{
  f.write("main.hue",&format!("{DECL}{WIN}{worker}@fn main(){{let h=Jobs::start@(worker,42);if !h.is_null(){{Jobs::close(h);}}}}"));
  let c=f.check(&mut s);rejected(&c,&[expected,"HUE-F018","HUE-T008","HUE-T041","HUE-T003","HUE-F001"]);
 }
 // A function argument is not a resolved independently verified worker.
 f.write("main.hue",&format!("{DECL}{WIN}@fn launch(cb:fn(u64)->u64){{let h=Jobs::start@(cb,42);if !h.is_null(){{Jobs::close(h);}}}}fn main(){{}}"));
 let c=f.check(&mut s);rejected(&c,&["HUE-M090"]);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-M090"&&d.reason.iter().any(|r|r.contains("verified callback target"))),"{:#?}",c.diagnostics);
 let start="fn worker(n:u64)->u64{n}";
 for (body,code) in [
  ("let h=Jobs::start@(worker,42);Jobs::wait(h);","HUE-F014"),
  ("let h=Jobs::start@(worker,42);if h.is_null(){return;}Jobs::close(h);Jobs::close(h);","HUE-F014"),
  ("let h=Jobs::start@(worker,42);if h.is_null(){return;}let a=h;Jobs::close(h);Jobs::wait(a);","HUE-F014"),
  ("let h=Jobs::start@(worker,42);if h.is_null(){return;}native_b::close(h);","HUE-F014"),
  ("let h=Jobs::start@(worker,42);if h.is_null(){return;}","HUE-F015"),
 ]{
  f.write("main.hue",&format!("{DECL}{WIN}{start}@fn main(){{{body}}}"));rejected(&f.check(&mut s),&[code]);
 }
}
#[test]
fn dedicated_selected_thread_adapter_is_lazy_and_a_missing_worker_does_not_gain_a_frame(){
 let f=Fixture::new("use interface::Jobs;fn main()->i32{42}");f.write("interface.hue",DECL);
 f.write("adapter.hue",&format!("use interface::Jobs;{NATIVE}#[target(MockThread)] impl Jobs{{use self::start as start;use self::wait as wait;use self::close as close;}}"));f.write("mock.c",C);
 let mut t=ExternalTarget::new(CAbi::Win64);t.name=Some("MockThread".into());t.capabilities.insert("heap".into());t.modules.insert("interface".into(),f.0.join("interface.hue"));t.modules.insert("adapter".into(),f.0.join("adapter.hue"));
 let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(t.clone());
 let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
 f.write("main.hue",&format!("use interface::Jobs;{APP}"));let c=f.check(&mut s);valid(&c);assert_eq!(native::emit(&c).unwrap().c_sources.len(),1);
 t.name=Some("OtherThread".into());s.set_external_target(t);rejected(&f.check(&mut s),&["HUE-R017"]);
}
#[cfg(windows)]
#[test]
#[ignore="requires packaged Hue C/Cranelift and local mock Windows toolchains"]
fn selected_thread_starts_a_real_worker_and_runs_source_free_on_both_backends(){
 let f=Fixture::new(&format!("{DECL}{WIN}{APP}"));let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
 for backend in ["c","cranelift"]{for release in [false,true]{
  let out=f.0.join(format!("{backend}-{release}.exe"));let mut cmd=std::process::Command::new(&cli);cmd.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&out);if release{cmd.arg("--release");}
  let r=cmd.output().unwrap();assert!(r.status.success(),"{} {}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
 }}
 fs::remove_file(f.0.join("main.hue")).unwrap();fs::remove_file(f.0.join("native_a.hue")).unwrap();fs::remove_file(f.0.join("mock_a.c")).unwrap();
 for backend in ["c","cranelift"]{for release in [false,true]{assert_eq!(std::process::Command::new(f.0.join(format!("{backend}-{release}.exe"))).status().unwrap().code(),Some(42));}}
}

#[cfg(windows)]
#[test]
#[ignore="requires explicit local mock Windows C toolchain"]
fn custom_registered_thread_adapter_links_only_selected_native_worker_and_runs_source_free(){
 let f=Fixture::new(&format!("use interface::Jobs;{APP}"));f.write("interface.hue",DECL);
 f.write("adapter.hue",&format!("use interface::Jobs;{NATIVE}#[target(MockThread)] impl Jobs{{use self::start as start;use self::wait as wait;use self::close as close;}}"));f.write("mock.c",C);
 let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("local mock C toolchain").replace('\\',"/");let q=serde_json::to_string(&cc).unwrap();
 let profile=format!(r#"format=1
name="MockThread"
arch="x86_64"
abi="win64"
data_layout="llp64-le"
os="none"
environment="hosted"
backend="c"
capabilities=["heap"]
entry="hue"
[modules]
interface="interface.hue"
adapter="adapter.hue"
[toolchain]
cc=[{q},"--target=x86_64-w64-windows-gnu"]
linker=[{q},"--target=x86_64-w64-windows-gnu"]
"#);f.write("target.toml",&profile);
 let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));let out=f.0.join("custom.exe");
 let b=std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--target","target.toml","--release","--json","--out"]).arg(&out).output().unwrap();
 assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
 let report:serde_json::Value=serde_json::from_slice(&b.stdout).unwrap();assert_eq!(report["native"]["c_units"],1);
 for file in ["main.hue","interface.hue","adapter.hue","mock.c","target.toml"]{fs::remove_file(f.0.join(file)).unwrap();}
 assert_eq!(std::process::Command::new(out).status().unwrap().code(),Some(42));
}

#[test]
fn selected_thread_callback_does_not_expand_ape_or_pure_external_native_authority(){
 use hue::resolve::{PackageGraph,SourcePackage,PackageKind,TargetKind};
 let f=Fixture::new(&format!("{DECL}{WIN}{APP}"));
 let graph=PackageGraph{name:"ape_jobs".into(),root:SourcePackage{entry:f.0.join("main.hue"),source_root:f.0.clone(),kind:PackageKind::Exe,dependencies:Default::default()},dependencies:Default::default(),target:Some(TargetKind::Hosted),firmware:None,ape:true,forbid_heap:false, asset_limits: Default::default(),native_interfaces:Default::default(),package_dirs:[f.0.clone()].into()};
 let mut s=Session::default();s.set_source_os(SourceOs::Windows);
 let c=s.check_package(&graph,Settings::default());rejected(&c,&["HUE-PKG004"]);
 f.write("main.hue",&format!("use interface::Jobs;{APP}"));f.write("interface.hue",DECL);
 f.write("adapter.hue",&format!("use interface::Jobs;{NATIVE}#[target(MockThread)] impl Jobs{{use self::start as start;use self::wait as wait;use self::close as close;}}"));f.write("mock.c",C);
 let mut t=ExternalTarget::new(CAbi::Sysv64);t.name=Some("MockThread".into());t.environment=TargetKind::Freestanding;t.modules.insert("interface".into(),f.0.join("interface.hue"));t.modules.insert("adapter".into(),f.0.join("adapter.hue"));
 let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(t);
 rejected(&s.check(&f.0.join("main.hue"),Settings::default()),&["HUE-PKG002","HUE-PKG004"]);
}
