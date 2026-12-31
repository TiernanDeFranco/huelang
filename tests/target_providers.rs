use hue::{Session,Settings,native, target::{SourceOs,ExternalTarget}, ffi::CAbi};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture {
    fn new(source:&str)->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let f=Self(std::env::temp_dir().join(format!("hue-providers-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
        fs::create_dir(&f.0).unwrap();f.write("main.hue",source);f
    }
    fn write(&self,file:&str,source:&str){fs::write(self.0.join(file),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const SELECTED:&str=r#"
provider FileSystem { fn value(n:i32)->i32; }
#[target(Windows)] impl FileSystem { fn value(n:i32)->i32 { if n==0 { 42 } else { n } } }
#[target(Linux)] impl FileSystem { fn value(n:i32)->i32 { if n==0 { 17 } else { n } } }
fn main()->i32 { FileSystem::value(0) }
"#;
#[test]
fn selected_target_is_direct_static_function_and_switching_warm_session_is_safe(){
    let f=Fixture::new(SELECTED);let mut s=Session::default();
    s.set_source_os(SourceOs::Windows);let win=f.check(&mut s);assert!(win.diagnostics.is_empty(),"{:#?}",win.diagnostics);
    let id=win.project.lookup_function(0,&["FileSystem".into(),"value".into()]).unwrap();
    assert_eq!(win.project.functions[id].function.params.len(),1);
    assert_eq!(win.project.functions.iter().filter(|f|f.function.name.starts_with("provider(")).count(),1);
    let c_win=native::emit(&win).unwrap().units;
    s.set_source_os(SourceOs::Linux);let linux=f.check(&mut s);assert!(linux.diagnostics.is_empty(),"{:#?}",linux.diagnostics);
    let c_linux=native::emit(&linux).unwrap().units;assert_ne!(c_win,c_linux);
    s.set_source_os(SourceOs::Windows);let again=f.check(&mut s);assert!(again.diagnostics.is_empty(),"{:#?}",again.diagnostics);assert_eq!(native::emit(&again).unwrap().units,c_win);
}
#[test]
fn missing_provider_only_diagnosed_at_method_use_and_not_import(){
    let f=Fixture::new("provider Clock {fn time()->u64;} use Clock::time; fn main()->i32{0}");
    let mut s=Session::default();
    let unused=f.check(&mut s);assert!(unused.diagnostics.is_empty(),"{:#?}",unused.diagnostics);assert!(native::emit(&unused).is_ok());
    f.write("main.hue","provider Clock{fn time()->u64;} use Clock::time; fn main()->i32{if time()==0{0}else{1}}");
    let used=f.check(&mut s);assert!(used.diagnostics.iter().any(|d|d.message.contains("has no implementation")),"{:#?}",used.diagnostics);
}
#[test]
fn duplicate_missing_extra_or_wrong_signature_and_self_rejected(){
    for (source,needle) in [
        ("provider A{fn f()->i32;} #[target(Windows)] impl A{fn f()->i32{1}} #[target(Windows)] impl A{fn f()->i32{2}} fn main()->i32{0}","duplicate selected"),
        ("provider A{fn f()->i32;fn g()->i32;} #[target(Windows)] impl A{fn f()->i32{1}} fn main()->i32{0}","missing"),
        ("provider A{fn f()->i32;} #[target(Windows)] impl A{fn f()->i32{1}fn g()->i32{0}} fn main()->i32{0}","not declared"),
        ("provider A{fn f(x:i32)->i32;} #[target(Windows)] impl A{fn f(x:u32)->u32{x}} fn main()->i32{0}","typed signature"),
        ("provider A{fn f()->i32;} #[target(Windows)] impl A{@fn f()->i32{1}} fn main()->i32{0}","allocation marker"),
        ("provider A{fn f()->i32;} impl A{fn f()->i32{1}} fn main()->i32{0}","requires an explicit"),
        ("provider A{fn f(self)->i32;} fn main()->i32{0}","no receiver"),
        ("provider A{fn f()->i32;} trait T{fn value(self)->i32;} impl T for A{fn value(self)->i32{0}} fn main()->i32{0}","not a trait receiver"),
        ("provider A{fn f()->i32{0}} fn main()->i32{0}","signatures ending"),
        ("provider A{fn f(x:i32)->i32 req:[unknown>0];} fn main()->i32{0}","provider contract"),
    ] {
        let f=Fixture::new(source);let mut s=Session::one_shot();s.set_source_os(SourceOs::Windows);let checked=f.check(&mut s);
        assert!(checked.diagnostics.iter().any(|d|d.message.contains(needle)),"{source}: {:#?}",checked.diagnostics);
        assert!(native::emit(&checked).is_err());
    }
}
#[test]
fn custom_target_registers_external_provider_module_and_canonical_type_alias_matches(){
    let f=Fixture::new("use interface::Service; fn main()->i32{ Service::run(42) }");
    f.write("capability.hue","pub type Score=i32; pub provider Service{fn run(x:Score)->i32;}");
    f.write("sdk_adapter.hue","use interface::Service; #[target(Switch)] impl Service{fn run(x:i32)->i32{x}}");
    let mut target=ExternalTarget::new(CAbi::Win64);target.name=Some("Switch".into());
    // Avoid ambiguous filesystem and custom-root names.
    target.modules.insert("interface".into(),f.0.join("capability.hue"));
    target.modules.insert("registered".into(),f.0.join("sdk_adapter.hue"));
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(target);
    let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
}
#[test]
fn unused_provider_implementation_is_not_in_native_closure(){
    let f=Fixture::new("provider Service {fn run()->i32;} #[target(Windows)] impl Service {fn run()->i32{181891721}} fn main()->i32{0}");
    let mut s=Session::one_shot();s.set_source_os(SourceOs::Windows);let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let emitted=native::emit(&checked).unwrap().units.join("\n");
    assert!(!emitted.contains("181891721"),"unused provider should not produce native code");
}
#[test]
#[ignore="requires native linker and packaged Windows toolchain"]
fn both_backends_execute_selected_direct_function(){
    let f=Fixture::new(SELECTED);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let expected=if cfg!(windows){42}else{17};
    for backend in ["c","cranelift"] {
        let out=f.0.join(format!("{backend}.exe"));
        let build=std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--backend",backend,"--release","--out"]).arg(&out).output().unwrap();
        assert!(build.status.success(),"{} {}",String::from_utf8_lossy(&build.stdout),String::from_utf8_lossy(&build.stderr));
        assert_eq!(std::process::Command::new(&out).status().unwrap().code(),Some(expected));
    }
}

#[test]
fn registered_provider_native_adapter_is_linked_only_when_referenced(){
    let f=Fixture::new("use interface::Service; fn main()->i32{0}");
    f.write("capability.hue","pub provider Service{fn run(x:i32)->i32;}");
    f.write("sdk_adapter.hue",r#"
use interface::Service;
use C "native_sdk.c";
trusted ffi fn sdk_add(x:i32)->i32 effects:[];
#[target(Switch)] impl Service{fn run(x:i32)->i32{sdk_add(x)}}
"#);
    f.write("native_sdk.c","#include <stdint.h>\nint32_t sdk_add(int32_t x){return x;}\n");
    let mut target=ExternalTarget::new(CAbi::Win64);target.name=Some("Switch".into());
    target.modules.insert("interface".into(),f.0.join("capability.hue"));
    target.modules.insert("registered".into(),f.0.join("sdk_adapter.hue"));
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(target.clone());
    let unused=f.check(&mut s);assert!(unused.diagnostics.is_empty(),"{:#?}",unused.diagnostics);
    assert!(native::emit(&unused).unwrap().c_sources.is_empty());
    f.write("main.hue","use interface::Service; fn main()->i32{Service::run(42)}");
    let denied=f.check(&mut s);assert!(denied.diagnostics.iter().any(|d|d.code=="HUE-PKG002"),"{:#?}",denied.diagnostics);
    target.capabilities.insert("heap".into());s.set_external_target(target);
    let used=f.check(&mut s);assert!(used.diagnostics.is_empty(),"{:#?}",used.diagnostics);
    let artifact=native::emit(&used).unwrap();assert_eq!(artifact.c_sources.len(),1);assert!(artifact.c_sources[0].0.ends_with("native_sdk.c"));
}

#[test]
fn project_lib_can_implement_same_capability_for_named_custom_target(){
    let f=Fixture::new(r#"use interface::FileSystem; use lib;
fn main()->i32{ let h=FileSystem::open(42);let n=FileSystem::read(h);FileSystem::close(h);n }"#);
    f.write("capability.hue",r#"
pub provider FileSystem {
    fn open(path:i32)->i32;
    fn read(handle:i32)->i32;
    fn close(handle:i32);
}
#[target(Windows)]
impl FileSystem {
    fn open(path:i32)->i32{path}
    fn read(handle:i32)->i32{handle}
    fn close(handle:i32){}
}
"#);
    f.write("lib.hue",r#"
use interface::FileSystem;
#[target(Switch)]
impl FileSystem {
    fn open(path:i32)->i32{path}
    fn read(handle:i32)->i32{handle}
    fn close(handle:i32){}
}
"#);
    let mut target=ExternalTarget::new(CAbi::Win64);
    target.modules.insert("interface".into(),f.0.join("capability.hue"));
    let mut s=Session::default();
    s.set_source_os(SourceOs::Windows);s.set_external_target(target.clone());
    let win=f.check(&mut s);assert!(win.diagnostics.is_empty(),"{:#?}",win.diagnostics);
    target.name=Some("Switch".into());s.set_source_os(SourceOs::Other);s.set_external_target(target.clone());
    let custom=f.check(&mut s);assert!(custom.diagnostics.is_empty(),"{:#?}",custom.diagnostics);
    assert!(native::emit(&custom).is_ok());
    target.name=Some("OtherSDK".into());s.set_external_target(target.clone());
    let absent=f.check(&mut s);assert!(absent.diagnostics.iter().any(|d|d.message.contains("has no implementation")),"{:#?}",absent.diagnostics);
    // Same OS, ABI, feature set and warm cache; exact target identity alone changes implementation selection.
    target.name=Some("Switch".into());s.set_external_target(target);
    assert!(f.check(&mut s).diagnostics.is_empty());
}

#[cfg(windows)]
#[test]
#[ignore="requires explicit local mock Windows C target compiler in HUE_TEST_CUSTOM_CC"]
fn custom_named_mock_sdk_links_only_selected_implementation_and_runs(){
    let f=Fixture::new(r#"use interface::FileSystem;
fn main()->i32{let h=FileSystem::open(40);let n=FileSystem::read(h);FileSystem::close(h);n}"#);
    f.write("capability.hue",r#"
pub provider FileSystem{
    fn open(path:i32)->i32;
    fn read(handle:i32)->i32;
    fn close(handle:i32);
}
#[target(Windows)] impl FileSystem{
    fn open(path:i32)->i32{path}
    fn read(handle:i32)->i32{handle}
    fn close(handle:i32){}
}
"#);
    f.write("sdk_lib.hue",r#"
#[target(Switch)] {
    use interface::FileSystem;
    use C "mock_sdk.c";
    trusted ffi fn sdk_open(path:i32)->i32 effects:[];
    trusted ffi fn sdk_read(handle:i32)->i32 effects:[];
    trusted ffi fn sdk_close(handle:i32) effects:[];
    impl FileSystem{
        fn open(path:i32)->i32{sdk_open(path)}
        fn read(handle:i32)->i32{sdk_read(handle)}
        fn close(handle:i32){sdk_close(handle)}
    }
}
"#);
    // This is deliberately not a proprietary SDK: host-native mock ABI.
    f.write("mock_sdk.c","#include <stdint.h>\nint32_t sdk_open(int32_t x){return x;} int32_t sdk_read(int32_t x){return x+2;} void sdk_close(int32_t x){(void)x;}\n");
    let compiler=std::env::var("HUE_TEST_CUSTOM_CC").expect("set mock SDK compiler path").replace('\\',"/");
    let quoted=serde_json::to_string(&compiler).unwrap();
    let target=|name:&str,os:&str,include_sdk:bool|format!(r#"format=1
name="{name}"
arch="x86_64"
abi="win64"
data_layout="llp64-le"
os="{os}"
environment="hosted"
backend="c"
capabilities=["heap"]
entry="hue"
[modules]
interface="capability.hue"
{}
[toolchain]
cc=[{quoted},"--target=x86_64-w64-windows-gnu"]
linker=[{quoted},"--target=x86_64-w64-windows-gnu"]
"#,if include_sdk {"switch_provider=\"sdk_lib.hue\""}else{""});
    f.write("win.toml",&target("MockWindows","windows",false));
    f.write("switch.toml",&target("Switch","none",true));
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let build=|profile:&str,out:&str| {
        let dest=f.0.join(out);
        let result=std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--target",profile,"--release","--out"]).arg(&dest).output().unwrap();
        assert!(result.status.success(),"{} {}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));dest
    };
    assert_eq!(std::process::Command::new(build("win.toml","win.exe")).status().unwrap().code(),Some(40));
    assert_eq!(std::process::Command::new(build("switch.toml","switch.exe")).status().unwrap().code(),Some(42));
    f.write("main.hue","use interface::FileSystem; fn main()->i32{0}");
    // Keep explicit registered header source present for resolution, but poison
    // native C contents. A truly unused provider must never compile this unit.
    f.write("mock_sdk.c","#error unused provider must not be compiled");
    assert_eq!(std::process::Command::new(build("switch.toml","unused.exe")).status().unwrap().code(),Some(0));
}

#[test]
fn desktop_leaderboard_provider_supports_shared_target_list_and_detects_overlap() {
    let f=Fixture::new(r#"
provider Leaderboard{fn submit(score:u64)->bool;}
#[target(Windows, MacOS, Linux)]
impl Leaderboard{fn submit(score:u64)->bool{score>0}}
fn main()->i32{if Leaderboard::submit(42){0}else{1}}
"#);
    let mut s=Session::default();
    for os in [SourceOs::Windows,SourceOs::Macos,SourceOs::Linux] {
        s.set_source_os(os);let checked=f.check(&mut s);
        assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    }
    s.set_source_os(SourceOs::Other);
    assert!(f.check(&mut s).diagnostics.iter().any(|d|d.message.contains("has no implementation")));
    f.write("main.hue",r#"
provider Leaderboard{fn submit(score:u64)->bool;}
#[target(Windows, MacOS, Linux)] impl Leaderboard{fn submit(score:u64)->bool{true}}
#[target(Windows)] impl Leaderboard{fn submit(score:u64)->bool{false}}
fn main()->i32{0}
"#);
    s.set_source_os(SourceOs::Windows);
    assert!(f.check(&mut s).diagnostics.iter().any(|d|d.message.contains("duplicate selected")));
    s.set_source_os(SourceOs::Linux);assert!(f.check(&mut s).diagnostics.is_empty());
}

#[test]
fn same_windows_abi_and_os_but_distinct_named_providers_do_not_cross_cache() {
    let f=Fixture::new(r#"
provider Leaderboard{fn submit(score:u64)->u64;}
#[target(Steam)] impl Leaderboard{fn submit(score:u64)->u64{score}}
#[target(Offline)] impl Leaderboard{fn submit(score:u64)->u64{0}}
fn main()->i32{if Leaderboard::submit(100)==0{1}else{0}}
"#);
    let mut target=ExternalTarget::new(CAbi::Win64);
    let mut session=Session::default();session.set_source_os(SourceOs::Windows);
    target.name=Some("Steam".into());session.set_external_target(target.clone());
    let steam=f.check(&mut session);assert!(steam.diagnostics.is_empty(),"{:#?}",steam.diagnostics);let steam_c=native::emit(&steam).unwrap().units;
    target.name=Some("Offline".into());session.set_external_target(target.clone());
    let offline=f.check(&mut session);assert!(offline.diagnostics.is_empty(),"{:#?}",offline.diagnostics);assert_ne!(native::emit(&offline).unwrap().units,steam_c);
    target.name=Some("Steam".into());session.set_external_target(target);
    let again=f.check(&mut session);assert!(again.diagnostics.is_empty(),"{:#?}",again.diagnostics);assert_eq!(native::emit(&again).unwrap().units,steam_c);
}
