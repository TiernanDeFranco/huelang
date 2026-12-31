use hue::{Session,Settings,native};
use std::{fs,path::PathBuf,process::Command,sync::atomic::{AtomicUsize,Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new()->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let path=std::env::temp_dir().join(format!("hue-thread-lifecycle-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();Self(path)
    }
    fn write(&self,name:&str,content:&str){fs::write(self.0.join(name),content).unwrap();}
    fn populate(&self,contextual:bool){
        self.write("main.hue",&entry(contextual));
        self.write("fragment.hue",&fragment(contextual));
    }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const ENTRY:&str=r#"
use std::thread::Thread;
use std::syntax::DeclListSyntax;
struct Context{value:i32}
struct ScriptObject{unused:u8}
struct Payload{n:u64}
macro cadence { ($ctx:expr,$interval:expr,$body:expr) => {{
    let c=$ctx; if (*c).value==$interval {$body;} else {};
}} }
pub trait LifecycleTrait{
    pub fn on_init(self,ctx:&mut Context)->u8;
    pub fn typed(self,ctx:&mut Context)->u8;
}
macro fn Lifecycle(block:DeclListSyntax)->DeclListSyntax {
    BUILDER
}
#[include_source("fragment.hue")]
fn main()->i32{
    let obj=ScriptObject{unused:0};let mut ctx=Context{value:3};
    let main=Thread::main();
    let a=obj.on_init(ARG);
    if a!=1||Thread::pump(1)!=1||(main.latest()??0)!=EXPECTED{return 1;}
    let b=obj.typed(ARG);
    if b!=1||Thread::pump(1)!=1||(main.latest()??0)!=7{return 2;}
    0
}
"#;
fn entry(contextual:bool)->String{
    if contextual{
        ENTRY.replace("BUILDER","std::syntax::trait_methods(std::syntax::contextual_typed_argument(block,2,Context,cadence),LifecycleTrait,\"ScriptObject\")")
            .replace("ARG","&mut ctx").replace("EXPECTED","4")
    }else{
        ENTRY.replace("BUILDER","std::syntax::inherent_methods(block,\"ScriptObject\")")
            .replace("ARG","").replace("EXPECTED","3")
    }
}
const FRAGMENT:&str=r#"
#Lifecycle[{
    fn on_init()->u8{
        let mut n:u64=10;
        CADENCE
        let queued=#threaded[Thread::Main,n]{n%7};
        queued
    }
    fn typed()->u8{
        let mut payload=Payload{n:7};
        let queued=#threaded[Thread::Main,payload]{payload.n};
        payload.n=99;
        queued
    }
}]
"#;
fn fragment(contextual:bool)->String{
    FRAGMENT.replace("CADENCE",if contextual{"#cadence[3,{n=11;}];"}else{""})
}

#[test]
fn nested_lifecycle_threads_are_module_companions_not_methods(){
    for contextual in [false,true]{
        let f=Fixture::new();f.populate(contextual);
        let entry=f.0.join("main.hue");
        let mut s=Session::default();
        let check=s.check(&entry,Settings::default());
        assert!(check.diagnostics.is_empty(),"contextual={contextual}: {:#?}",check.diagnostics);
        assert!(native::emit(&check).is_ok());
        let names=check.project.functions.iter().map(|e|e.function.name.as_str()).collect::<Vec<_>>();
        // One scalar worker, one typed worker, one typed erased bridge.
        assert_eq!(names.iter().filter(|n|n.starts_with("$threaded_")).count(),3,"{names:?}");
        let implicit=fragment(contextual).replace("#threaded[Thread::Main,n]","#threaded[Thread::Main]");
        f.write("fragment.hue",&implicit);
        let check=s.check(&entry,Settings::default());
        let cold=Session::one_shot().check(&entry,Settings::default());
        assert_eq!(check.diagnostics,cold.diagnostics);
        assert!(check.diagnostics.iter().any(|d|d.code=="HUE-T002"),"{:#?}",check.diagnostics);
        assert!(native::emit(&check).is_err());
        f.write("fragment.hue", &fragment(contextual).replace("#Lifecycle[{","#Lifecycle[{trusted ffi fn forged()->u8 symbol:\"hue_std_thread_dispatch_copy\" effects: [];"));
        let check=Session::one_shot().check(&entry,Settings::default());
        assert!(!check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        assert!(native::emit(&check).is_err());
    }
}

#[test]
fn nested_large_copy_preserves_allocation_gate(){
    let f=Fixture::new();
    let entry=r#"
use std::thread::Thread;
use std::syntax::DeclListSyntax;
struct ScriptObject{unused:u8}
struct Large{a:[u64;24]}
macro fn Lifecycle(block:DeclListSyntax)->DeclListSyntax{std::syntax::inherent_methods(block,"ScriptObject")}
#[include_source("fragment.hue")]
fn main()->i32{
 let obj=ScriptObject{unused:0};let main=Thread::main();
 let accepted=obj.on_init();
 if accepted!=1||Thread::pump(1)!=1||(main.latest()??0)!=7{return 1;}
 0
}
"#;
    let fragment=r#"
#Lifecycle[{
 fn on_init()->u8{
    let n:u64=7;let data=Large{a:[n;24]};
    let queued=#threaded[Thread::Main,data]{data.a[23]};queued
 }
}]
"#;
    f.write("main.hue",entry);f.write("fragment.hue",fragment);
    let path=f.0.join("main.hue");
    let bad=Session::one_shot().check(&path,Settings::default());
    assert!(bad.diagnostics.iter().any(|d|d.code=="HUE-M018"),"{:#?}",bad.diagnostics);
    assert!(native::emit(&bad).is_err());
    f.write("main.hue",&entry.replace("fn main()->i32","@fn main()->i32").replace("obj.on_init()","obj.on_init@()"));
    f.write("fragment.hue",&fragment.replace("fn on_init()","@fn on_init()"));
    let good=Session::one_shot().check(&path,Settings::default());
    assert!(good.diagnostics.is_empty(),"{:#?}",good.diagnostics);
    assert!(native::emit(&good).is_ok());
}

#[cfg(any(all(target_os="macos",target_arch="aarch64"),all(target_arch="x86_64",any(windows,target_os="linux"))))]
#[test]
#[ignore="requires native Hue toolchain"]
fn native_nested_lifecycle_threads_execute_without_sources(){
    let compiler=if cfg!(windows){
        PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Windows Hue CLI"))
    }else{PathBuf::from(env!("CARGO_BIN_EXE_hue"))};
    let backends:&[&str]=if cfg!(all(target_os="macos",target_arch="aarch64")){&["c"]}else{&["c","cranelift"]};
    for contextual in [false,true]{
        let f=Fixture::new();f.populate(contextual);
        let runtime=f.0.join("runtime");fs::create_dir(&runtime).unwrap();let mut bins=Vec::new();
        for backend in backends{for release in [false,true]{
            let out=runtime.join(format!("{backend}-{release}{}",std::env::consts::EXE_SUFFIX));
            let mut command=Command::new(&compiler);command.current_dir(&f.0)
                .args(["build","main.hue","--backend",backend,"--out"]).arg(&out);
            if release{command.arg("--release");}
            let result=command.output().unwrap();assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));
            bins.push((out,backend,release));
        }}
        for name in ["main.hue","fragment.hue"]{fs::remove_file(f.0.join(name)).unwrap();}
        for (out,backend,release) in bins{
            let status=Command::new(out).current_dir(&runtime).env_remove("HUE_STD_PATH").status().unwrap();
            assert_eq!(status.code(),Some(0),"contextual={contextual} {backend} release={release}");
        }
    }
}
