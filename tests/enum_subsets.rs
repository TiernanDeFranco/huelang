use hue::{Session,Settings};
use std::{path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};

struct Project(PathBuf);
impl Project {
    fn new()->Self {
        static N:AtomicUsize=AtomicUsize::new(0);
        let p=std::env::temp_dir().join(format!("hue-enum-subsets-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));
        std::fs::create_dir(&p).unwrap();Self(p)
    }
    fn check(&self,s:&mut Session,text:&str)->hue::Check{
        let p=self.0.join("main.hue");std::fs::write(&p,text).unwrap();s.check(&p,Settings::default())
    }
}
impl Drop for Project{fn drop(&mut self){let _=std::fs::remove_dir_all(&self.0);}}
const PREFIX:&str="enum Data { Read(i32), End, Write { value:i32 }, Idle }\n";

#[test]
fn canonical_set_and_checked_noncontiguous_narrowing(){
    let p=Project::new();let mut s=Session::default();
    let source=format!("{PREFIX}{}",r"
        type Either = Data[Read,Write];
        fn order(v:Data[Write,Read])->Either{v}
        fn singleton(v:Data[Read])->Data::Read{v}
        fn full(v:Data[Idle,Write,End,Read])->Data{v}
        fn guard(v:Data)->Either req:[v is Data::Read || v is Data::Write]{v}
        fn shrink(v:Data[Read,End,Write])->Either req:[v is Data::Read || v is Data::Write]{v}
        fn take(v:Either)->i32{
            if v is Data::Read {let one:Data::Read=v; return one.0;}
            let other:Data::Write=v;other.value
        }
        fn main()->i32 {
            let result=take(order(guard(Data::Write{value:42})));
            #[assert(same_type::<Either, Data[Write,Read]>() )];
            #[assert(same_type::<Data[Read], Data::Read>() )];
            #[assert(same_type::<Data[Idle,Write,End,Read], Data>() )];
            #[assert(size_of::<Data>() == size_of::<Either>() )];
            if result==42{0}else{1}
        }
    ");
    let c=p.check(&mut s,&source);
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(hue::native::emit(&c).is_ok());
    #[cfg(all(target_arch="x86_64", any(target_os="windows",target_os="linux")))]
    assert!(hue::native::emit_cranelift(&c,true,false).is_ok());
}

#[test]
fn invalid_members_narrowing_and_alias_invalidation_fail_closed(){
    let p=Project::new();let mut s=Session::default();
    let admitted=p.check(&mut s,&format!("{PREFIX}fn f(v:&Data[Read,Write])->i32{{0}}"));
    assert!(admitted.diagnostics.is_empty(),"{:#?}",admitted.diagnostics);
    for (body,code) in [
        ("fn f(v:Data)->Data[Read,Write]{v}","HUE-M099"),
        ("fn f(v:Data[Read,End,Write])->Data[Read,Write]{v}","HUE-M099"),
        ("fn f()->Data[Read,Write]{Data::Idle}","HUE-M099"),
        ("fn f(v:Data[Read,Write])->Data::End{v}","HUE-T016"),
        ("fn f(v:Data[Read,Write])->bool{v is Data::Idle}","HUE-T016"),
        ("fn f(v:Data[Read,Write])->i32{match v{Data::Read(x)=>x}}","HUE-T017"),
        ("fn f(v:Data[Read,Write])->i32{match v{Data::Read(x)=>x,Data::Write{value}=>value,Data::Idle=>0}}","HUE-T017"),
        ("fn f(v:Data[Read,Read])->i32{0}","HUE-T016"),
        ("fn f(v:Data[Read,Missing])->i32{0}","HUE-T016"),
        ("enum Other{Read(i32),End,Write{value:i32},Idle} fn f(v:Other[Read,Write])->Data[Read,Write]{v}","HUE-T004"),
        ("fn f(mut v:Data)->Data[Read,Write]{if v is Data::Read || v is Data::Write{let alias=&mut v;*alias=Data::Idle;let bad:Data[Read,Write]=v;return bad;}Data::Read(0)}","HUE-M099"),
        ("enum Owned{A(@String),B(@String),C} fn f(v:Owned[A,B]){}","HUE-T016"),
        ("fn f(v:&mut Data[Read,Write])->i32{0}","HUE-T016"),
        ("trusted ffi fn forge()->Data[Read,Write] effects:[];","HUE-F002"),
        ("fn f()->Data[Read,Write]{trusted C()->Data[Read,Write] effects:[]{return 0;}}","HUE-F002"),
    ]{
        let c=p.check(&mut s,&format!("{PREFIX}{body}"));
        assert!(c.diagnostics.iter().any(|d|d.code==code),"expected {code}: {body}: {:#?}",c.diagnostics);
    }
}
#[test]
fn changed_subset_members_invalidate_warm_check(){
    let p=Project::new();let mut s=Session::default();
    let good=format!("{PREFIX}type Active=Data[Read,Write]; fn read(v:Active)->i32{{match v{{Data::Read(x)=>x,Data::Write{{value}}=>value}}}}");
    let bad=good.replace("Data[Read,Write]","Data[Read,Idle]");
    assert!(p.check(&mut s,&good).diagnostics.is_empty());
    let rejected=p.check(&mut s,&bad);
    assert!(rejected.diagnostics.iter().any(|d|d.code=="HUE-T017"),"{:#?}",rejected.diagnostics);
    assert!(p.check(&mut s,&good).diagnostics.is_empty());
}

#[test]
fn authored_nested_payload_example_keeps_parent_layout_and_methods(){
    let p=Project::new();let mut s=Session::default();
    let c=p.check(&mut s,include_str!("../examples/enum_subsets/main.hue"));
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(hue::native::emit(&c).is_ok());
    #[cfg(all(target_arch="x86_64", any(target_os="windows",target_os="linux")))]
    assert!(hue::native::emit_cranelift(&c,true,false).is_ok());
}

#[test]
fn unit_subset_and_cross_package_visibility(){
    let p=Project::new();let mut s=Session::default();
    std::fs::create_dir(p.0.join("drawing")).unwrap();
    std::fs::write(p.0.join("hue.toml"),"name=\"app\"\nentry=\"main.hue\"\n[dependencies]\ndrawing=\"drawing\"\n").unwrap();
    std::fs::write(p.0.join("drawing/hue.toml"),"name=\"drawing\"\nentry=\"lib.hue\"\n").unwrap();
    std::fs::write(p.0.join("drawing/lib.hue"),"pub enum Shade { Light, pkg Internal, Dark }").unwrap();
    let good="use dep::drawing::lib::Shade; fn value(s:Shade[Light,Dark])->i32{match s{Shade::Light=>1,Shade::Dark=>2}} fn main()->i32{if value(Shade::Dark)==2{0}else{1}}";
    std::fs::write(p.0.join("main.hue"),good).unwrap();
    let externs=std::collections::BTreeMap::from([("drawing".into(),p.0.join("drawing/lib.hue"))]);
    let c=s.check_with_externs(&p.0.join("main.hue"),Settings::default(),&externs);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    std::fs::write(p.0.join("main.hue"),"use dep::drawing::lib::Shade; fn inaccessible(s:Shade[Light,Internal]){} fn main(){}").unwrap();
    let c=s.check_with_externs(&p.0.join("main.hue"),Settings::default(),&externs);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-T016"&&d.message.contains("Internal")),"{:#?}",c.diagnostics);
}

#[test]
fn same_spelled_enum_and_bound_parameter_keep_distinct_projection_identity(){
    let p=Project::new();let mut s=Session::default();
    let source=r"
        enum Boxed { Item(u32), End }
        trait Read[Item]{fn read(self)->Item;}
        struct Counter{n:u32}
        impl Read[u32] for Counter{fn read(self)->u32{self.n}}
        fn take<Boxed:Read>(v:Boxed)->Boxed[Item]{v.read()}
        fn singleton(v:Boxed[Item])->Boxed::Item{v}
        fn main()->i32{
            let got=take(Counter{n:42});
            let value=singleton(Boxed::Item(42));
            if got==value.0{0}else{1}
        }
    ";
    let c=p.check(&mut s,source);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    let bad=source.replace("fn main()->i32{","fn bad<Boxed:Copy>(v:Boxed)->Boxed[Item]{Boxed::Item(7)} fn main()->i32{let a=bad(u32(3));");
    let c=p.check(&mut s,&bad);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-T016"||d.code=="HUE-R009"),"{:#?}",c.diagnostics);
}
