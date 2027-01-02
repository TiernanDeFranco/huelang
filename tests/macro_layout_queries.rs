use hue::{Session, Settings, native};
use std::{collections::BTreeMap, fs, path::PathBuf, sync::atomic::{AtomicUsize, Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = std::env::temp_dir().join(format!("hue-macro-layout-{}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir(&p).unwrap(); Self(p)
    }
    fn write(&self, name: &str, source: &str) -> PathBuf {
        let p = self.0.join(name); fs::write(&p, source).unwrap(); p
    }
    fn check(&self, session: &mut Session) -> hue::Check {
        session.check_with_externs(&self.0.join("main.hue"), Settings::default(),
            &BTreeMap::from([("state_pkg".into(), self.0.join("state.hue"))]))
    }
}
impl Drop for Fixture { fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); } }

const DEP: &str = "pub struct BallState { pub value:u32, pub bytes:@[u8] } pub type StateAlias=BallState;";
const DEFINITIONS: &str = r#"
pub use dep::state_pkg::BallState as Expected;
pub fn same_type()->i32 { 17 }
pub macro same_type { () => { 23 } }
pub macro select {
    ($state:type,$value:expr)=>{{
        #if same_type::<$state,Expected>() {
            let picked=$value; picked
        } #else {
            9
        }
    }}
}
pub macro ordinary { () => { same_type() + #same_type[] + self::same_type() } }
pub macro qualified { () => { pkg::other::same_type::<5>() } }
pub macro queries { ($state:type) => {
    same_type::<$state,Expected>() && needs_drop::<$state>() && !is_copy::<$state>()
} }
"#;
const MAIN: &str = r#"
use definitions::{select,ordinary,queries,qualified};
use dep::state_pkg::BallState as Ball;
use dep::state_pkg::StateAlias as Alias;
struct Expected { value:u32, bytes:@[u8] }
fn select_alias()->i32 { #select[Alias,42] }
fn select_nominal()->i32 { #select[Expected,true] }
fn main()->i32 {
    #[assert(same_type::<Ball,Alias>())];
    #[assert(!same_type::<Expected,Ball>())];
    let a=#select[Ball,41];
    let b=select_alias();
    let c=select_nominal();
    let d=#ordinary[];
    let e=#queries[Ball];
    let n=#qualified[];
    if a==41 && b==42 && c==9 && d==57 && e && n==5 {0}else{1}
}
"#;

#[test]
fn definition_and_caller_types_resolve_nominally_without_runtime_selection() {
    let f=Fixture::new(); f.write("state.hue",DEP); f.write("definitions.hue",DEFINITIONS); f.write("other.hue","pub fn same_type<; N>()->usize { N }"); f.write("main.hue",MAIN);
    let mut session=Session::default();
    let first=f.check(&mut session);
    assert!(first.diagnostics.is_empty(),"{:#?}",first.diagnostics);
    for name in ["select_alias","select_nominal"] {
        let function=first.functions.iter().find(|x|x.signature.name==name).unwrap();
        assert!(function.blocks.iter().all(|b|!matches!(b.end,hue::ir::Terminator::Branch{..})));
    }
    assert!(native::emit(&first).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&first,false,false).is_ok());
    let warm=f.check(&mut session); assert!(warm.diagnostics.is_empty(),"{:#?}",warm.diagnostics);
    assert!(warm.project.expansion_cache_hits>0);
    // The same invocation must not reuse the prior selected branch after alias identity changes.
    f.write("state.hue",&DEP.replace("pub type StateAlias=BallState;","pub struct StateAlias { pub value:u32, pub bytes:@[u8] }"));
    let edited=f.check(&mut session);
    let cold=f.check(&mut Session::one_shot());
    assert_eq!(edited.diagnostics,cold.diagnostics);
    assert!(!edited.diagnostics.is_empty()); // main's exact-type assertion is now false
}

#[test]
fn unresolved_wrong_nominal_and_malformed_queries_fail_closed() {
    let f=Fixture::new(); f.write("state.hue",DEP); f.write("definitions.hue",DEFINITIONS); f.write("other.hue","pub fn same_type<; N>()->usize { N }");
    for body in [
        "fn main(){let v=#select[Missing,41];}",
        "fn main()->i32 { #select[Ball,true] }",
    ] {
        f.write("main.hue",&format!("use definitions::select; use dep::state_pkg::BallState as Ball; {body}"));
        let checked=f.check(&mut Session::one_shot());
        assert!(checked.diagnostics.iter().any(|d|d.code.starts_with("HUE-T")),"{:#?}",checked.diagnostics);
        assert!(native::emit(&checked).is_err());
    }
    f.write("main.hue","macro bad { ($t:type) => { same_type::<$t>() } } fn main(){let v=#bad[i32];}");
    let checked=f.check(&mut Session::one_shot());
    assert!(!checked.diagnostics.is_empty());
    assert!(native::emit(&checked).is_err());
}
