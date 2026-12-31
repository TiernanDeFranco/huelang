use hue::{Session,Settings,native,VerificationStatus,ffi::CAbi,target::{SourceOs,ExternalTarget}};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new(source:&str)->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let f=Self(std::env::temp_dir().join(format!("hue-async-file-provider-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
        fs::create_dir(&f.0).unwrap();f.write("main.hue",source);f
    }
    fn write(&self,name:&str,source:&str){fs::write(self.0.join(name),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
    fn target(&self)->ExternalTarget{
        let mut t=ExternalTarget::new(CAbi::Win64);t.name=Some("MockAsyncFiles".into());
        t.capabilities.insert("heap".into());t.capabilities.insert("fs".into());
        t.modules.insert("adapter".into(),self.0.join("adapter.hue"));t
    }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn id(c:&hue::Check,path:&str)->usize{c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
const METHODS:&[&str]=&["start_read","poll_read","request_cancel","close_read"];
const HOST:&str=r#"
use std::fs::async_io::{AsyncFileReads,start_read,poll_read,request_cancel,close_read};
use std::ffi::CStr;
@fn main()->i32 {
    let mut status:i32=0;
    let h=AsyncFileReads::start_read@(CStr::literal("fixture.bin"),4,&mut status);
    if h.is_null(){return 1;}
    let mut out:[u8;4]=[0,0,0,0];
    let n=poll_read(h,&mut out,&mut status);#[assert(n<=out.len())];
    let x=request_cancel(h);#[assert(x<=1)];
    close_read(h);
    42
}
"#;
const ADAPTER:&str=r#"
use std::fs::async_io::AsyncFileReads;
use std::ffi::CStr;
use C "mock.c";
pub trusted ffi @fn mock_async_start_read(path:&CStr,capacity:usize,status:&mut i32)->^mut ()
    effects:[Read(path),Write(status),Dealloc,Acquire(mock_async_close_read)];
pub trusted ffi fn mock_async_poll_read(handle:^mut (),out:&mut [u8],status:&mut i32)->usize
    ens:[result<=out.len()] effects:[BorrowHandle(handle,mock_async_close_read),Write(out),Write(status)];
pub trusted ffi fn mock_async_request_cancel(handle:^mut ())->u8
    ens:[result<=1] effects:[BorrowHandle(handle,mock_async_close_read)];
pub trusted ffi fn mock_async_close_read(handle:^mut ()) effects:[Release(handle)];
pub trusted ffi fn mock_wait_entered()->u8 effects:[];
pub trusted ffi fn mock_unblock() effects:[];
pub trusted ffi fn mock_closed()->u8 effects:[];
pub trusted ffi fn mock_pause() effects:[];
#[target(MockAsyncFiles)] impl AsyncFileReads {
    use self::mock_async_start_read as start_read;
    use self::mock_async_poll_read as poll_read;
    use self::mock_async_request_cancel as request_cancel;
    use self::mock_async_close_read as close_read;
}
"#;
const MISSING:&str=r#"
use std::fs::async_io::AsyncFileReads;
#[target(MockAsyncFiles)] impl AsyncFileReads {
    unavailable start_read; unavailable poll_read; unavailable request_cancel; unavailable close_read;
}
"#;
const RAW:&str=r#"
use std::fs::async_io::{hue_fs_async_start_read,hue_fs_async_close_read};
use std::ffi::CStr;
@fn hidden() {
    let mut status:i32=0;let h=hue_fs_async_start_read@(CStr::literal("fixture.bin"),1,&mut status);
    if !h.is_null(){hue_fs_async_close_read(h);}
}
"#;
// Test-only selected adapter: explicitly compiles the reviewed worker
// algorithm using renamed private symbols and this independent native
// file-open/read/close service. Actual Win32 worker and actual stdio file
// reads, with a controlled gate in the blocked fixture to test publication.
// No native standard-library file or thread source is linked implicitly.
fn mock_c()->String {
    let prefix=r#"
#define hue_fs_async_start_read mock_async_start_read
#define hue_fs_async_poll_read mock_async_poll_read
#define hue_fs_async_request_cancel mock_async_request_cancel
#define hue_fs_async_close_read mock_async_close_read
#define hue_fs_open mock_file_open
#define hue_fs_read_all_into mock_file_read
#define hue_fs_close mock_file_close
"#;
    let worker=include_str!("../std/src/fs/async_read.c").replace("../thread/host.h","host.h");
    let platform=r#"
#include <stdio.h>
struct mock_file {FILE *stream;bool blocked;};
static _Atomic bool entered,finish,closed;
void *mock_file_open(const char *path,int32_t buffered,int32_t *status){
    (void)buffered;
    FILE *stream=fopen(path,"rb");
    if(!stream){*status=1;return NULL;}
    struct mock_file *file=malloc(sizeof(*file));
    if(!file){fclose(stream);*status=4;return NULL;}
    file->stream=stream;file->blocked=strcmp(path,"blocked.bin")==0;
    *status=0;return file;
}
uint64_t mock_file_read(void *handle,uint8_t *out,uint64_t capacity,int32_t *status){
    struct mock_file *file=handle;
    if(file->blocked){
        atomic_store(&entered,true);
        while(!atomic_load(&finish)){Sleep(1);}
    }
    size_t n=fread(out,1,(size_t)capacity,file->stream);
    if(ferror(file->stream))*status=5;
    else if(n==capacity && fgetc(file->stream)!=EOF)*status=6;
    else *status=0;
    return n;
}
void mock_file_close(void *handle){
    struct mock_file *file=handle;
    const bool blocked=file->blocked;fclose(file->stream);free(file);
    if(blocked)atomic_store(&closed,true);
}
uint8_t mock_wait_entered(void){
    for(unsigned i=0;i<2000;++i){if(atomic_load(&entered))return 1;Sleep(1);}
    return 0;
}
void mock_unblock(void){atomic_store(&finish,true);}
uint8_t mock_closed(void){return atomic_load(&closed);}
void mock_pause(void){Sleep(50);}
"#;
    format!("{prefix}
{worker}
{platform}")
}
fn custom_fixture(f:&Fixture){
    f.write("adapter.hue",ADAPTER);f.write("mock.c",&mock_c());
    f.write("host.h",include_str!("../std/src/thread/host.h"));
}
const ASYNC_APP:&str=r#"
use std::ffi::CStr;
use std::fs::{not_found,capacity_exceeded};
use std::fs::async_io::{AsyncFileReads,start_read,poll_read,request_cancel,close_read,pending,cancelled,destination_too_small};
use adapter::{mock_wait_entered,mock_unblock,mock_closed,mock_pause};
@fn completed_read()->i32 {
    let mut status:i32=0;
    let missing=start_read@(CStr::literal("missing.bin"),4,&mut status);
    if !missing.is_null(){close_read(missing);return 1;}
    if status!=not_found(){return 2;}
    let h=AsyncFileReads::start_read@(CStr::literal("fixture.bin"),4,&mut status);
    if h.is_null(){return 3;}
    let mut short:[u8;1]=[99];let mut n=poll_read(h,&mut short,&mut status);
    let mut tries:usize=0;
    while status==pending()&&tries<10{mock_pause();n=poll_read(h,&mut short,&mut status);tries+=1;}
    if status!=destination_too_small()||n!=0||short[0]!=99{close_read(h);return 4;}
    let mut out:[u8;5]=[0,0,0,0,99];
    let n=AsyncFileReads::poll_read(h,&mut out,&mut status);
    let first_status=status;
    let repeat=poll_read(h,&mut out,&mut status);
    let requested=request_cancel(h);
    close_read(h);
    if n!=4||repeat!=4||first_status!=capacity_exceeded()||status!=first_status||requested!=0{return 5;}
    if out[0]!=97||out[1]!=98||out[2]!=99||out[3]!=100||out[4]!=99{return 6;}

    42
}
@fn blocked_read()->i32 {
    let mut status:i32=0;
    let blocked=start_read@(CStr::literal("blocked.bin"),4,&mut status);
    if blocked.is_null(){return 7;}
    if mock_wait_entered()==0{mock_unblock();close_read(blocked);return 8;}
    let flag=AsyncFileReads::request_cancel(blocked);
    let mut scratch:[u8;4]=[91,92,93,94];
    let during=poll_read(blocked,&mut scratch,&mut status);
    let during_status=status;let closed_before=mock_closed();
    mock_unblock();
    if flag!=1||during!=0||during_status!=pending()||closed_before!=0{
        close_read(blocked);return 9;
    }
    let mut count=poll_read(blocked,&mut scratch,&mut status);let mut waited:usize=0;
    while status==pending()&&waited<10{
        mock_pause();count=poll_read(blocked,&mut scratch,&mut status);waited+=1;
    }
    let result_status=status;let closed_after=mock_closed();
    AsyncFileReads::close_read(blocked);
    if count!=0||result_status!=cancelled()||closed_after!=1{return 10;}
    if scratch[0]!=91||scratch[1]!=92||scratch[2]!=93||scratch[3]!=94{return 11;}
    42
}
@fn main()->i32 {
    let completed=completed_read@();
    if completed!=42{return completed;}
    blocked_read@()
}
"#;

#[test]
fn hosted_async_aliases_share_native_ids_effects_and_selected_sources(){
    let f=Fixture::new(HOST);let mut s=Session::default();
    s.set_proof_cache_path(f.0.join("proof.cache"));
    for os in [SourceOs::Windows,SourceOs::Linux,SourceOs::Macos,SourceOs::Windows]{
        s.set_source_os(os);let c=f.check(&mut s);valid(&c);
        for method in METHODS{
            let selected=id(&c,&format!("std::fs::async_io::AsyncFileReads::{method}"));
            assert_eq!(selected,id(&c,&format!("std::fs::async_io::{method}")));
            assert_eq!(selected,id(&c,&format!("std::fs::async_io::hue_fs_async_{method}")));
            assert!(c.functions[selected].signature.foreign.is_some());
        }
        let open=id(&c,"std::fs::async_io::start_read");
        let a=serde_json::to_value(c.functions[open].signature.permission_frame.as_ref().unwrap()).unwrap();
        assert_eq!(a["reads"][0]["parameter"],0);assert_eq!(a["writes"][0]["parameter"],2);
        assert_eq!(a["allocates"],true);assert_eq!(a["deallocates"],true);
        assert!(a["started_callbacks"].is_null()||a["started_callbacks"]==serde_json::json!([]));
        let close=id(&c,"std::fs::async_io::close_read");
        for method in ["poll_read","request_cancel"]{
            let i=id(&c,&format!("std::fs::async_io::{method}"));
            let m=serde_json::to_value(c.functions[i].signature.permission_frame.as_ref().unwrap()).unwrap();
            assert_eq!(m["handle_borrows"][0]["closer"].as_u64(),Some(close as u64));
        }
        let n=native::emit(&c).unwrap();
        assert!(n.c_sources.iter().any(|(p,_)|p.ends_with("fs/native.c")));
        assert!(n.c_sources.iter().any(|(p,_)|p.ends_with("fs/async_read.c")));
    }
}

#[test]
fn custom_async_selection_is_lazy_and_raw_host_fallback_fails_even_if_diagnostics_cleared(){
    let f=Fixture::new(HOST);custom_fixture(&f);let mut s=Session::default();
    s.set_source_os(SourceOs::Other);s.set_external_target(f.target());
    let c=f.check(&mut s);valid(&c);
    for method in METHODS{
        let i=id(&c,&format!("std::fs::async_io::AsyncFileReads::{method}"));
        assert_eq!(i,id(&c,&format!("std::fs::async_io::{method}")));
        assert_eq!(i,id(&c,&format!("adapter::mock_async_{method}")));
        assert_ne!(i,id(&c,&format!("std::fs::async_io::hue_fs_async_{method}")));
    }
    let n=native::emit(&c).unwrap();assert_eq!(n.c_sources.len(),1);assert!(n.c_sources[0].0.ends_with("mock.c"));
    for call in ["@fn main(){hidden@();}","@fn main(){let cb=hidden;cb@();}","trusted ffi export @fn expose(){hidden@();} fn main(){}"]{
        f.write("main.hue",&format!("{RAW}{call}"));let mut c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-PKG004"&&d.message.contains("no hosted filesystem backend")),"{:#?}",c.diagnostics);
        c.diagnostics.clear();assert!(native::emit(&c).is_err());
    }
    f.write("main.hue",&format!("{RAW}use std::fs::async_io::start_read;fn main()->i32{{42}}"));
    let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
    f.write("adapter.hue",MISSING);
    let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
    let missing=id(&c,"std::fs::async_io::start_read");
    assert_eq!(c.summaries[missing].status,VerificationStatus::Unavailable);
    assert!(c.functions[missing].signature.permission_frame.is_none()&&c.functions[missing].signature.foreign.is_none());
    f.write("main.hue",HOST);let mut c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("AsyncFileReads::start_read")&&d.message.contains("explicitly unavailable")),"{:#?}",c.diagnostics);
    c.diagnostics.clear();assert!(native::emit(&c).is_err());
    f.write("adapter.hue","fn unused(){}");
    let c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("provider 'AsyncFileReads' has no implementation")),"{:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
    f.write("adapter.hue",&ADAPTER.replace("use self::mock_async_close_read as close_read;","unavailable close_read;"));f.write("main.hue","fn main(){}");
    let c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F013"&&d.message.contains("concrete Release")),"{:#?}",c.diagnostics);
}

#[test]
fn async_handles_cannot_mix_with_sync_directory_thread_or_released_handles(){
    let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    const IMPORTS:&str="use std::ffi::CStr;use std::fs::{File,Directory};use std::fs::async_io::{start_read,poll_read,request_cancel,close_read};use std::thread::ThreadJobs;fn worker(n:u64)->u64{n}";
    let opened=r#"let mut status:i32=0;let h=start_read@(CStr::literal("fixture.bin"),4,&mut status);if h.is_null(){return;}"#;
    for body in [
        format!("{opened}File::close(h);"),
        format!("{opened}Directory::close(h);"),
        format!("{opened}ThreadJobs::close(h);"),
        format!("{opened}close_read(h);request_cancel(h);"),
        format!("{opened}close_read(h);close_read(h);"),
        r#"let mut status:i32=0;let h=File::open@(CStr::literal("fixture.bin"),0,&mut status);if !h.is_null(){close_read(h);}"#.into(),
        r#"let mut status:i32=0;let h=Directory::open@(CStr::literal("."),&mut status);if !h.is_null(){close_read(h);}"#.into(),
        "let h=ThreadJobs::start_u64@(worker,42);if !h.is_null(){close_read(h);}".into(),
    ]{
        f.write("main.hue",&format!("{IMPORTS}@fn main(){{{body}}}"));let c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F014"),"{body}: {:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
    }
}

#[cfg(windows)]
#[test]
#[ignore="requires explicit local Win32 mock C toolchain"]
fn custom_selected_async_worker_reads_real_files_and_confirms_cancellation_before_publish(){
    let f=Fixture::new(ASYNC_APP);custom_fixture(&f);f.write("fixture.bin","abcdef");f.write("blocked.bin","abcd");
    let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("local mock C compiler").replace('\\',"/");
    let q=serde_json::to_string(&cc).unwrap();
    let profile=format!(r#"format=1
name="MockAsyncFiles"
arch="x86_64"
abi="win64"
data_layout="llp64-le"
os="none"
environment="hosted"
backend="c"
capabilities=["heap","fs"]
entry="hue"
[modules]
adapter="adapter.hue"
[toolchain]
cc=[{q},"--target=x86_64-w64-windows-gnu"]
linker=[{q},"--target=x86_64-w64-windows-gnu"]
"#);
    f.write("target.toml",&profile);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let out=f.0.join("custom.exe");
    let b=std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--target","target.toml","--release","--json","--out"]).arg(&out).output().unwrap();
    assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
    let report:serde_json::Value=serde_json::from_slice(&b.stdout).unwrap();assert_eq!(report["native"]["c_units"],1);
    for file in ["main.hue","adapter.hue","mock.c","host.h","target.toml"]{fs::remove_file(f.0.join(file)).unwrap();}
    assert_eq!(std::process::Command::new(out).current_dir(&f.0).status().unwrap().code(),Some(42));
}

#[test]
fn async_provider_does_not_expand_ape_or_pure_external_native_authority(){
    use hue::resolve::{PackageGraph,SourcePackage,PackageKind,TargetKind};
    let f=Fixture::new("use std::fs::async_io::start_read;fn main()->i32{42}");
    let graph=PackageGraph{name:"ape_async_read".into(),root:SourcePackage{entry:f.0.join("main.hue"),source_root:f.0.clone(),kind:PackageKind::Exe,dependencies:Default::default()},
        dependencies:Default::default(),target:Some(TargetKind::Hosted),firmware:None,ape:true,forbid_heap:false, asset_limits: Default::default(),native_interfaces:Default::default(),package_dirs:[f.0.clone()].into()};
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    valid(&s.check_package(&graph,Settings::default()));
    f.write("main.hue",HOST);
    let c=s.check_package(&graph,Settings::default());
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-PKG004"&&d.message.contains("explicit native provider method bindings")),"{:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
    custom_fixture(&f);
    let mut t=f.target();t.abi=CAbi::Sysv64;t.environment=TargetKind::Freestanding;t.capabilities.remove("heap");
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(t);
    let c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-PKG004"||d.code=="HUE-PKG002"),"{:#?}",c.diagnostics);
    assert!(native::emit_c_external_freestanding(&c,native::Optimizations::default(),"board_main").is_err());
}
