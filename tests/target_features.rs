use serde_json::Value;
use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = env::temp_dir().join(format!(
            "hue-features-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        let f = Self(path);
        f.write(
            "hue.toml",
            "name=\"feature_test\"\nentry=\"main.hue\"\n[targets]\na=\"a.toml\"\nb=\"b.toml\"\n",
        );
        f.target("a", "[\"keyboard_mouse\"]", "linux");
        f.target("b", "[\"gamepad\"]", "linux");
        f
    }
    fn write(&self, name: &str, source: &str) {
        fs::write(self.0.join(name), source).unwrap();
    }
    fn target(&self, name: &str, features: &str, os: &str) {
        let (abi, layout) = if os == "windows" {
            ("win64", "llp64-le")
        } else {
            ("sysv64", "lp64-le")
        };
        self.write(&format!("{name}.toml"), &format!("format=1\nname=\"{name}\"\narch=\"x86_64\"\nabi=\"{abi}\"\ndata_layout=\"{layout}\"\nos=\"{os}\"\nenvironment=\"hosted\"\nbackend=\"c\"\ncapabilities=[]\nfeatures={features}\nentry=\"hue\"\n[toolchain]\ncc=\"mock-compiler-never-run\"\nlinker=\"mock-linker-never-run\"\n"));
    }
    fn verify(&self, target: Option<&str>, ok: bool) -> Value {
        let mut c = Command::new(env!("CARGO_BIN_EXE_hue"));
        c.current_dir(&self.0).args([
            "verify",
            ".",
            "--json",
            "--audit",
            "--deny-trust",
            "--deny-unchecked",
            "--timings",
            "--shared-cache",
            "cache",
        ]);
        if let Some(t) = target {
            c.args(["--target", t]);
        }
        let output = c.output().unwrap();
        let report: Value =
            serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"));
        assert_eq!(output.status.success(), ok, "{report}");
        report
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn features_select_declarations_methods_and_imports_before_resolution() {
    let f = Fixture::new();
    f.write("kbd.hue", "pub fn key()->i32 {7}");
    f.write(
        "main.hue",
        r#"
#[feature(keyboard_mouse)] {
    use kbd;
    fn detected()->i32 { kbd::key() }
}
#[feature(!keyboard_mouse)]
fn detected()->i32 { 9 }
#[feature(keyboard_mouse)] { #[target(Windows)] use missing; }
struct Device { token: i32 }
impl Device {
    #[feature(keyboard_mouse)] fn input(self)->i32 {7}
    #[feature(!keyboard_mouse)] fn input(self)->i32 {9}
}
fn main()->i32 { let d=Device {token:0}; if d.input()==detected(){0}else{1} }
"#,
    );
    let a = f.verify(Some("a"), true);
    let b = f.verify(Some("b"), true);
    assert_eq!(
        a["audit"]["target"]["external"]["features"],
        serde_json::json!(["keyboard_mouse"])
    );
    assert_eq!(
        b["audit"]["target"]["external"]["features"],
        serde_json::json!(["gamepad"])
    );
    assert_eq!(f.verify(None, true)["status"], "VERIFIED");
    f.target("a", "[\"keyboard_mouse\"]", "windows");
    assert!(
        f.verify(Some("a"), false)["diagnostics"]
            .to_string()
            .contains("missing")
    );
}

#[test]
fn syntax_cache_isolated_by_features_even_when_source_and_abi_match() {
    let f = Fixture::new();
    let source = format!(
        "// {}\n#[feature(keyboard_mouse)] use absent;\nfn main()->i32{{0}}\n",
        "x".repeat(140 * 1024)
    );
    f.write("main.hue", &source);
    assert_eq!(
        f.verify(Some("b"), true)["timings"][0]["persistent_parse_hits"],
        0
    );
    assert_eq!(
        f.verify(Some("b"), true)["timings"][0]["persistent_parse_hits"],
        1
    );
    let wrong = f.verify(Some("a"), false);
    assert!(wrong["diagnostics"].to_string().contains("absent"));
    assert_eq!(wrong["timings"][0]["persistent_parse_hits"], 0);
    assert_eq!(
        f.verify(Some("b"), true)["timings"][0]["persistent_parse_hits"],
        1
    );
}

#[test]
fn inactive_features_still_parse_and_do_not_grant_std_capabilities() {
    let f = Fixture::new();
    f.write(
        "main.hue",
        "#[feature(keyboard_mouse)] fn malformed( -> i32 {0}\nfn main(){}",
    );
    assert!(
        f.verify(Some("b"), false)["diagnostics"]
            .to_string()
            .contains("HUE-P001")
    );
    f.write(
        "main.hue",
        "#[feature(gamepad)] use std::io::read_u8;\nfn main(){}",
    );
    assert!(
        f.verify(Some("b"), false)["diagnostics"]
            .to_string()
            .contains("unavailable")
    );
    f.target("a", "[\"Bad-Name\"]", "linux");
    let invalid = f.verify(Some("a"), false);
    assert!(
        invalid["diagnostics"]
            .to_string()
            .contains("target features")
    );
}

#[test]
fn target_queries_inside_functions_follow_selected_profiles(){
    let f=Fixture::new();
    f.target("a",r#"["keyboard_mouse"]"#,"windows");
    f.target("b",r#"["gamepad"]"#,"linux");
    f.write("main.hue",r#"
#[feature(keyboard_mouse)] fn expected()->i32{7}
#[feature(!keyboard_mouse)] fn expected()->i32{9}
fn choose<T:Copy>(value:T)->i32{
    #if target_feature("keyboard_mouse"){7} #else {9}
}
fn main()->i32{
    #[assert(target_hosted())];
    #[assert(target_arch("x86_64"))];
    #[assert(!target_arch("aarch64"))];
    #[assert(!target_feature("never_enabled"))];
    #if target_feature("keyboard_mouse"){
        #[assert(target_os("windows"))];
        #[assert(target_abi("win64"))];
    } #else {
        #[assert(target_os("linux"))];
        #[assert(target_abi("sysv64"))];
    }
    if choose(123)==expected(){0}else{1}
}
"#);
    f.verify(Some("a"),true);f.verify(Some("b"),true);
    f.verify(Some("a"),true);f.verify(Some("b"),true);
    f.target("a",r#"["keyboard_mouse"]"#,"linux");
    let report=f.verify(Some("a"),false);
    assert!(report["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-M009"));
    f.write("main.hue",r#"#[target(freestanding)] fn main(){#[assert(!target_hosted())];#[assert(target_os("none"))];#[assert(!target_feature("keyboard_mouse"))];}"#);
    f.verify(None,true);
    f.target("a",r#"["gamepad"]"#,"linux");
    let arm=fs::read_to_string(f.0.join("a.toml")).unwrap().replace("x86_64","aarch64").replace("sysv64","aapcs64");
    f.write("a.toml",&arm);
    f.write("main.hue",r#"fn main(){#[assert(target_arch("aarch64"))];#[assert(!target_arch("x86_64"))];#[assert(target_abi("aapcs64"))];#[assert(target_os("linux"))];#[assert(target_feature("gamepad"))];}"#);
    f.verify(Some("a"),true);
    for invalid in [
        r#"fn main(){let bad=target_feature("Bad-name");}"#,
        r#"fn main(){let name:string="linux";let bad=target_os(name);}"#,
        r#"fn main(){let bad=target_arch("typo");}"#,
        "fn main(){let bad=target_hosted(1);}",
    ]{f.write("main.hue",invalid);f.verify(None,false);}
}

#[test]
fn scoped_imports_are_lexical_and_disabled_sdk_modules_are_not_discovered() {
    let f=Fixture::new();
    f.write("kbd.hue", "pub fn run()->i32{7}");
    f.write("pad.hue", "pub fn run()->i32{9}");
    f.write("main.hue",r#"
#[feature(never_enabled)] fn disabled()->i32 {use pkg::absent::run; run()}
fn first()->i32 { use pkg::kbd::run; let n={use pkg::pad::run;run()}; if n==9 {run()}else{0} }
fn main()->i32 {
    #[feature(keyboard_mouse)] {use pkg::kbd::run; if run()!=7{return 1;} }
    #[feature(gamepad)] {use pkg::pad::run; if run()!=9{return 2;} }
    #[feature(never_enabled)] {use pkg::absent::run; let missing=run();}
    if first()!=7 {return 3;} 0
}
"#);
    for t in ["a","b"] {assert_eq!(f.verify(Some(t),true)["status"],"VERIFIED");}
    // Separate configurations must not re-use the wrong parse or source graph.
    assert_eq!(f.verify(Some("a"),true)["status"],"VERIFIED");
    f.target("a",r#"["never_enabled"]"#,"linux");
    assert!(f.verify(Some("a"),false)["diagnostics"].to_string().contains("absent"));
    f.write("main.hue","fn a()->i32{use pkg::kbd::run;run()} fn main()->i32{run()}");
    assert!(f.verify(None,false)["diagnostics"].to_string().contains("run"));
    f.write("main.hue","fn main()->i32{let result={use pkg::kbd::run;run()};run()}");
    assert!(f.verify(None,false)["diagnostics"].to_string().contains("run"));
    f.write("main.hue","fn a(run:i32)->i32{use pkg::kbd::run;run} fn main()->i32{a(1)}");
    assert!(f.verify(None,false)["diagnostics"].to_string().contains("conflicts with a local binding"));
    f.write("main.hue","fn main()->i32{use pkg::kbd::run;let run=2;run}");
    assert!(f.verify(None,false)["diagnostics"].to_string().contains("conflicts with a local binding"));
}

#[test]
fn target_known_staged_branches_discover_only_selected_scoped_modules() {
    let f=Fixture::new();
    f.write("kbd.hue","pub fn run()->i32{7}");
    f.write("pad.hue","pub fn run()->i32{9}");
    f.write("main.hue",r#"fn main()->i32 {
        #if target_feature("keyboard_mouse") {
            use pkg::kbd::run; if run()!=7 {return 1;}
        } #else { use pkg::pad::run; if run()!=9 {return 2;} }
        #if target_feature("never_enabled") {use pkg::absent::run; run();}
        #if false {use pkg::does_not_exist::anything;anything();}
        0
    }"#);
    for target in ["a","b","a","b"] {assert_eq!(f.verify(Some(target),true)["status"],"VERIFIED");}
    f.write("main.hue",r#"fn main(){#if false{use pkg::absent::run;let = ;}}"#);
    assert!(!f.verify(Some("a"),false)["diagnostics"].as_array().unwrap().is_empty());
    f.write("main.hue",r#"fn main(){#if target_feature("keyboard_mouse"){use pkg::absent::run;run();}}"#);
    assert!(f.verify(Some("a"),false)["diagnostics"].to_string().contains("absent"));
    assert_eq!(f.verify(Some("b"),true)["status"],"VERIFIED");
}

#[test]
fn apple_arm64_selects_native_os_trait_and_abi_without_discovering_other_providers() {
    let f = Fixture::new();
    f.target("a", "[]", "linux");
    let apple = fs::read_to_string(f.0.join("a.toml")).unwrap()
        .replace("x86_64", "aarch64").replace("sysv64", "apple_arm64")
        .replace("os=\"linux\"", "os=\"macos\"");
    f.write("a.toml", &apple);
    f.write("apple.hue", "pub fn value()->i32{7}");
    f.write("main.hue", r#"
#[target(MacOS)] use apple;
#[target(Windows)] use windows_sdk_not_present;
#[target(Linux)] use linux_sdk_not_present;
struct Native { value:i32 }
trait Provider { fn run(&self)->i32; }
#[target(MacOS)]
impl Provider for Native { fn run(&self)->i32 { apple::value() } }
#[target(Windows)]
impl Provider for Native { fn run(&self)->i32 { windows_sdk_not_present::value() } }
#[target(Linux)]
impl Provider for Native { fn run(&self)->i32 { linux_sdk_not_present::value() } }
fn select<T: Provider>(p:&T)->i32 { p.run() }
fn main()->i32 {
    #[assert(target_os("macos"))];
    #[assert(target_arch("aarch64"))];
    #[assert(target_abi("apple_arm64"))];
    #[assert(!target_abi("sysv64"))];
    let device=Native{value:0};
    if select(&device)==7 {0}else{1}
}
"#);
    f.verify(Some("a"), true);
    f.verify(Some("a"), true);
}

// Target link declarations project before the existing resolver root-only
// and duplicate-selection checks. A sibling inactive OS does not add a link.
#[test]
fn root_target_link_selection_keeps_existing_directive_guards() {
    let f = Fixture::new();
    f.target("b", "[\"gamepad\"]", "windows");
    let verify = |target:&str, ok:bool| -> Value {
        let output=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&f.0)
            .args(["verify",".","--target",target,"--json","--audit","--shared-cache","cache"])
            .output().unwrap();
        let report:Value=serde_json::from_slice(&output.stdout).unwrap_or_else(|e|panic!("{e}: {output:?}"));
        assert_eq!(output.status.success(),ok,"{report}");
        report
    };
    f.write("main.hue", r#"
#[link(static("common"))]
#[target(Linux)] {
    #[link(static("platform"))]
    #[target(Hosted)] { #[link(dynamic("linux_extra"))] }
    fn result()->i32{7}
}
#[target(Windows)] {
    #[link(dynamic("platform"))]
    #[link(static("missing_linux_never_selected"))]
    fn result()->i32{9}
}
fn main()->i32 {result()}
"#);
    let links = |report:Value| report["configuration"]["links"].as_array().unwrap()
        .iter().map(|row|(row["name"].as_str().unwrap().to_owned(),row["kind"].as_str().unwrap().to_owned()))
        .collect::<Vec<_>>();
    assert_eq!(links(verify("a",true)),vec![("common".into(),"Static".into()),("linux_extra".into(),"Dynamic".into()),("platform".into(),"Static".into())]);
    assert_eq!(links(verify("b",true)),vec![("common".into(),"Static".into()),("missing_linux_never_selected".into(),"Static".into()),("platform".into(),"Dynamic".into())]);
    for (source, expected) in [
        (r#"#[link(static("collision"))] #[target(Linux)] #[link(dynamic("collision"))] fn main(){}"#,"HUE-R007"),
        (r#"#[target(Linux)] {#[link(static("collision"))] #[target(Hosted)] {#[link(static("collision"))]}} fn main(){}"#,"HUE-R007"),
        (r#"#[target(Linux)] #[link(static("one"))] #[target(Linux)] #[link(static("one"))] fn main(){}"#,"HUE-R007"),
        (r#"#[target(Linux)] {#[icon("missing.png")]} fn main(){}"#,"HUE-P001"),
        (r#"#[feature(keyboard_mouse)] {#[link(static("no"))]} fn main(){}"#,"HUE-P001"),
        (r#"#[target(Linux)] {#[feature(keyboard_mouse)] {#[link(static("no"))]}} fn main(){}"#,"HUE-P001"),
        (r#"fn main(){#[link(static("not_root"))];}"#,"HUE-P001"),
    ] {
        f.write("main.hue",source);
        assert!(verify("a",false)["diagnostics"].to_string().contains(expected),"{source}");
    }
    f.write("main.hue",r#"#[target(Linux)] #[link(static("collision"))] #[target(Windows)] #[link(static("collision"))] fn main(){}"#);
    verify("a",true);verify("b",true);
    // Link authority remains audited and active links still fail deny-trust.
    f.write("main.hue",r#"#[target(Windows)] #[link(static("never_linux"))] fn main(){}"#);
    f.verify(Some("a"),true);
    assert!(f.verify(Some("b"),false)["diagnostics"].to_string().contains("HUE-V015"));
    f.write("helper.hue",r#"#[target(Linux)] #[link(static("not_project_root"))] pub fn result()->i32{1}"#);
    f.write("main.hue","use pkg::helper::result; fn main()->i32 {result()}");
    assert!(verify("a",false)["diagnostics"].to_string().contains("HUE-R006"));
}
