use hue::{Session,Settings,VerificationStatus,native,ffi::CAbi,target::{ExternalTarget,SourceOs}};
use std::{fs,path::PathBuf,process::Command,sync::atomic::{AtomicUsize,Ordering}};

const DECL:&str=r#"
pub provider Queue {
    fn dispatch(key:u64,block:fn(u64)->u64,input:u64)->u8 effects:[Dispatch(block)];
    fn drain(limit:usize)->usize effects:[QueueDrain(Queue::dispatch)];
}
"#;
const NATIVE:&str=r#"
use C "mock.c";
pub trusted ffi fn dispatch(key:u64,block:fn(u64)->u64,input:u64)->u8 symbol:"mock_dispatch" effects:[Dispatch(block)];
pub trusted ffi fn drain(limit:usize)->usize symbol:"mock_pump" effects:[QueueDrain(dispatch)];
pub trusted ffi fn peek(key:u64,out:&mut u64)->u8 symbol:"mock_peek" effects:[Write(out)];
"#;
const WIN:&str=r#"#[target(Windows)] impl Queue {use native_a::dispatch as dispatch;use native_a::drain as drain;}"#;
const LINUX:&str=r#"#[target(Linux)] impl Queue {use native_b::dispatch as dispatch;use native_b::drain as drain;}"#;
const CALL:&str=r#"fn worker(n:u64)->u64{n%1000}fn main(){Queue::dispatch(1,worker,42);Queue::drain(1);}"#;
const APP:&str=r#"
fn worker(n:u64)->u64{n%1000}
fn latest(expected:u64)->bool{
    let mut value:u64=99; native_a::peek(1,&mut value)!=0&&value==expected
}
fn main()->i32{
    let a=Queue::dispatch(1,worker,42);
    let b=Queue::dispatch(1,worker,17);
    let c=Queue::dispatch(1,worker,55);
    if a!=1||b!=1||c!=1{return 1;}
    if Queue::drain(0)!=0{return 2;}
    if Queue::drain(1)!=1||!latest(42){return 3;}
    if Queue::drain(1)!=1||!latest(17){return 4;}
    if Queue::drain(9)!=1||!latest(55){return 5;}
    if Queue::drain(1)!=0{return 6;}
    42
}
"#;

