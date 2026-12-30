use hue::{Session, Settings};
use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
const VALID: &str = r"
static mut state: u8=0;
static mut other: u8=0;
fn uncertain(v:u8)->bool {v==7}
fn setter()->bool {state=7; false}
fn setter_true()->bool {state=7; true}
fn branch_case(v:u8)->u8 {state=0; if uncertain(v)||setter()||state!=7{return 1;}state}
fn mixed_case(v:u8)->u8 {state=0; if !(!uncertain(v)&&setter_true()&&state==7){return state;}state}
fn value_case(v:u8)->bool{state=0;let b=uncertain(v)||setter();if state==7{true}else{false}}
fn maybe(v:u8)->Option<u8>{if v==7{Option::Some(1)}else{None}}
fn fallback()->u8{state=7;2}
fn optional_case(v:u8)->bool{state=0;let n=maybe(v)??fallback();state==7}
fn unrelated(v:u8)->i32 {other=0;let b=uncertain(v)||setter();let values=[41];values[usize(other)]}
fn main()->i32{
 if unrelated(0)!=41||unrelated(7)!=41{return 5;}
 if branch_case(0)!=7{return 1;}
 if branch_case(7)!=1{return 2;}
 if mixed_case(0)!=7||mixed_case(7)!=0{return 3;}
 if !value_case(0)||value_case(7){return 4;}
 if !optional_case(0)||optional_case(7){return 6;}
 0
}
";
const INVALID: &str = r"
static mut state:u8=0;
fn uncertain(v:u8)->bool{v==7}
fn setter()->bool{state=7;false}
fn bad(v:u8)->i32{state=0;let b=uncertain(v)||setter();let values=[1];values[usize(state)]}
fn main()->i32{bad(0)}
";
struct Fixture(PathBuf);
impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = env::temp_dir().join(format!(
            "hue-lazy-global-{}-{}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        fs::write(p.join("main.hue"), source).unwrap();
        Self(p)
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn lazy_effects_cannot_prove_a_stale_global_bounds_check() {
    let positive = Fixture::new(VALID);
    let ok = Session::one_shot().check(&positive.0, Settings::default());
    assert!(ok.diagnostics.is_empty(), "{:#?}", ok.diagnostics);
    let negative = Fixture::new(INVALID);
    let bad = Session::one_shot().check(&negative.0, Settings::default());
    assert!(
        !bad.diagnostics.is_empty(),
        "unknown global index was incorrectly accepted"
    );
    assert!(
        bad.diagnostics.iter().any(|d| d.code == "HUE-M005"
            || d.message.contains("bounds")
            || d.message.contains("index")),
        "{:#?}",
        bad.diagnostics
    );
}
#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn branch_and_value_short_circuit_global_effects_match_runtime() {
    let hue = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let f = Fixture::new(VALID);
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            for elide in [false, true] {
                let mut command = Command::new(&hue);
                command.current_dir(&f.0).args([
                    "build",
                    "main.hue",
                    "--backend",
                    backend,
                    "--out",
                    "program.exe",
                ]);
                if release {
                    command.arg("--release");
                }
                if !elide {
                    command.arg("--no-storage-elision");
                }
                let output = command.output().unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                assert_eq!(
                    Command::new(f.0.join("program.exe"))
                        .status()
                        .unwrap()
                        .code(),
                    Some(0),
                    "{backend} release={release} elide={elide}"
                );
            }
        }
    }
}

#[test]
fn cached_reports_recheck_when_project_mutable_static_policy_changes() {
    let f = Fixture::new("fn stable()->i32{3} fn main()->i32{stable()}");
    let mut session = Session::default();
    session.explain_cache(true);
    let first = session.check(&f.0, Settings::default());
    assert!(first.diagnostics.is_empty());
    let warm = session.check(&f.0, Settings::default());
    assert!(warm.cache.hits >= 2, "{:?}", warm.cache_decisions);
    fs::write(
        f.0.join("main.hue"),
        "fn stable()->i32{3} fn main()->i32{stable()}\nstatic mut unrelated:u8=0;",
    )
    .unwrap();
    let changed = session.check(&f.0, Settings::default());
    assert!(changed.diagnostics.is_empty(), "{:?}", changed.diagnostics);
    assert_eq!(changed.cache.hits, 0, "{:?}", changed.cache_decisions);
    assert!(
        changed
            .cache_decisions
            .iter()
            .any(|d| *d == "configuration_changed"),
        "{:?}",
        changed.cache_decisions
    );
}

