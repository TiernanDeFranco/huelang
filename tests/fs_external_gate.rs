use hue::{Session,Settings,native,ffi::CAbi,target::{ExternalTarget,SourceOs}};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};

const ADAPTER:&str=r#"
use std::fs::{FileSystem,Transfer};use std::ffi::CStr;
#[target(MockDisk)] impl FileSystem{
    fn read_all(path:&CStr,out:&mut [u8])->Transfer{
        if out.len()==0{return Transfer{bytes:0,status:6};}
        out[0]=42;Transfer{bytes:1,status:0}
    }
    unavailable open;unavailable read;unavailable close;
    unavailable create;
    unavailable write_all;
    unavailable read_all_path;
    unavailable write_all_path;
    unavailable create_new;
    unavailable open_path;
    unavailable create_path;
    unavailable create_new_path;
    unavailable write;
    unavailable seek;
    unavailable position;
    unavailable flush;
    unavailable size;
    unavailable metadata;
    unavailable read_exact;
    unavailable read_until;
    unavailable write_all_bytes;
    unavailable open_directory;
    unavailable open_directory_path;
    unavailable next_entry;
    unavailable close_directory;
    unavailable path_metadata;
    unavailable create_directory;
    unavailable remove_empty_directory;
    unavailable remove_file;
    unavailable rename_no_replace;
    unavailable rename_replace;
    unavailable path_metadata_bytes;
    unavailable create_directory_path;
    unavailable remove_empty_directory_path;
    unavailable remove_file_path;
    unavailable rename_no_replace_path;
    unavailable rename_replace_path;
}
"#;

