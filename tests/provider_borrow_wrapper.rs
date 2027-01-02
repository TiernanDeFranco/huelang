use hue::{Session,Settings,VerificationStatus,native,target::SourceOs,resolve::{PackageGraph,PackageKind,SourcePackage,TargetKind}};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};

const DECL:&str=r#"
provider Disk{
    @fn open(value:i32)->^mut () effects:[Acquire(Disk::close)];
    @fn read(file:^mut (),out:&mut [u8],status:&mut i32)->usize
        ens:[result<=out.len()] effects:[BorrowHandle(file,Disk::close),Write(out),Write(status)];
    fn close(file:^mut ()) effects:[Release(file)];
}
"#;
const NATIVE:&str=r#"
use C "mock.c";
trusted ffi @fn raw_open(value:i32)->^mut () effects:[Acquire(raw_close)];
trusted ffi @fn raw_read(file:^mut (),out:&mut [u8],status:&mut i32)->usize
    ens:[result<=out.len()] effects:[BorrowHandle(file,raw_close),Write(out),Write(status)];
trusted ffi fn raw_close(file:^mut ()) effects:[Release(file)];
trusted ffi @fn other_open(value:i32)->^mut () effects:[Acquire(other_close)];
trusted ffi @fn other_read(file:^mut (),out:&mut [u8],status:&mut i32)->usize
    ens:[result<=out.len()] effects:[BorrowHandle(file,other_close),Write(out),Write(status)];