// Checked writable arguments are not pure. A real control-flow condition can
// keep each evaluated/skipped edge separately without fabricating a joined state.
const CONDITIONAL_WRITES: &str = r"
fn set_zero(value:&mut usize)->bool
    ens:[*value==0,result==true]
{*value=0;true}
fn set_one_false(value:&mut usize)->bool
    ens:[*value==1,result==false]
{*value=1;false}
fn both(flag:bool)->i32{
    let mut idx:usize=1;
    if flag && set_zero(&mut idx) {
        let one=[41]; return one[idx];
    }
    let two=[3,42]; two[idx]
}
fn either(flag:bool)->i32{
    let mut idx:usize=0;
    if flag || set_one_false(&mut idx) {
        let one=[51];return one[idx];
    }
    let two=[3,52];two[idx]
}
fn mixed(flag:bool)->i32{
    let mut idx:usize=1;
    if !(flag && set_zero(&mut idx)) {let two=[1,61];return two[idx];}
    let one=[62];one[idx]
}
fn consume(value:@i32)->bool ens:[result==true]{~value;true}
@fn ownership(flag:bool)->i32{
    let made=try_alloc@(7);if made==None{return 90;}
    let owner=made.inner();
    if flag&&consume(owner){return 1;}
    ~owner;
    2
}
fn both_value(flag:bool)->i32{
    let mut idx:usize=1;
    let b=flag&&set_zero(&mut idx);
    if b {let one=[41];return one[idx];}
    let two=[3,42];two[idx]
}
@fn ownership_value(flag:bool)->i32{
    let made=try_alloc@(7);if made==None{return 90;}
    let owner=made.inner();
    let taken=flag&&consume(owner);
    if taken{return 1;}
    ~owner;
    2
}
@fn main()->i32{
    if both_value(true)!=41||both_value(false)!=42{return 5;}
    let taken_value=ownership_value@(true);let skipped_value=ownership_value@(false);
    if taken_value!=1||skipped_value!=2{return 6;}
    if both(true)!=41||both(false)!=42{return 1;}
    if either(true)!=51||either(false)!=52{return 2;}
    if mixed(true)!=62||mixed(false)!=61{return 3;}
    let taken=ownership@(true);let skipped=ownership@(false);
    if taken!=1||skipped!=2{return 4;}
    0
}
";

#[test]
fn conditional_memory_write_preserves_each_branch_proof() {
    let valid=Fixture::new(CONDITIONAL_WRITES);
    let mut session=Session::default();
    let checked=session.check(&valid.0,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(session.check(&valid.0,Settings::default()).diagnostics.is_empty());
    // A warm checked caller must not preserve the old conditional-write proof
    // after the evaluated edge is edited to index outside its actual backing.
    let edit=CONDITIONAL_WRITES.replace("return one[idx];", "return one[idx+1];");
    fs::write(valid.0.join("main.hue"),edit).unwrap();
    let warm=session.check(&valid.0,Settings::default());
    let cold=Session::one_shot().check(&valid.0,Settings::default());
    assert_eq!(warm.diagnostics,cold.diagnostics);
    assert!(!warm.diagnostics.is_empty());
    fs::write(valid.0.join("main.hue"),CONDITIONAL_WRITES).unwrap();
    assert!(session.check(&valid.0,Settings::default()).diagnostics.is_empty());
    for source in [
        // Skipped branch still contains idx=1; assuming the executed write is unsafe.
        "fn set(x:&mut usize)->bool ens:[*x==0,result==true]{*x=0;true} fn invalid(flag:bool)->i32{let mut x:usize=1;if flag&&set(&mut x){return 0;}let a=[1];a[x]} fn main()->i32{invalid(false)}",
        // An evaluated write must invalidate the caller's earlier bounds evidence.
        "fn set(x:&mut usize)->bool ens:[*x==2,result==true]{*x=2;true} fn invalid(flag:bool)->i32{let mut x:usize=0;if flag&&set(&mut x){let a=[1];return a[x];}0} fn main()->i32{invalid(true)}",
        // A move performed on an evaluated Boolean edge cannot be read on that edge.
        "fn take(v:@i32)->bool ens:[result==true]{~v;true} @fn bad(flag:bool)->i32{let made=try_alloc@(7);if made==None{return 0;}let owner=made.inner();if flag&&take(owner){return *owner;}~owner;0} @fn main()->i32{bad@(true)}",
        // Value form refuses to resurrect a conditionally consumed owner.
        "fn take(v:@i32)->bool ens:[result==true]{~v;true} @fn bad(flag:bool)->i32{let made=try_alloc@(7);if made==None{return 0;}let owner=made.inner();let taken=flag&&take(owner);if taken{return *owner;}~owner;0} @fn main()->i32{bad@(true)}",
        // Value form preserves the conditional write, so its stale bounds are rejected.
        "fn set(x:&mut usize)->bool{*x=2;true} fn invalid(flag:bool)->i32{let mut x:usize=0;let b=flag&&set(&mut x);let a=[1];a[x]} fn main()->i32{invalid(true)}",
    ] {
        let bad=Fixture::new(source);
        let checked=Session::one_shot().check(&bad.0,Settings::default());
        assert!(!checked.diagnostics.is_empty(),"unexpectedly verified: {source}");
        assert!(checked.diagnostics.iter().any(|d|d.code=="HUE-M001"||d.code=="HUE-M003"||d.code=="HUE-M004"||d.code=="HUE-M005"||d.code=="HUE-M090"||d.code=="HUE-M009"),"{:#?}",checked.diagnostics);
    }
}

#[test]
#[ignore="requires packaged Windows Hue or a Unix native toolchain"]
fn conditional_memory_writes_match_native_backends() {
    let hue=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from)
        .unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let fixture=Fixture::new(CONDITIONAL_WRITES);
    for backend in ["c","cranelift"] {
        for release in [false,true] {
            let mut command=Command::new(&hue);
            command.current_dir(&fixture.0).args(["build","main.hue","--backend",backend,"--out","program.exe"]);
            if release {command.arg("--release");}
            let output=command.output().unwrap();
            assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
            assert_eq!(Command::new(fixture.0.join("program.exe")).status().unwrap().code(),Some(0),"{backend}, release={release}");
        }
    }
}
