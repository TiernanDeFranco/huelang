use hue::{Session, Settings, native, target::{SourceOs, ExternalTarget, FirmwareTarget}, resolve::TargetKind, ffi::CAbi};
use std::{fs, path::PathBuf, sync::atomic::{AtomicUsize, Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let f = Self(std::env::temp_dir().join(format!("hue-firmware-provider-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))));
        fs::create_dir(&f.0).unwrap(); f.write("main.hue", source); f
    }
    fn write(&self, path: &str, source: &str) { fs::write(self.0.join(path), source).unwrap(); }
    fn check(&self, session: &mut Session) -> hue::Check { session.check(&self.0.join("main.hue"), Settings::default()) }
    fn session(&self) -> Session { let mut s=Session::default();s.set_source_os(SourceOs::Other);s }
}
impl Drop for Fixture {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

const DECL: &str = "provider P {fn value()->i32 ens:[result>=0];}";
const RECIPE: &str = "#[target(X86_64Qemu)] impl P{fn value()->i32{73}}";
const HOST: &str = "#[target(Hosted)] impl P{fn value()->i32{19}}";
const CALL: &str = "fn main()->i32{P::value()}";
fn valid(c: &hue::Check) { assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics); }
fn missing(c: &hue::Check, label:&str) {
    assert!(c.diagnostics.iter().any(|d| d.code=="HUE-R017" && d.message.contains(&format!("selected target '{label}'"))),"{:#?}",c.diagnostics);
}
fn firmware(c: &hue::Check) -> String {
    valid(c); let s=native::emit_firmware_c(c,native::Optimizations::default()).unwrap();
    assert!(s.c_sources.is_empty() && s.links.is_empty() && s.foreign_units.is_empty());
    s.units.join("\n")
}

#[test]
fn actual_recipe_and_hosted_none_do_not_share_target_identity(){
    let f=Fixture::new(&format!("{DECL} {RECIPE} {HOST} {CALL}"));
    let mut s=f.session();
    // No external profile and source_os Other still means Hosted.
    let c=f.check(&mut s);valid(&c);assert_eq!(c.project.target,TargetKind::Hosted);
    let h=native::emit(&c).unwrap().units.join("\n");
    assert!(h.contains("19")&&!h.contains("73"),"{h}");
    s.set_firmware_target(Some(FirmwareTarget::X86_64Qemu));
    let c=f.check(&mut s);assert_eq!(c.project.target,TargetKind::Freestanding);
    let fw=firmware(&c);assert!(fw.contains("73")&&!fw.contains("19"),"{fw}");
    s.set_firmware_target(None);
    let c=f.check(&mut s);valid(&c);assert_eq!(native::emit(&c).unwrap().units.join("\n"),h);
    let mut profile=ExternalTarget::new(CAbi::Sysv64);profile.name=Some("MockHost".into());
    s.set_external_target(profile);
    let c=f.check(&mut s);valid(&c);assert_eq!(c.project.target,TargetKind::Hosted);
    let native=native::emit(&c).unwrap().units.join("\n");
    assert!(native.contains("19")&&!native.contains("73"),"{native}");
}

#[test]
fn source_configuration_reprojects_before_discovery_and_invalidates_warm_children(){
    let f=Fixture::new("use implementation; fn main()->i32{implementation::ready()}");
    f.write("implementation.hue",r#"
        #[target(Hosted)] pub fn ready()->i32{19}
        #[target(Freestanding)] pub fn ready()->i32{73}
        #[target(X86_64Qemu)] use missing_recipe_module;
    "#);
    let mut s=f.session();let h=f.check(&mut s);valid(&h);
    // Same SourceOs::Other, changed environment; unchanged child cannot retain hosted parse.
    f.write("main.hue","use implementation; fn main()->i32{implementation::ready()} #[target(freestanding)]");
    let c=f.check(&mut s);valid(&c);assert_eq!(c.project.target,TargetKind::Freestanding);
    let id=c.project.functions.iter().position(|e|e.function.name=="ready").unwrap();
    assert_eq!(format!("{:?}",c.project.functions[id].function).contains("73"),true);
    f.write("main.hue","use implementation; fn main()->i32{implementation::ready()}");
    let c=f.check(&mut s);valid(&c);assert_eq!(c.project.target,TargetKind::Hosted);
    assert_eq!(native::emit(&c).unwrap().units,native::emit(&h).unwrap().units);
}

#[test]
fn firmware_selector_lists_and_nested_intersection_keep_single_provider(){
    let f=Fixture::new(&format!("{DECL} #[target(Windows, X86_64Qemu)] {{ #[target(Freestanding)] impl P{{fn value()->i32{{73}}}} }} #[target(Hosted)] {{ #[target(Freestanding)] use absent; }} {CALL}"));
    let mut s=f.session();s.set_firmware_target(Some(FirmwareTarget::X86_64Qemu));
    let c=f.check(&mut s);assert!(firmware(&c).contains("73"));
    f.write("main.hue",&format!("{DECL} {RECIPE} #[target(Freestanding)] impl P{{fn value()->i32{{19}}}} {CALL}"));
    let c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.message.contains("duplicate selected")),"{:#?}",c.diagnostics);
    f.write("main.hue",&format!("{DECL} {HOST} {CALL}"));
    missing(&f.check(&mut s),"x86_64-qemu");
    f.write("main.hue",&format!("#[target(freestanding)] {DECL} {RECIPE} {CALL}"));
    s.set_firmware_target(None);missing(&f.check(&mut s),"freestanding");
}

#[test]
fn firmware_implements_actual_std_clock_and_preserves_verified_aliases(){
    let f=Fixture::new(r#"
        use std::time::{Duration, Instant, UnixTime, instant_from_ticks, unix_from_millis, clock};
        use std::time::clock::Clock;
        #[target(X86_64Qemu)] impl Clock {
            fn now()->Option<Instant>{instant_from_ticks(123)}
            fn utc_now()->Option<UnixTime>{unix_from_millis(456)}
            fn sleep(delay:Duration)->bool{delay.is_zero()}
        }
        #[target(freestanding)]
        fn main()->i32{
            let x=Clock::now();let y=clock::now();
            if x==None||y==None{return 1;}
            let x=x.inner();let y=y.inner();
            if x.ticks()!=123||y.ticks()!=123{return 2;}
            if !Clock::sleep(Duration::zero())||clock::sleep(Duration::millis(1)){return 3;}
            0
        }
    "#);
    let mut s=f.session();s.set_firmware_target(Some(FirmwareTarget::X86_64Qemu));
    let c=f.check(&mut s);assert!(firmware(&c).contains("123"));
    assert!(c.runtime_entry_summary().unwrap().independently_verified());
}

#[test]
fn reserved_target_names_cannot_spoof_built_in_environment_or_recipe(){
    let f=Fixture::new(&format!("{DECL} {HOST} {CALL}"));
    for name in ["Hosted","Freestanding","X86_64Qemu"]{
        let mut profile=ExternalTarget::new(CAbi::Sysv64);profile.name=Some(name.into());
        let mut s=f.session();s.set_external_target(profile);
        let c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.message.contains("reserved for a built-in target selector")),"{:#?}",c.diagnostics);
    }
}

