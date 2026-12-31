use hue::{Session,Settings,VerificationStatus,native,ffi::CAbi,target::{ExternalTarget,SourceOs}};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
const DECL:&str=r#"
pub provider Queue{
    fn dispatch(key:u64,block:fn(u64)->u64,input:u64)->u8 effects:[Dispatch(block)];
}
"#;
const NATIVE:&str=r#"
use C "mock.c";
pub trusted ffi fn dispatch(key:u64,block:fn(u64)->u64,input:u64)->u8 symbol:"mock_dispatch" effects:[Dispatch(block)];
pub trusted ffi @fn create(name:&[u8],capacity:usize)->u64 symbol:"mock_create" effects:[Read(name),RegistryCreate(stop)];
pub trusted ffi fn stop(key:u64)->u8 symbol:"mock_stop" effects:[RegistryStop(key)];
pub trusted ffi fn sync(first:u64,second:u64)->u8 symbol:"mock_sync" effects:[];
pub trusted ffi fn peek(key:u64,out:&mut u64)->u8 symbol:"mock_peek" effects:[Write(out)];
pub trusted ffi fn independent(key:u64)->u8 symbol:"mock_independent" effects:[];
pub trusted ffi fn pause() symbol:"mock_pause" effects:[];
"#;
const WIN:&str=r#"#[target(Windows)] impl Queue{use native_a::dispatch as dispatch;}"#;
const LINUX:&str=r#"#[target(Linux)] impl Queue{use native_b::dispatch as dispatch;}"#;
const CALL:&str=r#"fn worker(n:u64)->u64{n%1000}fn main(){Queue::dispatch(1,worker,42);}"#;
const APP:&str=r#"
fn worker(n:u64)->u64{n%1000}
fn enqueue(key:u64)->bool{
    let mut accepted=Queue::dispatch(key,worker,42);let mut tries:usize=0;
    while accepted==0&&tries<10{native_a::pause();accepted=Queue::dispatch(key,worker,42);tries+=1;}
    accepted!=0
}
fn result(key:u64)->bool{
    let mut value:u64=99;let mut ready=native_a::peek(key,&mut value);let mut tries:usize=0;
    while ready==0&&tries<10{native_a::pause();ready=native_a::peek(key,&mut value);tries+=1;}
    ready!=0&&value==42
}
@fn main()->i32{
    let key=native_a::create@("Physics".bytes(),2);if key<=1{return 1;}
    if native_a::independent(key)==0||!enqueue(key){native_a::stop(key);return 2;}
    if native_a::sync(key,key)==0||!result(key){native_a::stop(key);return 3;}
    if native_a::stop(key)==0||native_a::stop(key)!=0{return 4;}
    let mut guard:u64=77;
    if Queue::dispatch(key,worker,7)!=0||native_a::peek(key,&mut guard)!=0||guard!=77{return 5;}
    42
}
"#;
fn mock_c(prefix:&str)->String{
    let mut s=String::new();
    // The scalar queue is the actual reviewed private scheduler. It starts
    // a native worker on create; dispatch only enqueues a copied input.
    for name in ["dispatch","create","stop","sync","peek"]{
        s.push_str(&format!("#define hue_std_thread_{name} {prefix}{name}\n"));
    }
    s.push_str(include_str!("../std/src/thread/channel.c"));
    s.push_str(&format!(r#"
uint8_t {prefix}independent(uint64_t key){{
    registry_lock();struct channel_u64*c=by_key(key);
    bool ok=c&&worker_identity(c->thread)!=(uint64_t)GetCurrentThreadId();
    registry_unlock();return ok;
}}
void {prefix}pause(void){{Sleep(50);}}
"#));s
}
struct Fixture(PathBuf);
impl Fixture{
 fn new(source:&str)->Self{
    static NEXT:AtomicUsize=AtomicUsize::new(0);let f=Self(std::env::temp_dir().join(format!("hue-scalar-dispatch-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
    fs::create_dir(&f.0).unwrap();f.write("main.hue",source);
    for l in ["a","b"]{f.write(&format!("native_{l}.hue"),&NATIVE.replace("mock_",&format!("mock_{l}_")).replace("mock.c",&format!("mock_{l}.c")));f.write(&format!("mock_{l}.c"),&mock_c(&format!("mock_{l}_")));}
    for (name,text) in [("host.h",include_str!("../std/src/thread/host.h")),("identity.h",include_str!("../std/src/thread/identity.h")),("channel.h",include_str!("../std/src/thread/channel.h"))]{f.write(name,text);}
    f
 }
 fn write(&self,name:&str,s:&str){fs::write(self.0.join(name),s).unwrap();}
 fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
 fn custom(&self)->ExternalTarget{
    self.write("interface.hue",DECL);
    self.write("adapter.hue",&format!("use interface::Queue;{NATIVE}#[target(MockDispatch)] impl Queue{{use self::dispatch as dispatch;}}"));
    self.write("mock.c",&mock_c("mock_"));
    let mut t=ExternalTarget::new(CAbi::Win64);t.name=Some("MockDispatch".into());t.capabilities.insert("heap".into());t.capabilities.insert("thread".into());
    t.modules.insert("interface".into(),self.0.join("interface.hue"));t.modules.insert("adapter".into(),self.0.join("adapter.hue"));t
 }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
fn denied(c:&hue::Check,codes:&[&str]){assert!(c.diagnostics.iter().any(|d|codes.contains(&d.code.as_str())),"{:#?}",c.diagnostics);assert!(native::emit(c).is_err());}
fn id(c:&hue::Check,path:&str)->usize{c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()}
fn selected(c:&hue::Check,path:&str){
 valid(c);let i=id(c,"Queue::dispatch");assert_eq!(i,id(c,path));
 let frame=serde_json::to_value(c.functions[i].signature.permission_frame.as_ref().unwrap()).unwrap();
 assert_eq!(frame["dispatched_callbacks"],serde_json::json!([1]));assert_eq!(frame["allocates"],false);assert_eq!(frame["deallocates"],false);
 assert!(frame["handle"].is_null()&&frame["registry"].is_null()&&frame["reads"].as_array().unwrap().is_empty()&&frame["writes"].as_array().unwrap().is_empty());
}
#[test]
fn scalar_dispatch_native_id_frame_and_warm_retarget(){
 let f=Fixture::new(&format!("{DECL}{WIN}{LINUX}{CALL}"));let mut s=Session::default();s.set_proof_cache_path(f.0.join("proof.cache"));
 for (os,expected,file) in [(SourceOs::Windows,"native_a::dispatch","mock_a.c"),(SourceOs::Linux,"native_b::dispatch","mock_b.c"),(SourceOs::Windows,"native_a::dispatch","mock_a.c")]{
    s.set_source_os(os);let c=f.check(&mut s);selected(&c,expected);
    let source=native::emit(&c).unwrap();assert!(source.c_sources.iter().any(|(p,_)|p.ends_with(file)));
 }
 f.write("main.hue",&format!("{DECL}{}{LINUX}{CALL}",WIN.replace("native_a","native_b")));selected(&f.check(&mut s),"native_b::dispatch");
 f.write("main.hue",&format!("{DECL}{WIN}{CALL}"));
 f.write("native_a.hue",&NATIVE.replace("mock_","mock_a_").replace("mock.c","mock_a.c").replace("Dispatch(block)","Call(block)"));
 let mut c=f.check(&mut s);denied(&c,&["HUE-F013"]);c.diagnostics.clear();assert!(native::emit(&c).is_err());
}
#[test]
fn scalar_provider_dispatch_refuses_copy_callback_and_other_effects(){
 let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Windows);
 for bad in [
    DECL.replace("Dispatch(block)","Dispatch(block),Dealloc"),
    DECL.replace("Dispatch(block)","Dispatch(block),Read(input)"),
    DECL.replace("Dispatch(block)","Dispatch(block),Dispatch(block)"),
    DECL.replace("Dispatch(block)","Dispatch(input)"),
    DECL.replace("Dispatch(block)","Call(block)"),
    DECL.replace("fn dispatch","@fn dispatch"),
    DECL.replace("key:u64","key:u32"),
    DECL.replace("input:u64","input:&u64").replace("fn(u64)->u64","fn(&u64)->u64"),
    DECL.replace("fn(u64)->u64","fn(u32)->u64"),
    DECL.replace("fn(u64)->u64","fn(u64)->u32"),
    DECL.replace("->u8 effects","->u64 effects"),
    DECL.replace("input:u64)","input:u64,extra:u64)"),
 ]{
    f.write("main.hue",&format!("{bad}fn main(){{}}"));denied(&f.check(&mut s),&["HUE-R017","HUE-F013","HUE-F022","HUE-T041","HUE-F011"]);
 }
 f.write("main.hue",&format!("{DECL}{}fn main(){{}}",WIN.replace("use native_a::dispatch as dispatch;","fn dispatch(key:u64,block:fn(u64)->u64,input:u64)->u8{native_a::dispatch(key,block,input)}")));
 denied(&f.check(&mut s),&["HUE-R017"]);
}
#[test]
fn independent_worker_proofs_are_not_bypassed_by_selected_dispatch(){
 let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Windows);
 for (worker,expected) in [
    ("fn worker(n:u64)->u64 req:[n>0]{n}","HUE-F018"),
    ("trusted ffi fn worker(n:u64)->u64 effects:[];","HUE-F001"),
    ("fn worker(n:u64)->u64{trusted C(n)->u64 effects:[]{return n;}}","HUE-F018"),
    ("@fn worker(n:u64)->u64{let a=@[n];a[0]}","HUE-T004"),
    ("static mut shared:u64=42;fn worker(n:u64)->u64{shared}","HUE-F018"),
    ("static mut shared:u64=42;fn worker(n:u64)->u64{shared=n;n}","HUE-F018"),
    ("fn worker(n:&mut u64)->u64{*n}","HUE-T004"),
 ]{
    f.write("main.hue",&format!("{DECL}{WIN}{worker}fn main(){{Queue::dispatch(1,worker,42);}}"));
    let c=f.check(&mut s);denied(&c,&[expected,"HUE-F018","HUE-T008","HUE-T041","HUE-T003","HUE-F001"]);
 }
 f.write("main.hue",&format!("{DECL}{WIN}fn enqueue(cb:fn(u64)->u64){{Queue::dispatch(1,cb,42);}}fn main(){{}}"));
 let c=f.check(&mut s);denied(&c,&["HUE-M090"]);assert!(c.diagnostics.iter().any(|d|d.reason.iter().any(|r|r.contains("verified callback target"))),"{:#?}",c.diagnostics);
}
#[test]
fn unavailable_dispatch_and_raw_host_bridge_remain_fail_closed(){
 let f=Fixture::new(&format!("{DECL}#[target(Windows)] impl Queue{{unavailable dispatch;}}fn main(){{}}"));
 let mut s=Session::default();s.set_source_os(SourceOs::Windows);let c=f.check(&mut s);valid(&c);
 let i=id(&c,"Queue::dispatch");assert_eq!(c.summaries[i].status,VerificationStatus::Unavailable);assert!(c.functions[i].signature.permission_frame.is_none());
 assert!(native::emit(&c).unwrap().c_sources.is_empty());
 f.write("main.hue",&format!("{DECL}#[target(Windows)] impl Queue{{unavailable dispatch;}}{CALL}"));
 let mut c=f.check(&mut s);denied(&c,&["HUE-R017"]);c.diagnostics.clear();assert!(native::emit(&c).is_err());
 let mut t=f.custom();s.set_source_os(SourceOs::Other);s.set_external_target(t.clone());
 f.write("main.hue","use interface::Queue;fn main()->i32{42}");
 let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
 f.write("main.hue",&format!("use interface::Queue;{CALL}"));let c=f.check(&mut s);selected(&c,"adapter::dispatch");assert_eq!(native::emit(&c).unwrap().c_sources.len(),1);
 for source in [
    "use std::thread::channel::hue_std_thread_dispatch;fn worker(n:u64)->u64{n}fn main(){hue_std_thread_dispatch(1,worker,42);}",
    "use std::thread::Thread;struct Data{n:u64}fn main(){let t=Thread::main();let p=Data{n:42};let x=#threaded[t,p]{p.n};}",
 ]{
    f.write("main.hue",source);let mut c=f.check(&mut s);
    if source.contains("#threaded"){
        denied(&c,&["HUE-R017"]);
        assert!(c.diagnostics.iter().any(|d|d.message.contains("typed copy dispatch is unavailable")&&d.message.contains("MockDispatch")));
    }else{denied(&c,&["HUE-PKG004"]);}
    c.diagnostics.clear();assert!(native::emit(&c).is_err());
 }
 // The public alias is now selected. A custom Queue implementation
 // cannot silently supply the distinct std ThreadRegistry capability.
 f.write("main.hue","use std::thread::dispatch;fn worker(n:u64)->u64{n}fn main(){dispatch(1,worker,42);}");
 let mut c=f.check(&mut s);denied(&c,&["HUE-R017"]);assert!(c.diagnostics.iter().any(|d|d.message.contains("ThreadRegistry")));c.diagnostics.clear();assert!(native::emit(&c).is_err());
 t.name=Some("OtherDispatch".into());s.set_external_target(t);
 f.write("main.hue",&format!("use interface::Queue;{CALL}"));denied(&f.check(&mut s),&["HUE-R017"]);
}
#[cfg(windows)]
#[test]
#[ignore="requires packaged Hue native C/Cranelift toolchains"]
fn actual_host_scalar_dispatch_runs_independent_worker_source_free(){
 let f=Fixture::new(&format!("{DECL}{WIN}{APP}"));
 let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
 for backend in ["c","cranelift"]{for release in [false,true]{
    let out=f.0.join(format!("{backend}-{release}.exe"));let mut cmd=std::process::Command::new(&cli);
    cmd.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&out);if release{cmd.arg("--release");}
    let r=cmd.output().unwrap();assert!(r.status.success(),"{} {}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
 }}
 for name in ["main.hue","native_a.hue","mock_a.c","host.h","identity.h","channel.h"]{fs::remove_file(f.0.join(name)).unwrap();}
 for backend in ["c","cranelift"]{for release in [false,true]{assert_eq!(std::process::Command::new(f.0.join(format!("{backend}-{release}.exe"))).status().unwrap().code(),Some(42));}}
}
#[cfg(windows)]
#[test]
#[ignore="requires explicit local Win32 mock C compiler"]
fn actual_custom_scalar_dispatch_uses_one_selected_native_worker_adapter(){
 let f=Fixture::new(&format!("use interface::Queue;{}",APP.replace("native_a::","adapter::")));f.custom();
 let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("local mock C compiler").replace('\\',"/");let q=serde_json::to_string(&cc).unwrap();
 let profile=format!(r#"format=1
name="MockDispatch"
arch="x86_64"
abi="win64"
data_layout="llp64-le"
os="none"
environment="hosted"
backend="c"
capabilities=["heap","thread"]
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
 assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));let report:serde_json::Value=serde_json::from_slice(&b.stdout).unwrap();assert_eq!(report["native"]["c_units"],1);
 for name in ["main.hue","interface.hue","adapter.hue","mock.c","host.h","identity.h","channel.h","target.toml"]{fs::remove_file(f.0.join(name)).unwrap();}
 assert_eq!(std::process::Command::new(out).status().unwrap().code(),Some(42));
}
