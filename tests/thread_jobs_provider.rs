use hue::{Session,Settings,native,VerificationStatus,ffi::CAbi,target::{SourceOs,ExternalTarget}};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
const NAMES:&[&str]=&["start_u64","wait_u64","close","worker_id","set_name","current_id","try_result_u64"];
const HOST:&str=r#"
use std::thread::{ThreadJobs,start_u64,wait_u64,close,worker_id,set_name,current_id,try_result_u64};
fn worker(n:u64)->u64{n}
@fn main()->i32{
    let h=ThreadJobs::start_u64@(worker,42);if h.is_null(){return 1;}
    let name:[u8;4]=[116,101,115,116];let _n=set_name(h,&name);
    let id=worker_id(h);let own=current_id();
    let a=ThreadJobs::wait_u64(h);let b=wait_u64(h);
    let mut result:u64=0;let ready=try_result_u64(h,&mut result);
    ThreadJobs::close(h);
    let other=start_u64@(worker,17);if other.is_null(){return 2;}
    let other_result=ThreadJobs::wait_u64(other);close(other);
    if a==42&&b==42&&ready!=0&&result==42&&id!=own&&own!=0&&other_result==17{42}else{3}
}
"#;
const CUSTOM_ADAPTER:&str=r#"
use std::thread::ThreadJobs;
use C "mock.c";
trusted ffi @fn mock_start(worker:fn(u64)->u64,input:u64)->^mut () effects:[Start(worker),Dealloc,Acquire(mock_close)];
trusted ffi fn mock_wait(thread:^mut ())->u64 effects:[BorrowHandle(thread,mock_close),Dealloc];
trusted ffi fn mock_close(thread:^mut ()) effects:[Release(thread)];
trusted ffi fn mock_worker_id(thread:^mut ())->u64 effects:[BorrowHandle(thread,mock_close)];
trusted ffi fn mock_set_name(thread:^mut (),name:&[u8])->u8 effects:[BorrowHandle(thread,mock_close),Read(name)];
trusted ffi fn mock_current_id()->u64 effects:[];
trusted ffi fn mock_try_result(thread:^mut (),output:&mut u64)->u8 effects:[BorrowHandle(thread,mock_close),Write(output)];
#[target(MockJobs)] impl ThreadJobs {
    use self::mock_start as start_u64;
    use self::mock_wait as wait_u64;
    use self::mock_close as close;
    use self::mock_worker_id as worker_id;
    use self::mock_set_name as set_name;
    use self::mock_current_id as current_id;
    use self::mock_try_result as try_result_u64;
}
"#;
const MISSING:&str=r#"
use std::thread::ThreadJobs;
#[target(MockJobs)] impl ThreadJobs{
 unavailable start_u64;unavailable wait_u64;unavailable close;unavailable worker_id;
 unavailable set_name;unavailable current_id;unavailable try_result_u64;
}
"#;
// A local Win32 execution mock, not a proprietary console SDK and not a
// synchronous fake. The adapter's private handle family is distinct from
// the standard library host adapter. Debugger naming is explicitly unsupported.
const CUSTOM_C:&str=r#"
#include <stdint.h>
#include <stdlib.h>
#include <windows.h>
#include <process.h>
typedef uint64_t(*Worker)(uint64_t);
typedef struct Job{Worker work;uint64_t input,result,id;HANDLE thread;}Job;
static unsigned __stdcall run(void*raw){Job*j=raw;j->result=j->work(j->input);return 0;}
void *mock_start(Worker cb,uint64_t input){
    if(!input)return NULL;Job*j=malloc(sizeof(*j));if(!j)return NULL;
    j->work=cb;j->input=input;j->result=0;unsigned id;
    uintptr_t t=_beginthreadex(NULL,0,run,j,0,&id);if(!t){free(j);return NULL;}
    j->thread=(HANDLE)t;j->id=id;return j;
}
static void joined(Job*j){if(j->thread){if(WaitForSingleObject(j->thread,INFINITE)!=WAIT_OBJECT_0||!CloseHandle(j->thread))abort();j->thread=NULL;}}
uint64_t mock_wait(void*raw){Job*j=raw;joined(j);return j->result;}
void mock_close(void*raw){Job*j=raw;joined(j);free(j);}
uint64_t mock_worker_id(void*raw){return ((Job*)raw)->id;}
uint8_t mock_set_name(void*raw,const uint8_t*name,uint64_t len){(void)raw;(void)name;(void)len;return 0;}
uint64_t mock_current_id(void){return GetCurrentThreadId();}
uint8_t mock_try_result(void*raw,uint64_t*out){Job*j=raw;if(j->thread&&WaitForSingleObject(j->thread,0)!=WAIT_OBJECT_0)return 0;*out=j->result;return 1;}
"#;
struct Fixture(PathBuf);
impl Fixture{
 fn new(source:&str)->Self{
  static NEXT:AtomicUsize=AtomicUsize::new(0);let stamp=std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos();
  let f=Self(std::env::temp_dir().join(format!("hue-thread-jobs-{}-{stamp}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
  fs::create_dir(&f.0).unwrap();f.write("main.hue",source);f.write("adapter.hue",CUSTOM_ADAPTER);f.write("mock.c",CUSTOM_C);f
 }
 fn write(&self,name:&str,source:&str){fs::write(self.0.join(name),source).unwrap();}
 fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
 fn target(&self)->ExternalTarget{let mut t=ExternalTarget::new(CAbi::Win64);t.name=Some("MockJobs".into());t.capabilities.insert("heap".into());t.capabilities.insert("thread".into());t.modules.insert("adapter".into(),self.0.join("adapter.hue"));t}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn id(c:&hue::Check,path:&str)->usize{c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
fn denied(c:&hue::Check,code:&str){assert!(c.diagnostics.iter().any(|d|d.code==code),"{:#?}",c.diagnostics);assert!(native::emit(c).is_err());}
fn aliases(c:&hue::Check,host:bool){
 valid(c);
 for name in NAMES{
  let i=id(c,&format!("std::thread::ThreadJobs::{name}"));
  assert_eq!(i,id(c,&format!("std::thread::{name}")));
  let raw=id(c,&format!("std::thread::hue_std_thread_{name}"));
  if host{assert_eq!(i,raw);}else{assert_ne!(i,raw);}
  assert!(c.functions[i].signature.foreign.is_some());
 }
 let i=id(c,"std::thread::ThreadJobs::start_u64");let frame=serde_json::to_value(c.functions[i].signature.permission_frame.as_ref().unwrap()).unwrap();assert_eq!(frame["started_callbacks"],serde_json::json!([0]));
}
#[test]
fn std_thread_jobs_aliases_keep_exact_original_native_ids_and_warm_target(){
 let f=Fixture::new(HOST);let mut s=Session::default();s.set_proof_cache_path(f.0.join("proof.cache"));
 for os in [SourceOs::Windows,SourceOs::Linux,SourceOs::Macos,SourceOs::Windows]{
  s.set_source_os(os);let c=f.check(&mut s);aliases(&c,true);
  let src=native::emit(&c).unwrap();assert_eq!(src.c_sources.iter().filter(|(p,_)|p.ends_with("thread/native.c")).count(),1);
  assert!(!src.c_sources.iter().any(|(p,_)|p.ends_with("thread/channel.c")));
 }
 s.set_source_os(SourceOs::Other);s.set_external_target(f.target());let c=f.check(&mut s);aliases(&c,false);
 let src=native::emit(&c).unwrap();assert_eq!(src.c_sources.len(),1);assert!(src.c_sources[0].0.ends_with("mock.c"));
 f.write("adapter.hue",MISSING);denied(&f.check(&mut s),"HUE-R017");
 f.write("main.hue","use std::thread::{ThreadJobs,start_u64};fn main()->i32{42}");let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
 for name in NAMES{let i=id(&c,&format!("std::thread::ThreadJobs::{name}"));assert_eq!(c.summaries[i].status,VerificationStatus::Unavailable);assert!(c.functions[i].signature.permission_frame.is_none());}
}
#[test]
fn custom_thread_jobs_cannot_mix_host_and_channel_family_or_forge_release(){
 let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(f.target());
 for body in [
  "let h=ThreadJobs::start_u64@(worker,42);if h.is_null(){return;}hue_std_thread_close(h);",
  "let h=ThreadJobs::start_u64@(worker,42);if h.is_null(){return;}hue_std_thread_wait_u64(h);ThreadJobs::close(h);",
  "let h=ThreadJobs::start_u64@(worker,42);if h.is_null(){return;}channel::hue_std_channel_close(h);",
  "let h=ThreadJobs::start_u64@(worker,42);if h.is_null(){return;}ThreadJobs::close(h);ThreadJobs::wait_u64(h);",
 ]{
  f.write("main.hue",&format!("use std::thread::{{ThreadJobs,hue_std_thread_close,hue_std_thread_wait_u64,channel}};fn worker(n:u64)->u64{{n}} @fn main(){{{body}}}"));denied(&f.check(&mut s),"HUE-F014");
 }
 f.write("main.hue",r#"use std::thread::{ThreadJobs,channel};fn worker(n:u64)->u64{n} @fn main(){let h=ThreadJobs::start_u64@(worker,42);if h.is_null(){return;}channel::close(h);}"#);
 let c=f.check(&mut s);
 assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("provider 'ThreadChannels' has no implementation for selected target 'MockJobs'")&&d.message.contains("implement 'close'")),"{:#?}",c.diagnostics);
 assert!(native::emit(&c).is_err());
 f.write("adapter.hue",&CUSTOM_ADAPTER.replace("use self::mock_close as close;","unavailable close;"));f.write("main.hue","use std::thread::ThreadJobs;fn main(){}");denied(&f.check(&mut s),"HUE-F013");
}
#[test]
fn custom_external_target_does_not_fallback_to_raw_thread_channel_or_generated_bridge(){
 let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(f.target());
 for source in [
  r#"use std::thread::{hue_std_thread_start_u64,hue_std_thread_close};fn worker(n:u64)->u64{n}@fn main(){let h=hue_std_thread_start_u64@(worker,42);if !h.is_null(){hue_std_thread_close(h);}}"#,
  r#"use std::thread::hue_std_thread_current_id;fn main()->i32{if hue_std_thread_current_id()==0{1}else{0}}"#,
  r#"use std::thread::channel;fn worker(n:u64)->u64{n}@fn main(){let h=channel::hue_std_channel_open_u64@(worker,1);if !h.is_null(){channel::hue_std_channel_close(h);}}"#,
  r#"use std::thread::Thread;struct Payload{n:u64}fn main(){let p=Payload{n:42};let _n=#threaded[Thread::Main,p]{p.n};}"#,
  // Pure Thread::main/id before the generated bridge ensures that the
  // typed bridge itself, not only a native destination lookup, is gated.
  r#"use std::thread::Thread;struct Payload{n:u64}fn main(){let t=Thread::main();let p=Payload{n:42};let _n=#threaded[t,p]{p.n};}"#,
  r#"use std::thread::hue_std_thread_current_id;fn hidden()->u64{hue_std_thread_current_id()}fn main()->i32{let cb=hidden;let n=cb();if n==0{return 1;}return 0;}"#,
  r#"use std::thread::hue_std_thread_current_id;trusted ffi export fn expose()->u64{hue_std_thread_current_id()}fn main(){}"#,
 ]{
  f.write("main.hue",source);let mut c=f.check(&mut s);
  if source.contains("#threaded"){
      denied(&c,"HUE-R017");assert!(c.diagnostics.iter().any(|d|d.message.contains("typed copy dispatch is unavailable")&&d.message.contains("MockJobs")),"{source}: {:#?}",c.diagnostics);
  }else{
      denied(&c,"HUE-PKG004");assert!(c.diagnostics.iter().any(|d|d.message.contains("no hosted thread backend")),"{source}: {:#?}",c.diagnostics);
  }
  c.diagnostics.clear();assert!(native::emit(&c).is_err(),"native plan may not link host fallback: {source}");
 }
 // Scalar macro now resolves the selected ThreadRegistry, not raw host
 // dispatch. An unrelated ThreadJobs adapter cannot provide that capability.
 f.write("main.hue","use std::thread::Thread;fn main(){let t=Thread::main();let _n=#threaded[t]{42};}");
 let mut c=f.check(&mut s);denied(&c,"HUE-R017");assert!(c.diagnostics.iter().any(|d|d.message.contains("ThreadRegistry")));c.diagnostics.clear();assert!(native::emit(&c).is_err());
 f.write("main.hue","use std::thread::Thread;fn main(){Thread::pump(1);}");
 let mut c=f.check(&mut s);denied(&c,"HUE-R017");assert!(c.diagnostics.iter().any(|d|d.message.contains("ThreadRegistry")&&d.message.contains("pump")));c.diagnostics.clear();assert!(native::emit(&c).is_err());
 // Unused raw and generated paths remain legal; no host sources emitted.
 f.write("main.hue",r#"use std::thread::{Thread,hue_std_thread_current_id};struct Payload{n:u64}fn hidden()->u8{let t=Thread::main();let p=Payload{n:42};let queued=#threaded[t,p]{p.n};queued}fn unused()->u64{hue_std_thread_current_id()}fn main()->i32{42}"#);
 let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
}
#[cfg(windows)]
#[test]
#[ignore="requires packaged Hue native C/Cranelift"]
fn native_host_thread_jobs_aliases_execute_source_free(){
 let f=Fixture::new(HOST);let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
 for backend in ["c","cranelift"]{for release in [false,true]{let out=f.0.join(format!("{backend}-{release}.exe"));let mut cmd=std::process::Command::new(&cli);cmd.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&out);if release{cmd.arg("--release");}let r=cmd.output().unwrap();assert!(r.status.success(),"{} {}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));}}
 fs::remove_file(f.0.join("main.hue")).unwrap();for backend in ["c","cranelift"]{for release in [false,true]{assert_eq!(std::process::Command::new(f.0.join(format!("{backend}-{release}.exe"))).status().unwrap().code(),Some(42));}}
}
#[cfg(windows)]
#[test]
#[ignore="requires explicit local mock Windows C toolchain"]
fn actual_custom_thread_jobs_adapter_executes_without_standard_host_thread_sources(){
 let f=Fixture::new(&HOST.replace("let h=ThreadJobs::start_u64@(worker,42);","let fail=start_u64@(worker,0);if !fail.is_null(){close(fail);return 4;}let h=ThreadJobs::start_u64@(worker,42);"));
 let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("local mock C compiler").replace('\\',"/");let q=serde_json::to_string(&cc).unwrap();
 let profile=format!(r#"format=1
name="MockJobs"
arch="x86_64"
abi="win64"
data_layout="llp64-le"
os="none"
environment="hosted"
backend="c"
capabilities=["heap","thread"]
entry="hue"
[modules]
adapter="adapter.hue"
[toolchain]
cc=[{q},"--target=x86_64-w64-windows-gnu"]
linker=[{q},"--target=x86_64-w64-windows-gnu"]
"#);f.write("target.toml",&profile);
 let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));let out=f.0.join("custom.exe");
 let build=||std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--target","target.toml","--release","--json","--out"]).arg(&out).output().unwrap();
 let b=build();assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));let report:serde_json::Value=serde_json::from_slice(&b.stdout).unwrap();assert_eq!(report["native"]["c_units"],1);let previous=fs::read(&out).unwrap();
 f.write("main.hue","use std::thread::hue_std_thread_current_id;fn main()->i32{if hue_std_thread_current_id()==0{1}else{0}}");let b=build();assert!(!b.status.success());assert_eq!(fs::read(&out).unwrap(),previous);
 for file in ["main.hue","adapter.hue","mock.c","target.toml"]{fs::remove_file(f.0.join(file)).unwrap();}assert_eq!(std::process::Command::new(out).status().unwrap().code(),Some(42));
}
