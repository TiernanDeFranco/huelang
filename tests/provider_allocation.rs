use hue::{Session,Settings,native,ffi::CAbi,resolve::TargetKind,syntax::AllocationEffect,
    target::{ExternalTarget,SourceOs}};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};

const DECL:&str="provider Storage { @fn read(out:&mut [u8])->usize ens:[result<=out.len()]; }";
const FREE:&str=r#"#[target(Freestanding)] impl Storage {
    fn read(out:&mut [u8])->usize {
        if out.len()==0{return 0;}
        out[0]=42;1
    }
}"#;
const HOST:&str=r#"#[target(Hosted)] impl Storage {
    @fn read(out:&mut [u8])->usize {
        let p=try_alloc@(42);
        if p==None || out.len()==0{return 0;}
        out[0]=42;1
    }
}"#;
const CALL:&str=r#"@fn main()->i32 {
    let mut data:[u8;1]=[0];
    let n=Storage::read@(&mut data);
    #[assert(n<=data.len())];
    if n==1 && data[0]==42 {42} else {1}
}"#;

struct Fixture(PathBuf);
impl Fixture {
    fn new(source:&str)->Self{
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let f=Self(std::env::temp_dir().join(format!("hue-provider-allocation-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
        fs::create_dir(&f.0).unwrap();f.write("main.hue",source);f
    }
    fn write(&self,name:&str,source:&str){fs::write(self.0.join(name),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
    fn session(&self,environment:TargetKind)->Session{
        let mut s=Session::default();s.set_source_os(SourceOs::Other);
        s.set_external_target(profile(environment));s
    }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn profile(env:TargetKind)->ExternalTarget{
    let mut t=ExternalTarget::new(CAbi::Sysv64);t.name=Some("MockBoard".into());t.environment=env;t
}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
fn rejected(c:&hue::Check,code:&str){
    assert!(c.diagnostics.iter().any(|d|d.code==code),"{:#?}",c.diagnostics);
}
fn free(c:&hue::Check){
    valid(c);
    let provider=c.functions.iter().find(|f|f.signature.name.contains("provider(")).unwrap();
    assert_eq!(provider.signature.allocation,AllocationEffect::MayAllocate);
    assert_eq!(provider.signature.body_allocation,AllocationEffect::Free);
    let summary=c.runtime_entry_summary().unwrap();
    assert!(summary.independently_verified()&&!summary.effects.may_allocate&&!summary.effects.may_resize&&!summary.effects.may_deallocate);
    let native=native::emit_c_external_freestanding(c,native::Optimizations::default(),"board_main").unwrap();
    let units=native.units.join("\n");
    assert!(!units.contains("malloc(")&&!native.header.contains("malloc("));
    assert!(native.c_sources.is_empty()&&native.foreign_units.is_empty());
}

#[test]
fn portable_declared_marker_refines_actual_direct_allocation_by_target_and_warm_edits(){
    let source=format!("{DECL} {FREE} {HOST} {CALL}");
    let f=Fixture::new(&source);
    let mut s=f.session(TargetKind::Freestanding);
    free(&f.check(&mut s));
    // Same ABI/name/source OS/program, different selected provider.
    s.set_external_target(profile(TargetKind::Hosted));
    rejected(&f.check(&mut s),"HUE-PKG002");
    s.set_external_target(profile(TargetKind::Freestanding));
    free(&f.check(&mut s));
    // Allocating replacement is allowed by the upper bound but fails
    // the actual strict heap audit, even during a warm session.
    f.write("main.hue",&source.replace(FREE,&HOST.replace("Hosted","Freestanding")));
    // The absent freestanding allocator rejects the actual allocation
    // even before the writable provider call can complete verification.
    rejected(&f.check(&mut s),"HUE-M013");
    // Even an allocating-marker implementation with the same free body
    // is not a selected plain-fn refinement; no old fact may survive.
    f.write("main.hue",&source.replace(FREE,&FREE.replace("fn read","@fn read")));
    rejected(&f.check(&mut s),"HUE-PKG002");
    f.write("main.hue",&source);free(&f.check(&mut s));
}

#[test]
fn provider_upper_bound_does_not_change_call_marker_or_ordinary_function_permission(){
    for (source,code) in [
        (format!("{DECL} {FREE} {}",CALL.replace("Storage::read@(","Storage::read(")),"HUE-T018"),
        (format!("{DECL} {FREE} {}",CALL.replace("@fn main","fn main")),"HUE-M018"),
        (format!("{} {} {CALL}",DECL.replace("@fn","fn"),HOST.replace("Hosted","Freestanding")),"HUE-R017"),
        // A provider implementation declared fn still cannot allocate.
        (format!("{DECL} {} {CALL}",FREE.replace("out[0]=42;1","let p=@1;out[0]=42;1"),),"HUE-M018"),
    ] {
        let f=Fixture::new(&source);rejected(&f.check(&mut f.session(TargetKind::Freestanding)),code);
    }
}

#[test]
fn indirect_and_ordinary_allocating_interface_fallback_remain_conservative(){
    // Scalar callback avoids an unrelated restriction on mutable-view
    // function values so this exercises actual indirect allocation policy.
    let f=Fixture::new(r#"
      provider P{@fn value()->i32;}
      #[target(Freestanding)] impl P{fn value()->i32{42}}
      @fn main()->i32{let method:@fn()->i32=P::value;method@()}
    "#);
    let mut s=f.session(TargetKind::Freestanding);let c=f.check(&mut s);
    rejected(&c,"HUE-PKG002");
    assert!(c.runtime_entry_summary().unwrap().effects.may_allocate);
    f.write("main.hue",r#"
      provider P{@fn value(n:u32)->i32;}
      #[target(Freestanding)] impl P{fn value(n:u32)->i32{if n==0{return 0;}P::value@(n-1)}}
      @fn main()->i32{P::value@(1)}
    "#);
    // Recursive verification cannot bootstrap the later completed fact or
    // waive the ordinary implementation body's allocation permission.
    rejected(&f.check(&mut s),"HUE-M018");
    f.write("main.hue",&format!(r#"{DECL} {FREE}
      @fn generic<T:Copy>(value:T)->T {{
          let mut data:[u8;1]=[0];let n=Storage::read@(&mut data);value
      }}
      @fn main()->i32{{generic@(42)}}
    "#));
    let c=f.check(&mut s);assert!(!c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    f.write("main.hue",&format!(r#"{DECL} {FREE}
      @fn helper()->i32{{let mut data:[u8;1]=[0];let n=Storage::read@(&mut data);0}}
      @fn main()->i32{{helper@()}}
    "#));
    rejected(&f.check(&mut s),"HUE-PKG002");
}

#[test]
fn conditional_native_trust_does_not_publish_the_free_provider_fact(){
    let f=Fixture::new(r#"
        trusted ffi fn native_value()->i32 effects:[];
        provider P { @fn value()->i32; }
        #[target(Hosted)] impl P { fn value()->i32 {native_value()} }
        @fn main()->i32 {P::value@()}
    "#);
    let mut s=Session::default();s.set_source_os(SourceOs::Other);
    let c=f.check(&mut s);
    valid(&c);let summary=c.runtime_entry_summary().unwrap();
    assert!(summary.assumes_foreign_contracts && summary.effects.may_allocate);
    s.set_external_target(profile(TargetKind::Hosted));
    rejected(&f.check(&mut s),"HUE-PKG002");
}

#[test]
fn persistent_proofs_keep_provider_body_refinement_separate_from_target_and_edits(){
    let source=format!("{DECL} {FREE} {HOST} {CALL}");
    let f=Fixture::new(&source);let path=f.0.join("proof-cache");
    let check=|environment|{
        let mut s=f.session(environment);s.set_proof_cache_path(path.clone());f.check(&mut s)
    };
    let a=check(TargetKind::Freestanding);free(&a);
    let b=check(TargetKind::Freestanding);free(&b);
    assert!(b.persistent_cache.as_ref().is_some_and(|p|p.hits>0),"{:?}",b.persistent_cache);
    rejected(&check(TargetKind::Hosted),"HUE-PKG002");
    f.write("main.hue",&source.replace(FREE,&HOST.replace("Hosted","Freestanding")));
    rejected(&check(TargetKind::Freestanding),"HUE-M013");
    f.write("main.hue",&source.replace(FREE,&FREE.replace("fn read","@fn read")));
    rejected(&check(TargetKind::Freestanding),"HUE-PKG002");
    f.write("main.hue",&source);free(&check(TargetKind::Freestanding));
}

#[test]
#[ignore="requires packaged Hue C and Cranelift native toolchains"]
fn same_declared_call_marker_actual_free_selected_provider_builds_and_runs_both_backends(){
    let source=format!("{DECL} {} {CALL}",FREE.replace("Freestanding","Hosted"));
    let f=Fixture::new(&source);
    f.write("hue.toml","name=\"provider_alloc\"\n[build]\nheap=\"forbid\"\n");
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from)
        .unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for backend in ["c","cranelift"] {
        let out=f.0.join(format!("{backend}{}",std::env::consts::EXE_SUFFIX));
        let b=std::process::Command::new(&cli).current_dir(&f.0).args(["build",".","--backend",backend,"--release","--json","--out"]).arg(&out).output().unwrap();
        assert!(b.status.success(),"{b:?}");
        assert_eq!(std::process::Command::new(&out).status().unwrap().code(),Some(42));
    }
}
