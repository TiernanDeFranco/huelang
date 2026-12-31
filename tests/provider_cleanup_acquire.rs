use hue::{Session,Settings,native,VerificationStatus,ffi::CAbi,target::{ExternalTarget,SourceOs}};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};

const DECL:&str=r#"
use std::ffi::CStr;
pub provider Resource {
    @fn open(path:&CStr,capacity:usize,status:&mut i32)->^mut ()
        effects:[Read(path),Write(status),Dealloc,Acquire(Resource::close)];
    fn value(handle:^mut ())->u64 effects:[BorrowHandle(handle,Resource::close)];
    fn close(handle:^mut ()) effects:[Release(handle)];
}
"#;
const ADAPTER:&str=r#"
use std::ffi::CStr;
use C "mock.c";
pub trusted ffi @fn open(path:&CStr,capacity:usize,status:&mut i32)->^mut ()
    symbol:"mock_open" effects:[Read(path),Write(status),Dealloc,Acquire(close)];
pub trusted ffi fn value(handle:^mut ())->u64 symbol:"mock_value" effects:[BorrowHandle(handle,close)];
pub trusted ffi fn close(handle:^mut ()) symbol:"mock_close" effects:[Release(handle)];
"#;
const WIN:&str=r#"#[target(Windows)] impl Resource {use native_a::open as open;use native_a::value as value;use native_a::close as close;}"#;
const LINUX:&str=r#"#[target(Linux)] impl Resource {use native_b::open as open;use native_b::value as value;use native_b::close as close;}"#;
const MISSING:&str=r#"#[target(Windows)] impl Resource {unavailable open; unavailable value; unavailable close;}"#;
const APP:&str=r#"
@fn exercise(path:&CStr)->i32 {
    let mut status:i32=0;
    let h=Resource::open@(path,42,&mut status);
    if h.is_null(){return status;}
    let alias=h;let n=Resource::value(alias);Resource::close(h);
    if n==42&&status==0{42}else{1}
}
@fn main()->i32{
    if exercise@(CStr::literal("bad"))!=7{return 1;}
    if exercise@(CStr::literal("good"))!=42{return 2;}
    if exercise@(CStr::literal("good"))!=42{return 3;}
    42
}
"#;
// Real synchronous native resource-acquisition witness for the compiler gate,
// not an asynchronous service. It allocates before deterministic failure,
// then frees the intermediate allocation. A live count detects missed cleanup
// on either null or successful-acquire/close paths in the following calls.
const C:&str=r#"
#include <stdint.h>
#include <stdlib.h>
static unsigned live=0;
void *mock_open(const char *name,uint64_t capacity,int32_t *status){
    if(live!=0){*status=9;return NULL;}
    uint64_t *p=malloc(sizeof(*p));
    if(!p){*status=8;return NULL;}
    ++live;
    if(name[0]!='g'){free(p);--live;*status=7;return NULL;}
    *p=capacity;*status=0;return p;
}
uint64_t mock_value(void *handle){return *(const uint64_t*)handle;}
void mock_close(void *handle){if(live!=1)abort();free(handle);--live;}
"#;
struct Fixture(PathBuf);
impl Fixture {
    fn new(source:&str)->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let f=Self(std::env::temp_dir().join(format!("hue-cleanup-acquire-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
        fs::create_dir(&f.0).unwrap();f.write("main.hue",source);
        for label in ["a","b"] {
            f.write(&format!("native_{label}.hue"),&ADAPTER.replace("mock_",&format!("mock_{label}_")).replace("mock.c",&format!("mock_{label}.c")));
            f.write(&format!("mock_{label}.c"),&C.replace("mock_",&format!("mock_{label}_")));
        }f
    }
    fn write(&self,name:&str,source:&str){fs::write(self.0.join(name),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn id(c:&hue::Check,path:&str)->usize{c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
fn denied(c:&hue::Check,codes:&[&str]){
    assert!(c.diagnostics.iter().any(|d|codes.contains(&d.code.as_str())),"{codes:?}: {:#?}",c.diagnostics);
    assert!(native::emit(c).is_err());
}
fn binding(c:&hue::Check,module:&str){
    valid(c);assert!(c.assumes_foreign_contracts());
    for name in ["open","value","close"] {
        let i=id(c,&format!("Resource::{name}"));assert_eq!(i,id(c,&format!("{module}::{name}")));
        assert!(c.functions[i].signature.foreign.is_some());
    }
    let open=id(c,"Resource::open");let close=id(c,"Resource::close");
    let a=serde_json::to_value(c.functions[open].signature.permission_frame.as_ref().unwrap()).unwrap();
    assert_eq!(a["allocates"],true);assert_eq!(a["deallocates"],true);
    assert_eq!(a["reads"][0]["parameter"],0);assert_eq!(a["writes"][0]["parameter"],2);
    assert_eq!(a["reads"].as_array().unwrap().len(),1);assert_eq!(a["writes"].as_array().unwrap().len(),1);
    assert!(a["started_callbacks"].is_null()||a["started_callbacks"]==serde_json::json!([]));
    assert_eq!(a["callbacks"],serde_json::json!([]));
    let v=serde_json::to_value(c.functions[id(c,"Resource::value")].signature.permission_frame.as_ref().unwrap()).unwrap();
    assert_eq!(v["handle_borrows"][0]["closer"].as_u64(),Some(close as u64));
}

#[test]
fn cleanup_acquisition_preserves_original_native_frame_and_concrete_release_across_warm_targets(){
    let f=Fixture::new(&format!("{DECL}{WIN}{LINUX}{APP}"));let mut s=Session::default();
    s.set_proof_cache_path(f.0.join("proof.cache"));
    for (os,module,yes,no) in [(SourceOs::Windows,"native_a","mock_a.c","mock_b.c"),(SourceOs::Linux,"native_b","mock_b.c","mock_a.c"),(SourceOs::Windows,"native_a","mock_a.c","mock_b.c")] {
        s.set_source_os(os);let c=f.check(&mut s);binding(&c,module);
        let n=native::emit(&c).unwrap();assert!(n.c_sources.iter().any(|(p,_)|p.ends_with(yes)));assert!(!n.c_sources.iter().any(|(p,_)|p.ends_with(no)));
    }
    f.write("main.hue",&format!("{DECL}{MISSING}fn main()->i32{{42}}"));let c=f.check(&mut s);valid(&c);
    let open=id(&c,"Resource::open");assert_eq!(c.summaries[open].status,VerificationStatus::Unavailable);
    assert!(c.functions[open].signature.permission_frame.is_none()&&c.functions[open].signature.foreign.is_none());assert!(!c.summaries[open].independently_verified());
    assert!(native::emit(&c).unwrap().c_sources.is_empty());
    f.write("main.hue",&format!("{DECL}{MISSING}{APP}"));let mut c=f.check(&mut s);denied(&c,&["HUE-R017"]);c.diagnostics.clear();assert!(native::emit(&c).is_err());
}

#[test]
fn cleanup_acquisition_is_narrow_even_without_a_selected_implementation(){
    let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Other);
    for bad in [
        DECL.replace("@fn open","fn open"),
        DECL.replace("Write(status),Dealloc","Dealloc"),
        DECL.replace("Read(path),Write(status)","Write(status),Write(status)"),
        DECL.replace("Read(path),Write(status)","Read(path),Read(path),Write(status)"),
        DECL.replace("Dealloc,Acquire(Resource::close)","Dealloc"),
        DECL.replace("Acquire(Resource::close)","Acquire(Other::close)"),
        DECL.replace("Read(path),Write(status)","Read(status),Write(status)"),
        DECL.replace("path:&CStr","path:^CStr"),
        DECL.replace("status:&mut i32","status:&i32"),
        DECL.replace("capacity:usize","capacity:&u64"),
        DECL.replace("capacity:usize","capacity:fn(u64)->u64"),
        DECL.replace("capacity:usize","capacity:^mut ()"),
        DECL.replace("capacity:usize","mut capacity:u64"),
        DECL.replace("Read(path),Write(status)","Start(capacity),Write(status)"),
        DECL.replace("Read(path),Write(status)","Read(path),Write(status),BorrowHandle(capacity,Resource::close)"),
        DECL.replace("fn value(handle:^mut ())->u64 effects:[BorrowHandle(handle,Resource::close)]","fn value(handle:^mut ())->u64 effects:[BorrowHandle(handle,Resource::close),Dealloc]"),
    ] {
        f.write("main.hue",&format!("{bad}fn main(){{}}"));denied(&f.check(&mut s),&["HUE-R017","HUE-F013","HUE-F011","HUE-F022","HUE-T041","HUE-S001"]);
    }
    // A cleanup-on-acquire family must not stand in for a scalar Start
    // family, even though both declarations include Dealloc + Acquire.
    f.write("main.hue",&format!("{}fn main(){{}}",DECL.replace(
        "fn value(handle:^mut ())->u64 effects:[BorrowHandle(handle,Resource::close)]",
        "fn value(handle:^mut ())->u64 effects:[BorrowHandle(handle,Resource::close),Dealloc]")));
    let c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F013"&&d.message.contains("exact typed Release slot of a valid Start")),"{:#?}",c.diagnostics);
    // The valid acquisition is not hardcoded to CStr or i32 status.
    let generalized=r#"
provider BufferOwner {
    @fn open(input:&[u8],size:u64,output:&mut [u8])->^mut ()
        req:[Disjoint(input,input.len(),output,output.len())]
        effects:[Read(input),Write(output),Dealloc,Acquire(BufferOwner::close)];
    fn close(owner:^mut ()) effects:[Release(owner)];
}
fn main(){}
"#;
    f.write("main.hue",generalized);valid(&f.check(&mut s));
}

#[test]
fn native_exact_cleanup_frame_and_existing_resource_lifetimes_remain_enforced(){
    let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    for bad in [
        ADAPTER.replace("Write(status),Dealloc","Write(status)"),
        ADAPTER.replace("Read(path),Write(status)","Write(status)"),
        ADAPTER.replace("Read(path),Write(status)","Read(path),Read(status),Write(status)"),
        format!("{} pub trusted ffi fn other_close(handle:^mut ()) effects:[Release(handle)];",ADAPTER.replace("Acquire(close)","Acquire(other_close)")),
    ] {
        f.write("native_a.hue",&bad.replace("mock_","mock_a_").replace("mock.c","mock_a.c"));
        f.write("main.hue",&format!("{DECL}{WIN}fn main(){{}}"));denied(&f.check(&mut s),&["HUE-R017","HUE-F013","HUE-F011"]);
    }
    f.write("native_a.hue",&ADAPTER.replace("mock_","mock_a_").replace("mock.c","mock_a.c"));
    for bad in [
        WIN.replace("use native_a::close as close;","unavailable close;"),
        WIN.replace("use native_a::close as close;","use native_b::close as close;"),
        WIN.replace("use native_a::open as open;","@fn open(path:&CStr,capacity:usize,status:&mut i32)->^mut (){native_a::open@(path,capacity,status)}"),
    ]{
        f.write("main.hue",&format!("{DECL}{bad}fn main(){{}}"));denied(&f.check(&mut s),&["HUE-R017","HUE-F013"]);
    }
    let open=r#"let mut status:i32=0;let h=Resource::open@(CStr::literal("good"),42,&mut status);"#;
    let guard="if h.is_null(){return;}";
    for (body,code) in [
        (format!("{open}Resource::value(h);"),"HUE-F014"),
        (format!("{open}{guard}Resource::close(h);Resource::close(h);"),"HUE-F014"),
        (format!("{open}{guard}let alias=h;Resource::close(h);Resource::value(alias);"),"HUE-F014"),
        (format!("{open}{guard}native_b::close(h);"),"HUE-F014"),
        (format!("{open}{guard}"),"HUE-F015"),
    ] {
        f.write("main.hue",&format!("{DECL}{WIN}@fn main(){{{body}}}"));denied(&f.check(&mut s),&[code]);
    }
}

#[test]
fn cleanup_acquisition_retains_explicit_disjoint_requirements(){
    let interface=r#"
provider BufferOwner {
    @fn open(input:&[u8],size:u64,output:&mut [u8])->^mut ()
        req:[Disjoint(input,input.len(),output,output.len())]
        effects:[Read(input),Write(output),Dealloc,Acquire(BufferOwner::close)];
    fn close(owner:^mut ()) effects:[Release(owner)];
}
trusted ffi @fn raw_open(input:&[u8],size:u64,output:&mut [u8])->^mut ()
    req:[Disjoint(input,input.len(),output,output.len())]
    effects:[Read(input),Write(output),Dealloc,Acquire(raw_close)];
trusted ffi fn raw_close(owner:^mut ()) effects:[Release(owner)];
#[target(Windows)] impl BufferOwner {use self::raw_open as open;use self::raw_close as close;}
"#;
    let f=Fixture::new(&format!("{interface}@fn main(){{let a:[u8;1]=[0];let mut b:[u8;1]=[0];let h=BufferOwner::open@(&a,1,&mut b);if !h.is_null(){{BufferOwner::close(h);}}}}"));
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);valid(&f.check(&mut s));
    f.write("main.hue",&format!("{interface}@fn main(){{let mut b:[u8;1]=[0];let h=BufferOwner::open@(&b,1,&mut b);if !h.is_null(){{BufferOwner::close(h);}}}}"));
    let c=f.check(&mut s);assert!(!c.diagnostics.is_empty(),"{:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
}

#[cfg(windows)]
#[test]
#[ignore="requires packaged Hue C and Cranelift native toolchains"]
fn actual_cleanup_on_acquire_and_release_runs_source_free_both_backends(){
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

#[test]
fn registered_cleanup_adapter_is_lazy_and_does_not_grant_authority_to_absent_target(){
    let f=Fixture::new("use interface::Resource;fn main()->i32{42}");f.write("interface.hue",DECL);
    f.write("adapter.hue",&format!("use interface::Resource;{ADAPTER}#[target(MockCleanup)] impl Resource{{use self::open as open;use self::value as value;use self::close as close;}}"));
    f.write("mock.c",C);
    let mut t=ExternalTarget::new(CAbi::Win64);t.name=Some("MockCleanup".into());t.capabilities.insert("heap".into());
    t.modules.insert("interface".into(),f.0.join("interface.hue"));t.modules.insert("adapter".into(),f.0.join("adapter.hue"));
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(t.clone());
    let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
    f.write("main.hue",&format!("use interface::Resource;use std::ffi::CStr;{APP}"));
    let c=f.check(&mut s);valid(&c);assert_eq!(native::emit(&c).unwrap().c_sources.len(),1);
    t.name=Some("OtherCleanup".into());s.set_external_target(t);denied(&f.check(&mut s),&["HUE-R017"]);
}
