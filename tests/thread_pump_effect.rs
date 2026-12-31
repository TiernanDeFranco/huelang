use hue::{Session,Settings,native,resolve::{PackageGraph,PackageKind,SourcePackage,TargetKind},syntax::AllocationEffect};
use std::{fs,path::PathBuf,process::Command,sync::atomic::{AtomicUsize,Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new(source:&str)->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let path=std::env::temp_dir().join(format!("hue-pump-dealloc-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("main.hue"),source).unwrap();
        Self(path)
    }
    fn check(&self)->hue::Check {Session::one_shot().check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

const ORDINARY:&str="use std::thread::Thread; fn main()->i32{Thread::pump(1);0}";

#[test]
fn ordinary_pump_has_a_real_deallocation_effect_but_no_allocation(){
    let f=Fixture::new(ORDINARY);
    let c=f.check();assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    let raw=c.functions.iter().find(|f|f.signature.name.ends_with("hue_std_thread_pump")).unwrap();
    let frame=serde_json::to_value(raw.signature.permission_frame.as_ref().unwrap()).unwrap();
    assert_eq!(frame["deallocates"],true);
    assert_eq!(frame["allocates"],false);
    let dispatch=c.project.lookup_function(0,&["std".into(),"thread".into(),"ThreadRegistry".into(),"dispatch".into()]).unwrap();
    let pump=c.project.lookup_function(0,&["std".into(),"thread".into(),"ThreadRegistry".into(),"pump".into()]).unwrap();
    assert_eq!(raw.id,pump);
    assert_eq!(frame["queue_drain"].as_u64(),Some(dispatch as u64));
    let wrapper=c.functions.iter().find(|f|f.signature.name.ends_with("::pump")).unwrap();
    for summary in [&c.summaries[wrapper.id],&c.summaries[c.functions.iter().find(|f|f.signature.name=="main").unwrap().id]]{
        assert_eq!(summary.allocation,AllocationEffect::Free);
        assert!(summary.effects.may_deallocate&&!summary.effects.may_allocate&&!summary.effects.may_resize);
    }
    assert!(native::emit(&c).is_ok());
    let graph=PackageGraph{name:"pump".into(),root:SourcePackage{entry:f.0.join("main.hue"),source_root:f.0.clone(),kind:PackageKind::Exe,dependencies:Default::default()},dependencies:Default::default(),target:Some(TargetKind::Hosted),firmware:None,ape:false,forbid_heap:true, asset_limits: Default::default(),native_interfaces:Default::default(),package_dirs:[f.0.clone()].into()};
    let denied=Session::one_shot().check_package(&graph,Settings::default());
    assert!(denied.diagnostics.iter().any(|d|d.code=="HUE-PKG002"&&d.message.contains("reachable resize or deallocation")),"{:#?}",denied.diagnostics);
    assert!(native::emit(&denied).is_err());
}

#[test]
fn pump_is_not_admitted_in_timer_or_independent_worker(){
    let timer=Fixture::new(r#"
use std::thread::Thread;
use std::task::sleep;
fn delay()->u64{Thread::pump(1);1}
async fn run(){await sleep(delay());}
fn main(){let mut task=run().schedule();task.poll(0);}
"#).check();
    assert!(timer.diagnostics.iter().any(|d|d.code=="HUE-M097"&&d.message=="Timer expression has heap effects"&&d.known.iter().any(|k|k.contains("Dealloc"))),"{:#?}",timer.diagnostics);
    assert!(native::emit(&timer).is_err());
    let worker=Fixture::new(r#"
use std::thread::{Thread,dispatch};
fn work(n:u64)->u64{Thread::pump(1);n}
fn main(){dispatch(1,work,42);}
"#).check();
    assert!(worker.diagnostics.iter().any(|d|d.code=="HUE-F018"&&d.message.contains("independent isolation proof")),"{:#?}",worker.diagnostics);
    assert!(native::emit(&worker).is_err());
}

const MAIN_QUEUE:&str=r#"
use std::thread::Thread;
struct Small{a:[u64;16]}
struct Big{a:[u64;24]}
@fn main()->i32{
    let main=Thread::main();
    let mut scalar:u64=42;
    let queued=#threaded[Thread::Main,scalar]{scalar};
    scalar=99;
    if queued!=1{return 1;}
    let mut small=Small{a:[7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7]};
    let queued=#threaded[Thread::Main,small]{small.a[15]};
    small.a[15]=99;
    if queued!=1{return 2;}
    let mut big=Big{a:[9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9]};
    let queued=#threaded[Thread::Main,big]{big.a[23]};
    big.a[23]=99;
    if queued!=1{return 3;}
    if Thread::pump(0)!=0{return 4;}
    if Thread::pump(1)!=1||(main.latest()??0)!=42{return 5;}
    if Thread::pump(1)!=1||(main.latest()??0)!=7{return 6;}
    if Thread::pump(4)!=1||(main.latest()??0)!=9{return 7;}
    if Thread::pump(1)!=0{return 8;}
    42
}
"#;

#[test]
fn queued_main_scalar_and_exact_boundary_copies_verify(){
    let c=Fixture::new(MAIN_QUEUE).check();
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    let summary=c.runtime_entry_summary().unwrap();
    assert!(summary.effects.may_allocate&&summary.effects.may_deallocate);
    assert!(native::emit(&c).is_ok());
}

#[cfg(any(all(target_os="macos",target_arch="aarch64"),all(target_arch="x86_64",any(windows,target_os="linux"))))]
#[test]
#[ignore="requires native Hue toolchain"]
fn native_pump_drains_main_scalar_inline_and_heap_copy_without_sources(){
    let compiler=if cfg!(windows){PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Windows Hue CLI"))}else{PathBuf::from(env!("CARGO_BIN_EXE_hue"))};
    let backends:&[&str]=if cfg!(all(target_os="macos",target_arch="aarch64")){&["c"]}else{&["c","cranelift"]};
    let f=Fixture::new(MAIN_QUEUE);
    let runtime=f.0.join("runtime");fs::create_dir(&runtime).unwrap();let mut bins=Vec::new();
    for backend in backends{for release in [false,true]{
        let out=runtime.join(format!("{backend}-{release}{}",std::env::consts::EXE_SUFFIX));
        let mut command=Command::new(&compiler);command.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&out);
        if release{command.arg("--release");}
        let result=command.output().unwrap();assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));
        bins.push((out,backend,release));
    }}
    fs::remove_file(f.0.join("main.hue")).unwrap();
    for (out,backend,release) in bins{
        let status=Command::new(out).current_dir(&runtime).env_remove("HUE_STD_PATH").status().unwrap();
        assert_eq!(status.code(),Some(42),"{backend} release={release}");
    }
}
