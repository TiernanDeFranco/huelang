use hue::{Session, Settings};
use std::{fs,sync::atomic::{AtomicUsize,Ordering}};
static NEXT:AtomicUsize=AtomicUsize::new(0);
fn check(source:&str)->hue::Check {
    let directory=std::env::temp_dir().join(format!("hue-method-bound-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&directory).unwrap();
    let path=directory.join("main.hue");
    fs::write(&path,source).unwrap();
    let result=Session::one_shot().check(&path,Settings::default());
    let _=fs::remove_file(&path);let _=fs::remove_dir(&directory);
    result
}
const BASE:&str=r###"trait AsID { fn as_id(self)->u64; }
impl AsID for u64 { fn as_id(self)->u64 {self} }
struct Selector {unused:u8}
trait Classifier {type Output;fn cast<I:AsID>(self,id:I)->Option<Output>;}
impl Classifier for Selector {
 type Output=u64;
 fn cast<I:AsID>(self,id:I)->Option<Output> {Option::Some(id.as_id())}
}
fn main()->i32{
 let s=Selector{unused:0};let r=s.cast(u64(7));
 if r==None{1}else if r.inner()==7{0}else{2}
}
"###;
#[test]
fn direct_method_bound_uses_two_concrete_witnesses() {
    for source in [BASE,r###"trait AsID { fn id(self)->u64; }
impl AsID for u64 { fn id(self)->u64 {self} }
struct NodeID { raw:u64 }
struct Marker { unused:u8 }
struct NodeRef<T> { id:NodeID }
impl AsID for NodeID {fn id(self)->u64{self.raw}}
impl<T> AsID for NodeRef<T> {fn id(self)->u64{self.id.raw}}
struct Selector { unused:u8 }
trait Classifier {
    type Output;
    fn cast<I:AsID>(self,id:I)->Option<Output>;
}
impl Classifier for Selector {
    type Output=u64;
    fn cast<I:AsID>(self,id:I)->Option<Output> {Option::Some(id.id())}
}
fn main()->i32 {
    let s=Selector{unused:0};
    let raw=NodeID{raw:7};
    let typed:NodeRef<Marker>=NodeRef{id:raw};
    let a=s.cast(raw);let r=s.cast(typed);
    if a==None || a.inner()!=7{return 3;}
    if r==None{1}else if r.inner()==7{0}else{2}
}
"###,r###"trait AsID { fn id(self)->u64; }
impl AsID for u64 { fn id(self)->u64 {self} }
struct Selector { unused:u8 }
trait Classifier {
    type Output;
    fn cast<I:AsID>(self,id:I)->Option<Output>;
}
impl Classifier for Selector {
    type Output=u64;
    fn cast<J:AsID>(self,node:J)->Option<Output> {Option::Some(node.id())}
}
fn main()->i32 {
    let s=Selector{unused:0};
    let r=s.cast(u64(7));
    if r==None{1}else if r.inner()==7{0}else{2}
}
"###] {
        let result=check(source);
        assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
        let methods:Vec<_>=result.functions.iter().filter(|f|f.signature.name.contains("::cast::<")).collect();
        assert!(!methods.is_empty());
        for method in methods {
            assert_eq!(method.signature.type_params,0);
            assert!(result.summaries[method.id].independently_verified(),"{:?}",result.summaries[method.id]);
        }
    }
}
#[test]
fn direct_method_bound_rejects_invalid_interfaces_and_inputs() {
    for (name,source) in [
        ("04-no-witness",r###"trait AsID { fn id(self)->u64; }
impl AsID for u64 { fn id(self)->u64 {self} }
struct Selector { unused:u8 }
trait Classifier {
    type Output;
    fn cast<I:AsID>(self,id:I)->Option<Output>;
}
impl Classifier for Selector {
    type Output=u64;
    fn cast<I:AsID>(self,id:I)->Option<Output> {Option::Some(id.id())}
}
fn main()->i32 {
    let s=Selector{unused:0};
    let r=s.cast(true);
    if r==None{1}else if r.inner()==7{0}else{2}
}
"###),
        ("05-wrong-implementation-bound",r###"trait AsID { fn id(self)->u64; }
impl AsID for u64 { fn id(self)->u64 {self} }
trait Other {fn id(self)->u64;}
impl Other for u64 {fn id(self)->u64{self}}
struct Selector { unused:u8 }
trait Classifier {
    type Output;
    fn cast<I:AsID>(self,id:I)->Option<Output>;
}
impl Classifier for Selector {
    type Output=u64;
    fn cast<I:Other>(self,id:I)->Option<Output> {Option::Some(id.id())}
}
fn main()->i32 {
    let s=Selector{unused:0};
    let r=s.cast(u64(7));
    if r==None{1}else if r.inner()==7{0}else{2}
}
"###),
        ("06-missing-generic-in-implementation",r###"trait AsID { fn id(self)->u64; }
impl AsID for u64 { fn id(self)->u64 {self} }
struct Selector { unused:u8 }
trait Classifier {
    type Output;
    fn cast<I:AsID>(self,id:I)->Option<Output>;
}
impl Classifier for Selector {
    type Output=u64;
    fn cast(self,id:u64)->Option<Output> {Option::Some(id.id())}
}
fn main()->i32 {
    let s=Selector{unused:0};
    let r=s.cast(u64(7));
    if r==None{1}else if r.inner()==7{0}else{2}
}
"###),
        ("07-mismatched-associated-output",r###"trait AsID { fn id(self)->u64; }
impl AsID for u64 { fn id(self)->u64 {self} }
struct Selector { unused:u8 }
trait Classifier {
    type Output;
    fn cast<I:AsID>(self,id:I)->Option<Output>;
}
impl Classifier for Selector {
    type Output=u64;
    fn cast<I:AsID>(self,id:I)->Option<bool> {Option::Some(true)}
}
fn main()->i32 {
    let s=Selector{unused:0};
    let r=s.cast(u64(7));
    if r==None{1}else if r.inner()==7{0}else{2}
}
"###),
        ("08-allocating-implementation",r###"trait AsID { fn id(self)->u64; }
impl AsID for u64 { fn id(self)->u64 {self} }
struct Selector { unused:u8 }
trait Classifier {
    type Output;
    fn cast<I:AsID>(self,id:I)->Option<Output>;
}
impl Classifier for Selector {
    type Output=u64;
    @fn cast<I:AsID>(self,id:I)->Option<Output> {Option::Some(id.id())}
}
fn main()->i32 {
    let s=Selector{unused:0};
    let r=s.cast(u64(7));
    if r==None{1}else if r.inner()==7{0}else{2}
}
"###),
        ("09-reference-input-outside-first-slice",r###"trait AsID { fn id(self)->u64; }
impl AsID for u64 { fn id(self)->u64 {self} }
struct Selector { unused:u8 }
trait Classifier {
    type Output;
    fn cast<I:AsID>(self,id:&I)->Option<Output>;
}
impl Classifier for Selector {
    type Output=u64;
    fn cast<I:AsID>(self,id:&I)->Option<Output> {Option::Some((*id).id())}
}
fn main()->i32 {
    let s=Selector{unused:0};
    let r=s.cast(&u64(7));
    if r==None{1}else if r.inner()==7{0}else{2}
}
"###),
        ("10-multi-bound-still-rejected",r###"trait AsID { fn id(self)->u64; }
impl AsID for u64 { fn id(self)->u64 {self} }
struct Selector { unused:u8 }
trait Classifier {
    type Output;
    fn cast<I:AsID>(self,id:I)->Option<Output>;
}
impl Classifier for Selector {
    type Output=u64;
    fn cast<I:AsID>(self,id:I)->Option<Output> {Option::Some(id.id())}
}
fn dual<A:AsID,B:AsID>(a:A,b:B)->u64{a.id()}
fn main()->i32 {
    let s=Selector{unused:0};
    let r=s.cast(u64(7));
    if r==None{1}else if r.inner()==7{0}else{2}
}
"###),
        ("11-dynamic-trait-not-object-safe",r###"trait AsID { fn id(self)->u64; }
impl AsID for u64 { fn id(self)->u64 {self} }
struct Selector { unused:u8 }
trait Classifier {
    type Output;
    fn cast<I:AsID>(self,id:I)->Option<Output>;
}
impl Classifier for Selector {
    type Output=u64;
    fn cast<I:AsID>(self,id:I)->Option<Output> {Option::Some(id.id())}
}
fn main()->i32 {
    let s=Selector{unused:0};
    let erased:&Classifier=&s;
    let r=erased.cast(u64(7));
    if r==None{1}else if r.inner()==7{0}else{2}
}
"###),
        ("12-unproved-inner-implementation",r###"trait AsID { fn id(self)->u64; }
impl AsID for u64 { fn id(self)->u64 {self+1} }
struct Selector { unused:u8 }
trait Classifier {
    type Output;
    fn cast<I:AsID>(self,id:I)->Option<Output>;
}
impl Classifier for Selector {
    type Output=u64;
    fn cast<I:AsID>(self,id:I)->Option<Output> {Option::Some(id.id())}
}
fn main()->i32 {
    let s=Selector{unused:0};
    let r=s.cast(u64(7));
    if r==None{1}else if r.inner()==7{0}else{2}
}
"###),
    ]{
        let result=check(source);
        assert!(!result.diagnostics.is_empty(),"accepted invalid method bound {name}");
        assert!(result.diagnostics.iter().any(|d|matches!(d.code.as_str(),"HUE-R009"|"HUE-R010"|"HUE-R012"|"HUE-P001"|"HUE-T015"|"HUE-T002"|"HUE-T047"|"HUE-M001"|"HUE-M012")),
            "{name}: {:#?}",result.diagnostics);
    }
    let alias=BASE.replace("Option::Some(id.as_id())","let value=id;Option::Some(value.as_id())");
    assert_ne!(alias,BASE);
    let result=check(&alias);
    assert!(result.diagnostics.iter().any(|d|d.code=="HUE-R009" && d.message.contains("generic provenance")),"{:#?}",result.diagnostics);
}
#[test]
fn method_bound_warm_inner_edit_is_not_stale() {
    let directory=std::env::temp_dir().join(format!("hue-method-bound-edit-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&directory).unwrap();
    let path=directory.join("main.hue");
    fs::write(&path,BASE).unwrap();
    let mut session=Session::default();
    let good=session.check(&path,Settings::default());
    assert!(good.diagnostics.is_empty(),"{:#?}",good.diagnostics);
    let bad=BASE.replace("fn as_id(self)->u64 {self}","fn as_id(self)->u64 {self+1}");
    assert_ne!(bad,BASE);
    fs::write(&path,&bad).unwrap();
    let warm=session.check(&path,Settings::default());
    let cold=Session::one_shot().check(&path,Settings::default());
    assert!(!warm.diagnostics.is_empty());
    assert_eq!(warm.diagnostics,cold.diagnostics);
    fs::write(&path,BASE).unwrap();
    assert!(session.check(&path,Settings::default()).diagnostics.is_empty());
    let _=fs::remove_file(&path);let _=fs::remove_dir(&directory);
}

#[test]
fn method_bound_same_nominal_self_keeps_ordinary_method_identity() {
    let source=r#"
struct Selector{unused:u8}
impl Selector { fn id(self)->u64 ens:[result==3] {3} }
trait AsID { fn id(self)->u64 ens:[result==7]; }
impl AsID for Selector {fn id(self)->u64 {7}}
trait Classifier {type Output;fn cast<I:AsID>(self,input:I)->Output;}
impl Classifier for Selector {
    type Output=u64;
    fn cast<I:AsID>(self,input:I)->Output {
        let a=self.id();
        let b=input.id();
        #[assert(a==3 && b==7)];
        b
    }
}
fn main()->i32 {let s=Selector{unused:0};if s.cast(s)==7{0}else{1}}
"#;
    let result=check(source);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    let selected=result.functions.iter().find(|f|f.signature.name.contains("::cast::<")).expect("specialized method");
    assert_eq!(selected.callees.len(),2);
    assert!(result.summaries[selected.id].independently_verified());

    let invalid=BASE.replace("fn cast<I:AsID>(self,id:I)->Option<Output>;",
        "fn cast<I:AsID>(self,id:I)->Option<Output> req:[id==id];");
    assert_ne!(invalid,BASE);
    let rejected=check(&invalid);
    assert!(rejected.diagnostics.iter().any(|d|d.code=="HUE-R009" && d.message.contains("input-value contracts")),
        "{:#?}",rejected.diagnostics);
}

#[test]
fn method_bound_scoped_input_selection_replays_after_edit() {
    use std::{collections::BTreeMap,path::PathBuf};
    let dir=std::env::temp_dir().join(format!("hue-method-witness-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&dir).unwrap();
    let mut externs=BTreeMap::<String,PathBuf>::new();
    let packages=[
        ("protocol",r#"pub trait AsID {pub fn id(self)->u64;}
            pub trait Classifier {type Output;pub fn cast<I:AsID>(self,input:I)->Output;}"#),
        ("model","pub struct ID{pub raw:u64} pub struct Selector{pub unused:u8}"),
        ("outer",r#"use protocol::lib::{AsID,Classifier}; use model::lib::Selector;
            impl Classifier for Selector {type Output=u64;fn cast<I:AsID>(self,input:I)->Output {input.id()}}"#),
        ("adapter_a",r#"use protocol::lib::AsID; use model::lib::ID;
            pub impl AsID for ID {fn id(self)->u64{7}}"#),
        ("adapter_b",r#"use protocol::lib::AsID; use model::lib::ID;
            pub impl AsID for ID {fn id(self)->u64{8}}"#),
    ];
    for (name,source) in packages {
        let path=dir.join("externs").join(name).join("lib.hue");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path,source).unwrap();
        externs.insert(name.into(),path);
    }
    let path=dir.join("app/main.hue");fs::create_dir_all(path.parent().unwrap()).unwrap();
    let source=r#"use outer::lib as O;use adapter_a::lib as A;use adapter_b::lib as B;
        use model::lib::{ID,Selector};use impl A::AsID for ID;
        fn main()->i32{let s=Selector{unused:0};let r=s.cast(ID{raw:7});if r==7{0}else{1}}"#;
    let chosen=|c:&hue::Check,adapter:&str|{
        assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
        let main=c.functions.iter().find(|f|f.signature.name=="main").expect("main");
        assert!(main.callees.iter().map(|&id|&c.functions[id].signature.name)
            .any(|name|name.contains("::cast::<") && name.contains(adapter)), "{:#?}",main.callees);
    };
    fs::write(&path,source).unwrap();
    let mut session=Session::default();
    chosen(&session.check_with_externs(&path,Settings::default(),&externs),"adapter_a");
    let changed=source.replace("use impl A::AsID for ID","use impl B::AsID for ID");
    fs::write(&path,&changed).unwrap();
    let warm=session.check_with_externs(&path,Settings::default(),&externs);
    let cold=Session::one_shot().check_with_externs(&path,Settings::default(),&externs);
    chosen(&warm,"adapter_b");chosen(&cold,"adapter_b");
    assert_eq!(warm.diagnostics,cold.diagnostics);
    let ambiguous=source.replace("use impl A::AsID for ID;","");
    fs::write(&path,&ambiguous).unwrap();
    let warm=session.check_with_externs(&path,Settings::default(),&externs);
    let cold=Session::one_shot().check_with_externs(&path,Settings::default(),&externs);
    assert_eq!(warm.diagnostics,cold.diagnostics);
    assert!(warm.diagnostics.iter().any(|d|d.message.contains("matches more than one implementation")),
        "{:#?}",warm.diagnostics);
    fs::write(&path,source).unwrap();
    chosen(&session.check_with_externs(&path,Settings::default(),&externs),"adapter_a");
    let _=fs::remove_dir_all(&dir);
}

#[test]
fn method_bound_two_independent_scoped_choices() {
    use std::{collections::BTreeMap,path::PathBuf};
    let dir=std::env::temp_dir().join(format!("hue-method-two-witness-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&dir).unwrap();
    let mut externs=BTreeMap::<String,PathBuf>::new();
    for (name,source) in [
        ("protocol",r#"pub trait AsID {pub fn id(self)->u64;}
            pub trait Classifier {pub fn cast<I:AsID>(self,input:I)->u64;}"#),
        ("model","pub struct ID{pub raw:u64} pub struct Selector{pub unused:u8}"),
        ("outer_a",r#"use protocol::lib::{AsID,Classifier}; use model::lib::Selector;
            pub impl Classifier for Selector {fn cast<I:AsID>(self,input:I)->u64 {input.id()}}"#),
        ("outer_b",r#"use protocol::lib::{AsID,Classifier}; use model::lib::Selector;
            pub impl Classifier for Selector {fn cast<I:AsID>(self,input:I)->u64 {input.id()}}"#),
        ("adapter_a",r#"use protocol::lib::AsID; use model::lib::ID;
            pub impl AsID for ID {fn id(self)->u64{7}}"#),
        ("adapter_b",r#"use protocol::lib::AsID; use model::lib::ID;
            pub impl AsID for ID {fn id(self)->u64{8}}"#),
    ] {
        let path=dir.join("externs").join(name).join("lib.hue");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path,source).unwrap();
        externs.insert(name.into(),path);
    }
    let path=dir.join("app/main.hue");fs::create_dir_all(path.parent().unwrap()).unwrap();
    let source=r#"use outer_a::lib as OA;use outer_b::lib as OB;
        use adapter_a::lib as A;use adapter_b::lib as B;use model::lib::{ID,Selector};
        use impl OA::Classifier for Selector;use impl A::AsID for ID;
        fn main()->i32{let s=Selector{unused:0};let r=s.cast(ID{raw:7});if r==7{0}else{1}}"#;
    let chosen=|c:&hue::Check,outer:&str,inner:&str|{
        assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
        let main=c.functions.iter().find(|f|f.signature.name=="main").expect("main");
        assert!(main.callees.iter().map(|&id|&c.functions[id].signature.name)
            .any(|name|name.contains("::cast::<") && name.contains(outer) && name.contains(inner)),
            "{:#?}",main.callees);
    };
    let mut session=Session::default();
    for (source,outer,inner) in [
        (source.to_owned(),"outer_a","adapter_a"),
        (source.replace("use impl A::AsID","use impl B::AsID"),"outer_a","adapter_b"),
        (source.replace("use impl OA::Classifier","use impl OB::Classifier").replace("use impl A::AsID","use impl B::AsID"),"outer_b","adapter_b"),
    ] {
        fs::write(&path,&source).unwrap();
        let warm=session.check_with_externs(&path,Settings::default(),&externs);
        let cold=Session::one_shot().check_with_externs(&path,Settings::default(),&externs);
        chosen(&warm,outer,inner);chosen(&cold,outer,inner);
        assert_eq!(warm.diagnostics,cold.diagnostics);
    }
    for ambiguous in [
        source.replace("use impl OA::Classifier for Selector;",""),
        source.replace("use impl A::AsID for ID;",""),
    ] {
        fs::write(&path,&ambiguous).unwrap();
        let warm=session.check_with_externs(&path,Settings::default(),&externs);
        let cold=Session::one_shot().check_with_externs(&path,Settings::default(),&externs);
        assert_eq!(warm.diagnostics,cold.diagnostics);
        assert!(warm.diagnostics.iter().any(|d|d.message.contains("matches more than one implementation")),
            "{:#?}",warm.diagnostics);
    }
    fs::write(&path,source).unwrap();
    chosen(&session.check_with_externs(&path,Settings::default(),&externs),"outer_a","adapter_a");
    let _=fs::remove_dir_all(&dir);
}
