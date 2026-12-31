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
    for (method,source) in [
        ("write_all",r#"#[target(freestanding)] use std::fs::File;use std::ffi::CStr;@fn main(){let data:[u8;1]=[0];let _r=File::write_all@(CStr::literal("x"),&data);}"#),
        ("read_all_path",r#"#[target(freestanding)] use std::fs::FileSystem;@fn main(){let name:[u8;1]=[42];let mut out:[u8;1]=[0];let _r=FileSystem::read_all_path@(&name,&mut out);}"#),
        ("write_all_path",r#"#[target(freestanding)] use std::fs::write_all_path;@fn main(){let name:[u8;1]=[42];let data:[u8;1]=[0];let _r=write_all_path@(&name,&data);}"#),
    ]{
        f.write("main.hue",source);let c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("provider 'FileSystem' has no implementation")),"{method}: {:#?}",c.diagnostics);
        assert!(native::emit(&c).is_err());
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
    unavailable open;
    unavailable read;
    unavailable close;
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
    for method in ["read_into","write_from"]{
        let id=fs_id(&checked,&format!("std::fs::{method}"));
        assert_eq!(checked.summaries[id].status,hue::VerificationStatus::Unavailable);
        assert!(checked.functions[id].signature.permission_frame.is_none());
        assert!(!checked.summaries[id].independently_verified());
    }
    let source=native::emit(&checked).unwrap();assert!(!source.c_sources.iter().any(|(p,_)|p.ends_with("fs/native.c")));
}
const FILE_SOURCE:&str=r#"
use std::fs::{FileSystem,File,read_all,write_all,read_all_path,write_all_path,ok,not_found,capacity_exceeded};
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
    let payload:[u8;2]=[42,17];
    let w=FileSystem::write_all@(CStr::literal("result.bin"),&payload);
    if w.status!=ok()||w.bytes!=2{return 8;}
    let w=File::write_all@(CStr::literal("result.bin"),&payload);
    if w.status!=ok()||w.bytes!=2{return 9;}
    let w=write_all@(CStr::literal("result.bin"),&payload);
    if w.status!=ok()||w.bytes!=2{return 10;}
    let name:[u8;10]=[114,101,115,117,108,116,46,98,105,110];
    let r=FileSystem::read_all_path@(&name,&mut short);
    if r.status!=ok()||r.bytes!=2||short[0]!=42||short[1]!=17{return 11;}
    let r=read_all_path@(&name,&mut short);let old=File::read_all_path@(&name,&mut short);
    if r.status!=ok()||r.bytes!=2||old.status!=ok()||old.bytes!=2{return 12;}
    let smaller:[u8;1]=[9];
    let w=FileSystem::write_all_path@(&name,&smaller);
    let w2=File::write_all_path@(&name,&smaller);
    let w3=write_all_path@(&name,&smaller);
    if w.status!=ok()||w.bytes!=1||w2.status!=ok()||w2.bytes!=1||w3.status!=ok()||w3.bytes!=1{return 13;}
    let r=FileSystem::read_all@(CStr::literal("result.bin"),&mut short);
    if r.status!=ok()||r.bytes!=1||short[0]!=9{return 14;}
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
        for name in ["write_all","read_all_path","write_all_path"]{
            let selected=fs_id(&checked,&format!("std::fs::FileSystem::{name}"));
            assert_eq!(selected,fs_id(&checked,&format!("std::fs::{name}")));
            assert_eq!(selected,fs_id(&checked,&format!("std::fs::File::{name}")));
            assert!(checked.functions[selected].signature.name.starts_with("provider("));
        }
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
    unavailable open;
    unavailable read;
    unavailable close;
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

const HOST_HANDLES:&str=r#"
use std::fs::{FileSystem,File,Directory,FileMetadata,hue_fs_open,hue_fs_read,hue_fs_close,buffered,ok,end_of_file,not_found,already_exists,from_start,capacity_exceeded,create_directory,remove_file,remove_empty_directory,path_metadata_bytes};
use std::ffi::CStr;
@fn main()->i32{
    let mut status:i32=0;
    let data:[u8;3]=[42,17,9];
    let w=File::create@(CStr::literal("fixture.bin"),buffered(),&mut status);
    if w.is_null(){return 1;}
    let written=FileSystem::write@(w,&data,&mut status);
    let write_ok=status==ok() && written==3 && File::flush@(w)==ok();
    let position=FileSystem::position(w,&mut status);
    let pos_ok=position==3 && status==ok();
    FileSystem::close(w);
    if !write_ok||!pos_ok{return 2;}
    let path:[u8;11]=[102,105,120,116,117,114,101,46,98,105,110];
    let exclusive=FileSystem::create_new@(CStr::literal("fixture.bin"),buffered(),&mut status);
    if !exclusive.is_null(){File::close(exclusive);return 9;}
    if status!=already_exists(){return 10;}
    let exclusive_path=File::create_new_path@(&path,buffered(),&mut status);
    if !exclusive_path.is_null(){FileSystem::close(exclusive_path);return 11;}
    if status!=already_exists(){return 12;}
    let by_path=FileSystem::create_path@(&path,buffered(),&mut status);
    if by_path.is_null(){return 13;}
    let whole=File::write_all_bytes@(by_path,&data,&mut status);
    let whole_ok=whole==3 && status==ok() && FileSystem::flush@(by_path)==ok();
    File::close(by_path);
    if !whole_ok{return 14;}
    let opened_path=File::open_path@(&path,buffered(),&mut status);
    if opened_path.is_null(){return 15;}
    let mut metadata=FileMetadata{bytes:0,modified_seconds:0,kind:0};
    let meta_ok=FileSystem::metadata(opened_path,&mut metadata)==ok() && metadata.bytes==3 && metadata.kind==1;
    let size=File::size(opened_path,&mut status);
    let size_ok=size==3 && status==ok();
    let mut prefix:[u8;2]=[0,0];
    let until=File::read_until@(opened_path,17,&mut prefix,&mut status);
    let until_ok=until==2 && status==ok() && prefix[0]==42 && prefix[1]==17;
    let seek_ok=FileSystem::seek@(opened_path,0,from_start())==ok();
    let exact=FileSystem::read_exact@(opened_path,&mut prefix,&mut status);
    let exact_ok=exact==2 && status==ok() && prefix[0]==42 && prefix[1]==17;
    File::close(opened_path);
    if !meta_ok||!size_ok||!until_ok||!seek_ok||!exact_ok{return 16;}
    let h=FileSystem::open@(CStr::literal("fixture.bin"),buffered(),&mut status);
    if h.is_null(){return 3;}
    let mut out:[u8;2]=[0,0];
    let n=File::read@(h,&mut out,&mut status);
    #[assert(n<=out.len())];
    let first=status==ok() && n==2 && out[0]==42 && out[1]==17;
    let m=hue_fs_read@(h,&mut out,&mut status);
    let last=status==end_of_file() && m==1 && out[0]==9;
    File::close(h);
    if !first || !last{return 4;}
    let raw=hue_fs_open@(CStr::literal("fixture.bin"),buffered(),&mut status);
    if raw.is_null(){return 5;}
    let k=FileSystem::read@(raw,&mut out,&mut status);
    let raw_ok=k==2 && out[0]==42 && out[1]==17;
    hue_fs_close(raw);
    if !raw_ok{return 6;}
    let missing=File::open@(CStr::literal("absent.bin"),buffered(),&mut status);
    if !missing.is_null(){File::close(missing);return 7;}
    if status!=not_found(){return 8;}
    // The fixture owns this directory and its sole file.
    if create_directory@(CStr::literal("dir"))!=ok(){return 17;}
    let directory_path:[u8;3]=[100,105,114];
    let item_path:[u8;8]=[100,105,114,47,105,116,101,109];
    let item=FileSystem::create_path@(&item_path,buffered(),&mut status);
    if item.is_null(){return 18;}
    File::close(item);
    let mut info=FileMetadata{bytes:0,modified_seconds:0,kind:0};
    if path_metadata_bytes@(&directory_path,&mut info)!=ok()||info.kind!=2{return 19;}
    let directory=Directory::open@(CStr::literal("dir"),&mut status);
    if directory.is_null(){return 20;}
    let mut short:[u8;1]=[99];
    let first_count=FileSystem::next_entry@(directory,&mut short,&mut status);
    let retry_ok=first_count==0&&status==capacity_exceeded()&&short[0]==99;
    let mut name:[u8;4]=[0,0,0,0];
    let count=Directory::next@(directory,&mut name,&mut status);
    let name_ok=count==4&&status==ok()&&name[0]==105&&name[3]==109;
    let end=Directory::next@(directory,&mut name,&mut status);
    let end_ok=end==0&&status==end_of_file();
    FileSystem::close_directory(directory);
    if !retry_ok||!name_ok||!end_ok{return 21;}
    let directory=FileSystem::open_directory_path@(&directory_path,&mut status);
    if directory.is_null(){return 22;}
    Directory::close(directory);
    if remove_file@(CStr::literal("dir/item"))!=ok(){return 23;}
    if FileSystem::remove_empty_directory_path@(&directory_path)!=ok(){return 24;}
    42
}
"#;

fn fs_id(c:&hue::Check,path:&str)->usize{
    c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()
}

#[test]
fn filesystem_handle_aliases_keep_same_native_ids_and_legacy_family_on_all_hosted_projections(){
    let f=Fixture::new(HOST_HANDLES);
    let mut s=Session::default();
    for os in [SourceOs::Windows,SourceOs::Linux,SourceOs::Macos,SourceOs::Windows]{
        s.set_source_os(os);
        let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
        for (method,raw) in [("open","open"),("read","read"),("close","close"),
            ("create","create"),("create_new","create_new"),("open_path","open_path"),
            ("create_path","create_path"),("create_new_path","create_new_path"),
            ("write","write"),("seek","seek"),("position","tell"),("flush","flush"),
            ("size","size"),("metadata","metadata"),("read_exact","read_exact"),
            ("read_until","read_until"),("write_all_bytes","write_all_bytes")]{
            let id=fs_id(&c,&format!("std::fs::FileSystem::{method}"));
            assert_eq!(id,fs_id(&c,&format!("std::fs::File::{method}")));
            assert_eq!(id,fs_id(&c,&format!("std::fs::hue_fs_{raw}")));
            let sig=&c.functions[id].signature;
            assert!(sig.foreign.is_some()&&sig.permission_frame.is_some());
            assert_eq!(sig.ffi.as_ref().unwrap().symbol,format!("hue_fs_{raw}"));
        }
        for (method,alias,raw) in [("open_directory","open","open_directory"),("open_directory_path","open_path","open_directory_path"),("next_entry","next","next_entry"),("close_directory","close","close_directory")]{
            let id=fs_id(&c,&format!("std::fs::FileSystem::{method}"));
            assert_eq!(id,fs_id(&c,&format!("std::fs::Directory::{alias}")));
            assert_eq!(id,fs_id(&c,&format!("std::fs::hue_fs_{raw}")));
            assert_eq!(c.functions[id].signature.ffi.as_ref().unwrap().symbol,format!("hue_fs_{raw}"));
            assert!(c.functions[id].signature.permission_frame.is_some());
        }
        assert_ne!(fs_id(&c,"std::fs::FileSystem::close"),fs_id(&c,"std::fs::FileSystem::close_directory"));
        for method in ["path_metadata","create_directory","remove_empty_directory","remove_file","rename_no_replace","rename_replace",
            "path_metadata_bytes","create_directory_path","remove_empty_directory_path","remove_file_path","rename_no_replace_path","rename_replace_path"]{
            let id=fs_id(&c,&format!("std::fs::FileSystem::{method}"));
            assert_eq!(id,fs_id(&c,&format!("std::fs::{method}")));
            assert_eq!(c.functions[id].signature.ffi.as_ref().unwrap().symbol,format!("hue_fs_{method}"));
            assert!(c.functions[id].signature.permission_frame.is_some());
            assert!(c.project.lookup_function(0,&["std".into(),"fs".into(),format!("hue_fs_{method}")]).is_err(),"private raw path declaration exposed");
        }
        assert!(c.assumes_foreign_contracts());
    }
}

#[test]
fn filesystem_handle_aliases_preserve_nullable_and_release_checks(){
    let f=Fixture::new("");
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    let open=r#"let mut status:i32=0;let h=FileSystem::open@(CStr::literal("fixture.bin"),0,&mut status);"#;
    let guard="if h.is_null(){return;}";
    for (body,code) in [
        (format!(r#"{open}let mut out:[u8;1]=[0];File::read@(h,&mut out,&mut status);"#),"HUE-F014"),
        (format!("{open}{guard}File::close(h);hue_fs_close(h);"),"HUE-F014"),
        (format!(r#"{open}{guard}let alias=h;File::close(h);let mut out:[u8;1]=[0];FileSystem::read@(alias,&mut out,&mut status);"#),"HUE-F014"),
        (format!("{open}{guard}"),"HUE-F015"),
        (format!("{open}let _escaped=[h];"),"HUE-F015"),
        ("let _release=File::close;".into(),"HUE-F001"),
    ]{
        f.write("main.hue",format!("use std::fs::{{FileSystem,File,hue_fs_close}};use std::ffi::CStr;@fn main(){{{body}}}"));
        let c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code==code),"{body}\n{:#?}",c.diagnostics);
        assert!(native::emit(&c).is_err());
    }
}

const CUSTOM_ADAPTER:&str=r#"
use std::fs::{FileSystem,Transfer,FileMetadata};
use std::ffi::CStr;
use C "mock.c";
trusted ffi @fn mock_open(path:&CStr,mode:i32,status:&mut i32)->^mut ()
    effects:[Read(path),Write(status),Acquire(mock_close)];
trusted ffi @fn mock_read(file:^mut (),out:&mut [u8],status:&mut i32)->usize
    ens:[result<=out.len()]
    effects:[BorrowHandle(file,mock_close),Write(out),Write(status)];
trusted ffi fn mock_close(file:^mut ()) effects:[Release(file)];
trusted ffi @fn mock_create_path(path:&[u8],mode:i32,status:&mut i32)->^mut ()
    effects:[Read(path),Write(status),Acquire(mock_close)];
trusted ffi @fn mock_write(file:^mut (),data:&[u8],status:&mut i32)->usize
    ens:[result<=data.len()]
    effects:[BorrowHandle(file,mock_close),Read(data),Write(status)];
trusted ffi @fn mock_write_all_bytes(file:^mut (),data:&[u8],status:&mut i32)->usize
    ens:[result<=data.len()]
    effects:[BorrowHandle(file,mock_close),Read(data),Write(status)];
trusted ffi @fn mock_flush(file:^mut ())->i32 effects:[BorrowHandle(file,mock_close)];
trusted ffi @fn mock_open_directory(path:&CStr,status:&mut i32)->^mut ()
    effects:[Read(path),Write(status),Acquire(mock_close_directory)];
trusted ffi @fn mock_open_directory_path(path:&[u8],status:&mut i32)->^mut ()
    effects:[Read(path),Write(status),Acquire(mock_close_directory)];
trusted ffi @fn mock_next_entry(directory:^mut (),out:&mut [u8],status:&mut i32)->usize
    ens:[result<=out.len()]
    effects:[BorrowHandle(directory,mock_close_directory),Write(out),Write(status)];
trusted ffi fn mock_close_directory(directory:^mut ()) effects:[Release(directory)];
trusted ffi @fn mock_path_metadata(path:&CStr,out:&mut FileMetadata)->i32
    effects:[Read(path),Write(out)];
#[target(MockDisk)]
impl FileSystem {
    fn read_all(path:&CStr,out:&mut [u8])->Transfer {
        if out.len()==0{return Transfer{bytes:0,status:6};}
        out[0]=42;Transfer{bytes:1,status:0}
    }
    use self::mock_open as open;
    use self::mock_read as read;
    use self::mock_close as close;
    use self::mock_create_path as create_path;
    use self::mock_write as write;
    use self::mock_write_all_bytes as write_all_bytes;
    use self::mock_flush as flush;
    use self::mock_open_directory as open_directory;
    use self::mock_open_directory_path as open_directory_path;
    use self::mock_next_entry as next_entry;
    use self::mock_close_directory as close_directory;
    use self::mock_path_metadata as path_metadata;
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
    unavailable create;
    unavailable write_all;
    unavailable read_all_path;
    unavailable write_all_path;
    unavailable create_new;
    unavailable open_path;
    unavailable create_new_path;
    unavailable seek;
    unavailable position;
    unavailable size;
    unavailable metadata;
    unavailable read_exact;
    unavailable read_until;
}
"#;
const CUSTOM_C:&str=r#"
#include <stdint.h>
#include <stdlib.h>
void *mock_open(const char *path,int32_t mode,int32_t *status){
    if(path[0]!='g'||mode<0){*status=1;return NULL;}
    uint8_t *h=malloc(1);if(!h){*status=4;return NULL;}*h=42;*status=0;return h;
}
uint64_t mock_read(void *file,uint8_t *out,uint64_t cap,int32_t *status){
    *status=0;if(!cap)return 0;out[0]=*(const uint8_t*)file;return 1;
}
void mock_close(void *file){free(file);}
void *mock_create_path(const uint8_t *path,uint64_t len,int32_t mode,int32_t *status){
    if(!len||path[0]!='g'||mode<0){*status=1;return NULL;}
    uint8_t *h=malloc(1);if(!h){*status=4;return NULL;}*h=0;*status=0;return h;
}
uint64_t mock_write(void *file,const uint8_t *data,uint64_t len,int32_t *status){
    *status=0;if(!len)return 0;*(uint8_t*)file=data[len-1];return len;
}
uint64_t mock_write_all_bytes(void *file,const uint8_t *data,uint64_t len,int32_t *status){
    return mock_write(file,data,len,status);
}
int32_t mock_flush(void *file){return *(const uint8_t*)file==17?0:5;}
struct MockDirectory { uint32_t pending; };
struct FileMetadata { int64_t bytes, modified_seconds; int32_t kind; };
static void *mock_make_directory(int32_t *status){
    struct MockDirectory *d=malloc(sizeof(*d));if(!d){*status=4;return NULL;}
    d->pending=1;*status=0;return d;
}
void *mock_open_directory(const char *path,int32_t *status){
    if(path[0]!='g'){*status=1;return NULL;}return mock_make_directory(status);
}
void *mock_open_directory_path(const uint8_t *path,uint64_t len,int32_t *status){
    if(!len||path[0]!='g'){*status=1;return NULL;}return mock_make_directory(status);
}
uint64_t mock_next_entry(void *directory,uint8_t *out,uint64_t cap,int32_t *status){
    struct MockDirectory *d=directory;
    if(!d->pending){*status=7;return 0;}
    if(cap<3){*status=6;return 0;}
    out[0]='i';out[1]='t';out[2]='m';d->pending=0;*status=0;return 3;
}
void mock_close_directory(void *directory){free(directory);}
int32_t mock_path_metadata(const char *path,struct FileMetadata *out){
    out->bytes=0;out->modified_seconds=0;out->kind=0;
    if(path[0]!='g')return 1;
    out->bytes=42;out->kind=1;return 0;
}
"#;
const CUSTOM_MAIN:&str=r#"
use std::fs::{FileSystem,File,Directory,FileMetadata,read_all,read_into,write_from,ok,path_metadata,capacity_exceeded,end_of_file};
use std::ffi::CStr;
@fn main()->i32{
    let mut status:i32=0;
    let h=File::open@(CStr::literal("good"),0,&mut status);
    if h.is_null(){return 1;}
    let mut out:[u8;1]=[0];
    let n=FileSystem::read@(h,&mut out,&mut status);
    #[assert(n<=out.len())];
    let correct=n==1 && status==ok() && out[0]==42;
    let wrapped=read_into@(h,&mut out);
    #[assert(wrapped.bytes<=out.len())];
    let wrapped_ok=wrapped.bytes==1&&wrapped.status==ok()&&out[0]==42;
    File::close(h);
    if !correct||!wrapped_ok{return 2;}
    let result=read_all@(CStr::literal("good"),&mut out);
    if result.bytes!=1||result.status!=ok(){return 3;}
    let path:[u8;4]=[103,111,111,100];
    let w=FileSystem::create_path@(&path,0,&mut status);
    if w.is_null(){return 4;}
    let data:[u8;2]=[9,17];
    let written=File::write@(w,&data,&mut status);
    #[assert(written<=data.len())];
    let write_ok=written==2&&status==ok()&&FileSystem::flush@(w)==ok();
    let all=FileSystem::write_all_bytes@(w,&data,&mut status);
    let all_ok=all==2&&status==ok()&&File::flush@(w)==ok();
    let wrapped=write_from@(w,&data);
    #[assert(wrapped.bytes<=data.len())];
    let wrapped_ok=wrapped.bytes==2&&wrapped.status==ok()&&FileSystem::flush@(w)==ok();
    File::close(w);
    if !write_ok||!all_ok||!wrapped_ok{return 5;}
    let mut meta=FileMetadata{bytes:0,modified_seconds:0,kind:0};
    if path_metadata@(CStr::literal("good"),&mut meta)!=ok()||meta.bytes!=42||meta.kind!=1{return 6;}
    let directory=Directory::open@(CStr::literal("good"),&mut status);
    if directory.is_null(){return 7;}
    let mut tiny:[u8;1]=[99];
    let small=FileSystem::next_entry@(directory,&mut tiny,&mut status);
    let retry_ok=small==0&&status==capacity_exceeded()&&tiny[0]==99;
    let mut name:[u8;3]=[0,0,0];
    let count=Directory::next@(directory,&mut name,&mut status);
    let entry_ok=count==3&&status==ok()&&name[0]==105&&name[2]==109;
    let end=FileSystem::next_entry@(directory,&mut name,&mut status);
    let end_ok=end==0&&status==end_of_file();
    FileSystem::close_directory(directory);
    if !retry_ok||!entry_ok||!end_ok{return 8;}
    let directory=Directory::open_path@(&path,&mut status);
    if directory.is_null(){return 9;}
    Directory::close(directory);
    42
}
"#;
fn custom_target(f:&Fixture)->ExternalTarget{
    let mut target=ExternalTarget::new(CAbi::Win64);
    target.name=Some("MockDisk".into());
    target.capabilities.insert("fs".into());target.capabilities.insert("heap".into());
    target.modules.insert("adapter".into(),f.0.join("adapter.hue"));
    target
}

#[test]
fn selected_custom_fs_handle_family_cannot_mix_with_host_raw_or_remaining_host_methods(){
    let f=Fixture::new(CUSTOM_MAIN);
    f.write("adapter.hue",CUSTOM_ADAPTER);f.write("mock.c",CUSTOM_C);
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(custom_target(&f));
    let valid=f.check(&mut s);assert!(valid.diagnostics.is_empty(),"{:#?}",valid.diagnostics);
    for method in ["open","read","close","create_path","write","write_all_bytes","flush"]{
        let selected=fs_id(&valid,&format!("std::fs::FileSystem::{method}"));
        assert_eq!(selected,fs_id(&valid,&format!("std::fs::File::{method}")));
        assert_ne!(selected,fs_id(&valid,&format!("std::fs::hue_fs_{method}")));
    }
    for (method,alias,raw) in [("open_directory","open","open_directory"),("open_directory_path","open_path","open_directory_path"),("next_entry","next","next_entry"),("close_directory","close","close_directory")]{
        let selected=fs_id(&valid,&format!("std::fs::FileSystem::{method}"));
        assert_eq!(selected,fs_id(&valid,&format!("std::fs::Directory::{alias}")));
        assert_ne!(selected,fs_id(&valid,&format!("std::fs::hue_fs_{raw}")));
    }
    assert_ne!(fs_id(&valid,"std::fs::FileSystem::close"),fs_id(&valid,"std::fs::FileSystem::close_directory"));
    let close=fs_id(&valid,"std::fs::FileSystem::close");
    for method in ["read_into","write_from"]{
        let id=fs_id(&valid,&format!("std::fs::{method}"));
        let frame=valid.functions[id].signature.permission_frame.as_ref().unwrap();
        assert_eq!(serde_json::to_value(frame).unwrap()["handle_borrows"][0]["closer"].as_u64(),Some(close as u64));
        assert_eq!(valid.summaries[id].status,hue::VerificationStatus::Verified);
    }
    let metadata=fs_id(&valid,"std::fs::FileSystem::path_metadata");
    assert_eq!(metadata,fs_id(&valid,"std::fs::path_metadata"));
    assert_eq!(valid.functions[metadata].signature.ffi.as_ref().unwrap().symbol,"mock_path_metadata");
    let source=native::emit(&valid).unwrap();
    assert!(source.c_sources.iter().any(|(p,_)|p.ends_with("mock.c")));
    assert!(!source.c_sources.iter().any(|(p,_)|p.ends_with("fs/native.c")));
    let open=r#"let mut status:i32=0;let h=File::open@(CStr::literal("good"),0,&mut status);if h.is_null(){return;} "#;
    let wrong_close=r#"let mut status:i32=0;let h=hue_fs_open@(CStr::literal("good"),0,&mut status);if h.is_null(){return;}File::close(h);"#;
    for body in [
        format!("{open}hue_fs_close(h);"),
        format!("{open}let mut out:[u8;1]=[0];hue_fs_read@(h,&mut out,&mut status);File::close(h);"),
        format!("{open}let data:[u8;1]=[0];hue_fs_write@(h,&data,&mut status);File::close(h);"),
        format!("{open}Directory::close(h);"),
        format!("{open}let mut out:[u8;1]=[0];Directory::next@(h,&mut out,&mut status);File::close(h);"),
        r#"let mut status:i32=0;let d=Directory::open@(CStr::literal("good"),&mut status);if d.is_null(){return;}File::close(d);"#.into(),
        r#"let mut status:i32=0;let d=Directory::open@(CStr::literal("good"),&mut status);if d.is_null(){return;}let mut out:[u8;1]=[0];File::read@(d,&mut out,&mut status);Directory::close(d);"#.into(),
        r#"let mut status:i32=0;let d=Directory::open@(CStr::literal("good"),&mut status);if d.is_null(){return;}hue_fs_close_directory(d);"#.into(),
        r#"let mut status:i32=0;let d=Directory::open@(CStr::literal("good"),&mut status);if d.is_null(){return;}let mut out:[u8;1]=[0];let _r=read_into@(d,&mut out);Directory::close(d);"#.into(),
        format!("{open}File::close(h);let data:[u8;1]=[0];let _r=write_from@(h,&data);"),
        wrong_close.into(),
    ]{
        f.write("main.hue",format!("use std::fs::{{File,FileSystem,Directory,read_into,write_from,hue_fs_open,hue_fs_read,hue_fs_write,hue_fs_close,hue_fs_close_directory}};use std::ffi::CStr;@fn main(){{{body}}}"));
        let c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F014"),"{body}\n{:#?}",c.diagnostics);
        assert!(native::emit(&c).is_err());
    }
}

#[test]
fn partial_custom_filesystem_requires_explicit_missing_methods_and_rejects_reached_alias(){
    let f=Fixture::new(r#"use std::fs::{File,FileSystem};fn main()->i32{42}"#);
    let partial=r#"use std::fs::{FileSystem,Transfer};use std::ffi::CStr;
#[target(MockDisk)] impl FileSystem {
    fn read_all(path:&CStr,out:&mut [u8])->Transfer {Transfer{bytes:0,status:0}}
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
}"#;
    f.write("adapter.hue",partial);
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(custom_target(&f));
    let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).unwrap().c_sources.is_empty());
    f.write("adapter.hue",partial.replace("unavailable open;unavailable read;unavailable close;",""));
    let c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("missing: open, read, close")),"{:#?}",c.diagnostics);
    f.write("adapter.hue",partial);
    f.write("main.hue",r#"use std::fs::File;use std::ffi::CStr;@fn main(){let mut status:i32=0;let h=File::open@(CStr::literal("good"),0,&mut status);if !h.is_null(){File::close(h);}}"#);
    let c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("FileSystem::open")&&d.message.contains("explicitly unavailable")),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_err());
    f.write("adapter.hue",CUSTOM_ADAPTER);
    f.write("mock.c",CUSTOM_C);
    for (body,method) in [
        (r#"let mut status:i32=0;let h=File::create@(CStr::literal("good"),0,&mut status);if !h.is_null(){File::close(h);}"#,"create"),
        (r#"let mut status:i32=0;let h=File::open@(CStr::literal("good"),0,&mut status);if h.is_null(){return;}let _p=File::position(h,&mut status);File::close(h);"#,"position"),
        (r#"let mut status:i32=0;let h=File::open@(CStr::literal("good"),0,&mut status);if h.is_null(){return;}let _p=FileSystem::seek@(h,0,0);File::close(h);"#,"seek"),
    ]{
        f.write("main.hue",format!("use std::fs::{{File,FileSystem}};use std::ffi::CStr;@fn main(){{{body}}}"));
        let c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains(&format!("FileSystem::{method}"))&&d.message.contains("explicitly unavailable")),"{:#?}",c.diagnostics);
        assert!(native::emit(&c).is_err());
    }
    f.write("adapter.hue",CUSTOM_ADAPTER.replace("use self::mock_close as close;","unavailable close;"));
    f.write("main.hue","fn main(){}");
    let c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F013"&&d.message.contains("available concrete Release")),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_err());
    f.write("adapter.hue",CUSTOM_ADAPTER.replace("use self::mock_close_directory as close_directory;","unavailable close_directory;"));
    let c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F013"&&d.message.contains("available concrete Release")),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_err());
}

