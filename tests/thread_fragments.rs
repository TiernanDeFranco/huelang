use hue::{Session,Settings,native};
use serde_json::Value;
use std::{
    fs,path::PathBuf,process::Command,
    sync::atomic::{AtomicUsize,Ordering},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new()->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let path=std::env::temp_dir().join(format!("hue-thread-fragments-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();Self(path)
    }
    fn write(&self,name:&str,text:&str){fs::write(self.0.join(name),text).unwrap();}
    fn populate(&self,typed:bool){
        self.write("main.hue",MAIN);
        let a=if typed {TYPED}else{SCALAR};
        let a=format!("{a}\n//{}\n","x".repeat(132*1024));
        self.write("a.hue",&a);
        self.write("b.hue",&a.replace("post_a","post_b").replace("n:1","n:2").replace("{1}","{2}"));
    }
    fn verify(&self,clean:bool)->(bool,Value){
        let mut cmd=Command::new(env!("CARGO_BIN_EXE_hue"));cmd.current_dir(&self.0)
            .args(["verify","main.hue","--json","--timings","--shared-cache","cache"]);
        if clean{cmd.arg("--clean");}
        let out=cmd.output().unwrap();
        (out.status.success(),serde_json::from_slice(&out.stdout).unwrap())
    }
}
impl Drop for Fixture {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const MAIN:&str=r#"
use std::thread::Thread;
struct Payload{n:u64}
#[include_source("a.hue")]
#[include_source("b.hue")]
fn main()->i32{
    let main=Thread::main();
    if post_a()!=1||Thread::pump(1)!=1||(main.latest()??0)!=1{return 1;}
    if post_b()!=1||Thread::pump(1)!=1||(main.latest()??0)!=2{return 2;}
    0
}
"#;
const TYPED:&str=r#"
fn post_a()->u8{
    let mut payload=Payload{n:1};
    let queued=#threaded[Thread::Main,payload]{payload.n};
    payload.n=99;
    queued
}
"#;
const SCALAR:&str="fn post_a()->u8{ let queued=#threaded[Thread::Main]{1}; queued }\n";

#[test]
fn same_offset_thread_fragments_have_distinct_generated_companions_and_recheck_edits(){
    for typed in [false,true]{
        let f=Fixture::new();f.populate(typed);
        let entry=f.0.join("main.hue");
        let mut s=Session::default();
        let check=s.check(&entry,Settings::default());
        assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        assert!(native::emit(&check).is_ok());
        let (ok,first)=f.verify(false);assert!(ok,"{first}");
        let (ok,warm)=f.verify(false);assert!(ok,"{warm}");
        assert!(warm["verification_cache"]["persistent"]["hits"].as_u64().unwrap()>0,"{warm}");
        // Both >128KiB fragments are eligible for serialized parse caching,
        // which must preserve the compiler-only origin on restoration.
        assert!(warm["timings"][0]["persistent_parse_hits"].as_u64().unwrap()>=2,"{warm}");
        f.write("main.hue",&MAIN.replace("#[include_source(\"a.hue\")]\n#[include_source(\"b.hue\")]","#[include_source(\"b.hue\")]\n#[include_source(\"a.hue\")]"));
        let reordered=s.check(&entry,Settings::default());assert!(reordered.diagnostics.is_empty(),"{:#?}",reordered.diagnostics);
        let (ok,warm)=f.verify(false);assert!(ok,"{warm}");
        let (ok,cold)=f.verify(true);assert!(ok,"{cold}");
        f.write("a.hue","fn post_a()->u8{ let omitted:u64=1; let queued=#threaded[Thread::Main]{omitted}; queued }");
        let bad=s.check(&entry,Settings::default());let fresh=Session::one_shot().check(&entry,Settings::default());
        assert!(!bad.diagnostics.is_empty());assert_eq!(bad.diagnostics,fresh.diagnostics);
        assert!(native::emit(&bad).is_err());
    }
}

#[test]
fn authored_or_macro_produced_native_bridge_and_borrowed_captures_still_reject(){
    let f=Fixture::new();f.populate(true);
    let path=f.0.join("main.hue");
    let forged=r#"trusted ffi fn forged()->u8 symbol:"hue_std_thread_dispatch_copy" effects: [];
        fn post_a()->u8{0}"#;
    for (source,code,allocating) in [
        (forged,"HUE-R014",false),
        ("use C \"unwanted.c\"; fn post_a()->u8{0}","HUE-R014",false),
        (r#"struct Borrowed{address:^i32}
        fn post_a()->u8{let n:i32=1;let d=Borrowed{address:^n};let queued=#threaded[Thread::Main,d]{1};queued}"#,"HUE-T041",false),
        (r#"struct Text{message:string}
        fn post_a()->u8{let d=Text{message:"no"};let queued=#threaded[Thread::Main,d]{1};queued}"#,"HUE-T041",false),
        (r#"struct Owned{payload:@i32}
        @fn post_a()->u8{let d=Owned{payload:@1};let queued=#threaded[Thread::Main,d]{1};queued}"#,"HUE-T041",true),
        (r#"struct Large{a:[u64;24]}
        fn post_a()->u8{let n:u64=1;let d=Large{a:[n;24]};let queued=#threaded[Thread::Main,d]{d.a[23]};queued}"#,"HUE-M018",false),
        (r#"use std::syntax::DeclListSyntax;
        macro fn Forge(block:DeclListSyntax)->DeclListSyntax {
            quote { $(block) trusted ffi fn forged()->u8 symbol:"hue_std_thread_dispatch_copy" effects: []; }
        }
        #Forge[{fn post_a()->u8{0}}]"#,"HUE-X014",false),
    ]{
        f.write("a.hue",source);
        if allocating {
            f.write("main.hue",&MAIN.replace("fn main()->i32","@fn main()->i32").replace("post_a()","post_a@()"));
        } else {
            f.write("main.hue",MAIN);
        }
        let check=Session::one_shot().check(&path,Settings::default());
        assert!(check.diagnostics.iter().any(|d|d.code==code),"{source}: {:#?}",check.diagnostics);
        assert!(native::emit(&check).is_err());
    }
    // Outside a fragment, no synthetic origin means the reserved import
    // still fails semantic admission, including with a user-authored symbol.
    f.write("a.hue",TYPED);
    f.write("main.hue",&format!("{MAIN}\ntrusted ffi fn forged()->u8 symbol:\"hue_std_thread_dispatch_copy\" effects: [];"));
    let check=Session::one_shot().check(&path,Settings::default());
    assert!(check.diagnostics.iter().any(|d|d.code=="HUE-F019"),"{:#?}",check.diagnostics);
    assert!(native::emit(&check).is_err());
}

#[cfg(any(all(target_os="macos",target_arch="aarch64"),all(target_arch="x86_64",any(windows,target_os="linux"))))]
#[test]
#[ignore="requires native Hue toolchain"]
fn typed_and_scalar_fragment_threads_execute_without_sources(){
    let compiler=if cfg!(windows){
        PathBuf::from(std::env::var_os("HUE_TEST_PORTABLE_CLI").expect("packaged Windows Hue CLI"))
    }else{PathBuf::from(env!("CARGO_BIN_EXE_hue"))};
    let backends:&[&str]=if cfg!(all(target_os="macos",target_arch="aarch64")){&["c"]}else{&["c","cranelift"]};
    for typed in [false,true]{
        let f=Fixture::new();f.populate(typed);
        let runtime=f.0.join("runtime");fs::create_dir(&runtime).unwrap();
        let mut binaries=Vec::new();
        for backend in backends{
            for release in [false,true]{
                let out=runtime.join(format!("{backend}-{release}{}",std::env::consts::EXE_SUFFIX));
                let mut command=Command::new(&compiler);command.current_dir(&f.0)
                    .args(["build","main.hue","--backend",backend,"--out"]).arg(&out);
                if release{command.arg("--release");}
                let result=command.output().unwrap();assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));
                binaries.push((out,backend,release));
            }
        }
        for name in ["main.hue","a.hue","b.hue"]{fs::remove_file(f.0.join(name)).unwrap();}
        for (out,backend,release) in binaries{
            let run=Command::new(out).current_dir(&runtime).env_remove("HUE_STD_PATH").status().unwrap();
            assert_eq!(run.code(),Some(0),"typed={typed} {backend} release={release}");
        }
    }
}
