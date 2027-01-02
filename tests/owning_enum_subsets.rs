use hue::{Session,Settings,native};
use std::{path::PathBuf,process::Command,sync::atomic::{AtomicUsize,Ordering}};
struct Project(PathBuf);
impl Project {
    fn new()->Self{
        static N:AtomicUsize=AtomicUsize::new(0);
        let p=std::env::temp_dir().join(format!("hue-owning-subsets-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));
        std::fs::create_dir(&p).unwrap();Self(p)
    }
    fn check(&self,session:&mut Session,source:&str)->hue::Check{
        let p=self.0.join("main.hue");std::fs::write(&p,source).unwrap();session.check(&p,Settings::default())
    }
}
impl Drop for Project{fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}
const EXAMPLE:&str=include_str!("../examples/owning_enum_subsets/main.hue");
const PREFIX:&str="enum E{Left(@i32),Middle(i32),Right(@i32),Spare(@i32)} type Active=E[Left,Right];\n";

#[test]
fn owning_subsets_consume_proven_parent_and_retain_active_payload(){
    let p=Project::new();let checked=p.check(&mut Session::default(),EXAMPLE);
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    #[cfg(all(target_arch="x86_64",any(target_os="windows",target_os="linux")))]
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
}
#[test]
fn subset_keeps_noncopy_even_if_selected_variants_are_copy(){
    let p=Project::new();let mut s=Session::default();
    let prefix="enum E{A(i32),B(i32),C(@i32)} type Scalar=E[A,B];";
    let good=format!("{prefix} fn f(v:E)->Scalar req:[v is E::A || v is E::B] {{v}} fn read(v:Scalar)->i32 {{ match v {{ E::A(x)=>x,E::B(x)=>x }} }} fn main()->i32{{if read(f(E::A(42)))==42{{0}}else{{1}}}}");
    let c=p.check(&mut s,&good);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    let bad=format!("{prefix} fn f(v:Scalar)->i32{{let moved=v;~moved;if v is E::A{{1}}else{{0}}}}");
    let c=p.check(&mut s,&bad);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-M003"||d.code=="HUE-M008"),"{:#?}",c.diagnostics);
}
#[test]
fn narrowing_does_not_forge_ownership_or_allow_stale_access(){
    let p=Project::new();let mut s=Session::default();
    for (source,expected) in [
        ("fn f(v:E)->Active{v}","HUE-M099"),
        ("fn f(v:E[Left,Right,Spare])->Active{v}","HUE-M099"),
        ("fn f(v:Active)->E::Spare{v}","HUE-T016"),
        ("enum Other{Left(@i32),Middle(i32),Right(@i32),Spare(@i32)} fn f(v:Other[Left,Right])->Active{v}","HUE-T004"),
        ("fn f(v:Active)->i32{if v is E::Spare{1}else{0}}","HUE-T016"),
        ("fn f(v:Active)->i32{let moved=v;~moved;if v is E::Left{1}else{0}}","HUE-M003"),
        ("fn f(v:Active){let a=v;~a;~v;}","HUE-M003"),
        ("fn f(v:Active)->i32{match v{E::Left(p)=>*p}}","HUE-T017"),
        ("fn f(v:Active)->i32{match v{E::Left(p)=>*p,E::Right(p)=>*p,E::Spare(p)=>*p}}","HUE-T017"),
        ("fn f(v:&Active)->i32{0}","HUE-T016"),
        ("fn f(v:^Active)->i32{0}","HUE-T016"),
        ("fn f(v:@Active){}","HUE-T016"),
        ("fn f(v:[Active;2]){}","HUE-T016"),
        ("fn f(v:Active){let data=[v];}","HUE-T016"),
        ("struct Container{value:Active} struct Nested{inner:Container} fn main(){}","HUE-T016"),
        ("fn selected(v:Active)->Active{v} fn main(){let callback=selected;}","HUE-T016"),
        ("trusted ffi fn forge()->Active effects:[];","HUE-F002"),
        ("fn f()->Active{trusted C()->Active effects:[]{return 0;}}","HUE-F002"),
        ("impl E::Left{fn get(&self)->i32{*self.0}} impl E::Right{fn get(&self)->i32{*self.0}} fn f(v:Active)->i32{v.get()}","HUE-T005"),
        ("impl E{fn get(&self)->i32{0}} fn f(v:Active)->i32{v.get()}","HUE-T005"),
        ("enum UnitOwner{First(@i32),Second(@i32),End} fn f(v:&UnitOwner[First,Second]){}","HUE-T016"),
    ]{
        let c=p.check(&mut s,&format!("{PREFIX}{source}"));
        assert!(c.diagnostics.iter().any(|d|d.code==expected),"{source}: expected {expected}: {:#?}",c.diagnostics);
    }
}
#[test]
fn parent_alias_does_not_survive_consuming_refinement(){
    let p=Project::new();let mut s=Session::default();
    let bad=format!("{PREFIX}fn f(v:E)->i32 req:[v is E::Left || v is E::Right]{{let alias=&v;let narrowed:Active=v;~narrowed;if *alias is E::Left{{1}}else{{0}}}}");
    let c=p.check(&mut s,&bad);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-M003"||d.code=="HUE-M008"),"{:#?}",c.diagnostics);
}
#[test]
fn owner_subset_warm_type_edit_does_not_reuse_old_transfer_proof(){
    let p=Project::new();let mut s=Session::default();
    let good=format!("{PREFIX}fn select(v:E)->Active req:[v is E::Left || v is E::Right]{{v}} fn read(v:Active)->i32{{match v{{E::Left(p)=>*p,E::Right(p)=>*p}}}}");
    assert!(p.check(&mut s,&good).diagnostics.is_empty());
    let bad=good.replace("type Active=E[Left,Right]","type Active=E[Left,Spare]");
    let rejected=p.check(&mut s,&bad);assert!(rejected.diagnostics.iter().any(|d|d.code=="HUE-M099"||d.code=="HUE-T017"),"{:#?}",rejected.diagnostics);
    assert!(p.check(&mut s,&good).diagnostics.is_empty());
}

// Compile the real emitted program against a separate C allocation oracle.
// The preprocessor aliases apply only to the generated translation unit, not
// the observer or the actual system allocator. No linker-specific wrapping.
const OBSERVER:&str=r#"
#include <assert.h>
#include <stdlib.h>
#include <stddef.h>
int hue_test_main(void);
static unsigned attempt, released, refuse;
static void *live;
void *hue_probe_malloc(size_t n) {
    assert(n && !live);
    ++attempt;
    if (attempt==refuse) return NULL;
    live=malloc(n); assert(live); return live;
}
void hue_probe_free(void *p) {
    assert(p && p==live);
    free(p); live=NULL; ++released;
}
int main(int argc,char **argv) {
    refuse=argc==2?(unsigned)strtoul(argv[1],0,10):0;
    int result=hue_test_main();
    assert(!live);
    assert(attempt==(refuse?refuse:4)); assert(released==(refuse?refuse-1:4));
    return result==(refuse?10+(int)refuse:0)?0:90;
}
"#;
#[test]
#[ignore="requires actual native clang; allocator and refusal oracle"]
fn actual_c_owner_subset_allocation_refusal_and_single_drop(){
    let p=Project::new();let c=p.check(&mut Session::default(),EXAMPLE);
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    let emitted=native::emit_with_limit(&c,1).unwrap();
    assert_eq!(emitted.units.len(),1);
    assert!(emitted.foreign_units.is_empty());
    let source=p.0.join("program.c");let observer=p.0.join("observer.c");
    std::fs::write(&source,format!("{}\n{}",emitted.header,emitted.units[0])).unwrap();
    std::fs::write(&observer,OBSERVER).unwrap();
    let clang=std::env::var_os("HUE_TEST_CLANG").unwrap_or_else(||"clang".into());
    for opt in ["-O0","-O2"]{
        let object=p.0.join("program.o");
        let output=p.0.join(if cfg!(windows){"observer.exe"}else{"observer"});
        assert!(Command::new(&clang).args([opt,"-Dmalloc=hue_probe_malloc","-Dfree=hue_probe_free","-Dmain=hue_test_main","-c"]).arg(&source).arg("-o").arg(&object).status().unwrap().success());
        assert!(Command::new(&clang).arg(opt).arg(&object).arg(&observer).arg("-o").arg(&output).status().unwrap().success());
        for refuse in ["0","1","2","3","4"]{
            assert!(Command::new(&output).arg(refuse).status().unwrap().success(),"{opt} refusal {refuse}");
        }
    }
}
