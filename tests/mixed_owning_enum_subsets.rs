use hue::{Session,Settings,native};
use std::{path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Project(PathBuf);
impl Project{
    fn new()->Self{
        static N:AtomicUsize=AtomicUsize::new(0);
        let p=std::env::temp_dir().join(format!("hue-mixed-owner-subsets-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));
        std::fs::create_dir(&p).unwrap();Self(p)
    }
    fn check(&self,s:&mut Session,text:&str)->hue::Check{
        let p=self.0.join("main.hue");std::fs::write(&p,text).unwrap();s.check(&p,Settings::default())
    }
}
impl Drop for Project{fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}
const EXAMPLE:&str=include_str!("../examples/mixed_owning_enum_subsets/main.hue");
const PREFIX:&str="enum Shot {Aim(@i32),Pause(i32),Move(@i32),Done} type Active=Shot[Aim,Move]; type Ready=Shot[Aim,Done]; struct Actor{id:u32,shot:Active} ";
#[test]
fn mixed_unit_parent_and_both_subsets_transfer(){
    let p=Project::new();let c=p.check(&mut Session::default(),EXAMPLE);
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&c,true,false).is_ok());
}
#[test]
fn previous_unit_parent_restriction_is_now_verified(){
    let p=Project::new();let c=p.check(&mut Session::default(),
        "enum UnitOwner{First(@i32),Second(@i32),End} fn f(v:UnitOwner[First,Second]){}");
    // The original declaration-only fixture has no native entry point.
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
}
#[test]
fn exact_user_shape_with_done_unit_and_direct_wrapper(){
    let p=Project::new();let c=p.check(&mut Session::default(),r#"
        enum Shot { Aim(@i32), Move(@i32), Done }
        type Active=Shot[Aim,Move];
        struct Actor{id:u32,shot:Active}
        fn wrap(v:Shot)->Actor req:[v is Shot::Aim || v is Shot::Move]{Actor{id:7,shot:v}}
        fn read(v:Actor)->i32 {let a=v.shot;match a{Shot::Aim(p)=>*p,Shot::Move(p)=>*p}}
        @fn main()->i32 {
            let p=try_alloc@(i32(9));if p==None{return 0;}
            let v:Shot=Shot::Aim(p.inner());if read(wrap(v))==9{0}else{1}
        }
    "#);
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_ok());
}
#[test]
fn mixed_unit_only_selection_has_no_payload_but_remains_a_move(){
    let p=Project::new();
    let c=p.check(&mut Session::default(),r#"
        enum Shape { First, Aim(@i32), Last, Slide(@i32) }
        type Quiet=Shape[First,Last];
        fn pass(v:Quiet)->Quiet {v}
        fn discard(v:Quiet)->i32 {match v {Shape::First=>1,Shape::Last=>2}}
        fn main()->i32 {if discard(pass(Shape::Last))==2 {0}else{1}}
    "#);
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);assert!(native::emit(&c).is_ok());
}
#[test]
fn mixed_unit_does_not_broaden_ownership_proof(){
    let p=Project::new();let mut s=Session::default();
    for (body,code) in [
        ("fn f(v:Shot)->Active{v}","HUE-M099"),
        ("fn f()->Active{Shot::Done}","HUE-M099"),
        ("fn f(v:Ready)->i32{match v{Shot::Aim(p)=>*p}}","HUE-T017"),
        ("fn f(v:Active)->i32{match v{Shot::Aim(p)=>*p,Shot::Move(p)=>*p,Shot::Done=>0}}","HUE-T017"),
        ("fn f(a:Actor)->u32{let alias=&a.id;let moved=a.shot;~moved;*alias}","HUE-M003"),
        ("fn f(a:Actor)->u32{let moved=a.shot;~moved;a.id}","HUE-M003"),
        ("fn f(v:Active){~v;~v;}","HUE-M003"),
        ("fn f(mut a:Actor,v:Active){a.shot=v;}","HUE-T013"),
        ("fn f(v:&Shot){}","HUE-M090"),
        ("fn f(v:&Ready){}","HUE-T016"),
        ("fn f(v:^Ready){}","HUE-T016"),
        ("fn f(v:@Ready){}","HUE-T016"),
        ("fn f(v:[Ready;2]){}","HUE-T016"),
        ("struct Nested{value:Actor}","HUE-T016"),
        ("struct Many{a:Active,b:@i32}","HUE-T016"),
        ("struct Generic<T>{v:Active,x:T}","HUE-T016"),
        ("trusted ffi fn forge()->Shot effects:[];","HUE-F002"),
        ("fn pass(v:Shot)->Shot{v} fn main(){let f=pass;}","HUE-T016"),
        ("fn pass(v:Ready)->Ready{v} fn main(){let f=pass;}","HUE-T016"),
        ("fn f<T:Copy>(v:Shot,x:T)->Shot{v} fn main(){let a:Shot=Shot::Done;let b=f(a,u32(1));~b;}","HUE-M090"),
        ("struct NestedParent{a:ParentWrap} struct ParentWrap{v:Shot} fn f(v:NestedParent)->NestedParent{v}","HUE-M090"),
        ("struct MultiParent{a:Shot,b:Shot} fn f(v:MultiParent)->MultiParent{v}","HUE-M090"),
        ("fn f(mut v:Shot)->i32{if v is Shot::Aim{~v;let next:Shot=Shot::Done;v=next;let narrowed:Active=v;~narrowed;return 1;}~v;0}","HUE-M099"),
        ("fn f(v:@Shot)->Shot{*v}","HUE-M090"),
        ("fn f(v:[Shot;2]){}","HUE-M090"),
        ("fn f(v:^Shot)->Shot{*v}","HUE-M090"),
        ("struct Selector{tag:u8} trait Transfer{fn pass(self,value:Shot)->Shot;} impl Transfer for Selector{fn pass(self,value:Shot)->Shot{value}} fn main()->i32{let s=Selector{tag:0};let v:Shot=Shot::Done;let w=s.pass(v);~w;0}","HUE-M090"),
        ("fn make()->Shot{Shot::Done} fn f()->Ready{make()}","HUE-M099"),

    ]{
        let checked=p.check(&mut s,&format!("{PREFIX}{body}"));
        assert!(checked.diagnostics.iter().any(|d|d.code==code),"{body}: expected {code}, {:#?}",checked.diagnostics);
    }
}
#[test]
fn mixed_selection_edit_invalidates_verified_body(){
    let p=Project::new();let mut s=Session::default();
    assert!(p.check(&mut s,EXAMPLE).diagnostics.is_empty());
    let changed=EXAMPLE.replace("type Ready=Shot[Aim,Done]","type Ready=Shot[Move,Done]");
    let c=p.check(&mut s,&changed);assert!(c.diagnostics.iter().any(|d|matches!(d.code.as_str(),"HUE-T016"|"HUE-T017"|"HUE-M099")),"{:#?}",c.diagnostics);
    assert!(p.check(&mut s,EXAMPLE).diagnostics.is_empty());
}

#[test]
#[ignore="requires actual native clang; mixed ownership allocator/refusal oracle"]
fn actual_c_unit_and_owner_layout_and_refusal(){
    use std::{env,fs,process::Command};
    const OBSERVER:&str=r#"
#include <assert.h>
#include <stdlib.h>
#include <stdio.h>
int hue_test_main(void);
static unsigned requests,frees,refusal,expected;
static void *live;
void *hue_probe_malloc(size_t n) {
    assert(n && !live); ++requests;
    if(requests==refusal) return NULL;
    live=malloc(n); assert(live); return live;
}
void hue_probe_free(void *p) {
    assert(p && p==live); live=NULL; ++frees; free(p);
}
int main(int argc,char **argv) {
    assert(argc==3); refusal=(unsigned)strtoul(argv[1],0,10); expected=(unsigned)strtoul(argv[2],0,10);
    int status=hue_test_main(); assert(!live);
    assert(requests==(refusal?refusal:expected)); assert(frees==(refusal?refusal-1:expected));
    printf("refusal=%u requests=%u frees=%u status=%d\n",refusal,requests,frees,status);
    return status==(refusal?10+(int)refusal:0)?0:90;
}
"#;
    let p=Project::new();
    for (name,text,count) in [("mixed",EXAMPLE,5),("unit",r#"
        enum Shot { Aim(@i32), Pause, Move(@i32), Done }
        type Ready=Shot[Aim,Done];
        type Quiet=Shot[Pause,Done];
        fn unit()->Shot {Shot::Done}
        fn narrow(v:Shot)->Ready req:[v is Shot::Aim || v is Shot::Done] {v}
        fn forward(v:Ready)->Ready {v}
        fn read(v:Ready)->i32{match v{Shot::Aim(p)=>*p,Shot::Done=>0}}
        fn pass(v:Quiet)->Quiet{v}
        fn quiet(v:Quiet)->i32{match v{Shot::Pause=>1,Shot::Done=>0}}
        fn main()->i32{
            let v=unit();
            if v is Shot::Done {
                let observed:Shot::Done=v;
                if read(forward(narrow(v)))!=0{return 1;}
            }else{~v;return 2;}
            quiet(pass(Shot::Done))
        }
    "#,0)]{
        let checked=p.check(&mut Session::default(),text);
        assert!(checked.diagnostics.is_empty(),"{name}: {:#?}",checked.diagnostics);
        let emitted=native::emit_with_limit(&checked,1).unwrap();assert_eq!(emitted.units.len(),1);assert!(emitted.foreign_units.is_empty());
        let layout=if name=="mixed" {
            let return_name=|name:&str|{
                let f=checked.functions.iter().find(|f|f.signature.name==name).expect("reachable wrapper function");
                let symbol=format!(" hue_f{}(",f.id);
                let prefix=emitted.header.lines().find_map(|line|line.split_once(&symbol).map(|(before,_)|before)).expect("exact emitted function declaration");
                let ty=prefix.split_whitespace().last().unwrap();
                assert!(ty.starts_with("hue_t"),"{prefix}");ty.to_owned()
            };
            let refined=return_name("wrap");let parent=return_name("parent_wrap");
            let full=return_name("full");let ready=return_name("ready");
            assert_ne!(refined,parent);
            format!(r#"
_Static_assert(sizeof({refined})==24 && sizeof({parent})==24, "same wrapper size");
_Static_assert(_Alignof({refined})==8 && _Alignof({parent})==8, "same wrapper align");
_Static_assert(offsetof({refined},f0)==0 && offsetof({parent},f0)==0, "metadata offset");
_Static_assert(offsetof({refined},f1)==8 && offsetof({parent},f1)==8, "union field offset");
_Static_assert(sizeof({full})==16 && sizeof({ready})==16, "sum size");
_Static_assert(_Alignof({full})==8 && _Alignof({ready})==8, "sum alignment");
_Static_assert(offsetof({full},f0)==0 && offsetof({ready},f0)==0, "original tag");
_Static_assert(offsetof({full},f1)==8 && offsetof({ready},f1)==8, "original payload");
"#)
        }else{String::new()};
        let source=p.0.join("program.c");let object=p.0.join("program.o");let observer=p.0.join("observer.c");let outfile=p.0.join(if cfg!(windows){"observer.exe"}else{"observer"});
        fs::write(&source,format!("{}\n{}\n{}",emitted.header,layout,emitted.units[0])).unwrap();fs::write(&observer,OBSERVER).unwrap();
        let clang=env::var_os("HUE_TEST_CLANG").unwrap_or_else(||"clang".into());
        for opt in ["-O0","-O2"]{
            let comp=Command::new(&clang).args([opt,"-Dmalloc=hue_probe_malloc","-Dfree=hue_probe_free","-Dmain=hue_test_main","-c"]).arg(&source).arg("-o").arg(&object).output().unwrap();
            assert!(comp.status.success(),"{}",String::from_utf8_lossy(&comp.stderr));
            let link=Command::new(&clang).arg(opt).arg(&object).arg(&observer).arg("-o").arg(&outfile).output().unwrap();
            assert!(link.status.success(),"{}",String::from_utf8_lossy(&link.stderr));
            for refusal in 0..=count{
                let result=Command::new(&outfile).arg(refusal.to_string()).arg(count.to_string()).output().unwrap();
                println!("{name} {opt}: {}",String::from_utf8_lossy(&result.stdout));
                assert!(result.status.success(),"{name} {opt} refusal {refusal}: {}",String::from_utf8_lossy(&result.stderr));
            }
        }
    }
}