#[test]
#[ignore="requires packaged Hue C/Cranelift native tools"]
fn filesystem_handle_aliases_execute_source_free_on_host_backends(){
    let f=Fixture::new(HOST_HANDLES);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let runtime=f.0.join("runtime");fs::create_dir(&runtime).unwrap();
    for backend in ["c","cranelift"]{
        for release in [false,true]{
            let out=runtime.join(format!("{backend}-{release}.exe"));
            let mut cmd=std::process::Command::new(&cli);
            cmd.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&out);
            if release{cmd.arg("--release");}
            let build=cmd.output().unwrap();
            assert!(build.status.success(),"{} {}",String::from_utf8_lossy(&build.stdout),String::from_utf8_lossy(&build.stderr));
        }
    }
    fs::remove_file(f.0.join("main.hue")).unwrap();
    for backend in ["c","cranelift"]{
        for release in [false,true]{
            let out=runtime.join(format!("{backend}-{release}.exe"));
            assert_eq!(std::process::Command::new(out).current_dir(&runtime).status().unwrap().code(),Some(42));
            assert_eq!(fs::read(runtime.join("fixture.bin")).unwrap(),[42,17,9]);
        }
    }
}

#[test]
#[ignore="requires the explicit custom target C compiler"]
fn selected_custom_fs_runs_only_its_native_adapter(){
    let f=Fixture::new(CUSTOM_MAIN);
    f.write("adapter.hue",CUSTOM_ADAPTER);f.write("mock.c",CUSTOM_C);
    let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("set mock target compiler").replace('\\',"/");
    let quoted=serde_json::to_string(&cc).unwrap();
    let profile=format!(r#"format=1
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
"#);
    f.write("mock.toml",profile);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let out=f.0.join("custom.exe");
    let build=std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--target","mock.toml","--release","--json","--out"]).arg(&out).output().unwrap();
    assert!(build.status.success(),"{} {}",String::from_utf8_lossy(&build.stdout),String::from_utf8_lossy(&build.stderr));
    let report:serde_json::Value=serde_json::from_slice(&build.stdout).unwrap();
    assert_eq!(report["native"]["c_units"],1);
    for file in ["main.hue","adapter.hue","mock.c","mock.toml"]{fs::remove_file(f.0.join(file)).unwrap();}
    assert_eq!(std::process::Command::new(out).status().unwrap().code(),Some(42));
}


#[cfg(target_os="linux")]
#[test]
#[ignore="requires native Linux /dev/full and packaged C/Cranelift tools"]
fn linux_whole_file_write_reports_delayed_buffered_close_failure(){
    assert!(std::path::Path::new("/dev/full").exists());
    let f=Fixture::new(r#"
use std::fs::{File,FileSystem,write_all,write_all_path,ok};
use std::ffi::CStr;
@fn main()->i32{
    let data:[u8;1]=[42];
    let r=File::write_all@(CStr::literal("/dev/full"),&data);
    if r.bytes!=1 || r.status==ok(){return 1;}
    let name:[u8;9]=[47,100,101,118,47,102,117,108,108];
    let dynamic=File::write_all_path@(&name,&data);
    if dynamic.bytes!=1 || dynamic.status==ok(){return 2;}
    let p=FileSystem::write_all@(CStr::literal("/dev/full"),&data);
    let a=write_all@(CStr::literal("/dev/full"),&data);
    let d=FileSystem::write_all_path@(&name,&data);
    let b=write_all_path@(&name,&data);
    if p.bytes!=1||p.status==ok()||a.bytes!=1||a.status==ok()||d.bytes!=1||d.status==ok()||b.bytes!=1||b.status==ok(){return 3;}
    42
}
"#);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for backend in ["c","cranelift"]{
        let out=f.0.join(backend);
        let build=std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--backend",backend,"--release","--out"]).arg(&out).output().unwrap();
        assert!(build.status.success(),"{} {}",String::from_utf8_lossy(&build.stdout),String::from_utf8_lossy(&build.stderr));
        assert_eq!(std::process::Command::new(out).status().unwrap().code(),Some(42));
    }
}
