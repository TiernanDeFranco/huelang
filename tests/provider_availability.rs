use hue::{Session,Settings,native,VerificationStatus,target::{SourceOs,ExternalTarget},ffi::CAbi,resolve::{PackageGraph,PackageKind,SourcePackage,TargetKind}};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture{
    fn new(source:&str)->Self{
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let f=Self(std::env::temp_dir().join(format!("hue-explicit-unavailable-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
        fs::create_dir(&f.0).unwrap();f.write("main.hue",source);f
    }
    fn write(&self,file:&str,source:&str){fs::write(self.0.join(file),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
    fn graph(&self,kind:PackageKind,ape:bool)->PackageGraph {
        PackageGraph{name:"availability".into(),root:SourcePackage{entry:self.0.join("main.hue"),source_root:self.0.clone(),kind,dependencies:Default::default()},
            dependencies:Default::default(),target:Some(TargetKind::Hosted),firmware:None,ape,forbid_heap:false, asset_limits: Default::default(),native_interfaces:Default::default(),package_dirs:[self.0.clone()].into()}
    }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

const DECL:&str="provider Service{fn value()->u32 ens:[result<100];fn future()->u32 ens:[result<100];}";
const WIN:&str="#[target(Windows)] impl Service{fn value()->u32{42} unavailable future;}";
const LINUX:&str="#[target(Linux)] impl Service{unavailable value; fn future()->u32{17}}";
const ALIASES:&str="use Service::value as read; use Service::future as later;";
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
fn unavailable(c:&hue::Check,method:&str){
    let message=format!("Service::{method}' is explicitly unavailable");
    let error=c.diagnostics.iter().find(|d|d.message.contains(&message)).unwrap_or_else(||panic!("{:#?}",c.diagnostics));
    assert!(error.related.iter().any(|r|r.message.contains("explicitly marks this method unavailable")),"{error:#?}");
    assert!(native::emit(c).is_err());
}
fn id(c:&hue::Check,path:&str)->usize{
    c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()
}

#[test]
fn partial_provider_keeps_available_method_and_unavailable_alias_typed_without_proof(){
    let f=Fixture::new(&format!("{DECL}{WIN}{LINUX}{ALIASES}
fn hidden()->u32{{later()}}
fn main()->i32{{let n=read();#[assert(n<100)];if n==42{{42}}else{{1}}}}"));
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    let c=f.check(&mut s);valid(&c);
    let read=id(&c,"Service::value");
    let missing=id(&c,"Service::future");
    assert_eq!(id(&c,"read"),read);
    assert_eq!(id(&c,"later"),missing);
    assert!(c.summaries[read].independently_verified());
    assert_eq!(c.summaries[missing].status,VerificationStatus::Unavailable);
    assert!(c.functions[missing].signature.ffi.is_none()&&c.functions[missing].signature.foreign.is_none()&&c.functions[missing].signature.permission_frame.is_none());
    assert!(!c.summaries[missing].independently_verified()&&!c.summaries[missing].assumes_foreign_contracts);
    assert!(c.inferred_contracts[missing].is_none());
    assert_eq!(c.summaries[id(&c,"hidden")].status,VerificationStatus::Unavailable);
    assert!(c.runtime_entry_summary().unwrap().independently_verified());
    assert!(native::emit(&c).is_ok());
    f.write("main.hue",&format!("{DECL}{WIN}{LINUX}{ALIASES} fn main()->i32{{if later()==17{{17}}else{{1}}}}"));
    unavailable(&f.check(&mut s),"future");
}

#[test]
fn reached_explicit_unavailability_rejects_transitive_address_callback_trait_ctfe_and_export(){
    let f=Fixture::new("");
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    for source in [
        "fn main()->i32{if Service::future()==0{0}else{1}}",
        "fn get()->u32{Service::future()} fn forward()->u32{get()} fn main()->i32{if forward()==0{0}else{1}}",
        "fn main()->i32{let cb:fn()->u32=Service::future;if cb()==0{0}else{1}}",
        "fn get()->u32{Service::future()} fn main()->i32{let cb:fn()->u32=get;if cb()==0{0}else{1}}",
        "fn get()->u32{Service::future()} fn main()->i32{let n=#get[];if n==42{42}else{1}}",
        "ffi export fn read_service()->u32{Service::future()} fn main()->i32{0}",
        "trait Measure{fn measure(&self)->u32;} struct Item{value:u32} impl Measure for Item{fn measure(&self)->u32{Service::future()}} fn read(item:&Measure)->u32{item.measure()} fn main()->i32{let item=Item{value:0};let witness:&Measure=&item;if read(witness)==0{0}else{1}}",
        "trusted ffi fn invoke(cb:fn(i32)->u32,n:i32)->u32 effects:[Call(cb)];fn callback(n:i32)->u32{Service::future()} fn main()->i32{if invoke(callback,0)==0{0}else{1}}",
    ] {
        f.write("main.hue",&format!("{DECL}{WIN}{source}"));
        unavailable(&f.check(&mut s),"future");
    }
    f.write("main.hue",&format!("{DECL}{WIN} fn main()->i32{{if false{{let n=Service::future();}} if Service::value()==42{{42}}else{{1}}}}"));
    valid(&f.check(&mut s));
    f.write("main.hue",&format!("{DECL}{WIN} fn main()->i32{{if Service::future()==17{{17}}else{{1}}}}"));
    let mut c=f.check(&mut s);unavailable(&c,"future");
    c.diagnostics.clear();
    let error=native::emit(&c).err().expect("independent native rejection");
    assert!(error.message.contains("verified definition")||error.message.contains("explicitly unavailable"),"{error:#?}");
    f.write("main.hue",&format!("{DECL}{WIN} pub fn public_api()->u32{{Service::future()}}"));
    unavailable(&s.check_package(&f.graph(PackageKind::Lib,false),Settings::default()),"future");
}

#[test]
fn availability_is_contextual_explicit_complete_and_exclusive(){
    let f=Fixture::new("");
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    for (source,needle) in [
        (format!("{DECL} #[target(Windows)] impl Service{{fn value()->u32{{42}}}} fn main(){{}}"),"missing"),
        (format!("{DECL} #[target(Windows)] impl Service{{fn value()->u32{{42}} unavailable future; unavailable future;}} fn main(){{}}"),"exactly one"),
        (format!("{DECL} #[target(Windows)] impl Service{{fn value()->u32{{42}} unavailable value; unavailable future;}} fn main(){{}}"),"exactly one"),
        (format!("{DECL} #[target(Windows)] impl Service{{fn value()->u32{{42}} unavailable future; unavailable unknown;}} fn main(){{}}"),"not declared"),
        ("provider P{fn f()->i32 effects:[];} trusted ffi fn raw()->i32 effects:[]; #[target(Windows)] impl P{use self::raw as f;unavailable f;} fn main(){}".into(),"exactly one"),
        (format!("{DECL} impl Service{{fn value()->u32{{42}} unavailable future;}} fn main(){{}}"),"explicit"),
        ("struct Item{value:i32} impl Item{unavailable f;} fn main(){}".into(),"only in selected provider"),
        ("struct Buffer<T;N>{data:[T;N]} impl<T;N> Buffer<T;N>{unavailable f;} fn main(){}".into(),"only in selected provider"),
    ] {
        f.write("main.hue",&source);let c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains(needle)),"{source}\n{:#?}",c.diagnostics);
        assert!(native::emit(&c).is_err());
    }
    // Contextual word remains an ordinary identifier in normal declarations,
    // variables and method names, not a reserved lexer token.
    f.write("main.hue","fn unavailable()->i32{42} fn main()->i32{let unavailable=unavailable();unavailable}");
    valid(&f.check(&mut s));
    f.write("main.hue","provider P{fn unavailable()->i32;} #[target(Windows)] impl P{fn unavailable()->i32{42}} fn main()->i32{P::unavailable()}");
    valid(&f.check(&mut s));
    f.write("main.hue","provider P{fn unavailable()->i32;} #[target(Windows)] impl P{unavailable unavailable;} fn main()->i32{0}");
    valid(&f.check(&mut s));
}

#[test]
fn available_then_explicitly_unavailable_same_target_and_persistent_cache_never_reuses_proof(){
    let complete=WIN.replace("unavailable future;","fn future()->u32{17}");
    let tail="fn get()->u32{Service::future()} fn main()->i32{if get()==17{17}else{1}}";
    let f=Fixture::new(&format!("{DECL}{complete}{LINUX}{tail}"));
    let path=f.0.join("provider.proof");let mut s=Session::default();s.set_source_os(SourceOs::Windows);s.set_proof_cache_path(path.clone());
    valid(&f.check(&mut s));
    let mut fresh=Session::default();fresh.set_source_os(SourceOs::Windows);fresh.set_proof_cache_path(path.clone());
    let c=f.check(&mut fresh);valid(&c);assert!(c.persistent_cache.as_ref().is_some_and(|p|p.hits>0),"{:?}",c.persistent_cache);
    f.write("main.hue",&format!("{DECL}{WIN}{LINUX}{tail}"));
    unavailable(&f.check(&mut s),"future");
    unavailable(&f.check(&mut fresh),"future");
    let mut cold=Session::default();cold.set_source_os(SourceOs::Windows);cold.set_proof_cache_path(path);
    unavailable(&f.check(&mut cold),"future");
    s.set_source_os(SourceOs::Linux);valid(&f.check(&mut s));
    s.set_source_os(SourceOs::Windows);unavailable(&f.check(&mut s),"future");
    f.write("main.hue",&format!("{DECL}{complete}{LINUX}{tail}"));
    valid(&f.check(&mut s));valid(&f.check(&mut fresh));
    // A cached compile-time result also must not survive the same-target
    // method becoming explicitly unavailable.
    let staged="fn get()->u32{Service::future()} fn main()->i32{let n=#get[];if n==17{17}else{1}}";
    f.write("main.hue",&format!("{DECL}{complete}{LINUX}{staged}"));
    valid(&f.check(&mut s));
    f.write("main.hue",&format!("{DECL}{WIN}{LINUX}{staged}"));
    unavailable(&f.check(&mut s),"future");
    f.write("main.hue",&format!("{DECL}{complete}{LINUX}{staged}"));
    valid(&f.check(&mut s));
}

const HANDLE_DECL:&str=r#"
provider Disk{
    @fn open(value:i32)->^mut () effects:[Acquire(Disk::close)];
    fn read(handle:^mut ())->i32 effects:[BorrowHandle(handle,Disk::close)];
    fn close(handle:^mut ()) effects:[Release(handle)];
    fn ready()->i32;
}
trusted ffi @fn raw_open(value:i32)->^mut () effects:[Acquire(raw_close)];
trusted ffi fn raw_read(handle:^mut ())->i32 effects:[BorrowHandle(handle,raw_close)];
trusted ffi fn raw_close(handle:^mut ()) effects:[Release(handle)];
"#;
#[test]
fn unavailable_handle_slots_never_confer_authority_and_bound_methods_require_concrete_close(){
    let f=Fixture::new("");
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    for members in [
        "use self::raw_open as open;unavailable read;unavailable close;",
        "unavailable open;use self::raw_read as read;unavailable close;",
    ] {
        f.write("main.hue",&format!("{HANDLE_DECL} #[target(Windows)] impl Disk{{{members} fn ready()->i32{{42}}}} fn main()->i32{{Disk::ready()}}"));
        let c=f.check(&mut s);
        let d=c.diagnostics.iter().find(|d|d.code=="HUE-F013"&&d.message.contains("available concrete Release")).unwrap_or_else(||panic!("{:#?}",c.diagnostics));
        assert!(d.related.iter().any(|r|r.message.contains("closing method explicitly unavailable")),"{d:#?}");
        assert!(native::emit(&c).is_err());
    }
    f.write("main.hue",&format!("{HANDLE_DECL} #[target(Windows)] impl Disk{{use self::raw_open as open;unavailable read;use self::raw_close as close;fn ready()->i32{{42}}}} @fn main()->i32{{let h=Disk::open@(42);if h.is_null(){{return 1;}}Disk::close(h);Disk::ready()}}"));
    valid(&f.check(&mut s));
    f.write("main.hue",&format!("{HANDLE_DECL} #[target(Windows)] impl Disk{{unavailable open;unavailable read;unavailable close;fn ready()->i32{{42}}}} fn main()->i32{{Disk::ready()}}"));
    let c=f.check(&mut s);valid(&c);assert!(c.runtime_entry_summary().unwrap().independently_verified());
    for method in ["open","read","close"]{
        let missing=id(&c,&format!("Disk::{method}"));
        assert_eq!(c.summaries[missing].status,VerificationStatus::Unavailable);
        assert!(c.functions[missing].signature.foreign.is_none()&&c.functions[missing].signature.permission_frame.is_none());
        assert!(!c.summaries[missing].assumes_foreign_contracts);
    }
    assert!(native::emit(&c).is_ok());
}

#[test]
fn all_unavailable_registered_adapter_is_lazy_but_ordinary_c_import_stays_eager(){
    let f=Fixture::new("use adapter::Service;fn main()->i32{0}");
    f.write("adapter.hue",r#"use C "sentinel.c"; pub provider Service{fn value()->u32;fn future()->u32;} #[target(MockDisk)] impl Service{unavailable value;unavailable future;}"#);
    f.write("sentinel.c","int sentinel(void){return 42;}\n");
    let mut target=ExternalTarget::new(CAbi::Win64);target.name=Some("MockDisk".into());
    target.capabilities.insert("heap".into());target.modules.insert("adapter".into(),f.0.join("adapter.hue"));
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(target);
    let checked=f.check(&mut s);valid(&checked);
    assert!(native::emit(&checked).unwrap().c_sources.is_empty());
    f.write("main.hue","use adapter::Service;fn main()->i32{if Service::future()==0{0}else{1}}");
    unavailable(&f.check(&mut s),"future");
    f.write("main.hue",r#"use C "sentinel.c";provider P{fn value()->i32;}#[target(Windows)]impl P{unavailable value;}fn main()->i32{0}"#);
    let mut ordinary=Session::default();ordinary.set_source_os(SourceOs::Windows);
    let checked=f.check(&mut ordinary);valid(&checked);
    assert!(native::emit(&checked).unwrap().c_sources.iter().any(|(path,_)|path.ends_with("sentinel.c")));
}

#[test]
fn ape_projection_can_use_available_pure_method_and_rejects_explicitly_missing_method(){
    let f=Fixture::new("");
    let mut s=Session::default();
    for (os,available,missing) in [(SourceOs::Windows,"value","future"),(SourceOs::Linux,"future","value")] {
        s.set_source_os(os);
        f.write("main.hue",&format!("{DECL}{WIN}{LINUX}fn main()->i32{{if Service::{available}()==0{{0}}else{{1}}}}"));
        valid(&s.check_package(&f.graph(PackageKind::Exe,true),Settings::default()));
        f.write("main.hue",&format!("{DECL}{WIN}{LINUX}fn main()->i32{{if Service::{missing}()==0{{0}}else{{1}}}}"));
        unavailable(&s.check_package(&f.graph(PackageKind::Exe,true),Settings::default()),missing);
    }
}

#[test]
#[ignore="requires packaged Hue native C/Cranelift toolchains"]
fn partial_provider_native_source_free_and_failed_missing_build_preserves_existing_artifact(){
    let source=format!("{DECL}{WIN}{ALIASES}fn hidden()->u32{{later()}} fn main()->i32{{if read()==42{{42}}else{{1}}}}");
    let f=Fixture::new(&source);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for backend in ["c","cranelift"] {
        f.write("main.hue",&source);
        let out=f.0.join(format!("{backend}.exe"));
        let build=||std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--backend",backend,"--release","--out"]).arg(&out).output().unwrap();
        let b=build();assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
        let before=fs::read(&out).unwrap();
        f.write("main.hue",&format!("{DECL}{WIN}{ALIASES}fn main()->i32{{if later()==17{{17}}else{{1}}}}"));
        let b=build();assert!(!b.status.success(),"unexpected unavailable build");
        assert_eq!(fs::read(&out).unwrap(),before);
    }
    fs::remove_file(f.0.join("main.hue")).unwrap();
    for backend in ["c","cranelift"]{
        assert_eq!(std::process::Command::new(f.0.join(format!("{backend}.exe"))).status().unwrap().code(),Some(42));
    }
}


#[test]
#[ignore="requires packaged Hue native C/Cranelift toolchains"]
fn partially_available_native_ownership_provider_keeps_original_handle_protocol(){
    let f=Fixture::new(&format!(r#"use C "mock.c";{HANDLE_DECL}
#[target(Hosted)]
impl Disk {{
    use self::raw_open as open;
    unavailable read;
    use self::raw_close as close;
    fn ready()->i32{{42}}
}}
@fn main()->i32{{
    let h=Disk::open@(42);
    if h.is_null(){{return 1;}}
    Disk::close(h);
    Disk::ready()
}}"#));
    f.write("mock.c",r#"#include <stdint.h>
#include <stdlib.h>
void *raw_open(int32_t value){int32_t *p=malloc(sizeof(*p));if(p)*p=value;return p;}
int32_t raw_read(void *p){return *(int32_t *)p;}
void raw_close(void *p){free(p);}
"#);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for backend in ["c","cranelift"] {
        let out=f.0.join(format!("{backend}.exe"));
        let b=std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--backend",backend,"--release","--out"]).arg(&out).output().unwrap();
        assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
        assert_eq!(std::process::Command::new(&out).status().unwrap().code(),Some(42));
    }
}
