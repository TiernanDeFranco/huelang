use hue::{Session,Settings,native};
use std::{path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Project(PathBuf);
impl Project{
    fn new()->Self{
        static N:AtomicUsize=AtomicUsize::new(0);
        let p=std::env::temp_dir().join(format!("hue-subset-records-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));
        std::fs::create_dir(&p).unwrap();Self(p)
    }
    fn check(&self,s:&mut Session,text:&str)->hue::Check{
        let p=self.0.join("main.hue");std::fs::write(&p,text).unwrap();s.check(&p,Settings::default())
    }
}
impl Drop for Project{fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}
const COPY:&str=include_str!("../examples/enum_subset_records/copy.hue");
const OWNER:&str=include_str!("../examples/enum_subset_records/owner.hue");
const PREFIX:&str="enum Shot{Aim(@i32),Pause(i32),Move(@i32),Done(@i32)} type Active=Shot[Aim,Move]; ";
const WRAP:&str="struct Actor{id:u32,shot:Active} ";
#[test]
fn existing_copy_field_and_arrays_keep_exact_membership(){
    let p=Project::new();let mut s=Session::default();
    let c=p.check(&mut s,COPY);
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&c,true,false).is_ok());
    let prefix="enum Mode{Aim(i32),Idle,Move(i32),Done} type Active=Mode[Aim,Move]; struct Actor{mode:Active,id:u32} ";
    for (body,code) in [
        ("fn f(mut a:Actor){a.mode=Mode::Done;}","HUE-M099"),
        ("fn f(mut a:Actor)->i32{if a.mode is Mode::Aim{a.mode=Mode::Move(3);let old:Mode::Aim=a.mode;return old.0;}0}","HUE-M099"),
        ("fn f(mut a:[Active;2],i:usize)->i32 req:[i<2]{if a[i] is Mode::Aim{a[i]=Mode::Move(3);let old:Mode::Aim=a[i];return old.0;}0}","HUE-M099"),
        ("fn f(a:[Active;2],i:usize)->i32{match a[i]{Mode::Aim(x)=>x,Mode::Move(x)=>x}}","HUE-M001"),
        ("fn f(p:^Actor){}","HUE-T016"),
        ("fn f(p:&Actor){}","HUE-T016"),
        ("trusted ffi fn forge()->Actor effects:[];","HUE-F002"),
    ]{
        let c=p.check(&mut s,&format!("{prefix}{body}"));
        assert!(c.diagnostics.iter().any(|d|d.code==code),"{body}: {:#?}",c.diagnostics);
    }
}
#[test]
fn owner_subset_struct_integrates_with_whole_transfer_and_consuming_extraction(){
    let p=Project::new();let c=p.check(&mut Session::default(),OWNER);
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&c,true,false).is_ok());
}
#[test]
fn owner_subset_record_never_creates_partial_move_or_unsupported_storage(){
    let p=Project::new();let mut s=Session::default();
    for (body,code) in [
        ("fn f(v:Shot)->Actor{Actor{id:0,shot:v}}","HUE-M099"),
        ("fn f(a:Actor)->u32{let moved=a.shot;~moved;a.id}","HUE-M003"),
        ("fn f(a:Actor)->u32{let alias=&a.id;let moved=a.shot;~moved;*alias}","HUE-M003"),
        ("fn f(mut a:Actor,v:Active){a.shot=v;}","HUE-T013"),
        ("fn f(a:Actor){~a.shot;}","HUE-T013"),
        ("fn f(a:&Actor){}","HUE-T016"),
        ("fn f(a:^Actor){}","HUE-T016"),
        ("fn f(a:@Actor){}","HUE-T016"),
        ("fn f(a:[Actor;2]){}","HUE-T016"),
        ("fn f(a:Actor){let array=[a];}","HUE-T016"),
        ("struct Outer{actor:Actor}","HUE-T016"),
        ("struct Boxed{state:Option<Active>}","HUE-T016"),
        ("struct More{left:Active,right:@i32}","HUE-T016"),
        ("struct More{left:Active,right:Active}","HUE-T016"),
        ("struct Generic<T>{left:Active,right:T}","HUE-T016"),
        ("#[abi(C)] struct Native{left:Active,id:u32}","HUE-T016"),
        ("#[invariant(id<=42)] struct Invariant{left:Active,id:u32}","HUE-T016"),
        ("#[align(8)] struct Aligned{left:Active,id:u32}","HUE-T016"),
        ("enum Nested{A(Active),B(i32)}","HUE-T016"),
        ("trusted ffi fn forge()->Actor effects:[];","HUE-F002"),
        ("fn pass(a:Actor)->Actor{a} fn main(){let f=pass;}","HUE-T016"),
        ("struct Other{id:u32,shot:Active} fn f(v:Other)->Actor{v}","HUE-T004"),
        ("fn main(){#[assert(size_of::<Actor>()>0)];}","HUE-T044"),
        ("struct Plain{id:u32,shot:Shot} fn main(){#[assert(size_of::<Plain>()>0)];}","HUE-T044"),
    ]{
        let c=p.check(&mut s,&format!("{PREFIX}{WRAP}{body}"));
        assert!(c.diagnostics.iter().any(|d|d.code==code),"{body}: expected {code}: {:#?}",c.diagnostics);
    }
}
#[test]
fn owner_subset_record_warm_selection_edit_rejects_old_proof(){
    let p=Project::new();let mut s=Session::default();
    assert!(p.check(&mut s,OWNER).diagnostics.is_empty());
    let bad=OWNER.replace("type Active=Shot[Aim,Move]","type Active=Shot[Aim,Done]");
    let rejected=p.check(&mut s,&bad);
    assert!(rejected.diagnostics.iter().any(|d|d.code=="HUE-M099"||d.code=="HUE-T017"),"{:#?}",rejected.diagnostics);
    assert!(p.check(&mut s,OWNER).diagnostics.is_empty());
}

