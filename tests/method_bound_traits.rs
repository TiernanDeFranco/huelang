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
        ("10-three-bounds-still-rejected",r###"trait AsID { fn id(self)->u64; }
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
fn dual<A:AsID,B:AsID,C:AsID>(a:A,b:B,c:C)->u64{a.id()}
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

const THREE_ARGS:&str=r###"struct ID{raw:u64}
struct Ref<T>{id:ID}
struct Marker{unused:u8}
struct World{token:u64}
struct Selector{unused:u8}
trait AsID{fn as_id(self)->ID;}
impl AsID for ID{fn as_id(self)->ID{self}}
impl<T> AsID for Ref<T>{fn as_id(self)->ID{self.id}}
trait Classifier{type Output;fn cast<I:AsID>(self,world:World,input:I)->Option<Output>;}
impl Classifier for Selector{type Output=ID;fn cast<I:AsID>(self,world:World,input:I)->Option<Output>{
 let raw=input.as_id();if world.token==1{Option::Some(raw)}else{None}
}}
fn main()->i32{let s=Selector{unused:0};let w=World{token:1};let raw=ID{raw:7};let typed:Ref<Marker>=Ref{id:raw};
 let a=s.cast(w,raw);let b=s.cast(w,typed);
 if a==None||b==None{return 1;}let x=a.inner();let y=b.inner();if x.raw==7&&y.raw==7{0}else{2}}
"###;
const INHERENT:&str=r###"struct ID{raw:u64}
struct Ref<T>{id:ID}
struct Marker{unused:u8}
struct World{token:u64}
struct Node{token:u64,id:ID}
trait AsID{fn as_id(self)->ID;}
impl AsID for ID{fn as_id(self)->ID{self}}
impl<T> AsID for Ref<T>{fn as_id(self)->ID{self.id}}
impl ID{fn same<I:AsID>(self,other:I)->bool{let raw=other.as_id();self.raw==raw.raw}}
impl World{fn resolve<I:AsID>(self,id:I)->Option<Node>{let raw=id.as_id();if self.token==1&&raw.raw==7{Option::Some(Node{token:self.token,id:raw})}else{None}}}
fn main()->i32{let raw=ID{raw:7};let typed:Ref<Marker>=Ref{id:raw};let world=World{token:1};let stale=World{token:2};
 if !raw.same(typed)||!raw.same(raw)||world.resolve(raw)==None||world.resolve(typed)==None||stale.resolve(typed)!=None{return 1;}0}
"###;
#[test]
fn method_bound_arbitrary_input_position_and_concrete_world() {
    let reordered=THREE_ARGS.replace("self,world:World,input:I","self,input:I,world:World")
        .replace("s.cast(w,raw)","s.cast(raw,w)").replace("s.cast(w,typed)","s.cast(typed,w)");
    for source in [THREE_ARGS,&reordered] {
        let result=check(source);
        assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
        let methods=result.functions.iter().filter(|f|f.signature.name.contains("::cast::<")).collect::<Vec<_>>();
        assert_eq!(methods.len(),2);
        assert!(methods.iter().all(|f|f.signature.type_params==0 && f.signature.params.len()==3 && result.summaries[f.id].independently_verified()));
    }
    for invalid in [THREE_ARGS.replace("s.cast(w,raw)","s.cast(true,raw)"),
                    THREE_ARGS.replace("s.cast(w,raw)","s.cast(w,true)"),
                    THREE_ARGS.replace("self,world:World,input:I","self,world:I,input:I")] {
        assert!(!check(&invalid).diagnostics.is_empty());
    }
}
#[test]
fn concrete_inherent_method_bound_preserves_raw_and_typed_id_semantics() {
    let result=check(INHERENT);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    for name in ["::same::<","::resolve::<"] {
        let methods=result.functions.iter().filter(|f|f.signature.name.contains(name)).collect::<Vec<_>>();
        assert_eq!(methods.len(),2,"{name}");
        assert!(methods.iter().all(|f|f.signature.type_params==0 && result.summaries[f.id].independently_verified()));
    }
    for invalid in [INHERENT.replace("world.resolve(raw)","world.resolve(true)"),
                    INHERENT.replace("world.resolve(raw)","(&world).resolve(raw)"),
                    INHERENT.replace("self,other:I","&self,other:I"),
                    INHERENT.replace("let raw=other.as_id();","let alias=other;let raw=alias.as_id();"),
                    INHERENT.replace("impl ID{fn same<I:AsID>","impl ID{fn same(self,other:ID)->bool{true} fn same<I:AsID>")] {
        assert!(!check(&invalid).diagnostics.is_empty());
    }
}
#[test]
fn inherent_method_bound_warm_input_edit_and_recovery() {
    let directory=std::env::temp_dir().join(format!("hue-inherent-method-bound-edit-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&directory).unwrap();let path=directory.join("main.hue");
    let mut session=Session::default();
    fs::write(&path,INHERENT).unwrap();assert!(session.check(&path,Settings::default()).diagnostics.is_empty());
    let bad=INHERENT.replace("fn as_id(self)->ID{self}","fn as_id(self)->ID{ID{raw:self.raw+1}}");
    assert_ne!(bad,INHERENT);fs::write(&path,&bad).unwrap();
    let warm=session.check(&path,Settings::default());let cold=Session::one_shot().check(&path,Settings::default());
    assert!(!warm.diagnostics.is_empty());assert_eq!(warm.diagnostics,cold.diagnostics);
    fs::write(&path,INHERENT).unwrap();assert!(session.check(&path,Settings::default()).diagnostics.is_empty());
    let _=fs::remove_file(&path);let _=fs::remove_dir(&directory);
}

#[test]
fn concrete_inherent_scope_and_inner_witness_are_independent() {
    use std::{collections::BTreeMap,path::PathBuf};
    let dir=std::env::temp_dir().join(format!("hue-inherent-method-witness-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&dir).unwrap();let mut externs=BTreeMap::<String,PathBuf>::new();
    for (name,source) in [
        ("protocol","pub trait AsID {pub fn id(self)->u64;}"),
        ("model",r#"use protocol::lib::AsID;pub struct ID{pub raw:u64} pub struct Selector{pub unused:u8}
            impl Selector {pub fn cast<I:AsID>(self,input:I)->u64{input.id()} fn hidden<I:AsID>(self,input:I)->u64{input.id()}}"#),
        ("adapter_a",r#"use protocol::lib::AsID;use model::lib::ID;pub impl AsID for ID{fn id(self)->u64{7}}"#),
        ("adapter_b",r#"use protocol::lib::AsID;use model::lib::ID;pub impl AsID for ID{fn id(self)->u64{8}}"#),
    ] {
        let path=dir.join("externs").join(name).join("lib.hue");fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path,source).unwrap();externs.insert(name.into(),path);
    }
    let path=dir.join("app/main.hue");fs::create_dir_all(path.parent().unwrap()).unwrap();
    let source=r#"use adapter_a::lib as A;use adapter_b::lib as B;use model::lib::{ID,Selector};
        use impl A::AsID for ID; fn main()->i32{let s=Selector{unused:0};let r=s.cast(ID{raw:7});if r==7{0}else{1}}"#;
    let chosen=|c:&hue::Check,adapter:&str|{
        assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
        let main=c.functions.iter().find(|f|f.signature.name=="main").expect("main");
        assert!(main.callees.iter().map(|&id|&c.functions[id].signature.name).any(|n|n.contains("::cast::<")&&n.contains(adapter)));
    };
    let mut session=Session::default();
    for (source,adapter) in [(source.to_owned(),"adapter_a"),(source.replace("use impl A::AsID","use impl B::AsID"),"adapter_b")] {
        fs::write(&path,&source).unwrap();let warm=session.check_with_externs(&path,Settings::default(),&externs);
        let cold=Session::one_shot().check_with_externs(&path,Settings::default(),&externs);
        chosen(&warm,adapter);chosen(&cold,adapter);assert_eq!(warm.diagnostics,cold.diagnostics);
    }
    for bad in [source.replace("use impl A::AsID for ID;",""),source.replace("s.cast(","s.hidden(")] {
        fs::write(&path,&bad).unwrap();let warm=session.check_with_externs(&path,Settings::default(),&externs);
        let cold=Session::one_shot().check_with_externs(&path,Settings::default(),&externs);
        assert!(!warm.diagnostics.is_empty());assert_eq!(warm.diagnostics,cold.diagnostics);
    }
    fs::write(&path,source).unwrap();chosen(&session.check_with_externs(&path,Settings::default(),&externs),"adapter_a");
    let _=fs::remove_dir_all(&dir);
}

const PAIR_VIEW:&str=r###"struct ID{raw:u64}
struct Ref<T>{id:ID}
struct Marker{unused:u8}
struct World{token:u64}
struct Node{token:u64,id:ID}
struct View{unused:u8}
trait AsID{fn as_id(self)->ID;}
impl AsID for ID{fn as_id(self)->ID{self}}
impl<T> AsID for Ref<T>{fn as_id(self)->ID{self.id}}
impl World{fn resolve<I:AsID>(self,id:I)->Option<Node>{let raw=id.as_id();if self.token==1&&raw.raw==7{Option::Some(Node{token:self.token,id:raw})}else{None}}}
trait Reader{type Output;fn read(self,world:World,node:Node)->Option<Output>;}
impl Reader for View{type Output=u64;fn read(self,world:World,node:Node)->Option<Output>{if world.token==node.token{Option::Some(node.id.raw)}else{None}}}
fn read_node_view<R:Reader,I:AsID>(reader:R,world:World,id:I)->Option<R::Output>{let node=world.resolve(id);if node==None{return None;}reader.read(world,node.inner())}
fn main()->i32{let raw=ID{raw:7};let typed:Ref<Marker>=Ref{id:raw};let world=World{token:1};let stale=World{token:2};let v=View{unused:0};
 let a=read_node_view(v,world,raw);let b=read_node_view(v,world,typed);let c=read_node_view(v,stale,typed);
 if a==None||b==None||c!=None{return 1;}if a.inner()==7&&b.inner()==7{0}else{2}}
"###;
const PAIR_SAME:&str=r###"struct Token{raw:u64}
trait Read{type Output;fn get(self)->Output;}
trait ID{fn get(self)->u64;}
impl Read for Token{type Output=u64;fn get(self)->Output{7}}
impl ID for Token{fn get(self)->u64{8}}
fn pair<R:Read,I:ID>(reader:R,id:I)->Option<R::Output>{let value=reader.get();if id.get()==8{Option::Some(value)}else{None}}
fn main()->i32{let x=Token{raw:0};let result=pair(x,x);if result==None{1}else if result.inner()==7{0}else{2}}
"###;
#[test]
fn two_bound_actual_reader_world_id_with_associated_result() {
    let result=check(PAIR_VIEW);assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    let instances=result.functions.iter().filter(|f|f.signature.name.contains("::read_node_view::<")).collect::<Vec<_>>();
    assert_eq!(instances.len(),2);
    for f in instances {
        assert_eq!(f.signature.type_params,0);assert!(result.summaries[f.id].independently_verified());
        assert!(f.callees.iter().any(|&id|result.functions[id].signature.name.contains("::resolve::<")));
        assert!(f.callees.iter().any(|&id|result.functions[id].signature.name.ends_with("::read")));
    }
}
#[test]
fn two_bound_arguments_do_not_merge_when_same_concrete_nominal_type(){
    let result=check(PAIR_SAME);assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    let instance=result.functions.iter().find(|f|f.signature.name.contains("::pair::<")).unwrap();
    assert_eq!(instance.signature.type_params,0);assert!(result.summaries[instance.id].independently_verified());
    let calls=instance.callees.iter().map(|&id|&result.functions[id].signature.name).collect::<Vec<_>>();
    assert!(calls.iter().any(|n|n.contains("Read")&&n.ends_with("::get")));assert!(calls.iter().any(|n|n.contains("ID")&&n.ends_with("::get")));
}
#[test]
fn two_bound_no_ordinary_alias_mixed_or_pointer_authority(){
    for source in [
        PAIR_VIEW.replace("world.resolve(id)","world.resolve(reader)"),
        PAIR_VIEW.replace("world.resolve(id)","world.nope(id)"),
        PAIR_VIEW.replace("let node=world.resolve(id)","let other=id;let node=world.resolve(other)"),
        PAIR_VIEW.replace("reader:R,world:World,id:I","reader:&R,world:World,id:I"),
        PAIR_VIEW.replace("read_node_view(v,world,raw)","read_node_view(v,world,true)"),
        PAIR_VIEW.replace("fn read_node_view<R:Reader,I:AsID>","fn read_node_view<R:Reader,I:AsID,X:AsID>"),
        PAIR_VIEW.replace("world.resolve(id)","world.resolve_raw(id)").replace("impl World{","impl World{fn resolve_raw(self,id:ID)->Option<Node>{None} "),
        PAIR_VIEW.replace("impl World{fn resolve<I:AsID>","trait Other{fn as_id(self)->ID;} impl Other for ID{fn as_id(self)->ID{self}} impl<T> Other for Ref<T>{fn as_id(self)->ID{self.id}} impl World{fn resolve<I:Other>"),
    ]{
        let result=check(&source);assert!(!result.diagnostics.is_empty(),"accepted invalid pair: {source}");
    }
}

#[test]
fn two_bound_forwarded_scope_is_callers_exact_second_witness(){
    use std::{collections::BTreeMap,path::PathBuf};
    let dir=std::env::temp_dir().join(format!("hue-pair-forward-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&dir).unwrap();let mut externs=BTreeMap::<String,PathBuf>::new();
    for (name,source) in [
        ("protocol",r#"pub trait AsID{pub fn id(self)->u64;}"#),
        ("model",r#"use protocol::lib::AsID;pub struct ID{pub raw:u64} pub struct World{pub token:u64}
          pub struct View{pub unused:u8} pub trait Reader{type Output;pub fn read(self,raw:u64)->Output;}
          impl Reader for View{type Output=u64;fn read(self,raw:u64)->Output{raw}}
          impl World{pub fn resolve<I:AsID>(self,id:I)->u64{id.id()}}"#),
        ("adapter_a",r#"use protocol::lib::AsID;use model::lib::ID;pub impl AsID for ID{fn id(self)->u64{7}}"#),
        ("adapter_b",r#"use protocol::lib::AsID;use model::lib::ID;pub impl AsID for ID{fn id(self)->u64{8}}"#),
        ("api",r#"use protocol::lib::AsID;use model::lib::{Reader,World,ID};use adapter_a::lib as A;use impl A::AsID for ID;
           pub fn view<R:Reader,I:AsID>(reader:R,world:World,input:I)->R::Output{reader.read(world.resolve(input))}"#),
    ]{
        let path=dir.join("externs").join(name).join("lib.hue");fs::create_dir_all(path.parent().unwrap()).unwrap();fs::write(&path,source).unwrap();externs.insert(name.into(),path);
    }
    let path=dir.join("app/main.hue");fs::create_dir_all(path.parent().unwrap()).unwrap();
    let source=r#"use api::lib::view;use model::lib::{ID,World,View};use adapter_a::lib as A;use adapter_b::lib as B;
      use impl A::AsID for ID;fn main()->i32{let result=view(View{unused:0},World{token:1},ID{raw:0});if result==7{0}else{1}}"#;
    let chosen=|c:&hue::Check,adapter:&str|{
        assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
        let main=c.functions.iter().find(|f|f.signature.name=="main").unwrap();
        let pair=main.callees.iter().map(|&id|&c.functions[id]).find(|f|f.signature.name.contains("::view::<")).unwrap();
        assert!(pair.signature.name.contains(adapter));
        let forwarded=pair.callees.iter().map(|&id|&c.functions[id]).find(|f|f.signature.name.contains("::resolve::<")).unwrap();
        assert!(forwarded.signature.name.contains(adapter),"{:#?}",forwarded.signature.name);
        assert!(c.summaries[pair.id].independently_verified()&&c.summaries[forwarded.id].independently_verified());
    };
    let mut session=Session::default();
    for (source,adapter) in [(source.to_owned(),"adapter_a"),(source.replace("use impl A::AsID","use impl B::AsID"),"adapter_b")]{
        fs::write(&path,&source).unwrap();let warm=session.check_with_externs(&path,Settings::default(),&externs);let cold=Session::one_shot().check_with_externs(&path,Settings::default(),&externs);
        chosen(&warm,adapter);chosen(&cold,adapter);assert_eq!(warm.diagnostics,cold.diagnostics);
    }
    let bad=source.replace("use impl A::AsID for ID;","");fs::write(&path,&bad).unwrap();let warm=session.check_with_externs(&path,Settings::default(),&externs);let cold=Session::one_shot().check_with_externs(&path,Settings::default(),&externs);
    assert!(!warm.diagnostics.is_empty());assert_eq!(warm.diagnostics,cold.diagnostics);
    fs::write(&path,source).unwrap();chosen(&session.check_with_externs(&path,Settings::default(),&externs),"adapter_a");let _=fs::remove_dir_all(&dir);
}

#[test]
fn method_bound_independent_explicit_generic_after_projection() {
    let source=THREE_ARGS.replace("fn main()->i32", "fn concrete_return<T:Copy>(value:ID)->ID{value}\nfn main()->i32")
        .replace("Option::Some(raw)","Option::Some(concrete_return::<Marker>(raw))");
    let result=check(&source);assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    let inline=source.replace("let raw=input.as_id();", "").replace("concrete_return::<Marker>(raw)","concrete_return::<Marker>(input.as_id())");
    assert_ne!(inline,source);let result=check(&inline);assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    for concrete in [source.replace("concrete_return::<Marker>","concrete_return::<u64>"),source.replace("concrete_return::<Marker>","concrete_return::<Ref<Marker>>")] {
        let result=check(&concrete);assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    }
    for bad in [source.replace("concrete_return::<Marker>","concrete_return::<I>"),
                source.replace("concrete_return::<Marker>","concrete_return::<Ref<I>>"),
                source.replace("concrete_return::<Marker>(raw)","concrete_return::<Marker>(input)"),
                source.replace("concrete_return::<Marker>","I::<Marker>"),
                source.replace("fn concrete_return<T:Copy>","fn concrete_return<;N>").replace("concrete_return::<Marker>","concrete_return::<N+1>"),
                source.replace("fn concrete_return<T:Copy>","fn concrete_return<T:Copy;N>").replace("concrete_return::<Marker>","concrete_return::<Marker;7>")] {
        let result=check(&bad);assert!(result.diagnostics.iter().any(|d|d.code=="HUE-R009"),"{:#?}",result.diagnostics);
    }
}

#[test]
fn paired_primary_witness_does_not_implicitly_forward_to_unrelated_concrete_calls(){
    use std::{collections::BTreeMap,path::PathBuf};
    let dir=std::env::temp_dir().join(format!("hue-pair-no-implicit-forward-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&dir).unwrap();let mut externs=BTreeMap::<String,PathBuf>::new();
    let api=r#"use protocol::lib::{Read,ID};use model::lib::Token;use adapter_a::lib as A;use impl A::Read for Token;
          fn helper<T:Read>(value:T)->u64{value.read()}
          pub fn pair<R:Read,I:ID>(reader:R,id:I)->u64{let x=reader.read();let y=id.id();if x==8&&y==1{helper(Token{raw:0})}else{0}}"#;
    for (name,source) in [
        ("protocol",r#"pub trait Read{pub fn read(self)->u64;} pub trait ID{pub fn id(self)->u64;}"#),
        ("model",r#"use protocol::lib::ID;pub struct Token{pub raw:u64} impl ID for Token{fn id(self)->u64{1}}"#),
        ("adapter_a",r#"use protocol::lib::Read;use model::lib::Token;pub impl Read for Token{fn read(self)->u64{7}}"#),
        ("adapter_b",r#"use protocol::lib::Read;use model::lib::Token;pub impl Read for Token{fn read(self)->u64{8}}"#),
        ("api",api),
    ]{
        let path=dir.join("externs").join(name).join("lib.hue");fs::create_dir_all(path.parent().unwrap()).unwrap();fs::write(&path,source).unwrap();externs.insert(name.into(),path);
    }
    let path=dir.join("app/main.hue");fs::create_dir_all(path.parent().unwrap()).unwrap();
    let source=r#"use api::lib::pair;use model::lib::Token;use adapter_a::lib as A;use adapter_b::lib as B;
      use impl A::Read for Token;fn main()->i32{let result=pair(Token{raw:0},Token{raw:0});if result==0{0}else{1}}"#;
    let choose=|c:&hue::Check,adapter:&str|{
        assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
        let main=c.functions.iter().find(|f|f.signature.name=="main").unwrap();
        let pair=main.callees.iter().map(|&id|&c.functions[id]).find(|f|f.signature.name.contains("::pair::<")).unwrap();
        assert!(pair.signature.name.contains(adapter));
        let helper=pair.callees.iter().map(|&id|&c.functions[id]).find(|f|f.signature.name.contains("helper::<")).unwrap();
        // Same Token nominal type, but helper is an ordinary concrete call in
        // api's lexical scope, never a transfer of pair's primary R witness.
        assert!(helper.signature.name.contains("adapter_a"),"{}",helper.signature.name);
    };
    let mut session=Session::default();
    let changed=source.replace("use impl A::Read","use impl B::Read");
    for (text,adapter) in [(source,"adapter_a"),(changed.as_str(),"adapter_b")]{fs::write(&path,text).unwrap();
        let warm=session.check_with_externs(&path,Settings::default(),&externs);let cold=Session::one_shot().check_with_externs(&path,Settings::default(),&externs);choose(&warm,adapter);choose(&cold,adapter);}
    // A caller-visible B is not a substitute for a missing lexical ordinary witness.
    let api_path=externs.get("api").unwrap();let bad=api.replace("use adapter_a::lib as A;use impl A::Read for Token;","");fs::write(api_path,&bad).unwrap();
    let warm=session.check_with_externs(&path,Settings::default(),&externs);let cold=Session::one_shot().check_with_externs(&path,Settings::default(),&externs);
    assert!(!warm.diagnostics.is_empty());assert_eq!(warm.diagnostics,cold.diagnostics);
    fs::write(api_path,api).unwrap();choose(&session.check_with_externs(&path,Settings::default(),&externs),"adapter_b");let _=fs::remove_dir_all(&dir);
}

#[test]
fn two_bound_ordinary_iteration_is_lexical_not_a_generic_receiver_projection(){
    let positive=format!("use std::iter::range;\n{}",PAIR_SAME.replace("let value=reader.get();","for n in range(0,1) {} let value=reader.get();"));
    let result=check(&positive);assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    let negative=positive.replace("range(0,1)","reader");let result=check(&negative);
    assert!(result.diagnostics.iter().any(|d|d.code=="HUE-R009"),"{:#?}",result.diagnostics);
}

const DEMAND_METHOD:&str=r###"struct ID{raw:u64}
struct Ref<T>{id:ID}
struct Marker{unused:u8}
struct Other{unused:u8}
struct Factory{unused:u8}
trait AsID{fn as_id(self)->ID;}
impl<T> AsID for Ref<T>{fn as_id(self)->ID{self.id}}
impl Factory{fn find(self)->Ref<Marker>{Ref{id:ID{raw:7}}}}
impl ID{fn same<I:AsID>(self,other:I)->bool{let raw=other.as_id();self.raw==raw.raw}}
fn main()->i32{let raw=ID{raw:7};let inferred=Factory{unused:0}.find();if raw.same(inferred){0}else{1}}
"###;
const DEMAND_PAIR:&str=r###"struct ID{raw:u64}
struct Ref<T>{id:ID}
struct Marker{unused:u8}
struct Other{unused:u8}
struct Factory{unused:u8}
struct World{token:u64}
struct Node{token:u64,id:ID}
struct View{unused:u8}
trait AsID{fn as_id(self)->ID;}
impl<T> AsID for Ref<T>{fn as_id(self)->ID{self.id}}
impl Factory{fn find(self)->Ref<Marker>{Ref{id:ID{raw:7}}}}
impl World{fn resolve<I:AsID>(self,id:I)->Option<Node>{let raw=id.as_id();if self.token==1&&raw.raw==7{Option::Some(Node{token:self.token,id:raw})}else{None}}}
trait Reader{type Output;fn read(self,world:World,node:Node)->Option<Output>;}
impl Reader for View{type Output=u64;fn read(self,world:World,node:Node)->Option<Output>{if world.token==node.token{Option::Some(node.id.raw)}else{None}}}
fn read_node_view<R:Reader,I:AsID>(reader:R,world:World,id:I)->Option<R::Output>{let node=world.resolve(id);if node==None{return None;}reader.read(world,node.inner())}
macro find { ($factory:expr) => { $factory.find() } }
fn main()->i32{let typed=#find[Factory{unused:0}];let world=World{token:1};let stale=World{token:2};let v=View{unused:0};
 let a=world.resolve(typed);let b=read_node_view(v,world,typed);let c=read_node_view(v,stale,typed);
 if a==None||b==None||c!=None{return 1;}let node=a.inner();if node.id.raw==7&&b.inner()==7{0}else{2}}
"###;
#[test]
fn typed_demand_replays_exact_inferred_open_method_and_pair(){
    for source in [DEMAND_METHOD,DEMAND_PAIR]{let result=check(source);assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
        let inferred=result.functions.iter().filter(|f|f.signature.name.contains("Ref<")&&f.signature.name.ends_with("::as_id")).collect::<Vec<_>>();
        assert_eq!(inferred.len(),1,"{:#?}",inferred.iter().map(|f|&f.signature.name).collect::<Vec<_>>());
        assert!(inferred[0].signature.name.contains("Marker")&&result.summaries[inferred[0].id].independently_verified());
        assert!(result.functions.iter().all(|f|!f.signature.name.contains("Ref<")||!f.signature.name.contains("Other")));
    }
}
#[test]
fn typed_bound_replay_warm_changes_exact_identity_and_wrong_type_is_not_authorized(){
    let directory=std::env::temp_dir().join(format!("hue-typed-bound-demand-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&directory).unwrap();let path=directory.join("main.hue");let mut session=Session::default();
    for (source,marker) in [(DEMAND_PAIR.to_owned(),"Marker"),(DEMAND_PAIR.replace("fn find(self)->Ref<Marker>","fn find(self)->Ref<Other>"),"Other")] {
        fs::write(&path,&source).unwrap();let warm=session.check(&path,Settings::default());let cold=Session::one_shot().check(&path,Settings::default());
        assert!(warm.diagnostics.is_empty(),"{:#?}",warm.diagnostics);assert_eq!(warm.diagnostics,cold.diagnostics);
        let main=warm.functions.iter().find(|f|f.signature.name=="main").unwrap();assert!(main.callees.iter().map(|&id|&warm.functions[id].signature.name).any(|name|name.contains("::read_node_view::<")&&name.contains(marker)));
    }
    let wrong=DEMAND_PAIR.replace("fn find(self)->Ref<Marker>{Ref{id:ID{raw:7}}}","fn find(self)->bool{true}");assert_ne!(wrong,DEMAND_PAIR);fs::write(&path,&wrong).unwrap();let warm=session.check(&path,Settings::default());let cold=Session::one_shot().check(&path,Settings::default());
    assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-T015"),"{:#?}",warm.diagnostics);assert_eq!(warm.diagnostics,cold.diagnostics);
    fs::write(&path,DEMAND_PAIR).unwrap();assert!(session.check(&path,Settings::default()).diagnostics.is_empty());let _=fs::remove_file(&path);let _=fs::remove_dir(&directory);
}



// Empty trait memory effects are an explicit checked interface, not a
// concrete-call footprint in the declaration-only proof.
const EMPTY_TRAIT_MEMORY:&str=r###"
struct ID{raw:u64}
struct Marker{unused:u8}
struct Ref<T>{id:ID}
struct World{token:u64}
impl<T> Ref<T>{fn id(self)->ID{self.id}}
trait AsID{fn as_id(self)->ID effects:[];}
impl AsID for ID{fn as_id(self)->ID{self}}
impl<T> AsID for Ref<T>{fn as_id(self)->ID{self.id()}}
impl World{
 fn accepts<I:AsID>(self,id:I)->bool{
    let data:[u8;1]=[65];
    let text=data[0..1].to_string()??"";
    let raw=id.as_id();
    self.token==1&&raw.raw==7&&text=="A"
 }
}
fn main()->i32{
 let raw=ID{raw:7};let typed:Ref<Marker>=Ref{id:raw};let w=World{token:1};
 if w.accepts(raw)&&w.accepts(typed){0}else{1}
}
"###;

#[test]
fn empty_trait_memory_contract_preserves_validated_text_across_projection(){
    for source in [EMPTY_TRAIT_MEMORY.to_owned(),
        EMPTY_TRAIT_MEMORY.replace("fn as_id(self)->ID{","fn as_id(self)->ID effects:[]{")]
    {
        let checked=check(&source);
        assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
        let methods=checked.functions.iter().filter(|f|f.signature.name.contains("::accepts::<")).collect::<Vec<_>>();
        assert_eq!(methods.len(),2);
        assert!(methods.iter().all(|f|checked.summaries[f.id].independently_verified()));
    }
    let opaque=check(&EMPTY_TRAIT_MEMORY.replace(" effects:[]",""));
    assert!(opaque.diagnostics.iter().any(|d|d.code=="HUE-M003"),"{:#?}",opaque.diagnostics);
}

#[test]
fn empty_trait_memory_contract_rejects_false_and_transitive_effects_even_unused(){
    let prefix=EMPTY_TRAIT_MEMORY.split("impl World").next().unwrap().to_owned();
    for source in [
        format!("static mut flag:u64=7; {} fn main()->i32{{0}}",
            prefix.replace("fn as_id(self)->ID{self}","fn as_id(self)->ID{ID{raw:flag}}")),
        format!("static mut flag:u64=7; {} fn main()->i32{{0}}",
            prefix.replace("fn as_id(self)->ID{self}","fn as_id(self)->ID{flag=1;self}")),
        format!("static mut flag:u64=7; fn helper(id:ID)->ID{{flag=1;id}} {} fn main()->i32{{0}}",
            prefix.replace("fn as_id(self)->ID{self}","fn as_id(self)->ID{helper(self)}")),
        format!("trusted ffi fn native_id()->u64 effects:[]; {} fn main()->i32{{0}}",
            prefix.replace("fn as_id(self)->ID{self}","fn as_id(self)->ID{ID{raw:native_id()}}")),
        format!("{} fn main()->i32{{0}}",
            prefix.replace("fn as_id(self)->ID{self}",r#"fn as_id(self)->ID{let raw=self.raw;#[trust(raw==7,reason="fixture")];self}"#)),
        format!("{} fn main()->i32{{0}}",
            prefix.replace("fn as_id(self)->ID{self}","fn as_id(self)->ID{self.as_id()}")),
    ] {
        let checked=check(&source);
        assert!(checked.diagnostics.iter().any(|d|d.code=="HUE-M097"),"{source}
{:#?}",checked.diagnostics);
    }
}

#[test]
fn empty_trait_memory_contract_rejects_unsupported_declarations(){
    for (source,code) in [
        ("fn f()->i32 effects:[]{0} fn main()->i32{0}","HUE-P001"),
        ("struct ID{raw:u64} impl ID{fn id(self)->ID effects:[]{self}} fn main()->i32{0}","HUE-P001"),
        ("trait A{fn id(&self)->u64 effects:[];} fn main()->i32{0}","HUE-P001"),
        ("trait A{@fn id(self)->u64 effects:[];} fn main()->i32{0}","HUE-P001"),
        ("trait A{fn id(self)->@u64 effects:[];} fn main()->i32{0}","HUE-R009"),
        ("struct ID{raw:u64} struct Ref<T>{id:ID} trait A{fn id(self)->ID;} impl<T> A for Ref<T>{fn id(self)->ID effects:[]{self.id}} fn main()->i32{0}","HUE-R009"),
        ("struct ID{raw:u64} struct Ref<T>{id:ID} trait A{fn id(self)->ID effects:[];} impl<T> A for Ref<T>{} fn main()->i32{0}","HUE-R009"),
    ] {
        let checked=check(source);
        assert!(checked.diagnostics.iter().any(|d|d.code==code),"{source}
{:#?}",checked.diagnostics);
    }
}

#[test]
fn empty_trait_memory_contract_warm_edits_recheck_witness_and_effect(){
    let directory=std::env::temp_dir().join(format!("hue-empty-trait-memory-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
    fs::create_dir_all(&directory).unwrap();let path=directory.join("main.hue");
    let mut session=Session::default();
    for (source,expected) in [
        (EMPTY_TRAIT_MEMORY.to_owned(),None),
        (EMPTY_TRAIT_MEMORY.replace(" effects:[]",""),Some("HUE-M003")),
        (format!("static mut flag:u64=7; {}",EMPTY_TRAIT_MEMORY.replace("fn id(self)->ID{self.id}","fn id(self)->ID{flag=1;self.id}")),Some("HUE-M097")),
        (EMPTY_TRAIT_MEMORY.to_owned(),None)
    ] {
        fs::write(&path,&source).unwrap();
        let warm=session.check(&path,Settings::default());
        let cold=Session::one_shot().check(&path,Settings::default());
        assert_eq!(warm.diagnostics,cold.diagnostics);
        if let Some(code)=expected {
            assert!(warm.diagnostics.iter().any(|d|d.code==code),"{:#?}",warm.diagnostics);
        } else {
            assert!(warm.diagnostics.is_empty(),"{:#?}",warm.diagnostics);
        }
    }
    let _=fs::remove_file(&path);let _=fs::remove_dir(&directory);
}

// A concrete borrowed string parameter does not generalize the witness
// domain. Its provenance survives only an independently verified effect.
const INHERENT_FIXED_TEXT:&str=r###"struct NodeID{raw:u64}
struct Marker{unused:u8}
struct NodeRef<T>{id:NodeID}
struct World{token:u64}
struct Node{token:u64,handle:u64}
impl<T> NodeRef<T>{fn id(self)->NodeID{self.id}}
trait AsNodeID{fn as_node_id(self)->NodeID effects:[];}
impl AsNodeID for NodeID{fn as_node_id(self)->NodeID{self}}
impl<T> AsNodeID for NodeRef<T>{fn as_node_id(self)->NodeID{self.id()}}
impl World{
 fn child_named<I:AsNodeID>(self,parent:I,name:string)->Option<Node>{
    let raw=parent.as_node_id();
    if self.token==1&&raw.raw==7&&name=="child"{Option::Some(Node{token:self.token,handle:9})}else{None}
 }
}
fn main()->i32{
 let raw=NodeID{raw:7};let typed:NodeRef<Marker>=NodeRef{id:raw};let world=World{token:1};
 let bytes:[u8;5]=[99,104,105,108,100];
 let name=bytes[0..5].to_string()??"";
 let a=world.child_named(raw,name);let b=world.child_named(typed,name);
 let absent=world.child_named(typed,"other");
 if a==None||b==None||absent!=None{return 1;}
 let aa=a.inner();let bb=b.inner();
 if aa.handle==9&&bb.token==1&&name=="child"{0}else{2}
}
"###;
#[test]
fn inherent_bound_method_fixed_text_preserves_validated_backing() {
    let checked=check(INHERENT_FIXED_TEXT);
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let methods=checked.functions.iter().filter(|f|f.signature.name.contains("::child_named::<")).collect::<Vec<_>>();
    assert_eq!(methods.len(),2);
    assert!(methods.iter().all(|f|checked.summaries[f.id].independently_verified()));
    let omitted=check(&INHERENT_FIXED_TEXT.replace(" effects:[]",""));
    assert!(omitted.diagnostics.iter().any(|d|d.code=="HUE-M003"),"{:#?}",omitted.diagnostics);
}
#[test]
fn inherent_bound_method_fixed_text_refuses_stale_and_false_effects() {
    let mutated=INHERENT_FIXED_TEXT.replace("let bytes:[u8;5]","let mut bytes:[u8;5]")
        .replace("let a=world.child_named(raw,name);","bytes[0]=255; let a=world.child_named(raw,name);");
    let stale=check(&mutated);
    assert!(stale.diagnostics.iter().any(|d|d.code=="HUE-M003"),"{:#?}",stale.diagnostics);
    let released=INHERENT_FIXED_TEXT.replace("fn main()->i32{","use std::string::String; @fn main()->i32{")
        .replace("let bytes:[u8;5]=[99,104,105,108,100];\n let name=bytes[0..5].to_string()??\"\";","let made=String::from@(\"child\");if made==None{return 5;}let owner=made.inner();let name=owner.as_string();~owner;");
    assert_ne!(released,INHERENT_FIXED_TEXT);
    let bad=check(&released);
    assert!(bad.diagnostics.iter().any(|d|d.code=="HUE-M003"),"{:#?}",bad.diagnostics);
    let false_effect=format!("static mut flag:u64=0; {}",INHERENT_FIXED_TEXT.replace("fn id(self)->NodeID{self.id}","fn id(self)->NodeID{flag=1;self.id}"));
    let bad=check(&false_effect);
    assert!(bad.diagnostics.iter().any(|d|d.code=="HUE-M097"),"{:#?}",bad.diagnostics);
}
#[test]
fn inherent_bound_method_fixed_text_does_not_generalize_signature_domains() {
    // Keep borrowed return, arbitrary pointer inputs, raw string, and trait
    // method signatures outside this narrow inherent selector admission.
    for source in [
        r#"struct W{token:u64} trait A{fn id(self)->u64 effects:[];} impl A for u64{fn id(self)->u64{self}}
           impl W{fn leak<I:A>(self,id:I,name:string)->string{let n=id.id();name}}
           fn main(){let w=W{token:1}; let text=w.leak(u64(7),"x");}"#,
        r#"struct W{token:u64} trait A{fn id(self)->u64 effects:[];} impl A for u64{fn id(self)->u64{self}}
           impl W{fn f<I:A>(self,id:I,p:&u64)->bool{let n=id.id();*p==n}}
           fn main(){let w=W{token:1};let n:u64=7;let yes=w.f(n,&n);}"#,
        r#"struct W{token:u64} trait A{fn id(self)->u64 effects:[];} impl A for u64{fn id(self)->u64{self}}
           trait B{fn f<I:A>(self,id:I,name:string)->bool;}
           impl B for W{fn f<I:A>(self,id:I,name:string)->bool{let n=id.id();n==7&&name=="x"}}
           fn main(){let w=W{token:1};let yes=w.f(u64(7),"x");}"#,
        r#"struct W{token:u64} trait A{fn id(self)->u64 effects:[];} impl A for u64{fn id(self)->u64{self}}
           impl W{fn f<I:A>(self,id:I,name:Option<string>)->bool{let n=id.id();n==7&&name!=None}}
           fn main(){let w=W{token:1};let yes=w.f(u64(7),Option::Some("x"));}"#,
        r#"struct W{token:u64} trait A{fn id(self)->u64 effects:[];} impl A for u64{fn id(self)->u64{self}}
           impl W{fn f<I:A>(self,id:I,name:string)->bool{let n=id.id();n==7&&name=="x"}}
           fn main(){let w=W{token:1};let yes=w.f("not-an-ID","x");}"#,
    ] {
        let bad=check(source);
        assert!(!bad.diagnostics.is_empty(),"{source}");
        assert!(bad.diagnostics.iter().any(|d|matches!(d.code.as_str(),"HUE-T015"|"HUE-R009"|"HUE-M004"|"HUE-M003"|"HUE-M012")),"{source}\n{:#?}",bad.diagnostics);
    }
}