#[test]
fn persistent_parser_projection_distinguishes_environment_and_exact_recipe(){
    let f=Fixture::new("#[c_abi(sysv64)] use implementation; fn main()->i32{implementation::ready()}");
    // Persistent parser cache is deliberately limited to large source modules.
    f.write("implementation.hue",&format!("//{}\n#[target(Hosted)] pub fn ready()->i32{{19}} #[target(Freestanding)] pub fn ready()->i32{{73}} #[target(X86_64Qemu)] pub fn recipe_only()->i32{{79}}", "x".repeat(132000)));
    let check=|firmware_mode:bool|{
        let mut s=f.session();s.set_shared_proof_cache_path(f.0.join("cache/proofs.json"));
        if firmware_mode {s.set_firmware_target(Some(FirmwareTarget::X86_64Qemu));}
        let c=f.check(&mut s);valid(&c);c
    };
    let host=check(false);assert_eq!(host.project.persistent_parse_hits,0);
    let again=check(false);assert_eq!(again.project.persistent_parse_hits,1);
    // Same source_os, ABI and environment for the bare and actual recipe
    // projection; only the recipe itself changes the additional declaration.
    f.write("main.hue","#[c_abi(sysv64)] #[target(freestanding)] use implementation; fn main()->i32{implementation::ready()}");
    let bare=check(false);assert_eq!(bare.project.persistent_parse_hits,0);
    assert!(!bare.project.functions.iter().any(|e|e.function.name=="recipe_only"));
    let again=check(false);assert_eq!(again.project.persistent_parse_hits,1);
    let fw=check(true);assert_eq!(fw.project.persistent_parse_hits,0);assert!(firmware(&fw).contains("73"));
    assert!(fw.project.functions.iter().any(|e|e.function.name=="recipe_only"));
    let again=check(true);assert_eq!(again.project.persistent_parse_hits,1);
    f.write("main.hue","#[c_abi(sysv64)] use implementation; fn main()->i32{implementation::ready()}");
    let host_again=check(false);assert_eq!(host_again.project.persistent_parse_hits,1);
    assert_eq!(native::emit(&host_again).unwrap().units,native::emit(&host).unwrap().units);
}