#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[test]
#[ignore="requires packaged native clang; allocation/refusal oracle"]
fn native_c_and_cranelift_subset_record_allocator_oracle(){
    use std::{env,fs,process::Command};
    const OBSERVER:&str=r#"
#include <assert.h>
#include <stdlib.h>
#include <stdio.h>
int __real_main(void);
void *__real_malloc(size_t);
void __real_free(void *);
static unsigned requests, frees, refusal;
static int active;
static void *live;
void *__wrap_malloc(size_t n) {
    if(!active) return __real_malloc(n);
    assert(n && !live);
    ++requests;
    if(requests==refusal) return NULL;
    live=__real_malloc(n);assert(live);return live;
}
void __wrap_free(void *p) {
    if(active) {assert(p && p==live);live=NULL;++frees;}
    __real_free(p);
}
int __wrap_main(void) {
    const char *s=getenv("HUE_ENUM_REFUSAL");refusal=s?(unsigned)strtoul(s,0,10):0;
    active=1;int status=__real_main();active=0;
    assert(!live);
    assert(requests==(refusal?refusal:4));assert(frees==(refusal?refusal-1:4));
    printf("refusal=%u requests=%u frees=%u status=%d\n",refusal,requests,frees,status);
    return status==(refusal?10+(int)refusal:0)?0:90;
}
"#;
    let p=Project::new();let checked=p.check(&mut Session::default(),OWNER);
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let clang=env::var_os("HUE_TEST_CLANG").map(PathBuf::from).unwrap_or_else(||PathBuf::from("clang"));
    let output=p.0.join(if cfg!(windows){"oracle.exe"}else{"oracle"});
    let source=p.0.join("program.c");let object=p.0.join("program.o");let observer=p.0.join("observer.c");
    let emitted=native::emit_with_limit(&checked,1).unwrap();
    assert_eq!(emitted.units.len(),1);assert!(emitted.foreign_units.is_empty());
    let return_name=|name:&str|{
        let function=checked.functions.iter().find(|f|f.signature.name==name).expect("reachable wrapper function");
        let symbol=format!(" hue_f{}(",function.id);
        let prefix=emitted.header.lines().find_map(|line|line.split_once(&symbol).map(|(before,_)|before))
            .expect("exact emitted function declaration");
        let ty=prefix.split_whitespace().last().expect("return C typedef");
        assert!(ty.starts_with("hue_t"),"{prefix}");
        ty.to_owned()
    };
    let refined=return_name("wrap");let parent=return_name("parent_wrap");
    assert_ne!(refined,parent,"distinct nominal wrappers retain distinct C types");
    let layout=format!(r#"
_Static_assert(sizeof({refined})==24 && sizeof({parent})==24, "same native wrapper size");
_Static_assert(_Alignof({refined})==8 && _Alignof({parent})==8, "same native wrapper alignment");
_Static_assert(offsetof({refined},f0)==0 && offsetof({parent},f0)==0, "same metadata offset");
_Static_assert(offsetof({refined},f1)==8 && offsetof({parent},f1)==8, "same original parent union field offset");
_Static_assert(sizeof((({refined}*)0)->f1)==16 && sizeof((({parent}*)0)->f1)==16, "same original parent enum storage");
"#);
    println!("actual native C layout {refined}/{parent}: 24 bytes, alignment 8, fields 0/8, enum field16");
    fs::write(&source,format!("{}\n{}\n{}",emitted.header,layout,emitted.units[0])).unwrap();fs::write(&observer,OBSERVER).unwrap();
    for (opt,release) in [("-O0",false),("-O2",true)]{
        fs::write(&object,native::emit_cranelift(&checked,release,false).unwrap().code.bytes).unwrap();
        for (input,backend) in [(&source,"c"),(&object,"cranelift")]{
            let link=Command::new(&clang).args([opt,"-fno-builtin-malloc","-fno-builtin-free"]).arg(input).arg(&observer)
                .arg("-Wl,--wrap=main,--wrap=malloc,--wrap=free").arg("-o").arg(&output).output().unwrap();
            assert!(link.status.success(),"{}",String::from_utf8_lossy(&link.stderr));
            for refusal in ["0","1","2","3","4"]{
                let result=Command::new(&output).env("HUE_ENUM_REFUSAL",refusal).output().unwrap();
                println!("{backend} {opt}: {}",String::from_utf8_lossy(&result.stdout));
                assert!(result.status.success(),"{backend} {opt} refusal {refusal}: {}",String::from_utf8_lossy(&result.stderr));
            }
        }
    }
}