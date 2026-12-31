use hue::{Session,Settings,native,target::SourceOs,VerificationStatus};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
const DECL:&str=r#"
pub provider Registry {
    @fn create(name:&[u8],capacity:usize)->u64
        effects:[Read(name),RegistryCreate(Registry::stop)];
    fn stop(key:u64)->u8 effects:[RegistryStop(key)];
}
"#;
const WIN:&str=r#"
#[target(Windows)] impl Registry {use native_a::create as create;use native_a::stop as stop;}
"#;
const LINUX:&str=r#"
#[target(Linux)] impl Registry {use native_b::create as create;use native_b::stop as stop;}
"#;
const ADAPTER:&str=r#"
use C "mock.c";
pub trusted ffi @fn create(name:&[u8],capacity:usize)->u64
    symbol:"mock_create" effects:[Read(name),RegistryCreate(stop)];
pub trusted ffi fn stop(key:u64)->u8 symbol:"mock_stop" effects:[RegistryStop(key)];
pub trusted ffi fn live_count()->u64 symbol:"mock_live" effects:[];
"#;
const C:&str=r#"
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
/* Bounded single-caller mock keyed resource registry. Keys are not addresses.
   Failure frees partial allocation; never retain the caller's name. */
static struct {uint64_t key; void *data;} live;
static uint64_t next_key=2, allocations=0;
uint64_t mock_create(const uint8_t *name,uint64_t len,uint64_t capacity) {
    void *p=malloc(1);if(!p)return 0;++allocations;
    if(live.data||!capacity||len!=4||memcmp(name,"good",4)){
        free(p);--allocations;return 0;
    }
    live.key=next_key++;live.data=p;
    return live.key;
}
uint8_t mock_stop(uint64_t key) {
    if(!live.data||key!=live.key)return 0;
    free(live.data);--allocations;live.data=0;live.key=0;return 1;
}
uint64_t mock_live(void){return allocations;}
"#;
const APP:&str=r#"
@fn main()->i32{
    let bad=Registry::create@("bad".bytes(),1);
    if bad!=0||native_a::live_count()!=0{return 1;}
    let first=Registry::create@("good".bytes(),1);
    if first<2||native_a::live_count()!=1{return 2;}
    let duplicate=Registry::create@("good".bytes(),1);
    if duplicate!=0||native_a::live_count()!=1{return 3;}
    let copied=first;
    if Registry::stop(0)!=0||Registry::stop(copied)!=1||Registry::stop(first)!=0{return 4;}
    let again=Registry::create@("good".bytes(),1);
    if again<2||again==first||Registry::stop(first)!=0{return 5;}
    if Registry::stop(again)!=1||native_a::live_count()!=0{return 6;}
    42
}
"#;
struct Fixture(PathBuf);
impl Fixture{
 fn new(main:&str)->Self{
    static NEXT:AtomicUsize=AtomicUsize::new(0);
    let f=Self(std::env::temp_dir().join(format!("hue-registry-effects-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
    fs::create_dir(&f.0).unwrap();f.write("main.hue",main);
    for l in ["a","b"]{f.write(&format!("native_{l}.hue"),&ADAPTER.replace("mock_", &format!("mock_{l}_")).replace("mock.c",&format!("mock_{l}.c")));f.write(&format!("mock_{l}.c"),&C.replace("mock_",&format!("mock_{l}_")));}
    f
 }
 fn write(&self,name:&str,s:&str){fs::write(self.0.join(name),s).unwrap();}
 fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
fn denied(c:&hue::Check,codes:&[&str]){
    assert!(c.diagnostics.iter().any(|d|codes.contains(&d.code.as_str())),"{:#?}",c.diagnostics);
    assert!(native::emit(c).is_err());
}
fn id(c:&hue::Check,path:&str)->usize{c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()}
#[test]
fn exact_pair_metadata_preserves_deallocation_and_warm_target_identity(){
 let f=Fixture::new("");let mut s=Session::default();s.set_proof_cache_path(f.0.join("proof.cache"));
 let call=r#"@fn main(){let key=Registry::create@("good".bytes(),1);let copy=key;Registry::stop(copy);Registry::stop(key);}"#;
 f.write("main.hue",&format!("{DECL}{WIN}{LINUX}{call}"));
 for (os,module) in [(SourceOs::Windows,"native_a"),(SourceOs::Linux,"native_b"),(SourceOs::Windows,"native_a")]{
    s.set_source_os(os);let c=f.check(&mut s);valid(&c);
    let create=id(&c,"Registry::create");let stop=id(&c,"Registry::stop");
    assert_eq!(create,id(&c,&format!("{module}::create")));assert_eq!(stop,id(&c,&format!("{module}::stop")));
    let cf=serde_json::to_value(c.functions[create].signature.permission_frame.as_ref().unwrap()).unwrap();
    let sf=serde_json::to_value(c.functions[stop].signature.permission_frame.as_ref().unwrap()).unwrap();
    assert_eq!(cf["registry"]["Create"]["stop"].as_u64(),Some(stop as u64));
    assert_eq!(sf["registry"]["Stop"]["parameter"].as_u64(),Some(0));
    assert_eq!(cf["deallocates"],true);assert_eq!(sf["deallocates"],true);
    assert!(cf["handle"].is_null()&&sf["handle"].is_null()&&cf["handle_borrows"].as_array().unwrap().is_empty());
    assert!(native::emit(&c).is_ok());
 }
 // Copyable keys are deliberately not ownership proof. No forced release,
 // no liveness assumption and stop on arbitrary/stale scalar is legal.
 f.write("main.hue",&format!("{DECL}{WIN}@fn main(){{let key=Registry::create@(\"good\".bytes(),1);Registry::stop(999);}}"));
 valid(&f.check(&mut s));
 // Same target, same app. Pair mismatch must not reuse a previous proof.
 f.write("main.hue",&format!("{DECL}{}{call}",WIN.replace("native_a::stop","native_b::stop")));
 let mut c=f.check(&mut s);denied(&c,&["HUE-F013"]);c.diagnostics.clear();assert!(native::emit(&c).is_err());
}
#[test]
fn malformed_registry_effects_and_native_mismatch_fail_closed(){
 let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Windows);
 for decl in [
    DECL.replace("Registry::stop","native_a::stop"),
    DECL.replace("Read(name),RegistryCreate","RegistryCreate"),
    DECL.replace("RegistryStop(key)","RegistryStop(key),Dealloc"),
    DECL.replace("RegistryStop(key)","RegistryStop(key),Write(key)"),
    DECL.replace("fn stop(key:u64)->u8","fn stop(key:u32)->u8"),
    DECL.replace("fn stop(key:u64)->u8","fn stop(key:u64)->u64"),
    DECL.replace("capacity:usize)->u64","capacity:usize)->^mut ()"),
    DECL.replace("name:&[u8]","name:&mut [u8]"),
 ]{
    f.write("main.hue",&format!("{decl}fn main(){{}}"));
    denied(&f.check(&mut s),&["HUE-R017","HUE-F013"]);
 }
 // No broadening arbitrary standalone Dealloc, wrapper, or orphaned raw stop.
 for src in [
    "provider Bad {fn stop(key:u64)->u8 effects:[RegistryStop(key)];}fn main(){}".to_string(),
    "provider Bad {fn stop(key:u64)->u8 effects:[Dealloc];}fn main(){}".into(),
    "trusted ffi fn bad(key:u64)->u8 effects:[RegistryStop(key)];fn main(){}".into(),
    format!("{DECL}{}fn main(){{}}",WIN.replace("use native_a::stop as stop;","unavailable stop;")),
    format!("{DECL}{}fn main(){{}}",WIN.replace("use native_a::create as create;","@fn create(name:&[u8],capacity:usize)->u64{native_a::create@(name,capacity)}")),
 ]{
    f.write("main.hue",&src);denied(&f.check(&mut s),&["HUE-R017","HUE-F013","HUE-T041"]);
 }
 f.write("main.hue","fn bad(key:u64)->u8 effects:[RegistryStop(key)]{0}fn main(){}");
 let c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-P001"&&d.message.contains("effects list requires BorrowHandle")),"{:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
 let raw=ADAPTER.replace("mock_","mock_a_").replace("mock.c","mock_a.c");
 for changed in [raw.replace("RegistryCreate(stop)","Dealloc"),raw.replace("RegistryStop(key)","Dealloc"),raw.replace("Read(name),RegistryCreate","Read(name),Dealloc,RegistryCreate")] {
    f.write("native_a.hue",&changed);f.write("main.hue",&format!("{DECL}{WIN}fn main(){{}}"));
    let mut c=f.check(&mut s);denied(&c,&["HUE-R017","HUE-F013"]);c.diagnostics.clear();assert!(native::emit(&c).is_err());
 }
}
#[test]
fn missing_registry_pair_is_typed_but_never_permission_or_native_authority(){
 let f=Fixture::new(&format!("{DECL}#[target(Windows)] impl Registry{{unavailable create;unavailable stop;}}fn main(){{}}"));
 let mut s=Session::default();s.set_source_os(SourceOs::Windows);let c=f.check(&mut s);valid(&c);
 for method in ["create","stop"]{
    let i=id(&c,&format!("Registry::{method}"));assert_eq!(c.summaries[i].status,VerificationStatus::Unavailable);
    assert!(c.functions[i].signature.permission_frame.is_none());
 }
 assert!(native::emit(&c).unwrap().c_sources.is_empty());
 f.write("main.hue",&format!("{DECL}#[target(Windows)] impl Registry{{unavailable create;unavailable stop;}}fn main(){{Registry::stop(7);}}"));
 let mut c=f.check(&mut s);denied(&c,&["HUE-R017"]);c.diagnostics.clear();assert!(native::emit(&c).is_err());
}
#[cfg(windows)]
#[test]
#[ignore="requires packaged Hue native C/Cranelift toolchains"]
fn actual_native_registry_fail_cleanup_copyable_stale_keys_and_source_free(){
 let f=Fixture::new(&format!("{DECL}{WIN}{APP}"));
 let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
 for backend in ["c","cranelift"]{for release in [false,true]{
    let out=f.0.join(format!("{backend}-{release}.exe"));let mut cmd=std::process::Command::new(&cli);
    cmd.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&out);if release{cmd.arg("--release");}
    let r=cmd.output().unwrap();assert!(r.status.success(),"{} {}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
 }}
 for file in ["main.hue","native_a.hue","mock_a.c"]{fs::remove_file(f.0.join(file)).unwrap();}
 for backend in ["c","cranelift"]{for release in [false,true]{
    assert_eq!(std::process::Command::new(f.0.join(format!("{backend}-{release}.exe"))).status().unwrap().code(),Some(42));
 }}
}

fn custom_fixture(f:&Fixture){
    f.write("interface.hue",DECL);
    f.write("adapter.hue",&format!("use interface::Registry;{ADAPTER}#[target(MockKeyedRegistry)] impl Registry{{use self::create as create;use self::stop as stop;}}"));
    f.write("mock.c",C);
}
#[test]
fn custom_registry_adapter_is_lazy_and_does_not_link_on_unused_import(){
    use hue::{ffi::CAbi,target::ExternalTarget};
    let f=Fixture::new("use interface::Registry;fn main()->i32{42}");custom_fixture(&f);
    let mut t=ExternalTarget::new(CAbi::Win64);t.name=Some("MockKeyedRegistry".into());t.capabilities.insert("heap".into());
    t.modules.insert("interface".into(),f.0.join("interface.hue"));t.modules.insert("adapter".into(),f.0.join("adapter.hue"));
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(t.clone());
    let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
    f.write("main.hue",&format!("use interface::Registry;{}",APP.replace("native_a::live_count","adapter::live_count")));
    let c=f.check(&mut s);valid(&c);let native=native::emit(&c).unwrap();assert_eq!(native.c_sources.len(),1);assert!(native.c_sources[0].0.ends_with("mock.c"));
    t.name=Some("OtherKeyedRegistry".into());s.set_external_target(t);
    let mut c=f.check(&mut s);denied(&c,&["HUE-R017"]);c.diagnostics.clear();assert!(native::emit(&c).is_err());
}
#[cfg(windows)]
#[test]
#[ignore="requires explicit local Win32 mock C compiler"]
fn selected_custom_keyed_registry_runs_source_free_with_one_native_adapter(){
    let f=Fixture::new(&format!("use interface::Registry;{}",APP.replace("native_a::live_count","adapter::live_count")));custom_fixture(&f);
    let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("local mock C compiler").replace('\\',"/");
    let q=serde_json::to_string(&cc).unwrap();
    let profile=format!(r#"format=1
name="MockKeyedRegistry"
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
    assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));let report:serde_json::Value=serde_json::from_slice(&b.stdout).unwrap();assert_eq!(report["native"]["c_units"],1);
    for name in ["main.hue","interface.hue","adapter.hue","mock.c","target.toml"]{fs::remove_file(f.0.join(name)).unwrap();}
    assert_eq!(std::process::Command::new(out).status().unwrap().code(),Some(42));
}