fn mock_c(prefix:&str)->String{
    let mut s=String::new();
    // Existing actual native queue implementation, explicitly supplied by
    // this adapter, not a fallback to the standard platform provider.
    for name in ["dispatch","pump","peek"]{
        s.push_str(&format!("#define hue_std_thread_{name} {prefix}{name}\n"));
    }
    s.push_str(include_str!("../std/src/thread/channel.c"));s
}
struct Fixture(PathBuf);
impl Fixture{
 fn new(main:&str)->Self{
    static NEXT:AtomicUsize=AtomicUsize::new(0);let f=Self(std::env::temp_dir().join(format!("hue-queue-drain-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
    fs::create_dir(&f.0).unwrap();f.write("main.hue",main);
    for l in ["a","b"]{f.write(&format!("native_{l}.hue"),&NATIVE.replace("mock_",&format!("mock_{l}_")).replace("mock.c",&format!("mock_{l}.c")));f.write(&format!("mock_{l}.c"),&mock_c(&format!("mock_{l}_")));}
    for (name,text) in [("host.h",include_str!("../std/src/thread/host.h")),("identity.h",include_str!("../std/src/thread/identity.h")),("channel.h",include_str!("../std/src/thread/channel.h"))]{f.write(name,text);}
    f
 }
 fn write(&self,name:&str,s:&str){fs::write(self.0.join(name),s).unwrap();}
 fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
 fn custom(&self)->ExternalTarget{
    self.write("interface.hue",DECL);
    self.write("adapter.hue",&format!("use interface::Queue;{NATIVE}#[target(MockDrain)] impl Queue{{use self::dispatch as dispatch;use self::drain as drain;}}"));
    self.write("mock.c",&mock_c("mock_"));
    let mut t=ExternalTarget::new(CAbi::Win64);t.name=Some("MockDrain".into());t.capabilities.insert("heap".into());t.capabilities.insert("thread".into());
    t.modules.insert("interface".into(),self.0.join("interface.hue"));t.modules.insert("adapter".into(),self.0.join("adapter.hue"));t
 }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
fn denied(c:&hue::Check,codes:&[&str]){assert!(c.diagnostics.iter().any(|d|codes.contains(&d.code.as_str())),"{:#?}",c.diagnostics);assert!(native::emit(c).is_err());}
fn id(c:&hue::Check,path:&str)->usize{c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()}
fn selected(c:&hue::Check,module:&str){
 valid(c);let dispatch=id(c,"Queue::dispatch");let drain=id(c,"Queue::drain");
 assert_eq!(dispatch,id(c,&format!("{module}::dispatch")));assert_eq!(drain,id(c,&format!("{module}::drain")));
 let frame=serde_json::to_value(c.functions[drain].signature.permission_frame.as_ref().unwrap()).unwrap();
 assert_eq!(frame["queue_drain"].as_u64(),Some(dispatch as u64));
 assert_eq!(frame["deallocates"],true);assert_eq!(frame["allocates"],false);
 assert!(frame["handle"].is_null()&&frame["registry"].is_null()&&frame["dispatched_callbacks"].is_null());
 assert!(frame["reads"].as_array().unwrap().is_empty()&&frame["writes"].as_array().unwrap().is_empty()&&frame["callbacks"].as_array().unwrap().is_empty());
 assert!(c.runtime_entry_summary().unwrap().effects.may_deallocate);assert!(!c.runtime_entry_summary().unwrap().effects.may_allocate);
}
#[test]
fn exact_pair_frame_identity_and_warm_retarget(){
 let f=Fixture::new(&format!("{DECL}{WIN}{LINUX}{CALL}"));let mut s=Session::default();s.set_proof_cache_path(f.0.join("proof.cache"));
 for (os,module,source) in [(SourceOs::Windows,"native_a","mock_a.c"),(SourceOs::Linux,"native_b","mock_b.c"),(SourceOs::Windows,"native_a","mock_a.c")]{
    s.set_source_os(os);let c=f.check(&mut s);selected(&c,module);
    let emitted=native::emit(&c).unwrap();assert_eq!(emitted.c_sources.len(),1);assert!(emitted.c_sources[0].0.ends_with(source));
 }
 f.write("main.hue",&format!("{DECL}{}{CALL}",WIN.replace("native_a","native_b")));selected(&f.check(&mut s),"native_b");
 // Stored proof cannot authorize a native drain paired to another module's queue.
 f.write("main.hue",&format!("{DECL}{}{CALL}",WIN.replace("native_a::drain","native_b::drain")));
 let mut c=f.check(&mut s);denied(&c,&["HUE-F013"]);c.diagnostics.clear();assert!(native::emit(&c).is_err());
}
#[test]
fn malformed_pairs_and_unrelated_resource_effects_fail_closed(){
 let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Windows);
 for bad in [
    DECL.replace("QueueDrain(Queue::dispatch)","QueueDrain(Other::dispatch)"),
    DECL.replace("QueueDrain(Queue::dispatch)","QueueDrain(Queue::drain)"),
    DECL.replace("QueueDrain(Queue::dispatch)","QueueDrain(Queue::dispatch),Dealloc"),
    DECL.replace("QueueDrain(Queue::dispatch)","Dealloc"),
    DECL.replace("QueueDrain(Queue::dispatch)","QueueDrain(Queue::dispatch),Dispatch(limit)"),
    DECL.replace("fn drain","@fn drain"),
    DECL.replace("limit:usize","limit:u32"),
    DECL.replace("limit:usize","limit:&usize"),
    DECL.replace("limit:usize","limit:usize,extra:usize"),
    DECL.replace(")->usize effects:",")->u8 effects:"),
    DECL.replace(")->usize effects:",")->usize req:[limit>0] effects:"),
    DECL.replace(")->usize effects:",")->usize ens:[result<=limit] effects:"),
    DECL.replace("fn(u64)->u64","fn(u32)->u64"),
 ]{
    assert_ne!(bad,DECL);
    f.write("main.hue",&format!("{bad}fn main(){{}}"));denied(&f.check(&mut s),&["HUE-R017","HUE-F013","HUE-F022","HUE-F011","HUE-T041"]);
 }
 // Independently reject a selected native signature that does not
 // match its declaration even after ordinary diagnostics are cleared.
 for bad in [DECL.replace("limit:usize","limit:u32"),DECL.replace("limit:usize","limit:usize,extra:usize")]{
    f.write("main.hue",&format!("{bad}{WIN}fn main(){{}}"));let mut c=f.check(&mut s);denied(&c,&["HUE-F013","HUE-T017","HUE-R017","HUE-R018"]);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F013"||d.code=="HUE-T017"
        ||(d.code=="HUE-R017"&&d.message.contains("missing: drain"))
        ||(d.code=="HUE-R018"&&d.message.contains("must exactly match"))),"{:#?}",c.diagnostics);
    c.diagnostics.clear();assert!(native::emit(&c).is_err());
 }
 f.write("main.hue",&format!("{DECL}{WIN}{CALL}"));
 let raw=NATIVE.replace("mock_","mock_a_").replace("mock.c","mock_a.c");
 let same_module=format!("{}pub trusted ffi fn other(key:u64,block:fn(u64)->u64,input:u64)->u8 symbol:\"mock_a_other\" effects:[Dispatch(block)];",raw.replace("QueueDrain(dispatch)","QueueDrain(other)"));
 for bad in [
    same_module,

    raw.replace("QueueDrain(dispatch)","QueueDrain(drain)"),
    raw.replace("QueueDrain(dispatch)","QueueDrain(native_b::dispatch)"),
    raw.replace("QueueDrain(dispatch)","QueueDrain(dispatch),Dealloc"),
    raw.replace("QueueDrain(dispatch)","Dealloc"),
    raw.replace("Dispatch(block)","Call(block)"),
 ]{
    assert_ne!(bad,raw);f.write("native_a.hue",&bad);
    let mut c=f.check(&mut s);denied(&c,&["HUE-F013","HUE-F008"]);c.diagnostics.clear();assert!(native::emit(&c).is_err());
 }
}
#[test]
fn inline_trusted_c_and_ordinary_bodies_cannot_claim_queue_drain(){
 let f=Fixture::new("");let mut session=Session::default();session.set_source_os(SourceOs::Windows);
 for (source,code,message) in [
    (r#"fn main()->i32{let limit:usize=1;let n=trusted C(limit)->usize effects:[QueueDrain(native_a::dispatch)]{return limit;};if n==1{42}else{1}}"#,"HUE-F013","QueueDrain requires a paired trusted C function declaration, not inline trusted C"),
    (r#"fn ordinary(limit:usize)->usize effects:[QueueDrain(native_a::dispatch)]{limit}fn main(){ordinary(1);}"#,"HUE-P001","An ordinary function effects list requires BorrowHandle"),
 ]{
    f.write("main.hue",source);
    let mut c=f.check(&mut session);denied(&c,&[code]);
    assert!(c.diagnostics.iter().any(|d|d.code==code&&d.message==message),"{:#?}",c.diagnostics);
    c.diagnostics.clear();assert!(native::emit(&c).is_err());assert!(native::emit_cranelift(&c,false,false).is_err());
 }
 let bound=WIN.replace("use native_a::drain as drain;","fn drain(limit:usize)->usize{limit}");
 f.write("main.hue",&format!("{DECL}{bound}{CALL}"));denied(&f.check(&mut session),&["HUE-R017","HUE-F013"]);
 // Ordinary explicit Dealloc remains the existing unrelated inline C
 // effect. It must not acquire QueueDrain identity or callback authority.
 f.write("main.hue",r#"fn main()->i32{trusted C()->i32 effects:[Dealloc]{return 42;}}"#);
 let c=f.check(&mut session);valid(&c);assert!(native::emit(&c).is_ok());
}
#[test]
fn queue_drain_size_is_exact_on_all_supported_abis_and_32bit_target_is_rejected(){
 let f=Fixture::new(&format!("use interface::Queue;{CALL}"));let mut session=Session::default();session.set_source_os(SourceOs::Other);
 let target=f.custom();
 for abi in [CAbi::Win64,CAbi::Sysv64,CAbi::Aapcs64,CAbi::AppleArm64]{
    let mut t=target.clone();t.abi=abi;session.set_external_target(t);
    let c=f.check(&mut session);selected(&c,"adapter");
    let drain=&c.functions[id(&c,"Queue::drain")].signature;
    assert_eq!(drain.params[0].ty,hue::ir::Type::USIZE);assert_eq!(drain.ret,hue::ir::Type::USIZE);
    assert!(matches!(hue::ir::Type::USIZE,hue::ir::Type::Int(hue::ir::Int{signed:false,bits:64})));
 }
 assert!(serde_json::from_str::<CAbi>("\"sysv32\"").is_err());
 // The real manifest reader rejects unsupported 32-bit ABIs before
 // checking code or spawning the intentionally nonexistent SDK tools.
 f.write("target.toml",r#"format=1
name="Mock32"
arch="x86"
abi="sysv32"
data_layout="ilp32-le"
os="none"
environment="hosted"
backend="c"
capabilities=[]
entry="hue"
[toolchain]
cc="not-an-sdk-compiler"
linker="not-an-sdk-linker"
"#);
 let r=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&f.0).args(["verify","main.hue","--target","target.toml","--json"]).output().unwrap();
 assert!(!r.status.success());
 let report=String::from_utf8_lossy(&r.stdout).to_string()+&String::from_utf8_lossy(&r.stderr);
 assert!(report.contains("HUE-TARGET001")&&report.contains("external targets require arch"),"{report}");
 let manifest=fs::read_to_string(f.0.join("target.toml")).unwrap();
 f.write("target.toml",&manifest.replace("arch=\"x86\"","arch=\"x86_64\""));
 let r=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&f.0).args(["verify","main.hue","--target","target.toml","--json"]).output().unwrap();
 assert!(!r.status.success());
 let report=String::from_utf8_lossy(&r.stdout).to_string()+&String::from_utf8_lossy(&r.stderr);
 assert!(report.contains("HUE-TARGET001")&&report.contains("incompatible target ABI, data_layout or os"),"{report}");
}
#[test]
fn missing_drain_has_no_authority_and_no_native_link(){
 let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Windows);
 let absent="#[target(Windows)] impl Queue{unavailable dispatch;unavailable drain;}";
 f.write("main.hue",&format!("{DECL}{absent}fn main(){{}}"));let c=f.check(&mut s);valid(&c);
 for path in ["Queue::dispatch","Queue::drain"]{let i=id(&c,path);assert_eq!(c.summaries[i].status,VerificationStatus::Unavailable);assert!(c.functions[i].signature.permission_frame.is_none());}
 assert!(native::emit(&c).unwrap().c_sources.is_empty());
 f.write("main.hue",&format!("{DECL}{absent}fn main(){{Queue::drain(1);}}"));let mut c=f.check(&mut s);denied(&c,&["HUE-R017"]);c.diagnostics.clear();assert!(native::emit(&c).is_err());
 let malformed="#[target(Windows)] impl Queue{unavailable dispatch;use native_a::drain as drain;}";
 f.write("main.hue",&format!("{DECL}{malformed}fn main(){{}}"));let mut c=f.check(&mut s);denied(&c,&["HUE-F013"]);c.diagnostics.clear();assert!(native::emit(&c).is_err());
 let allowed="#[target(Windows)] impl Queue{use native_a::dispatch as dispatch;unavailable drain;}";
 f.write("main.hue",&format!("{DECL}{allowed}fn main(){{}}"));let c=f.check(&mut s);valid(&c);assert!(c.functions[id(&c,"Queue::drain")].signature.permission_frame.is_none());
 // An ordinary explicit module C import keeps its established source
 // semantics even if the provider's native method is not reached.
 let emitted=native::emit(&c).unwrap();assert_eq!(emitted.c_sources.len(),1);assert!(emitted.c_sources[0].0.ends_with("mock_a.c"));
 // Registered target adapters are lazy: with dispatch selected but
 // drain unavailable and neither used, no native source is linked.
 let target=f.custom();
 f.write("adapter.hue",&format!("use interface::Queue;{NATIVE}#[target(MockDrain)] impl Queue{{use self::dispatch as dispatch;unavailable drain;}}"));
 s.set_source_os(SourceOs::Other);s.set_external_target(target);
 f.write("main.hue","use interface::Queue;fn main(){}");let c=f.check(&mut s);valid(&c);
 assert!(c.functions[id(&c,"Queue::drain")].signature.permission_frame.is_none());assert!(native::emit(&c).unwrap().c_sources.is_empty());
}
#[test]
fn custom_pair_keeps_dispatch_independence_and_host_raw_guard(){
 let f=Fixture::new("use interface::Queue;fn main(){}");let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(f.custom());
 let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
 f.write("main.hue",&format!("use interface::Queue;{CALL}"));let c=f.check(&mut s);selected(&c,"adapter");assert_eq!(native::emit(&c).unwrap().c_sources.len(),1);
 for src in [
    "use interface::Queue;fn work(n:u64)->u64{Queue::drain(1);n}fn main(){Queue::dispatch(1,work,42);}",
    "use interface::Queue;static mut shared:u64=0;fn work(n:u64)->u64{shared=n;n}fn main(){Queue::dispatch(1,work,42);}",
 ]{f.write("main.hue",src);denied(&f.check(&mut s),&["HUE-F018"]);}
 f.write("main.hue","use std::thread::Thread;fn main(){Thread::pump(1);}");let mut c=f.check(&mut s);denied(&c,&["HUE-R017"]);assert!(c.diagnostics.iter().any(|d|d.message.contains("ThreadRegistry")&&d.message.contains("pump")));c.diagnostics.clear();assert!(native::emit(&c).is_err());
 // Existing protected timer/strict resource rules see the same deallocation bit.
 f.write("main.hue","use interface::Queue;use std::task::sleep;fn delay()->u64{Queue::drain(1);1}async fn run(){await sleep(delay());}fn main(){let mut task=run().schedule();task.poll(0);}");
 let c=f.check(&mut s);denied(&c,&["HUE-M097"]);
 assert!(c.diagnostics.iter().any(|d|d.code=="HUE-M097"&&d.known.iter().any(|k|k.contains("Dealloc"))),"{:#?}",c.diagnostics);
}

#[test]
fn paired_drain_does_not_extend_strict_heap_or_ape(){
 use hue::resolve::{PackageGraph,PackageKind,SourcePackage,TargetKind};
 let f=Fixture::new(&format!("{DECL}{WIN}{CALL}"));
 for (ape,forbid_heap) in [(false,true),(true,false)]{
    let graph=PackageGraph{name:"queue".into(),root:SourcePackage{entry:f.0.join("main.hue"),source_root:f.0.clone(),kind:PackageKind::Exe,dependencies:Default::default()},dependencies:Default::default(),target:Some(TargetKind::Hosted),firmware:None,ape,forbid_heap, asset_limits: Default::default(),native_interfaces:Default::default(),package_dirs:[f.0.clone()].into()};
    let mut session=Session::default();session.set_source_os(SourceOs::Windows);
    let c=session.check_package(&graph,Settings::default());
    if ape{denied(&c,&["HUE-PKG004","HUE-R017"]);}else{
        denied(&c,&["HUE-PKG002"]);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-PKG002"&&d.message.contains("reachable resize or deallocation")),"{:#?}",c.diagnostics);
    }
 }
}
#[cfg(windows)]
#[test]
#[ignore="requires packaged Hue native C/Cranelift toolchains"]
fn actual_host_queue_drain_runs_main_fifo_source_free(){
 let f=Fixture::new(&format!("{DECL}{WIN}{APP}"));
 let cli=PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));
 for backend in ["c","cranelift"]{for release in [false,true]{
    let out=f.0.join(format!("{backend}-{release}.exe"));let mut cmd=Command::new(&cli);
    cmd.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&out);if release{cmd.arg("--release");}
    let r=cmd.output().unwrap();assert!(r.status.success(),"{} {}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
 }}
 for name in ["main.hue","native_a.hue","mock_a.c","host.h","identity.h","channel.h"]{fs::remove_file(f.0.join(name)).unwrap();}
 for backend in ["c","cranelift"]{for release in [false,true]{assert_eq!(Command::new(f.0.join(format!("{backend}-{release}.exe"))).status().unwrap().code(),Some(42));}}
}
#[cfg(windows)]
#[test]
#[ignore="requires explicit local Win32 mock C compiler"]
fn actual_named_custom_queue_drain_executes_one_native_adapter(){
 let f=Fixture::new(&format!("use interface::Queue;{}",APP.replace("native_a::","adapter::")));f.custom();
 let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("local mock C compiler").replace('\\',"/");let q=serde_json::to_string(&cc).unwrap();
 let profile=format!(r#"format=1
name="MockDrain"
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
 let cli=PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Hue CLI"));let out=f.0.join("custom.exe");
 let b=Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--target","target.toml","--release","--json","--out"]).arg(&out).output().unwrap();
 assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));let report:serde_json::Value=serde_json::from_slice(&b.stdout).unwrap();assert_eq!(report["native"]["c_units"],1);
 for name in ["main.hue","interface.hue","adapter.hue","mock.c","host.h","identity.h","channel.h","target.toml"]{fs::remove_file(f.0.join(name)).unwrap();}
 assert_eq!(Command::new(out).status().unwrap().code(),Some(42));
}