#[test]
fn external_manifest_cannot_reuse_reserved_selector_name(){
    let f=Fixture::new("fn main()->i32{0}");
    f.write("hue.toml","name=\"mock\"\nentry=\"main.hue\"");
    f.write("profile.toml",r#"format=1
name="Freestanding"
arch="x86_64"
abi="sysv64"
data_layout="lp64-le"
os="none"
environment="hosted"
backend="c"
capabilities=[]
entry="hue"
[toolchain]
cc="not-invoked"
linker="not-invoked"
"#);
    let p=std::process::Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&f.0)
        .args(["check",".","--target","profile.toml","--json"]).output().unwrap();
    assert!(!p.status.success());
    let out=format!("{} {}",String::from_utf8_lossy(&p.stdout),String::from_utf8_lossy(&p.stderr));
    assert!(out.contains("reserved for a built-in target selector"),"{out}");
}

#[test]
#[ignore="requires bundled Clang/LLD firmware toolchain"]
fn selected_firmware_provider_links_a_real_multiboot_image(){
    let f=Fixture::new(r#"
        use std::time::{Duration,Instant,UnixTime,instant_from_ticks};
        use std::time::clock::Clock;
        #[target(X86_64Qemu)] impl Clock {
            fn now()->Option<Instant>{instant_from_ticks(123)}
            fn utc_now()->Option<UnixTime>{None}
            fn sleep(delay:Duration)->bool{delay.is_zero()}
        }
        fn main()->i32 { if Clock::now()==None{1}else{0} }
    "#);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from)
        .unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let p=std::process::Command::new(cli).current_dir(&f.0)
        .args(["build","main.hue","--firmware","x86_64-qemu","--out","clock.bin","--json"]).output().unwrap();
    assert!(p.status.success(),"{} {}",String::from_utf8_lossy(&p.stdout),String::from_utf8_lossy(&p.stderr));
    let report:serde_json::Value=serde_json::from_slice(&p.stdout).unwrap();
    assert_eq!(report["firmware"],"x86_64-qemu");
    let image=fs::read(f.0.join("clock.bin")).unwrap();
    assert_eq!(&image[..4],&0x1badb002u32.to_le_bytes());
}
