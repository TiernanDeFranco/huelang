use hue::{Session,Settings,native};
use std::{path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Project(PathBuf);
impl Project{
    fn new()->Self{
        static N:AtomicUsize=AtomicUsize::new(0);
        let p=std::env::temp_dir().join(format!("hue-shared-subsets-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));
        std::fs::create_dir(&p).unwrap();Self(p)
    }
    fn check(&self,s:&mut Session,text:&str)->hue::Check{
        let p=self.0.join("main.hue");std::fs::write(&p,text).unwrap();s.check(&p,Settings::default())
    }
}
impl Drop for Project{fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}
const EXAMPLE:&str=include_str!("../examples/shared_enum_subsets/main.hue");
const PREFIX:&str="enum Mode{Aim(i32),Idle,Move(i32),Done} type Active=Mode[Aim,Move]; ";
#[test]
fn exact_copy_subset_borrow_and_forward_verify(){
    let p=Project::new();let c=p.check(&mut Session::default(),EXAMPLE);
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&c,true,false).is_ok());
}
#[test]
fn shared_copy_subset_does_not_grant_extra_reference_authority(){
    let p=Project::new();let mut s=Session::default();
    for (body,code) in [
        ("fn f(v:&mut Active){}","HUE-T016"),
        ("fn f(v:^Active){}","HUE-T016"),
        ("fn f(v:&Active)->&Active{v}","HUE-M090"),
        ("fn main(){let a:Active=Mode::Aim(7);let r=&a;let q=&r;}","HUE-T016"),
        ("fn main(){let a:Active=Mode::Aim(7);let r=^a;}","HUE-T016"),
        ("fn main(){let mut a:Active=Mode::Aim(7);let r=&mut a;}","HUE-T016"),
        ("fn main(){let v:Mode=Mode::Aim(7);let p:&Active=&v;}","HUE-T016"),
        ("fn main(){let v:Active=Mode::Aim(7);let p:&Mode=&v;}","HUE-T016"),
        ("fn main(){let v:Active=Mode::Aim(7);let p:&Mode::Aim=&v;}","HUE-T016"),
        ("struct Store{r:&Active}","HUE-T016"),
        ("fn main(){let a:Active=Mode::Aim(7);let r=[&a];}","HUE-M090"),
        ("fn main(){let a:Active=Mode::Aim(7);let r=Option::Some(&a);}","HUE-M090"),
        ("fn f(v:&Active){} fn main(){let g=f;}","HUE-T016"),
        ("fn f<T:Copy>(v:&Active,x:T){}","HUE-T016"),
        ("trusted ffi fn f(v:&Active) effects:[];","HUE-F002"),
        ("struct Outer{v:Active} fn main(){let a=Outer{v:Mode::Aim(7)};let p=&a.v;}","HUE-T016"),
        ("fn main(){let a:[Active;1]=[Mode::Aim(7)];let p=&a[0];}","HUE-T016"),
        ("fn f(v:&Active)->i32{1} fn main()->i32{let mut p:&Active;{let a:Active=Mode::Aim(7);p=&a;}f(p)}","HUE-M003"),
        ("fn main()->i32{let mut a:Active=Mode::Aim(7);let p=&a;if *p is Mode::Aim{a=Mode::Move(4);let old:Mode::Aim=*p;return old.0;}0}","HUE-M099"),
        ("fn set(v:&mut Mode){*v=Mode::Move(4);} fn main()->i32{let mut a:Active=Mode::Aim(7);let p=&a;set(&mut a);0}","HUE-T016"),
        ("enum Shot{Aim(@i32),Idle,Move(@i32),Done} type Live=Shot[Aim,Move]; fn f(p:&Live){}","HUE-T016"),
        ("fn main(){let a:Active=Mode::Aim(7);let r:Option<&Active>=&a;}","HUE-T016"),
        ("@fn main(){let a:Active=Mode::Aim(7);let r=@(&a);}","HUE-M090"),
        ("fn main(){let a:Active=Mode::Aim(7);let r=(&a,7);}","HUE-T016"),
        ("trait Read{fn read(self:&Self)->i32;} impl Read for Mode{fn read(self:&Mode)->i32{0}} fn f(p:&Read)->i32{p.read()} fn main()->i32{let a:Active=Mode::Aim(7);f(&a)}","HUE-T016"),
        ("fn scalar(v:i32)->i32{v} fn read(p:&Active)->i32{match *p{Mode::Aim(n)=>scalar(n),Mode::Move(n)=>n}} fn main()->i32{0}","HUE-M090"),

    ]{
        let c=p.check(&mut s,&format!("{PREFIX}{body}"));
        assert!(c.diagnostics.iter().any(|d|d.code==code),"{body}: expected {code}, {:#?}",c.diagnostics);
    }
}
#[test]
fn selected_tag_edit_invalidates_warm_reference_proof(){
    let p=Project::new();let mut s=Session::default();
    assert!(p.check(&mut s,EXAMPLE).diagnostics.is_empty());
    let bad=EXAMPLE.replace("type Active=Mode[Aim,Move]","type Active=Mode[Aim,Done]");
    let rejected=p.check(&mut s,&bad);assert!(!rejected.diagnostics.is_empty());
    assert!(p.check(&mut s,EXAMPLE).diagnostics.is_empty());
}

#[test]
fn ordinary_parent_cross_call_retag_invalidates_old_tag(){
    let p=Project::new();let c=p.check(&mut Session::default(),r#"enum Mode{Aim(i32),Idle,Move(i32),Done} type Active=Mode[Aim,Move]; fn set(v:&mut Mode){*v=Mode::Move(4);} fn main()->i32{let mut v:Mode=Mode::Aim(7);let p=&v;if *p is Mode::Aim{set(&mut v);let old:Mode::Aim=*p;return old.0;}0}"#);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-M099"),"{:#?}",c.diagnostics);
}
#[test]
#[ignore="requires actual native clang; exact shared subset layout and no heap oracle"]
fn native_shared_reference_layout_and_no_heap(){
    use std::{fs,process::Command,env};
    let p=Project::new();
    let text=EXAMPLE.replace("fn main()->i32 {","fn identity(v:Active)->Active{v}\nfn full(v:Mode)->Mode{v}\nfn main()->i32 {")
        .replace("let mut a:Active=Mode::Aim(7);","let initial:Active=Mode::Aim(7);let mut a=identity(initial);let parent=full(a);if !(parent is Mode::Aim){return 6;}");
    let checked=p.check(&mut Session::default(),&text);
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let emitted=native::emit_c(&checked,1,native::Optimizations{retain_unused_verified:true,..Default::default()}).unwrap();
    assert_eq!(emitted.units.len(),1);assert!(emitted.foreign_units.is_empty());
    let declaration=|name:&str|{
        let f=checked.functions.iter().find(|f|f.signature.name==name).expect("reached native function");
        let symbol=format!(" hue_f{}(",f.id);
        emitted.header.lines().find(|line|line.contains(&symbol)).unwrap_or_else(||panic!("exact declaration for {name}: {symbol}\n{}",emitted.header)).to_owned()
    };
    let ty=|name:&str|declaration(name).split(" hue_f").next().unwrap().split_whitespace().last().expect("return type").to_owned();
    let sub=ty("identity");let full=ty("full");assert!(sub.starts_with("hue_t")&&full.starts_with("hue_t"),"{sub} {full}");
    let read=declaration("read");println!("native reader {read}");assert!(read.contains('*')&&read.contains(&sub),"{read}");
    let layout=format!(r#"
_Static_assert(sizeof({sub})==sizeof({full}),"same sum size");
_Static_assert(_Alignof({sub})==_Alignof({full}),"same sum alignment");
_Static_assert(offsetof({sub},f0)==offsetof({full},f0),"same tag offset");
_Static_assert(offsetof({sub},f1)==offsetof({full},f1),"same payload offset");
_Static_assert(sizeof({sub}*)==sizeof(void*),"thin reference");
"#);
    let source=p.0.join("program.c");let object=p.0.join("program.o");
    let observer=p.0.join("observer.c");let exe=p.0.join(if cfg!(windows){"observer.exe"}else{"observer"});
    fs::write(&source,format!("{}\n{}\n{}",emitted.header,layout,emitted.units[0])).unwrap();
    fs::write(&observer,format!(r#"#define main hue_test_main
{}
#undef main
#include <stdlib.h>
#include <stdio.h>
int hue_test_main(void);
static unsigned allocs,frees;
void *hue_probe_malloc(size_t n) {{++allocs;return malloc(n);}}
void hue_probe_free(void *p) {{++frees;free(p);}}
int main(void){{int result=hue_test_main();printf("size=%zu align=%zu tag=%zu payload=%zu ref=%zu allocs=%u frees=%u status=%d\n",sizeof({sub}),_Alignof({sub}),offsetof({sub},f0),offsetof({sub},f1),sizeof({sub}*),allocs,frees,result);return result||allocs||frees;}}
"#,emitted.header)).unwrap();
    let cc=env::var_os("HUE_TEST_CLANG").unwrap_or_else(||"clang".into());
    for opt in ["-O0","-O2"]{
        let result=Command::new(&cc).args([opt,"-Dmalloc=hue_probe_malloc","-Dfree=hue_probe_free","-Dmain=hue_test_main","-c"]).arg(&source).arg("-o").arg(&object).output().unwrap();
        assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));
        let result=Command::new(&cc).arg(opt).arg(&object).arg(&observer).arg("-o").arg(&exe).output().unwrap();
        assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));
        let output=Command::new(&exe).output().unwrap();
        println!("{opt}: {}",String::from_utf8_lossy(&output.stdout));
        assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
    }
}

#[test]
fn nested_named_and_tuple_copy_payloads_keep_live_shared_tag(){
    let p=Project::new();let c=p.check(&mut Session::default(),r#"struct Point { x:i32, y:i32 }
enum Command { Aim(Point), Idle, Move{point:Point,speed:i32}, Done }
type Active=Command[Aim,Move];
fn x(p:&Active)->i32{match *p{Command::Aim(v)=>v.x,Command::Move{point,speed}=>point.x}}
fn main()->i32{
    let mut active:Active=Command::Aim(Point{x:7,y:8});
    let p=&active;
    if x(p)!=7{return 1;}
    active=Command::Move{point:Point{x:42,y:1},speed:3};
    if x(p)!=42{return 2;}
    0
}
"#);
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_ok());
}
