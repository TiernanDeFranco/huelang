use hue::{Check,Session,Settings,VerificationStatus};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new()->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let path=std::env::temp_dir().join(format!("hue-owner-enum-return-{}-{}",
            std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();Self(path)
    }
    fn check(&self,s:&mut Session,source:&str)->Check {
        let entry=self.0.join("main.hue");fs::write(&entry,source).unwrap();
        s.check(&entry,Settings::default())
    }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

const DECL:&str="enum Storage{Inline(i32),Other(i32),Heap(@i32)}";
const MAKE:&str="fn make(flag:bool)->Storage{if flag{return Storage::Inline(7);} Storage::Inline(8)}";
const CALL:&str="fn observe(flag:bool)->i32{let value=make(flag);#[assert(value is Storage::Inline)];~value;0} fn main()->i32{observe(false)}";
fn summary(c:&Check,name:&str)->hue::FunctionSummary {
    let id=c.project.functions.iter().position(|e|
        e.function.name==name&&!c.project.is_std_module(e.module)).unwrap();
    c.summaries[id]
}
fn accepted(c:&Check) {
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert_eq!(summary(c,"main").status,VerificationStatus::Verified);
}
fn heap_free(c:&Check,name:&str) {
    let s=summary(c,name);assert!(s.independently_verified(),"{name}: {s:?}");
    assert!(!s.effects.may_allocate&&!s.effects.may_resize&&!s.effects.may_deallocate,"{name}: {s:?}");
}

#[test]
fn local_direct_forwarded_written_contract_and_std_inline_keep_exact_tag() {
    let f=Fixture::new();let mut s=Session::default();
    for source in [
        format!("{DECL} fn main()->i32{{let v:Storage=Storage::Inline(7);#[assert(v is Storage::Inline)];~v;0}}"),
        format!("{DECL} {MAKE} {CALL}"),
        format!("{DECL} {MAKE} fn forward(flag:bool)->Storage{{make(flag)}} {}",CALL.replace("make(flag)","forward(flag)")),
        format!("{DECL} {} {CALL}",MAKE.replace("->Storage{","->Storage ens:[true]{")),
        format!("{DECL} {MAKE} fn generic<T:Copy>(value:T)->i32{{let v=make(false);#[assert(v is Storage::Inline)];~v;0}} fn main()->i32{{generic(7)}}"),
        r#"#[target(freestanding)]
            use std::string::compact::compact_empty;
            fn main()->i32 {
                let v=compact_empty();
                if !v.is_inline(){return 1;}
                if v.len()!=0{return 2;}
                if v.as_string()!=""{return 3;}
                0
            }"#.into(),
    ] {
        let c=f.check(&mut s,&source);accepted(&c);heap_free(&c,"main");
    }
}
#[test]
fn tag_fact_does_not_infer_scalar_payload_or_unknown_return() {
    let f=Fixture::new();let mut s=Session::default();
    let scalar=format!("{DECL} fn make()->Storage{{Storage::Inline(7)}} fn main(){{let v=make(); let view:&Storage::Inline=&v; #[assert(view.0==7)];}}");
    let c=f.check(&mut s,&scalar);
    assert!(!c.diagnostics.is_empty(),"tag cannot prove payload contents");
    // Both orderings and a third return after disagreement must remain unknown.
    for body in [
        "if a{return Storage::Inline(1);} if b{return Storage::Other(2);} Storage::Inline(3)",
        "if a{return Storage::Other(1);} if b{return Storage::Inline(2);} Storage::Inline(3)",
    ] {
        let source=format!("{DECL} fn make(a:bool,b:bool)->Storage{{{body}}} fn inspect(a:bool,b:bool)->i32{{let v=make(a,b);~v;0}} fn main()->i32{{inspect(false,false)}}");
        let c=f.check(&mut s,&source);accepted(&c);
        assert!(summary(&c,"inspect").effects.may_deallocate);
        let bad=source.replace("let v=make(a,b);~v;","let v=make(a,b);#[assert(v is Storage::Inline)];~v;");
        assert!(!f.check(&mut s,&bad).diagnostics.is_empty(),"mixed tags cannot regain authority");
    }
    let forwarded_parameter=format!("{DECL} fn pass(value:Storage)->Storage{{value}} fn main()->i32{{let v=pass(Storage::Inline(7));~v;0}}");
    let c=f.check(&mut s,&forwarded_parameter);accepted(&c);
    assert!(summary(&c,"main").effects.may_deallocate,"unknown owner-bearing input does not gain tag from call site");
}
#[test]
fn nested_generic_and_real_owner_remain_conservative() {
    let f=Fixture::new();let mut s=Session::default();
    for source in [
        format!("{DECL} fn make()->Option<Storage>{{Storage::Inline(7)}} fn main()->i32{{let r=make();if r==None{{return 1;}}let v=r.inner();~v;0}}"),
        format!("{DECL} fn make<T:Copy>(n:T)->Storage{{Storage::Inline(7)}} fn main()->i32{{let v=make(7);~v;0}}"),
        format!("{DECL} @fn make()->Storage{{let owner=try_alloc@(42);if owner==None{{return Storage::Inline(0);}} Storage::Heap(owner.inner())}} @fn main()->i32{{let v=make@();~v;0}}"),
    ] {
        let c=f.check(&mut s,&source);accepted(&c);
        assert!(summary(&c,"main").effects.may_deallocate,"real/maybe owner must not lose release obligation: {source}");
    }
}
#[test]
fn trusted_recursive_or_foreign_code_cannot_publish_independent_tag() {
    let f=Fixture::new();let mut s=Session::default();
    let trusted=format!("{DECL} fn make(n:i32)->Storage{{#[trust(n>0,reason=\"fixture\")];Storage::Inline(7)}} fn main(){{let v=make(1);~v;}}");
    let c=f.check(&mut s,&trusted);accepted(&c);
    assert!(summary(&c,"make").assumes_local_trust);
    assert!(summary(&c,"main").effects.may_deallocate);
    let bad=trusted.replace("let v=make(1);~v;","let v=make(1);#[assert(v is Storage::Inline)];~v;");
    assert!(!f.check(&mut s,&bad).diagnostics.is_empty());
    let recursive=format!("{DECL} fn make(flag:bool)->Storage{{if flag{{return make(false);}} Storage::Inline(7)}} fn main(){{let v=make(true);~v;}}");
    assert!(!f.check(&mut s,&recursive).diagnostics.is_empty(),"owner-return recursion cannot bootstrap proof");
    let foreign=format!("{DECL} trusted ffi fn external()->i32 effects:[]; fn make()->Storage{{let n=external();Storage::Inline(n)}} fn main(){{let v=make();~v;}}");
    let c=f.check(&mut s,&foreign);accepted(&c);
    assert!(summary(&c,"make").assumes_foreign_contracts);
    assert!(summary(&c,"main").effects.may_deallocate);
}
#[test]
fn persistent_warm_edit_reorder_and_target_switch_do_not_replay_old_tag() {
    let f=Fixture::new();
    let good=format!("{DECL} {MAKE} {CALL}");
    let mut s=Session::default();s.set_proof_cache_path(f.0.join("proof.cache"));
    let c=f.check(&mut s,&good);accepted(&c);heap_free(&c,"observe");
    let mut reopen=Session::default();reopen.set_proof_cache_path(f.0.join("proof.cache"));reopen.explain_cache(true);
    let c=f.check(&mut reopen,&good);accepted(&c);heap_free(&c,"observe");
    assert!(c.persistent_cache.as_ref().is_some_and(|p|p.hits>0),"{:?}",c.persistent_cache);
    let mixed=good.replace("Storage::Inline(8)","Storage::Other(8)");
    assert!(!f.check(&mut reopen,&mixed).diagnostics.is_empty());
    let reordered=good.replace("Inline(i32),Other(i32)","Other(i32),Inline(i32)").replace("Storage::Inline(7)","Storage::Other(7)").replace("Storage::Inline(8)","Storage::Other(8)");
    assert!(!f.check(&mut reopen,&reordered).diagnostics.is_empty());
    let c=f.check(&mut reopen,&good);accepted(&c);heap_free(&c,"observe");
    let variants=format!("{DECL} #[target(Windows)] {MAKE} #[target(Linux)] {} {CALL}",MAKE.replace("Storage::Inline(8)","Storage::Other(8)"));
    reopen.set_source_os(hue::target::SourceOs::Windows);
    let c=f.check(&mut reopen,&variants);accepted(&c);heap_free(&c,"observe");
    reopen.set_source_os(hue::target::SourceOs::Linux);
    assert!(!f.check(&mut reopen,&variants).diagnostics.is_empty());
    reopen.set_source_os(hue::target::SourceOs::Windows);
    let c=f.check(&mut reopen,&variants);accepted(&c);heap_free(&c,"observe");
}
