use hue::{native,Session,Settings,target::SourceOs};
use std::{env,fs,path::PathBuf,process::Command,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture {
    fn new(source:&str)->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let path=env::temp_dir().join(format!("hue-staged-expression-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();let f=Self(path);f.write(source);f
    }
    fn write(&self,source:&str){fs::write(self.0.join("main.hue"),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const ORDERED:&str=include_str!("fixtures/staged_expression/main.hue");

#[test]
fn selected_tail_uses_expected_type_and_ordinary_runtime_verification(){
    let f=Fixture::new(ORDERED);let checked=f.check(&mut Session::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    // Independent check of actual caller and its selected call graph.
    let main=checked.functions.iter().find(|f|f.signature.name=="main"||f.signature.name.ends_with("::main")).unwrap();
    assert!(main.callees.iter().any(|&i|checked.functions[i].signature.name.ends_with("mark")));
    assert!(main.locals.iter().all(|l|l.name!="<if>")); // no runtime conditional for compile-time branches
}

#[test]
fn selected_imports_and_callee_changes_follow_warm_target_and_proof_cache(){
    let source=r#"
fn accept(n:u8)->u8 ens:[result==n]{n}
fn main()->i32{
    let mut n:u8=0;
    n=accept(#if target_os("windows"){use pkg::win::win_value;win_value()}
        #else #if target_os("linux"){use pkg::linux::linux_value;linux_value()}
        #else{use pkg::absent::value;value()});
    #if target_os("windows"){#[assert(n==17)];}
    #else #if target_os("linux"){#[assert(n==23)];}
    0
}
"#;
    let f=Fixture::new(source);
    fs::write(f.0.join("win.hue"),"pub fn win_value()->u8 ens:[result==17]{17}").unwrap();
    fs::write(f.0.join("linux.hue"),"pub fn linux_value()->u8 ens:[result==23]{23}").unwrap();
    let cache=f.0.join("cache/proofs.json");
    let mut warm=Session::default();warm.set_shared_proof_cache_path(cache.clone());
    for (os,wanted,unwanted) in [(SourceOs::Windows,"win_value","linux_value"),(SourceOs::Linux,"linux_value","win_value"),(SourceOs::Windows,"win_value","linux_value")]{
        warm.set_source_os(os);let c=f.check(&mut warm);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
        let entry=c.functions.iter().find(|f|f.signature.name=="main"||f.signature.name.ends_with("::main")).unwrap();
        let names=entry.callees.iter().map(|&i|c.functions[i].signature.name.as_str()).collect::<Vec<_>>();
        assert!(names.iter().any(|name|name.ends_with(wanted)),"{names:?}");assert!(!names.iter().any(|name|name.ends_with(unwanted)));
        let mut fresh=Session::default();fresh.set_shared_proof_cache_path(cache.clone());fresh.set_source_os(os);
        let other=f.check(&mut fresh);assert!(other.diagnostics.is_empty(),"{:#?}",other.diagnostics);
        assert_eq!(native::emit(&c).unwrap().units,native::emit(&other).unwrap().units);
    }
    warm.set_source_os(SourceOs::Macos);let bad=f.check(&mut warm);assert!(!bad.diagnostics.is_empty());assert!(native::emit(&bad).is_err());
}

#[test]
fn nested_branch_restrictions_and_existing_places_fail_closed(){
    let cases=[
        ("fn main(){let mut n=0;n=#if true{1};}","HUE-T004"),
        ("fn main(){let mut n=0;n=#if true{let a=1;a} #else{2};}","HUE-T013"),
        ("fn main(){let mut n=0;n=#if true{} #else{2};}","HUE-T004"),
        ("fn main(){let mut n=0;n=if true{1}else{2};}","HUE-T013"),
        ("fn main(){let mut n=0;let x=true;n=#if x{1} #else{2};}","HUE-C002"),
        ("fn main(){let mut a=1;let mut b=2;(#if true{a} #else{b})=3;}","HUE-T005"),
        ("fn main(){let mut a=1;let mut b=2;let p=&mut (#if true{a} #else{b});}","HUE-T005"),
        ("fn main(){let mut a=1;let mut b=2;let p=^mut (#if true{a} #else{b});}","HUE-T005"),

        ("struct A{x:i32} fn main(){let mut a=A{x:1};let mut b=A{x:2};(#if true{a} #else{b}).x=3;}","HUE-T005"),
        ("fn main(){let mut a=[1];let mut b=[2];(#if true{a} #else{b})[0]=3;}","HUE-T005"),
        ("fn main(){let a=[1];let b=[2];let p=(#if true{a} #else{b})[0..1];}","HUE-T005"),
        ("fn main(){let a=[1];let b=[2];let n=(#if true{a} #else{b}).len();}","HUE-T005"),
        ("fn main(){#[assert((#if true{true} #else{false})==true)];}","HUE-T012"),
        ("fn accept(x:i32)->i32{x} fn main(){let v=#{accept(#if true{1} #else{2})};}","HUE-T013"),
    ];
    for (source,code) in cases {
        let f=Fixture::new(source);let bad=f.check(&mut Session::default());
        assert!(bad.diagnostics.iter().any(|d|d.code==code),"{source}: {:#?}",bad.diagnostics);
        assert!(native::emit(&bad).is_err());
    }
    // Existing statement-bearing binding/return and statement #if are unchanged.
    let valid=Fixture::new("fn f()->u8 ens:[result==17]{#if true{let x:u8=17;x} #else{9}} fn main(){let n=#if true{let x=2;x} #else{3};#if true{#[assert(n==2)];}let result=f();#[assert(result==17)];}");
    let c=valid.check(&mut Session::default());assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
}

#[test]
fn selected_calls_do_not_bypass_marker_or_affine_owner_checks(){
    for (plain,selected) in [
        ("@fn make()->i32{0} fn main(){let mut n=0;n=make@();}",
         "@fn make()->i32{0} fn main(){let mut n=0;n=#if true{make@()} #else{0};}"),
        ("fn consume(x:@i32){~x;} @fn main(){let r=try_alloc@(3);if r==None{return;}let p=r.inner();consume(p);consume(p);}",
         "fn consume(x:@i32){~x;} @fn main(){let r=try_alloc@(3);if r==None{return;}let p=r.inner();consume(#if true{p} #else{p});consume(p);}"),
        ("fn take<T:Copy>(value:&T)->T{*value} fn main(){let a=1;let n=take(a);}",
         "fn take<T:Copy>(value:&T)->T{*value} fn main(){let a=1;let b=2;let n=take(#if true{a} #else{b});}"),
        ("fn f(x:i32)->i32 req:[x>0]{x} fn main(){let mut n=0;n=f(0);}",
         "fn f(x:i32)->i32 req:[x>0]{x} fn main(){let mut n=0;n=#if true{f(0)} #else{0};}"),
    ] {
        let a=Fixture::new(plain).check(&mut Session::default());let b=Fixture::new(selected).check(&mut Session::default());
        assert!(!a.diagnostics.is_empty(),"{plain}");assert!(!b.diagnostics.is_empty(),"{selected}");
        assert!(a.diagnostics.iter().any(|d|b.diagnostics.iter().any(|x|x.code==d.code)),"plain: {:#?}\nselected: {:#?}",a.diagnostics,b.diagnostics);
        assert!(native::emit(&b).is_err());
    }
}

#[test]
#[ignore="requires packaged Windows Hue or native C/Cranelift toolchain"]
fn native_nested_selection_preserves_exact_call_order_types_and_ownership(){
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let f=Fixture::new(ORDERED);
    for backend in ["c","cranelift"]{for profile in ["dev","release"]{
        let output=f.0.join(format!("{backend}-{profile}.exe"));
        let mut command=Command::new(&cli);command.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&output);
        if profile=="release"{command.arg("--release");}
        let run=command.output().unwrap();assert!(run.status.success(),"{backend}/{profile}: {}",String::from_utf8_lossy(&run.stderr));
        assert_eq!(Command::new(output).status().unwrap().code(),Some(0),"{backend}/{profile}");
    }}
}