fn complete_adapter()->String{
    ADAPTER.replace("unavailable write_all;",r#"fn write_all(path:&CStr,data:&[u8])->Transfer{Transfer{bytes:data.len(),status:0}}"#)
        .replace("unavailable read_all_path;",r#"fn read_all_path(path:&[u8],out:&mut [u8])->Transfer{if out.len()==0{return Transfer{bytes:0,status:6};}out[0]=17;Transfer{bytes:1,status:0}}"#)
        .replace("unavailable write_all_path;",r#"fn write_all_path(path:&[u8],data:&[u8])->Transfer{Transfer{bytes:data.len(),status:0}}"#)
}
const COMPLETE:&str=r#"
use std::fs::{FileSystem,File,read_all,read_all_path,write_all,write_all_path};use std::ffi::CStr;
@fn main()->i32{
    let name:[u8;2]=[97,98];let data:[u8;2]=[9,17];let mut out:[u8;1]=[0];
    let read_c=FileSystem::read_all@(CStr::literal("virtual"),&mut out);
    let read_c_alias=read_all@(CStr::literal("virtual"),&mut out);
    let read_c_old=File::read_all@(CStr::literal("virtual"),&mut out);
    if read_c.bytes!=1||read_c_alias.bytes!=1||read_c_old.bytes!=1||out[0]!=42{return 1;}
    let written=FileSystem::write_all@(CStr::literal("virtual"),&data);
    let alias=write_all@(CStr::literal("virtual"),&data);
    let old=File::write_all@(CStr::literal("virtual"),&data);
    let read=FileSystem::read_all_path@(&name,&mut out);
    let alias_read=read_all_path@(&name,&mut out);
    let legacy_read=File::read_all_path@(&name,&mut out);
    let dynamic=FileSystem::write_all_path@(&name,&data);
    let alias_dynamic=write_all_path@(&name,&data);
    let old_dynamic=File::write_all_path@(&name,&data);
    #[assert(read.bytes<=out.len())];
    if written.status==0&&written.bytes==2&&alias.bytes==2&&old.bytes==2&&read.bytes==1&&alias_read.bytes==1&&legacy_read.bytes==1&&out[0]==17&&dynamic.bytes==2&&alias_dynamic.bytes==2&&old_dynamic.bytes==2{42}else{2}
}
"#;
#[test]
fn external_complete_file_aliases_use_only_selected_pure_provider(){
    let f=Fixture::new();f.write("adapter.hue",&complete_adapter());f.write("main.hue",COMPLETE);
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(f.custom());
    let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
    for name in ["read_all","write_all","read_all_path","write_all_path"]{
        let id=|path:String|c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap();
        let i=id(format!("std::fs::FileSystem::{name}"));assert_eq!(id(format!("std::fs::{name}")),i);assert_eq!(id(format!("std::fs::File::{name}")),i);
        assert!(c.summaries[i].independently_verified());
    }
    f.write("adapter.hue",ADAPTER);let c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("explicitly unavailable")),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_err());
}

const PURE:&str=r#"
use std::fs::{File,ok};
use std::fs::File::{create,write,write_all};
use std::fs::Directory;
use std::fs::async_io;
use std::ffi::CStr;
@fn main()->i32{
    let mut out:[u8;1]=[0];
    let r=File::read_all@(CStr::literal("virtual"),&mut out);
    if r.status==ok() && r.bytes==1 && out[0]==42{42}else{1}
}
"#;
const HOST_CALLS:&[&str]=&[
    r#"use std::fs::{hue_fs_create,hue_fs_close};use std::ffi::CStr;@fn main(){let mut status:i32=0;let h=hue_fs_create@(CStr::literal("unused.bin"),0,&mut status);if !h.is_null(){hue_fs_close(h);}}"#,
    r#"use std::fs::{hue_fs_write,hue_fs_create,hue_fs_close};use std::ffi::CStr;@fn main(){let mut status:i32=0;let h=hue_fs_create@(CStr::literal("unused.bin"),0,&mut status);if h.is_null(){return;}let data:[u8;1]=[1];let _n=hue_fs_write@(h,&data,&mut status);hue_fs_close(h);}"#,
    r#"use std::fs::{hue_fs_create,hue_fs_write_all_bytes,hue_fs_close};use std::ffi::CStr;@fn main(){let mut status:i32=0;let h=hue_fs_create@(CStr::literal("unused.bin"),0,&mut status);if h.is_null(){return;}let data:[u8;1]=[1];let _n=hue_fs_write_all_bytes@(h,&data,&mut status);hue_fs_close(h);}"#,
    r#"use std::fs::{hue_fs_open_directory,hue_fs_close_directory};use std::ffi::CStr;@fn main(){let mut status:i32=0;let h=hue_fs_open_directory@(CStr::literal("."),&mut status);if !h.is_null(){hue_fs_close_directory(h);}}"#,
    r#"use std::fs::async_io;use std::ffi::CStr;@fn main(){let mut status:i32=0;let h=async_io::hue_fs_async_start_read@(CStr::literal("unused.bin"),1,&mut status);if !h.is_null(){async_io::hue_fs_async_close_read(h);}}"#,
    r#"use std::fs::{hue_fs_create,hue_fs_close};use std::ffi::CStr;@fn hidden(){let mut status:i32=0;let h=hue_fs_create@(CStr::literal("unused.bin"),0,&mut status);if !h.is_null(){hue_fs_close(h);}} trusted ffi export @fn expose(){hidden@();} fn main(){}"#,
    r#"use std::fs::{hue_fs_create,hue_fs_close};use std::ffi::CStr;@fn hidden(){let mut status:i32=0;let h=hue_fs_create@(CStr::literal("unused.bin"),0,&mut status);if !h.is_null(){hue_fs_close(h);}} @fn main(){let cb=hidden;cb@();}"#,
];
const SELECTED_UNAVAILABLE:&[(&str,&str)]=&[
        ("write_all",r#"use std::fs::File;use std::ffi::CStr;@fn main(){let data:[u8;1]=[1];let _t=File::write_all@(CStr::literal("unused.bin"),&data);}"#),
        ("read_all_path",r#"use std::fs::File;@fn main(){let name:[u8;1]=[42];let mut out:[u8;1]=[0];let _r=File::read_all_path@(&name,&mut out);}"#),
        ("write_all_path",r#"use std::fs::write_all_path;@fn main(){let name:[u8;1]=[42];let data:[u8;1]=[0];let _r=write_all_path@(&name,&data);}"#),
        ("write_all",r#"use std::fs::File;use std::ffi::CStr;@fn hidden(){let data:[u8;1]=[1];let _t=File::write_all@(CStr::literal("unused.bin"),&data);} trusted ffi export @fn expose(){hidden@();} fn main(){}"#),
        ("write_all",r#"use std::fs::File;use std::ffi::CStr;@fn hidden(){let data:[u8;1]=[1];let _t=File::write_all@(CStr::literal("unused.bin"),&data);} @fn main(){let cb=hidden;cb@();}"#),
        ("path_metadata",r#"use std::fs::{FileMetadata,path_metadata};use std::ffi::CStr;@fn main(){let mut data=FileMetadata{bytes:0,modified_seconds:0,kind:0};let _status=path_metadata@(CStr::literal("unused.bin"),&mut data);}"#),
        ("open_directory",r#"use std::fs::Directory;use std::ffi::CStr;@fn main(){let mut status:i32=0;let h=Directory::open@(CStr::literal("."),&mut status);if !h.is_null(){Directory::close(h);}}"#),
];
struct Fixture(PathBuf);
impl Fixture{
    fn new()->Self{
        static ID:AtomicUsize=AtomicUsize::new(0);
        let f=Self(std::env::temp_dir().join(format!("hue-fs-external-gate-{}-{}",std::process::id(),ID.fetch_add(1,Ordering::Relaxed))));
        fs::create_dir(&f.0).unwrap();f.write("adapter.hue",ADAPTER);f.write("main.hue",PURE);f
    }
    fn write(&self,name:&str,source:&str){fs::write(self.0.join(name),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
    fn custom(&self)->ExternalTarget{
        let mut t=ExternalTarget::new(CAbi::Win64);t.name=Some("MockDisk".into());
        t.capabilities.insert("fs".into());t.capabilities.insert("heap".into());
        t.modules.insert("adapter".into(),self.0.join("adapter.hue"));t
    }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
fn host_denied(c:&hue::Check){
    let d=c.diagnostics.iter().find(|d|d.code=="HUE-PKG004"&&d.message.contains("has no hosted filesystem backend")).unwrap_or_else(||panic!("{:#?}",c.diagnostics));
    assert!(!d.related.is_empty(),"{d:#?}");
    assert!(native::emit(c).is_err());
}

#[test]
fn external_custom_fs_capability_does_not_select_host_native_fallback(){
    let f=Fixture::new();let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(f.custom());
    let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
    for source in HOST_CALLS{
        f.write("main.hue",source);
        let mut checked=f.check(&mut s);host_denied(&checked);
        checked.diagnostics.clear();assert!(native::emit(&checked).is_err());
    }
    // The modern async aliases select their own capability, not the raw host adapter.
    f.write("main.hue",r#"use std::fs::async_io;use std::ffi::CStr;@fn main(){let mut status:i32=0;let h=async_io::start_read@(CStr::literal("unused.bin"),1,&mut status);if !h.is_null(){async_io::close_read(h);}}"#);
    let c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("AsyncFileReads")&&d.message.contains("has no implementation")),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_err());
    // A public path operation or Directory alias now selects a typed
    // explicitly unavailable slot instead of reaching the private host C.
    for (method,source) in SELECTED_UNAVAILABLE{
        f.write("main.hue",source);let c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains(&format!("FileSystem::{method}"))&&d.message.contains("explicitly unavailable")),"{:#?}",c.diagnostics);
        assert!(native::emit(&c).is_err());
    }
    // Compile-time evaluation has its own foreign/allocator rejection,
    // independent of the runtime reachability gate.
    f.write("main.hue",r#"use std::fs::File;use std::ffi::CStr;
@fn get()->i32{let data:[u8;1]=[1];let r=File::write_all@(CStr::literal("unused.bin"),&data);r.status}
fn main()->i32{let result=#get();result}"#);
    let c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-T018" && d.message.contains("allocating call requires postfix @")),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_err());
    // Even a non-allocating foreign declaration cannot be evaluated by CTFE.
    f.write("main.hue",r#"trusted ffi fn local_status()->i32 effects:[];
fn get()->i32{local_status()}
fn main()->i32{let result=#get();result}"#);
    let c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-C001" && d.message.contains("foreign calls are unavailable")),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_err());
    // Unused transitive references and literal-dead calls are not emitted.
    f.write("main.hue",r#"use std::fs::File;use std::ffi::CStr;
@fn hidden(){let data:[u8;1]=[1];let _unused=File::write_all@(CStr::literal("unused.bin"),&data);}
@fn main()->i32{if false{hidden@();}42}"#);
    let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
    f.write("main.hue",PURE);let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
}

#[test]
fn external_supported_host_fs_projection_preserves_allowed_legacy_operations_and_warm_gate(){
    let f=Fixture::new();
    f.write("main.hue",HOST_CALLS[2]);
    let mut s=Session::default();s.set_proof_cache_path(f.0.join("proof.cache"));
    for (os,abi,name) in [(SourceOs::Windows,CAbi::Win64,"VendorWindows"),(SourceOs::Linux,CAbi::Sysv64,"VendorLinux"),(SourceOs::Windows,CAbi::Win64,"VendorWindows")]{
        let mut t=ExternalTarget::new(abi);t.name=Some(name.into());t.capabilities.insert("fs".into());t.capabilities.insert("heap".into());
        s.set_source_os(os);s.set_external_target(t);
        let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.iter().any(|(p,_)|p.ends_with("fs/native.c")));
        // Same checked source after retarget must reject native host calls.
        s.set_source_os(SourceOs::Other);s.set_external_target(f.custom());
        host_denied(&f.check(&mut s));
    }
}

#[test]
fn unrelated_native_c_remains_available_on_custom_hosted_target(){
    let f=Fixture::new();
    f.write("main.hue",r#"use C "local.c"; trusted ffi fn local_status()->i32 effects:[];fn main()->i32{local_status()}"#);
    f.write("local.c","#include <stdint.h>\nint32_t local_status(void){return 42;}\n");
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(f.custom());
    let c=f.check(&mut s);valid(&c);let source=native::emit(&c).unwrap();
    assert!(source.c_sources.iter().any(|(p,_)|p.ends_with("local.c")));
    assert!(!source.c_sources.iter().any(|(p,_)|p.ends_with("fs/native.c")));
}

#[test]
#[ignore="requires explicit mock Windows C toolchain"]
fn external_pure_custom_fs_runs_and_reached_host_paths_fail_without_replacing_output(){
    let f=Fixture::new();
    let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("mock SDK C toolchain").replace('\\',"/");
    let quoted=serde_json::to_string(&cc).unwrap();
    f.write("mock.toml",&format!(r#"format=1
name="MockDisk"
arch="x86_64"
abi="win64"
data_layout="llp64-le"
os="none"
environment="hosted"
backend="c"
capabilities=["fs","heap"]
entry="hue"
[modules]
adapter="adapter.hue"
[toolchain]
cc=[{quoted},"--target=x86_64-w64-windows-gnu"]
linker=[{quoted},"--target=x86_64-w64-windows-gnu"]
"#));
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let out=f.0.join("custom.exe");
    let build=||std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--target","mock.toml","--release","--json","--out"]).arg(&out).output().unwrap();
    f.write("adapter.hue",&complete_adapter());f.write("main.hue",COMPLETE);
    let result=build();assert!(result.status.success(),"{} {}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    let report:serde_json::Value=serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["native"]["c_units"],0);
    let before=fs::read(&out).unwrap();
    assert_eq!(std::process::Command::new(&out).status().unwrap().code(),Some(42));
    f.write("adapter.hue",ADAPTER);
    for source in HOST_CALLS{
        f.write("main.hue",source);
        let result=build();assert!(!result.status.success(),"unexpected host fallback");
        let report:serde_json::Value=serde_json::from_slice(&result.stdout).unwrap();
        assert!(report["diagnostics"].to_string().contains("has no hosted filesystem backend"),"{report}");
        assert_eq!(fs::read(&out).unwrap(),before);
    }
    for (method,source) in SELECTED_UNAVAILABLE{
        f.write("main.hue",source);
        let result=build();assert!(!result.status.success(),"unexpected selected unavailable path");
        let report:serde_json::Value=serde_json::from_slice(&result.stdout).unwrap();
        let diagnostics=report["diagnostics"].to_string();
        assert!(diagnostics.contains(&format!("FileSystem::{method}"))&&diagnostics.contains("explicitly unavailable"),"{report}");
        assert_eq!(fs::read(&out).unwrap(),before);
    }
    for file in ["main.hue","adapter.hue","mock.toml"]{fs::remove_file(f.0.join(file)).unwrap();}
    assert_eq!(std::process::Command::new(out).status().unwrap().code(),Some(42));
}
