use hue::{Session,Settings,native,VerificationStatus,ffi::CAbi,target::{SourceOs,ExternalTarget}};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
const METHODS:&[&str]=&["open_u64","try_send_u64","try_receive_u64","receive_u64","close","worker_id","set_name","try_submit_u64","try_latest_u64"];
struct Fixture(PathBuf);
impl Fixture{
    fn new(source:&str)->Self{
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let f=Self(std::env::temp_dir().join(format!("hue-thread-channels-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
        fs::create_dir(&f.0).unwrap();f.write("main.hue",source);f
    }
    fn write(&self,name:&str,source:&str){fs::write(self.0.join(name),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
    fn target(&self)->ExternalTarget{
        let mut t=ExternalTarget::new(CAbi::Win64);t.name=Some("MockChannels".into());
        t.capabilities.insert("heap".into());t.capabilities.insert("thread".into());
        t.modules.insert("adapter".into(),self.0.join("adapter.hue"));t
    }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn id(c:&hue::Check,path:&str)->usize{c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
const APP:&str=r#"
use std::thread::channel::{ThreadChannels,open_u64,try_send_u64,try_receive_u64,receive_u64,close,set_name,worker_id,try_submit_u64,try_latest_u64};
fn worker(n:u64)->u64{n.bit_xor(42)}
@fn ordered()->i32{
    let h=ThreadChannels::open_u64@(worker,2);
    if h.is_null(){return 1;}
    let name:[u8;4]=[116,101,115,116];let named=set_name(h,&name);let ident=worker_id(h);
    let s1=try_send_u64(h,0);let s2=ThreadChannels::try_send_u64(h,59);let full=try_send_u64(h,10);
    let mut first:u64=0;let mut second:u64=0;
    let r1=receive_u64(h,&mut first);let r2=ThreadChannels::receive_u64(h,&mut second);
    let mut guard:u64=99;
    let no_ready=try_receive_u64(h,&mut guard);let no_pending=receive_u64(h,&mut guard);
    close(h);
    if s1!=1||s2!=1||full!=0||r1!=1||r2!=1||first!=42||second!=17{return 2;}
    if no_ready!=0||no_pending!=0||guard!=99||ident==0||named>1{return 3;}
    let h=open_u64@(worker,1);if h.is_null(){return 4;}
    let submitted=try_send_u64(h,1);ThreadChannels::close(h);
    if submitted!=1{return 5;}
    42
}
@fn main()->i32{ordered@()}
"#;
const ADAPTER:&str=r#"
use std::thread::channel::ThreadChannels;
use C "mock.c";
pub trusted ffi @fn mock_open_u64(worker:fn(u64)->u64,capacity:usize)->^mut ()
    req:[capacity>0] effects:[Start(worker),Acquire(mock_close),Dealloc];
pub trusted ffi fn mock_try_send_u64(channel:^mut (),input:u64)->u8
    ens:[result<=1] effects:[BorrowHandle(channel,mock_close)];
pub trusted ffi fn mock_try_receive_u64(channel:^mut (),output:&mut u64)->u8
    ens:[result<=1] effects:[BorrowHandle(channel,mock_close),Write(output)];
pub trusted ffi fn mock_receive_u64(channel:^mut (),output:&mut u64)->u8
    ens:[result<=1] effects:[BorrowHandle(channel,mock_close),Write(output)];
pub trusted ffi fn mock_close(channel:^mut ()) effects:[Release(channel)];
pub trusted ffi fn mock_worker_id(channel:^mut ())->u64 effects:[BorrowHandle(channel,mock_close)];
pub trusted ffi fn mock_set_name(channel:^mut (),name:&[u8])->u8 effects:[BorrowHandle(channel,mock_close),Read(name)];
pub trusted ffi fn mock_try_submit_u64(channel:^mut (),input:u64)->u8 effects:[BorrowHandle(channel,mock_close)];
pub trusted ffi fn mock_try_latest_u64(channel:^mut (),output:&mut u64)->u8 effects:[BorrowHandle(channel,mock_close),Write(output)];
pub trusted ffi fn mock_wait_ready(channel:^mut (),count:u64)->u8 effects:[BorrowHandle(channel,mock_close)];
pub trusted ffi fn mock_current_id()->u64 effects:[];
pub trusted ffi fn mock_pause() effects:[];
#[target(MockChannels)] impl ThreadChannels{
    use self::mock_open_u64 as open_u64;
    use self::mock_try_send_u64 as try_send_u64;
    use self::mock_try_receive_u64 as try_receive_u64;
    use self::mock_receive_u64 as receive_u64;
    use self::mock_close as close;
    use self::mock_worker_id as worker_id;
    use self::mock_set_name as set_name;
    use self::mock_try_submit_u64 as try_submit_u64;
    use self::mock_try_latest_u64 as try_latest_u64;
}
"#;
const MISSING:&str=r#"
use std::thread::channel::ThreadChannels;
#[target(MockChannels)] impl ThreadChannels{
    unavailable open_u64;unavailable try_send_u64;unavailable try_receive_u64;unavailable receive_u64;
    unavailable close;unavailable worker_id;unavailable set_name;unavailable try_submit_u64;unavailable try_latest_u64;
}
"#;
// An explicitly registered local Win32 adapter, not an implicit standard
// library fallback. Reuses the reviewed native queue and real worker algorithm
// under distinct entry names; registry functions are not exposed as Hue
// provider slots. Test-only ready probe observes completion under the actual
// queue lock, so the latest-result witness isn't timing-dependent.
fn mock_c()->String{
    let mut text=String::new();
    for method in METHODS{text.push_str(&format!("#define hue_std_channel_{method} mock_{method}
"));}
    text.push_str(include_str!("../std/src/thread/channel.c"));
    text.push_str(r#"
uint8_t mock_wait_ready(void *opaque,uint64_t count) {
    struct channel_u64 *channel=opaque;
    for(unsigned i=0;i<2000;++i){
        enter(channel);const bool ready=channel->ready>=count;leave(channel);
        if(ready)return 1;
        Sleep(1);
    }
    return 0;
}
uint64_t mock_current_id(void){return GetCurrentThreadId();}
void mock_pause(void){Sleep(50);}
"#);
    text
}
fn custom_fixture(f:&Fixture){
    f.write("adapter.hue",ADAPTER);f.write("mock.c",&mock_c());
    f.write("host.h",include_str!("../std/src/thread/host.h"));
    f.write("identity.h",include_str!("../std/src/thread/identity.h"));
    f.write("channel.h",include_str!("../std/src/thread/channel.h"));
}
const CUSTOM_LATEST:&str=r#"
use adapter::{mock_wait_ready,mock_current_id,mock_pause};
@fn latest()->i32{
    let h=open_u64@(worker,2);
    if h.is_null(){return 6;}
    let ident=worker_id(h);let caller=mock_current_id();
    let s1=try_send_u64(h,0);
    let mut s2=ThreadChannels::try_submit_u64(h,59);
    let mut attempts:usize=0;
    while s2==0&&attempts<10{mock_pause();s2=try_submit_u64(h,59);attempts+=1;}
    if s1!=1||s2!=1||mock_wait_ready(h,2)!=1{close(h);return 7;}
    let mut output:u64=99;let mut got=try_latest_u64(h,&mut output);
    let mut waited:usize=0;
    while got==0&&waited<10{mock_pause();got=ThreadChannels::try_latest_u64(h,&mut output);waited+=1;}
    let mut guard:u64=88;let empty=try_receive_u64(h,&mut guard);
    let first=try_send_u64(h,1);let second=try_send_u64(h,2);let full=try_send_u64(h,3);
    close(h);
    if ident==0||ident==caller||got!=1||output!=17||empty!=0||guard!=88||first!=1||second!=1||full!=0{return 8;}
    42
}
@fn main()->i32{let first=ordered@();if first!=42{return first;}latest@()}
"#;

#[test]
fn standard_scalar_channels_preserve_selected_native_ids_capacity_and_effects(){
    let f=Fixture::new(APP);let mut s=Session::default();s.set_proof_cache_path(f.0.join("proof.cache"));
    for os in [SourceOs::Windows,SourceOs::Linux,SourceOs::Macos,SourceOs::Windows]{
        s.set_source_os(os);let c=f.check(&mut s);valid(&c);
        for method in METHODS{
            let i=id(&c,&format!("std::thread::channel::ThreadChannels::{method}"));
            assert_eq!(i,id(&c,&format!("std::thread::channel::{method}")));
            assert_eq!(i,id(&c,&format!("std::thread::channel::hue_std_channel_{method}")));
            assert!(c.functions[i].signature.foreign.is_some());
        }
        let open=id(&c,"std::thread::channel::open_u64");let close=id(&c,"std::thread::channel::close");
        let a=serde_json::to_value(c.functions[open].signature.permission_frame.as_ref().unwrap()).unwrap();
        assert_eq!(a["started_callbacks"],serde_json::json!([0]));assert_eq!(a["allocates"],true);assert_eq!(a["deallocates"],true);
        for method in ["try_send_u64","try_receive_u64","receive_u64","worker_id","set_name","try_submit_u64","try_latest_u64"]{
            let i=id(&c,&format!("std::thread::channel::{method}"));
            let a=serde_json::to_value(c.functions[i].signature.permission_frame.as_ref().unwrap()).unwrap();
            assert_eq!(a["handle_borrows"][0]["closer"].as_u64(),Some(close as u64));
        }
        let n=native::emit(&c).unwrap();assert!(n.c_sources.iter().any(|(p,_)|p.ends_with("thread/channel.c")));
    }
    f.write("main.hue",&APP.replace("open_u64@(worker,2)","open_u64@(worker,0)"));
    let c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
}

#[test]
fn custom_channel_raw_host_and_registry_are_unavailable_but_selected_queue_is_lazy(){
    let f=Fixture::new(APP);custom_fixture(&f);let mut s=Session::default();
    s.set_source_os(SourceOs::Other);s.set_external_target(f.target());
    let c=f.check(&mut s);valid(&c);
    for method in METHODS{
        let i=id(&c,&format!("std::thread::channel::ThreadChannels::{method}"));
        assert_eq!(i,id(&c,&format!("std::thread::channel::{method}")));
        assert_eq!(i,id(&c,&format!("adapter::mock_{method}")));
        assert_ne!(i,id(&c,&format!("std::thread::channel::hue_std_channel_{method}")));
    }
    let n=native::emit(&c).unwrap();assert_eq!(n.c_sources.len(),1);assert!(n.c_sources[0].0.ends_with("mock.c"));
    let raw=r#"use std::thread::channel::{hue_std_channel_open_u64,hue_std_channel_close};
fn worker(n:u64)->u64{n}
@fn hidden(){let h=hue_std_channel_open_u64@(worker,1);if !h.is_null(){hue_std_channel_close(h);}}"#;
    for source in [
        format!("{raw}@fn main(){{hidden@();}}"),
        format!("{raw}@fn main(){{let cb=hidden;cb@();}}"),
        format!("{raw}trusted ffi export @fn expose(){{hidden@();}}fn main(){{}}"),
    ] {
        f.write("main.hue",&source);let mut c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-PKG004"&&d.message.contains("no hosted thread backend")),"{:#?}",c.diagnostics);
        c.diagnostics.clear();assert!(native::emit(&c).is_err());
    }
    f.write("main.hue","use std::thread::Thread;fn main(){let x=Thread::pump(1);}");
    let mut c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("ThreadRegistry")&&d.message.contains("pump")),"{:#?}",c.diagnostics);
    c.diagnostics.clear();assert!(native::emit(&c).is_err());
    f.write("main.hue",&format!("{raw}use std::thread::channel::open_u64;fn main()->i32{{42}}"));
    let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
    f.write("adapter.hue",MISSING);let c=f.check(&mut s);valid(&c);
    let missing=id(&c,"std::thread::channel::open_u64");assert_eq!(c.summaries[missing].status,VerificationStatus::Unavailable);
    assert!(c.functions[missing].signature.permission_frame.is_none()&&c.functions[missing].signature.foreign.is_none());
    assert!(native::emit(&c).unwrap().c_sources.is_empty());
    f.write("main.hue",APP);let mut c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("ThreadChannels::open_u64")&&d.message.contains("unavailable")),"{:#?}",c.diagnostics);
    c.diagnostics.clear();assert!(native::emit(&c).is_err());
    f.write("adapter.hue","fn unused(){}");
    let c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("provider 'ThreadChannels' has no implementation")),"{:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
    f.write("adapter.hue",&ADAPTER.replace("use self::mock_close as close;","unavailable close;"));f.write("main.hue","fn main(){}");
    let c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F013"&&d.message.contains("concrete Release")),"{:#?}",c.diagnostics);
}

#[test]
fn channel_handle_families_and_worker_proofs_cannot_be_mixed(){
    let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    let imports="use std::thread::{ThreadJobs,launch,shutdown};use std::thread::channel::{open_u64,close,receive_u64};fn worker(n:u64)->u64{n}";
    let start="let h=open_u64@(worker,1);if h.is_null(){return;}";
    for body in [
        format!("{start}ThreadJobs::close(h);"),
        format!("{start}shutdown(h);"),
        format!("{start}close(h);close(h);"),
        format!("{start}let alias=h;close(h);let mut n:u64=0;receive_u64(alias,&mut n);"),
        "let h=ThreadJobs::start_u64@(worker,42);if !h.is_null(){close(h);}".into(),
        "let h=launch@(worker,1);if !h.is_null(){close(h);}".into(),
    ] {
        f.write("main.hue",&format!("{imports}@fn main(){{{body}}}"));let c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F014"),"{body}: {:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
    }
    f.write("main.hue","use std::thread::channel::{open_u64,close};static mut shared:u64=0;fn worker(n:u64)->u64{shared=n;n}@fn main(){let h=open_u64@(worker,1);if !h.is_null(){close(h);}}");
    let c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F018"),"{:#?}",c.diagnostics);
}

#[cfg(windows)]
#[test]
#[ignore="requires packaged native Hue toolchains"]
fn hosted_scalar_channel_executes_source_free_both_backends(){
    let f=Fixture::new(APP);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for backend in ["c","cranelift"]{for release in [false,true]{
        let out=f.0.join(format!("{backend}-{release}.exe"));let mut cmd=std::process::Command::new(&cli);
        cmd.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&out);if release{cmd.arg("--release");}
        let b=cmd.output().unwrap();assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
    }}
    fs::remove_file(f.0.join("main.hue")).unwrap();
    for backend in ["c","cranelift"]{for release in [false,true]{assert_eq!(std::process::Command::new(f.0.join(format!("{backend}-{release}.exe"))).status().unwrap().code(),Some(42));}}
}

#[cfg(windows)]
#[test]
#[ignore="requires explicit local Win32 mock C toolchain"]
fn selected_custom_channel_runs_real_worker_ordered_and_latest_source_free(){
    let f=Fixture::new(&format!("{}{CUSTOM_LATEST}",APP.replace("@fn main()->i32{ordered@()}","")));custom_fixture(&f);
    let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("local mock C compiler").replace('\\',"/");let q=serde_json::to_string(&cc).unwrap();
    let profile=format!(r#"format=1
name="MockChannels"
arch="x86_64"
abi="win64"
data_layout="llp64-le"
os="none"
environment="hosted"
backend="c"
capabilities=["heap","thread"]
entry="hue"
[modules]
adapter="adapter.hue"
[toolchain]
cc=[{q},"--target=x86_64-w64-windows-gnu"]
linker=[{q},"--target=x86_64-w64-windows-gnu"]
"#);f.write("target.toml",&profile);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let out=f.0.join("custom.exe");
    let b=std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--target","target.toml","--release","--json","--out"]).arg(&out).output().unwrap();
    assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
    let report:serde_json::Value=serde_json::from_slice(&b.stdout).unwrap();assert_eq!(report["native"]["c_units"],1);
    for file in ["main.hue","adapter.hue","mock.c","host.h","identity.h","channel.h","target.toml"]{fs::remove_file(f.0.join(file)).unwrap();}
    assert_eq!(std::process::Command::new(out).status().unwrap().code(),Some(42));
}

#[test]
fn scalar_channel_provider_does_not_extend_ape_or_freestanding_native_authority(){
    use hue::resolve::{PackageGraph,SourcePackage,PackageKind,TargetKind};
    let f=Fixture::new("use std::thread::channel::open_u64;fn main()->i32{42}");
    let graph=PackageGraph{name:"ape_channels".into(),root:SourcePackage{entry:f.0.join("main.hue"),source_root:f.0.clone(),kind:PackageKind::Exe,dependencies:Default::default()},
        dependencies:Default::default(),target:Some(TargetKind::Hosted),firmware:None,ape:true,forbid_heap:false, asset_limits: Default::default(),native_interfaces:Default::default(),package_dirs:[f.0.clone()].into()};
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    valid(&s.check_package(&graph,Settings::default()));
    f.write("main.hue",APP);let c=s.check_package(&graph,Settings::default());
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-PKG004"&&d.message.contains("explicit native provider method bindings")),"{:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
    f.write("main.hue",&format!("#[target(freestanding)]\n{APP}"));
    let c=f.check(&mut Session::default());assert!(c.diagnostics.iter().any(|d|d.message.contains("requires a hosted target")),"{:#?}",c.diagnostics);
}
