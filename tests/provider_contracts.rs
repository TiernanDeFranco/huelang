use hue::{Session,Settings,native,target::{SourceOs,ExternalTarget},ffi::CAbi};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture {
    fn new(source:&str)->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let f=Self(std::env::temp_dir().join(format!("hue-provider-contracts-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
        fs::create_dir(&f.0).unwrap();f.write("main.hue",source);f
    }
    fn write(&self,file:&str,source:impl AsRef<[u8]>){fs::write(self.0.join(file),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
#[test]
fn inherited_provider_contracts_rename_parameters_and_are_proven_in_selected_body(){
    let f=Fixture::new(r#"
provider Score{
    fn limit(n:u32)->u32 req:[n<100] ens:[result<100];
}
#[target(Windows)] impl Score{
    fn limit(value:u32)->u32{value}
}
fn main(){let n=Score::limit(42); #[assert(n<100)];}
"#);
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    let valid=f.check(&mut s);assert!(valid.diagnostics.is_empty(),"{:#?}",valid.diagnostics);
    assert!(valid.summaries.iter().all(|r|!r.assumes_foreign_contracts));
    // Same target, same interface, changed implementation body cannot retain proof.
    f.write("main.hue",r#"
provider Score{fn limit(n:u32)->u32 req:[n<100] ens:[result<100];}
#[target(Windows)] impl Score{fn limit(value:u32)->u32{100}}
fn main(){let n=Score::limit(42); #[assert(n<100)];}
"#);
    let wrong=f.check(&mut s);assert!(!wrong.diagnostics.is_empty());assert!(native::emit(&wrong).is_err());
}
#[test]
fn provider_rejects_strengthened_requirement_weakened_guarantee_and_unproven_call(){
    for source in [
        "provider A{fn f(n:u32)->u32 req:[n<100] ens:[result<100];} #[target(Windows)] impl A{fn f(x:u32)->u32 req:[x<50] {x}} fn main(){}",
        "provider A{fn f(n:u32)->u32 req:[n<100] ens:[result<100];} #[target(Windows)] impl A{fn f(x:u32)->u32 ens:[result<200] {x}} fn main(){}",
        "provider A{fn f(n:u32)->u32 req:[n<100] ens:[result<100];} #[target(Windows)] impl A{fn f(x:u32)->u32{x}} fn main(){let y=A::f(100);}",
        "provider A{fn f(n:u32)->u32 req:[unknown<100] ens:[result<100];} fn main(){}",
        "provider A{fn f(n:u32)->u32 req:[n<100] ens:[result<100];} #[target(Windows)] impl A{fn f(x:u32)->u32{x+100}} fn main(){}",
    ] {
        let f=Fixture::new(source);let mut s=Session::default();s.set_source_os(SourceOs::Windows);let checked=f.check(&mut s);
        assert!(!checked.diagnostics.is_empty(),"{source} accepted");assert!(native::emit(&checked).is_err());
    }
}
#[test]
fn fs_provider_absent_on_freestanding_import_is_fine_call_is_not(){
    let f=Fixture::new(r#"#[target(freestanding)] use std::fs::{FileSystem,File,read_all}; fn main()->i32{0}"#);
    let mut s=Session::default();s.set_firmware_target(Some(hue::target::FirmwareTarget::X86_64Qemu));let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let source=native::emit_firmware_c(&checked,native::Optimizations::default()).unwrap();assert!(source.c_sources.is_empty()&&source.links.is_empty()&&source.foreign_units.is_empty());
    f.write("main.hue",r#"#[target(freestanding)] use std::fs::FileSystem; use std::ffi::CStr;
@fn main(){let mut data:[u8;1]=[0];let r=FileSystem::read_all@(CStr::literal("asset.bin"),&mut data);}"#);
    let missing=f.check(&mut s);assert!(missing.diagnostics.iter().any(|d|d.message.contains("provider 'FileSystem' has no implementation")),"{:#?}",missing.diagnostics);assert!(native::emit(&missing).is_err());
    for call in ["File::read_all@", "read_all@"] {
        f.write("main.hue",format!(r#"#[target(freestanding)] use std::fs::{{FileSystem,File,read_all}}; use std::ffi::CStr;
@fn main(){{let mut data:[u8;1]=[0];let r={call}(CStr::literal("asset.bin"),&mut data);}}"#));
        let missing=f.check(&mut s);
        assert!(missing.diagnostics.iter().any(|d|d.message.contains("provider 'FileSystem' has no implementation")),"{:#?}",missing.diagnostics);
        assert!(native::emit(&missing).is_err());
    }

}
#[test]
fn custom_filesystem_provider_keeps_same_interface_and_needs_no_host_native_fs(){
    let f=Fixture::new(r#"
use std::fs::FileSystem; use std::ffi::CStr;
@fn main()->i32{let mut data:[u8;1]=[0];let result=FileSystem::read_all@(CStr::literal("virtual.dat"),&mut data);
#[assert(result.bytes<=data.len())];if result.bytes==1{0}else{1}}
"#);
    f.write("virtual_fs.hue",r#"
use std::fs::{FileSystem,Transfer};
use std::ffi::CStr;
#[target(MockDisk)] impl FileSystem {
    @fn read_all(path:&CStr,out:&mut [u8])->Transfer {
        if out.len()==0{return Transfer{bytes:0,status:6};}
        out[0]=42;
        Transfer{bytes:1,status:0}
    }
}
"#);
    let mut target=ExternalTarget::new(CAbi::Win64);target.name=Some("MockDisk".into());
    target.capabilities.insert("fs".into());target.capabilities.insert("heap".into());
    target.modules.insert("virtual_disk".into(),f.0.join("virtual_fs.hue"));
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(target);
    let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let source=native::emit(&checked).unwrap();assert!(!source.c_sources.iter().any(|(p,_)|p.ends_with("fs/native.c")));
}
const FILE_SOURCE:&str=r#"
use std::fs::{FileSystem,File,read_all,ok,not_found,capacity_exceeded};
use std::ffi::CStr;
@fn main()->i32{
    let mut bytes:[u8;4]=[0,0,0,0];
    let complete=FileSystem::read_all@(CStr::literal("test.bin"),&mut bytes);
    #[assert(complete.bytes<=bytes.len())];
    if complete.status!=ok()||complete.bytes!=4||bytes[0]!=1||bytes[3]!=4{return 1;}
    let mut short:[u8;2]=[0,0];
    let partial=FileSystem::read_all@(CStr::literal("test.bin"),&mut short);
    if partial.status!=capacity_exceeded()||partial.bytes!=2||short[1]!=2{return 2;}
    let missing=FileSystem::read_all@(CStr::literal("missing.bin"),&mut short);
    if missing.status!=not_found()||missing.bytes!=0{return 3;}
    let empty=FileSystem::read_all@(CStr::literal("empty.bin"),&mut short);
    if empty.status!=ok()||empty.bytes!=0{return 4;}
    let legacy=File::read_all@(CStr::literal("test.bin"),&mut bytes);
    if legacy.status!=complete.status||legacy.bytes!=complete.bytes{return 5;}
    let alias=read_all@(CStr::literal("test.bin"),&mut bytes);
    if alias.status!=complete.status||alias.bytes!=complete.bytes{return 7;}
    0
}
"#;

fn filesystem_ids(checked:&hue::Check)->[usize;3] {
    ["std::fs::FileSystem::read_all","std::fs::File::read_all","std::fs::read_all"]
        .map(|path|checked.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap())
}
#[test]
fn filesystem_legacy_aliases_have_selected_provider_identity_on_all_hosted_projections(){
    let f=Fixture::new(FILE_SOURCE);
    let mut s=Session::default();
    for os in [SourceOs::Windows,SourceOs::Linux,SourceOs::Macos] {
        s.set_source_os(os);
        let checked=f.check(&mut s);
        assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
        let [provider,file,legacy]=filesystem_ids(&checked);
        assert_eq!([file,legacy],[provider,provider]);
        assert!(checked.functions[provider].signature.name.starts_with("provider("));
    }
}
#[test]
fn filesystem_legacy_aliases_use_free_custom_provider_without_host_fs(){
    let f=Fixture::new(r#"
#[target(freestanding)]
use std::fs::{FileSystem,File,Transfer,read_all};
use std::ffi::CStr;
#[target(Freestanding)]
impl FileSystem {
    fn read_all(path:&CStr,out:&mut [u8])->Transfer {
        if out.len()==0 {return Transfer{bytes:0,status:6};}
        out[0]=42; Transfer{bytes:1,status:0}
    }
}
@fn main()->i32{
    let mut out:[u8;1]=[0];
    let direct=FileSystem::read_all@(CStr::literal("virtual"),&mut out);
    let legacy=File::read_all@(CStr::literal("virtual"),&mut out);
    let alias=read_all@(CStr::literal("virtual"),&mut out);
    #[assert(direct.bytes<=out.len())];
    #[assert(legacy.bytes<=out.len())];
    #[assert(alias.bytes<=out.len())];
    if direct.bytes==1 && legacy.bytes==1 && alias.bytes==1 && out[0]==42{42}else{1}
}
"#);
    let mut s=Session::default();
    s.set_firmware_target(Some(hue::target::FirmwareTarget::X86_64Qemu));
    let checked=f.check(&mut s);
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let [provider,file,legacy]=filesystem_ids(&checked);
    assert_eq!([file,legacy],[provider,provider]);
    let summary=checked.runtime_entry_summary().unwrap();
    assert!(summary.independently_verified()&&!summary.effects.may_allocate);
    let source=native::emit_firmware_c(&checked,native::Optimizations::default()).unwrap();
    assert!(source.c_sources.is_empty()&&source.links.is_empty()&&source.foreign_units.is_empty());
}
#[test]
#[ignore="requires native C/linker and HUE_TEST_PORTABLE_CLI on Windows"]
fn real_filesystem_provider_native_backends_match_legacy_caller_buffer_semantics(){
    let f=Fixture::new(FILE_SOURCE);f.write("test.bin",[1,2,3,4]);f.write("empty.bin",[]);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for backend in ["c","cranelift"]{
        for release in [false,true]{
            let out=f.0.join(format!("{backend}-{release}.exe"));
            let mut cmd=std::process::Command::new(&cli);cmd.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&out);
            if release{cmd.arg("--release");}
            let build=cmd.output().unwrap();assert!(build.status.success(),"{} {}",String::from_utf8_lossy(&build.stdout),String::from_utf8_lossy(&build.stderr));
            assert_eq!(std::process::Command::new(&out).current_dir(&f.0).status().unwrap().code(),Some(0),"{backend} release={release}");
        }
    }
}

#[cfg(all(target_os="macos",target_arch="aarch64"))]
#[test]
#[ignore="requires Apple Clang"]
fn macos_filesystem_provider_source_free_native_c(){
    let source=FILE_SOURCE.replace("    0\n}",r#"    let large=FileSystem::read_all@(CStr::literal("largé.bin"),&mut bytes);
    if large.status!=capacity_exceeded()||large.bytes!=4||bytes[0]!=0||bytes[3]!=3{return 6;}
    0
}"#);
    let f=Fixture::new(&source);
    let runtime=f.0.join("runtime");fs::create_dir(&runtime).unwrap();
    fs::write(runtime.join("test.bin"),[1,2,3,4]).unwrap();
    fs::write(runtime.join("empty.bin"),[]).unwrap();
    let large:Vec<u8>=(0..1048576).map(|i|i as u8).chain([123]).collect();
    fs::write(runtime.join("largé.bin"),large).unwrap();
    let cli=PathBuf::from(env!("CARGO_BIN_EXE_hue"));
    for release in [false,true]{
        let out=runtime.join(format!("native-{release}"));
        let mut cmd=std::process::Command::new(&cli);cmd.current_dir(&f.0)
            .args(["build","main.hue","--backend","c","--out"]).arg(&out);
        if release{cmd.arg("--release");}
        let build=cmd.output().unwrap();assert!(build.status.success(),"{}",String::from_utf8_lossy(&build.stderr));
    }
    fs::remove_file(f.0.join("main.hue")).unwrap();
    for release in [false,true]{
        let out=runtime.join(format!("native-{release}"));
        let run=std::process::Command::new(out).current_dir(&runtime).env_remove("HUE_STD_PATH").status().unwrap();
        assert_eq!(run.code(),Some(0),"release={release}");
    }
    let root=PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let out=runtime.join("native-boundary");
    let build=std::process::Command::new("xcrun").args(["clang","-std=c11","-O2","-Wall","-Wextra","-Werror"])
        .arg(root.join("std/src/fs/native.c")).arg(root.join("tests/fixtures/fs/macos_read_all.c"))
        .arg("-o").arg(&out).output().unwrap();
    assert!(build.status.success(),"{}",String::from_utf8_lossy(&build.stderr));
    assert_eq!(std::process::Command::new(out).current_dir(&runtime).status().unwrap().code(),Some(0));
}