trusted ffi fn other_close(file:^mut ()) effects:[Release(file)];
"#;
const C:&str=r#"
#include <stdint.h>
#include <stdlib.h>
void *raw_open(int32_t v){int32_t *p=malloc(sizeof(*p));if(p)*p=v;return p;}
uint64_t raw_read(void *file,uint8_t *out,uint64_t cap,int32_t *status){
    *status=0;if(!cap)return 0;out[0]=(uint8_t)*(const int32_t*)file;return 1;
}
void raw_close(void *file){free(file);}
void *other_open(int32_t v){return raw_open(v);}
uint64_t other_read(void *file,uint8_t *out,uint64_t cap,int32_t *status){return raw_read(file,out,cap,status);}
void other_close(void *file){free(file);}
"#;
const FULL:&str=r#"
#[target(Windows)] impl Disk{use self::raw_open as open;use self::raw_read as read;use self::raw_close as close;}
"#;
const PARTIAL:&str=r#"
#[target(Linux)] impl Disk{use self::raw_open as open;unavailable read;use self::raw_close as close;}
"#;
const MISSING:&str=r#"
#[target(Windows)] impl Disk{unavailable open;unavailable read;unavailable close;}
"#;
const WRAPPERS:&str=r#"
// Signature-only dependency: the body does not call the closer or any native method.
fn observe(file:^mut ())->i32 effects:[BorrowHandle(file,Disk::close)] {42}
@fn copy(file:^mut (),out:&mut [u8])->usize
    ens:[result<=out.len()]
    effects:[BorrowHandle(file,Disk::close),Write(out)]
{ let mut status:i32=0; Disk::read@(file,out,&mut status) }
"#;
const EXERCISE:&str=r#"
@fn main()->i32{
    let h=Disk::open@(42);if h.is_null(){return 1;}
    let observed=observe(h);
    let mut out:[u8;1]=[0];
    let n=copy@(h,&mut out);
    #[assert(n<=out.len())];
    Disk::close(h);
    if observed==42&&n==1&&out[0]==42{42}else{2}
}
"#;
struct Fixture(PathBuf);
impl Fixture{
    fn new(source:&str)->Self{
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let f=Self(std::env::temp_dir().join(format!("hue-provider-borrow-wrapper-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
        fs::create_dir(&f.0).unwrap();f.write("main.hue",source);f.write("mock.c",C);f
    }
    fn write(&self,name:&str,source:&str){fs::write(self.0.join(name),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
    fn lib(&self)->PackageGraph{
        PackageGraph{name:"wrapper".into(),root:SourcePackage{entry:self.0.join("main.hue"),source_root:self.0.clone(),kind:PackageKind::Lib,dependencies:Default::default()},dependencies:Default::default(),target:Some(TargetKind::Hosted),firmware:None,ape:false,forbid_heap:false, asset_limits: Default::default(),native_interfaces:Default::default(),package_dirs:[self.0.clone()].into()}
    }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn id(c:&hue::Check,path:&str)->usize{c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
fn missing(c:&hue::Check,method:&str){
    let message=format!("Disk::{method}'");
    let d=c.diagnostics.iter().find(|d|d.code=="HUE-R017"&&d.message.contains(&message)).unwrap_or_else(||panic!("{:#?}",c.diagnostics));
    assert!(d.related.iter().any(|r|r.message.contains("calls or references")),"{d:#?}");
    assert!(native::emit(c).is_err());
}

#[test]
fn unused_missing_closer_wrapper_has_no_permission_or_proof_and_signature_only_call_fails(){
    let f=Fixture::new(&format!("{DECL}{MISSING}{WRAPPERS}fn main()->i32{{42}}"));
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    let c=f.check(&mut s);valid(&c);
    for name in ["observe","copy"]{
        let i=id(&c,name);
        assert_eq!(c.summaries[i].status,VerificationStatus::Unavailable);
        assert!(c.functions[i].signature.permission_frame.is_none());
        assert!(c.functions[i].signature.foreign.is_none());
        assert!(c.inferred_contracts[i].is_none());
        assert!(!c.summaries[i].independently_verified()&&!c.summaries[i].assumes_foreign_contracts);
    }
    assert!(c.runtime_entry_summary().unwrap().independently_verified());
    assert!(native::emit(&c).unwrap().c_sources.is_empty());
    // A wholly absent provider (not just an explicit unavailable member)
    // has the same non-authority dependency and dormant behavior.
    f.write("main.hue",&format!("{DECL}{WRAPPERS}fn main()->i32{{42}}"));
    let c=f.check(&mut s);valid(&c);
    assert_eq!(c.summaries[id(&c,"observe")].status,VerificationStatus::Unavailable);
    assert!(c.functions[id(&c,"observe")].signature.permission_frame.is_none());
    f.write("main.hue",&format!("{DECL}{WRAPPERS}fn main()->i32{{let mut x:()=();observe(^mut x)}}"));
    let c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("provider 'Disk' has no implementation")),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_err());
    for source in [
        "fn main()->i32{let mut x:()=();observe(^mut x)}",
        "fn get()->i32{let mut x:()=();observe(^mut x)} fn main()->i32{get()}",
        "fn main()->i32{let mut x:()=();let cb:fn(^mut ())->i32=observe;cb(^mut x)}",
        "ffi export fn expose()->i32{let mut x:()=();observe(^mut x)} fn main()->i32{0}",
        "trait Measure{fn value(&self)->i32;}struct Item{value:i32}impl Measure for Item{fn value(&self)->i32{let mut x:()=();observe(^mut x)}}fn run(item:&Measure)->i32{item.value()}fn main()->i32{let x=Item{value:0};let i:&Measure=&x;run(i)}",
    ]{
        f.write("main.hue",&format!("{DECL}{MISSING}{WRAPPERS}{source}"));
        missing(&f.check(&mut s),"close");
    }
    f.write("main.hue",&format!("{DECL}{MISSING}{WRAPPERS}fn main()->i32{{if false{{let mut x:()=();let _n=observe(^mut x);}}42}}"));
    valid(&f.check(&mut s));
    f.write("main.hue",&format!("{DECL}{MISSING}{WRAPPERS}fn main()->i32{{let mut x:()=();observe(^mut x)}}"));
    let mut c=f.check(&mut s);missing(&c,"close");
    c.diagnostics.clear();assert!(native::emit(&c).is_err());
    f.write("main.hue",&format!("{DECL}{MISSING}pub fn observe(file:^mut ())->i32 effects:[BorrowHandle(file,Disk::close)]{{42}}"));
    missing(&s.check_package(&f.lib(),Settings::default()),"close");
}

#[test]
fn missing_closer_ctfe_is_rejected_before_raw_pointer_arguments_are_evaluated(){
    let f=Fixture::new(&format!("{DECL}{MISSING}{WRAPPERS}fn main()->i32{{let mut x:()=();let n=#observe(^mut x);n}}"));
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    let c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-C003"&&d.message.contains("Disk::close")&&d.related.iter().any(|r|r.message.contains("unavailable BorrowHandle closer"))),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_err());
}

#[test]
fn missing_effect_dependency_preserves_shape_and_rejects_foreign_forgery(){
    let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    for source in [
        format!("{DECL}{MISSING}trusted ffi fn invalid(f:^mut ()) effects:[BorrowHandle(f,Disk::close)];fn main(){{}}"),
        format!("{DECL}{MISSING}fn invalid(f:^mut ()) effects:[Acquire(Disk::close)]{{}}fn main(){{}}"),
        format!("{DECL}{MISSING}fn invalid(f:^mut ()) effects:[BorrowHandle(f,Disk::read)]{{}}fn main(){{}}"),
        format!("{DECL}{MISSING}fn invalid(mut f:^mut ()) effects:[BorrowHandle(f,Disk::close)]{{}}fn main(){{}}"),
        format!("{DECL}{MISSING}fn invalid(f:^mut (),g:^mut ()) effects:[BorrowHandle(f,Disk::close)]{{}}fn main(){{}}"),
        format!("{DECL}{MISSING}fn invalid(f:^mut ())->^mut () effects:[BorrowHandle(f,Disk::close)]{{f}}fn main(){{}}"),
    ]{
        f.write("main.hue",&source);let c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code.starts_with("HUE-F")||d.code=="HUE-P001"),"{source}\n{:#?}",c.diagnostics);
        assert!(native::emit(&c).is_err());
    }
    // Multiple borrows remain one complete frame. If just one closer is
    // missing, no part of the other valid borrow survives as authority.
    f.write("main.hue",r#"provider Disk{
        fn close(file:^mut ()) effects:[Release(file)];
        fn other(file:^mut ()) effects:[Release(file)];
    }
    trusted ffi fn other_close(file:^mut ()) effects:[Release(file)];
    #[target(Windows)] impl Disk{unavailable close;use self::other_close as other;}
    fn both(a:^mut (),b:^mut ())->i32 effects:[BorrowHandle(a,Disk::close),BorrowHandle(b,Disk::other)]{42}
    fn main()->i32{42}"#);
    let c=f.check(&mut s);valid(&c);let both=id(&c,"both");
    assert!(c.functions[both].signature.permission_frame.is_none());
    assert_eq!(c.summaries[both].status,VerificationStatus::Unavailable);
}

#[test]
fn selected_closer_is_real_and_missing_body_method_or_wrong_family_is_rejected(){
    let f=Fixture::new(&format!("{DECL}{NATIVE}{FULL}{PARTIAL}{WRAPPERS}{EXERCISE}"));
    let mut s=Session::default();s.set_proof_cache_path(f.0.join("proof.cache"));s.set_source_os(SourceOs::Windows);
    let c=f.check(&mut s);valid(&c);
    let close=id(&c,"Disk::close");assert_eq!(close,id(&c,"raw_close"));
    for name in ["observe","copy"]{
        let i=id(&c,name);let frame=c.functions[i].signature.permission_frame.as_ref().unwrap();
        assert_eq!(serde_json::to_value(frame).unwrap()["handle_borrows"][0]["closer"].as_u64(),Some(close as u64));
        assert_eq!(c.summaries[i].status,VerificationStatus::Verified);
    }
    s.set_source_os(SourceOs::Linux);
    let c=f.check(&mut s);missing(&c,"read");
    // The selected closer still has a real frame; the missing read body
    // dependency, not a fake closer, makes the copy wrapper unavailable.
    let copy=id(&c,"copy");
    assert!(c.functions[copy].signature.permission_frame.is_some());
    assert_eq!(c.summaries[copy].status,VerificationStatus::Unavailable);
    s.set_source_os(SourceOs::Windows);valid(&f.check(&mut s));
    // Same target, changed native ownership binding. A warm wrapper frame
    // must follow the newly selected concrete family, not the prior proof.
    let replacement=FULL.replace("raw_","other_");
    f.write("main.hue",&format!("{DECL}{NATIVE}{replacement}{PARTIAL}{WRAPPERS}{EXERCISE}"));
    let c=f.check(&mut s);valid(&c);let changed=id(&c,"Disk::close");
    assert_eq!(changed,id(&c,"other_close"));
    assert_ne!(changed,id(&c,"raw_close"));
    assert_eq!(serde_json::to_value(c.functions[id(&c,"observe")].signature.permission_frame.as_ref().unwrap()).unwrap()["handle_borrows"][0]["closer"].as_u64(),Some(changed as u64));
    f.write("main.hue",&format!("{DECL}{NATIVE}{MISSING}{WRAPPERS}fn main()->i32{{42}}"));
    let c=f.check(&mut s);valid(&c);
    assert!(c.functions[id(&c,"observe")].signature.permission_frame.is_none());
    assert_eq!(c.summaries[id(&c,"observe")].status,VerificationStatus::Unavailable);
    let mut fresh=Session::default();fresh.set_source_os(SourceOs::Windows);fresh.set_proof_cache_path(f.0.join("proof.cache"));
    let c=f.check(&mut fresh);valid(&c);
    assert!(c.functions[id(&c,"observe")].signature.permission_frame.is_none());
    assert_eq!(c.summaries[id(&c,"observe")].status,VerificationStatus::Unavailable);
    for body in [
        "let h=other_open@(42);if h.is_null(){return;}let _n=observe(h);other_close(h);",
        "let h=Disk::open@(42);if h.is_null(){return;}Disk::close(h);let _n=observe(h);",
    ]{
        f.write("main.hue",&format!("{DECL}{NATIVE}{FULL}{WRAPPERS}@fn main(){{{body}}}"));
        let c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F014"),"{:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
    }
}

#[test]
#[ignore="requires packaged Hue C/Cranelift tools"]
fn borrowed_provider_wrappers_execute_source_free_on_both_backends(){
    let f=Fixture::new(&format!("{DECL}{NATIVE}{FULL}{WRAPPERS}{EXERCISE}"));
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for backend in ["c","cranelift"]{
        for release in [false,true]{
            let out=f.0.join(format!("{backend}-{release}.exe"));
            let mut cmd=std::process::Command::new(&cli);
            cmd.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&out);
            if release{cmd.arg("--release");}
            let b=cmd.output().unwrap();assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
        }
    }
    fs::remove_file(f.0.join("main.hue")).unwrap();fs::remove_file(f.0.join("mock.c")).unwrap();
    for backend in ["c","cranelift"]{for release in [false,true]{
        assert_eq!(std::process::Command::new(f.0.join(format!("{backend}-{release}.exe"))).status().unwrap().code(),Some(42));
    }}
}
