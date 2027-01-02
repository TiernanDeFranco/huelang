use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};
struct Fixture(PathBuf);
impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let p = env::temp_dir().join(format!(
            "hue-associated-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::UNIX_EPOCH
                .elapsed()
                .unwrap()
                .as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&p).unwrap();
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/associated_collection");
        for file in ["main.hue", "protocol.hue", "models.hue", "generic.hue"] {
            fs::copy(example.join(file), p.join(file)).unwrap();
        }
        Self(p)
    }
    fn verify(&self, ok: bool) -> Value {
        self.verify_entry("main.hue", ok)
    }
    fn verify_entry(&self, entry: &str, ok: bool) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&self.0)
            .args([
                "verify",
                entry,
                "--audit",
                "--deny-trust",
                "--deny-unchecked",
                "--shared-cache",
                "cache",
                "--json",
            ])
            .output()
            .unwrap();
        let r: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(output.status.success(), ok, "{r}");
        r
    }
}
impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
#[test]
fn generic_associated_return_types_and_forwarding_verify() {
    let f = Fixture::new();
    let r = f.verify(true);
    assert_eq!(r["status"], "VERIFIED");
    assert_eq!(r["audit"]["summary"]["fully_proven_functions"], 7);
    assert_eq!(r["audit"]["summary"]["unchecked_sites"], 0);
    let warm = f.verify(true);
    assert!(
        warm["verification_cache"]["persistent"]["hits"]
            .as_u64()
            .unwrap()
            > 0
    );
    let path = f.0.join("models.hue");
    let models = fs::read_to_string(&path).unwrap();
    fs::write(path, models.replace("u8", "u16")).unwrap();
    let edit = f.verify(true);
    assert!(
        edit["verification_cache"]["persistent"]["misses"]
            .as_u64()
            .unwrap()
            > 0
    );
}
#[test]
fn associated_bound_rejects_wrong_return_layout_and_unproved_call_precondition() {
    let f = Fixture::new();
    let path = f.0.join("main.hue");
    let original = fs::read_to_string(&path).unwrap();
    fs::write(
        &path,
        original.replace(
            "let a=forward(&bytes,0);",
            "let a: Option<Packet> = forward(&bytes,0);",
        ),
    )
    .unwrap();
    let mismatch = f.verify(false);
    assert!(mismatch["diagnostics"].to_string().contains("Packet"));
    fs::write(
        &path,
        original.replace("let a=forward(&bytes,0);", "let a=forward(&bytes,2);"),
    )
    .unwrap();
    let bad = f.verify(false);
    assert!(
        bad["diagnostics"].to_string().contains("precondition")
            || bad["diagnostics"].to_string().contains("HUE-V"),
        "{bad}"
    );
}
#[test]
#[ignore = "requires a packaged native Hue compiler"]
fn associated_type_native_no_heap_both_backends_and_warm_layout_invalidation() {
    let f = Fixture::new();
    let cli = PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("portable Hue CLI"));
    let build = |backend: &str, release: bool| {
        let out =
            f.0.join(format!("{backend}-{release}{}", env::consts::EXE_SUFFIX));
        let mut c = Command::new(&cli);
        c.current_dir(&f.0)
            .args([
                "build",
                "main.hue",
                "--backend",
                backend,
                "--shared-cache",
                "cache",
                "--out",
            ])
            .arg(&out)
            .arg("--json");
        if release {
            c.arg("--release");
        }
        let result = c.output().unwrap();
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert!(result.status.success(), "{report}");
        assert_eq!(Command::new(&out).status().unwrap().code(), Some(0));
        report
    };
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            build(backend, release);
        }
    }
    let warm = build("cranelift", true);
    assert_eq!(warm["native"]["cranelift_cache_hit"], true);
    let file = f.0.join("models.hue");
    let before = fs::read_to_string(&file).unwrap();
    fs::write(file, before.replace("u8", "u16")).unwrap();
    let changed = build("cranelift", true);
    assert_eq!(changed["native"]["cranelift_cache_hit"], false);
    assert!(
        changed["verification_cache"]["persistent"]["misses"]
            .as_u64()
            .unwrap()
            > 0
    );
    build("c", true);
}

#[test]
fn multiple_associated_outputs_are_ordered_and_inferred_from_receiver() {
    let f=Fixture::new();
    let source=include_str!("../examples/multi_associated_api/main.hue");
    let path=f.0.join("main.hue");
    fs::write(&path,source).unwrap();
    let checked=f.verify(true);
    assert_eq!(checked["status"], "VERIFIED");
    let warm=f.verify(true);
    assert!(warm["verification_cache"]["persistent"]["hits"].as_u64().unwrap()>0);
    let edited=source.replace("resources:u8","resources:u16").replace("type Resources=u8;","type Resources=u16;").replace("fn resources(&self)->u8","fn resources(&self)->u16");
    fs::write(&path,&edited).unwrap();
    let changed=f.verify(true);
    assert!(changed["verification_cache"]["persistent"]["misses"].as_u64().unwrap()>0);
    for bad in [
        source.replace("type Resources=u8;", ""),
        source.replace("type Resources=u8;", "type Other=u8;"),
        source.replace("type Resources=u8;", "type Runtime=u8;"),
        source.replace("type Resources=u8;", "type Resources=u16;"),
        source.replace("let explicit:Platform<Desktop>::Resources", "let explicit:Platform<Desktop>::Runtime"),
    ] {
        assert_ne!(bad,source);
        fs::write(&path,&bad).unwrap();
        let rejected=f.verify(false);
        assert!(!rejected["diagnostics"].as_array().unwrap().is_empty());
    }
    fs::write(&path,source).unwrap(); f.verify(true);
}

#[test]
fn multiple_outputs_specialize_generic_receiver_and_generate_distinct_layouts() {
    let f=Fixture::new();
    let path=f.0.join("main.hue");
    let source=r#"
trait Bundle {type First; type Second; pub fn first(&self)->First; pub fn second(&self)->Second;}
struct Boxed<T> {value:T, other:u8}
impl<T> Bundle for Boxed<T> {
    type Second=u8; type First=T;
    fn first(&self)->T {self.value}
    fn second(&self)->u8 {self.other}
}
trait Layouts {type Red;type Blue;pub fn red(&self)->Red;pub fn blue(&self)->Blue;}
struct Model {value:i32}
impl Layouts for Model {
    type Blue=CLayout{other:i32}; type Red=CLayout{field:i32};
    fn red(&self)->Red {Red{field:self.value}}
    fn blue(&self)->Blue {Blue{other:self.value}}
}
fn main()->i32 {
    let x:Boxed<i32>=Boxed {value:42,other:7};
    let a:Bundle<Boxed<i32>>::First=(&x).first();
    let b:Bundle<Boxed<i32>>::Second=(&x).second();
    let m=Model {value:13};
    let red:Layouts<Model>::Red=(&m).red();
    let blue:Layouts<Model>::Blue=(&m).blue();
    if a==42 && b==7 && red.field==13 && blue.other==13 {0}else{1}
}
"#;
    fs::write(&path,source).unwrap();
    f.verify(true);
    fs::write(&path,source.replace("let blue:Layouts<Model>::Blue", "let blue:Layouts<Model>::Red")).unwrap();
    f.verify(false);
}

#[test]
fn generic_associated_receiver_materializes_from_typed_and_inferred_nested_calls() {
    let f=Fixture::new();
    let path=f.0.join("main.hue");
    let source=include_str!("../examples/associated_context/main.hue");
    fs::write(&path,source).unwrap();
    f.verify(true);
    let warm=f.verify(true);
    assert!(warm["verification_cache"]["persistent"]["hits"].as_u64().unwrap()>0);
    fs::write(&path,source.replace("other:u8", "other:u16").replace("type Second=u8", "type Second=u16").replace("second(&self)->u8", "second(&self)->u16").replace("Context<u64,u8>","Context<u64,u16>").replace("Context<u16,u8>","Context<u16,u16>")).unwrap();
    let edited=f.verify(true);
    assert!(edited["verification_cache"]["persistent"]["misses"].as_u64().unwrap()>0);
    fs::write(&path,source.replace("let c=collect(&b);", "let c:Context<u64,u8>=collect(&b);")).unwrap();
    f.verify(false);
}

#[test]
fn inferred_factory_receiver_preserves_cross_module_identity_and_shadowing() {
    let f=Fixture::new();
    let source=r#"
use pkg::models::Boxed;
use pkg::models::factory;
trait Bundle {type First;type Second; pub fn first(&self)->First;pub fn second(&self)->Second;}
impl<T> Bundle for Boxed<T> {
    type First=T;type Second=u8;
    fn first(&self)->T {self.value}
    fn second(&self)->u8 {self.other}
}
struct Context<R,S> {first:R,second:S}
fn collect<T:Bundle>(api:&T)->Context<T::First,T::Second> {Context{first:api.first(),second:api.second()}}
fn main()->i32 {
    let value=factory();
    let alias=&value;
    let a=if value.other==7 {let value:Boxed<u32>=Boxed{value:99,other:8};collect(&value)}else{let value:Boxed<u32>=Boxed{value:42,other:8};collect(&value)};
    let b=collect(alias);
    if a.first==99 && b.first==23 && b.second==7 {0}else{1}
}
"#;
    let models="pub struct Boxed<T> {pub value:T,pub other:u8} pub fn factory()->Boxed<u16> {Boxed{value:23,other:7}}";
    fs::write(f.0.join("main.hue"),source).unwrap();
    fs::write(f.0.join("models.hue"),models).unwrap();
    let checked=f.verify(true);
    assert_eq!(checked["status"],"VERIFIED");
    fs::write(f.0.join("models.hue"),models.replace("Boxed<u16>","Boxed<u64>")).unwrap();
    let edited=f.verify(true);
    assert!(edited["verification_cache"]["persistent"]["misses"].as_u64().unwrap()>0);
}

#[test]
fn pattern_bound_tuple_and_option_payload_seed_distinct_receivers() {
    let f=Fixture::new();let path=f.0.join("main.hue");
    let source=include_str!("../examples/associated_inference/main.hue");
    fs::write(&path,source).unwrap();f.verify(true);
    let warm=f.verify(true);assert!(warm["verification_cache"]["persistent"]["hits"].as_u64().unwrap()>0);
    fs::write(&path,source.replace("Boxed<u32>","Boxed<u16>")).unwrap();
    let edited=f.verify(true);assert!(edited["verification_cache"]["persistent"]["misses"].as_u64().unwrap()>0);
    fs::write(&path,source.replace("collect(&payload)","collect(&tag)")).unwrap();f.verify(false);
}

#[test]
fn inferred_record_constructors_seed_exact_associated_implementations(){
    let f=Fixture::new();let path=f.0.join("main.hue");let source=include_str!("../examples/inferred_records/main.hue");
    fs::write(&path,source).unwrap();f.verify(true);
    assert!(f.verify(true)["verification_cache"]["persistent"]["hits"].as_u64().unwrap()>0);
    fs::write(&path,source.replace("value:u16","value:u32").replace("Pair<u16,bool>","Pair<u32,bool>")).unwrap();
    assert!(f.verify(true)["verification_cache"]["persistent"]["misses"].as_u64().unwrap()>0);
    fs::write(&path,source.replace("first:9","first:true")).unwrap();f.verify(false);
    fs::write(&path,"struct Phantom<T>{flag:bool} fn main(){let x=Phantom{flag:true};}").unwrap();f.verify(false);
    fs::write(&path,"struct Boxed<T>{value:T} fn main(){let v:i32=1;let p=&v;let x=Boxed{value:p};}").unwrap();f.verify(false);
}

#[test]
fn inferred_nominal_constructor_resolves_cross_module_nested_identity(){
    let f=Fixture::new();
    fs::write(f.0.join("models.hue"),"pub struct Boxed<T>{pub value:T} pub struct Outer<T>{pub field:Boxed<T>}").unwrap();
    let source=r#"
use pkg::models::{Boxed,Outer};
struct Local {value:u16}
trait Item {type Output;pub fn get(&self)->Output;}
impl<T> Item for Outer<T>{type Output=T;fn get(&self)->T{self.field.value}}
fn read<T:Item>(b:&T)->T::Output{b.get()}
fn main()->i32 {let input=Local{value:42};let wrapped=Outer{field:Boxed{value:input}};let result=read(&wrapped);if result.value==42{0}else{1}}
"#;
    fs::write(f.0.join("main.hue"),source).unwrap();f.verify(true);
    fs::write(f.0.join("models.hue"),"pub struct Boxed<T>{value:T} pub struct Outer<T>{pub field:Boxed<T>}").unwrap();f.verify(false);
}

#[test]
fn named_product_enum_payload_and_field_receivers_are_demanded(){
    let f=Fixture::new();let path=f.0.join("main.hue");let source=include_str!("../examples/associated_patterns/main.hue");
    fs::write(&path,source).unwrap();f.verify(true);
    assert!(f.verify(true)["verification_cache"]["persistent"]["hits"].as_u64().unwrap()>0);
    fs::write(&path,source.replace("Boxed<u16>","Boxed<u8>")).unwrap();assert!(f.verify(true)["verification_cache"]["persistent"]["misses"].as_u64().unwrap()>0);
    fs::write(&path,source.replace("collect(&data)==987654321","collect(&tag)==987654321")).unwrap();f.verify(false);
}

#[test]
fn imported_pattern_preserves_caller_type_argument_identity(){
    let f=Fixture::new();
    fs::write(f.0.join("models.hue"),"pub struct Data{pub value:u64} pub struct Wrap<T>{pub item:T} pub enum Payload<T>{ Take(T),Named{pub item:T} }").unwrap();
    let source=r#"
use pkg::models::{Wrap,Payload};
struct Data{value:u16}
struct Boxed<T>{value:T}
trait Read{type Item;pub fn read(&self)->Item;}
impl<T> Read for Boxed<T>{type Item=T;fn read(&self)->T{self.value}}
fn collect<T:Read>(b:&T)->T::Item{b.read()}
fn wrap()->Wrap<Boxed<Data>>{Wrap{item:Boxed{value:Data{value:42}}}}
fn event(first:bool)->Payload<Boxed<Data>>{if first{Payload::Take(Boxed{value:Data{value:7}})}else{Payload::Named{item:Boxed{value:Data{value:7}}}}}
fn main()->i32{
    let Wrap{item}=wrap();let x=collect(&item);
    let y=match event(false){Payload::Take(item)=>collect(&item),Payload::Named{item}=>collect(&item)};
    if x.value==42&&y.value==7{0}else{1}
}
"#;
    fs::write(f.0.join("main.hue"),source).unwrap();f.verify(true);
}

#[test]
fn inferred_generic_factories_seed_associated_receivers(){
    let f=Fixture::new();let path=f.0.join("main.hue");let source=include_str!("../examples/associated_factories/main.hue");
    fs::write(&path,source).unwrap();f.verify(true);
    assert!(f.verify(true)["verification_cache"]["persistent"]["hits"].as_u64().unwrap()>0);
    fs::write(&path,source.replace("input:u16","input:u32")).unwrap();assert!(f.verify(true)["verification_cache"]["persistent"]["misses"].as_u64().unwrap()>0);
    fs::write(&path,source.replace("let result=collect(&d);","let result=collect(&input);")).unwrap();f.verify(false);
}
#[test]
fn generic_factory_rebinds_nominal_arguments_in_the_caller(){
    let f=Fixture::new();
    fs::write(f.0.join("models.hue"),"pub struct Data{pub value:u64} pub struct Boxed<T>{pub value:T} pub fn wrap<T:Copy>(value:T)->Boxed<T>{Boxed{value:value}}").unwrap();
    let source=r#"
use pkg::models::{Boxed,wrap};
struct Data{value:u16}
trait Read{type Item;pub fn read(&self)->Item;}
impl<T> Read for Boxed<T>{type Item=T;fn read(&self)->T{self.value}}
fn collect<T:Read>(b:&T)->T::Item{b.read()}
fn main()->i32 {
    let data=Data{value:42};
    let value=wrap(data);
    let result=collect(&value);
    if result.value==42{0}else{1}
}
"#;
    fs::write(f.0.join("main.hue"),source).unwrap();f.verify(true);
    fs::write(f.0.join("main.hue"),source.replace("let value=wrap(data);","let wrap:bool=true;let value=wrap(data);")).unwrap();f.verify(false);
}

#[test]
fn inferred_associated_results_can_feed_further_static_calls(){
    let f=Fixture::new();let path=f.0.join("main.hue");let source=include_str!("../examples/associated_chains/main.hue");
    fs::write(&path,source).unwrap();f.verify(true);
    assert!(f.verify(true)["verification_cache"]["persistent"]["hits"].as_u64().unwrap()>0);
    fs::write(&path,source.replace("Boxed<u16>","Boxed<u64>")).unwrap();assert!(f.verify(true)["verification_cache"]["persistent"]["misses"].as_u64().unwrap()>0);
    fs::write(&path,source.replace("read(&q)==123","read(&value)==123")).unwrap();f.verify(false);
}

#[test]
fn chained_associated_outputs_keep_cross_module_nominal_identity(){
    let f=Fixture::new();
    fs::write(f.0.join("protocol.hue"),"pub trait Read{type Item;pub fn read(&self)->Item;} pub fn read<T:Read>(b:&T)->T::Item{b.read()}").unwrap();
    fs::write(f.0.join("models.hue"),"pub struct Data{pub value:u64} pub struct Boxed<T>{pub value:T}").unwrap();
    let source=r#"
use pkg::protocol::{Read,read};
use pkg::models::Boxed;
struct Data{value:u16}
impl<T> Read for Boxed<T>{type Item=T;fn read(&self)->T{self.value}}
fn main()->i32{
    let input:Boxed<Boxed<Data>>=Boxed{value:Boxed{value:Data{value:42}}};
    let intermediate=read(&input);
    let output=read(&intermediate);
    if output.value==42{0}else{1}
}
"#;
    fs::write(f.0.join("main.hue"),source).unwrap();f.verify(true);
    fs::write(f.0.join("main.hue"),source.replace("struct Data{value:u16}","struct Data{value:bool}")).unwrap();f.verify(false);
}

#[test]
fn direct_methods_specialize_nested_associated_implementations(){
    let f=Fixture::new();
    fs::write(f.0.join("main.hue"),r#"
struct Marker<T>{unused:u8}
trait Codec {type Output; fn tag(self)->u8; fn make(self)->Option<Output>; }
impl Codec for Marker<u64>{type Output=u64;fn tag(self)->u8{10}fn make(self)->Option<u64>{Option::Some(5)}}
impl<T> Codec for Marker<Option<T>>{type Output=Option<T>;fn tag(self)->u8{let t:Marker<T> = Marker{unused:0};t.tag()}
fn make(self)->Option<Output>{let t:Marker<T> = Marker{unused:0};let v=t.make();Option::Some(v)}}
fn main()->i32{let m:Marker<Option<Option<u64>>> = Marker{unused:0};let x=m.make();if m.tag()!=10{return 1;}if x==None{return 2;}let v=x.inner();if v==None{return 3;}let w=v.inner();if w==None{return 4;}if w.inner()!=5{return 5;}0}
"#).unwrap();
    f.verify(true);
}

#[test]
fn reflected_method_specialization_respects_selected_field_only(){
    let f=Fixture::new();
    fs::write(f.0.join("main.hue"),r#"
struct Marker<T>{unused:u8}
trait Codec{type Output;fn tag(self)->u8;}
impl Codec for Marker<u64>{type Output=u64;fn tag(self)->u8{10}}
impl<T> Codec for Marker<Option<T>>{type Output=Option<T>;fn tag(self)->u8{let t:Marker<T> = Marker{unused:0};t.tag()}}
struct Schema{ignored:Option<f32>,selected:Option<u64>}
fn main()->i32{
    let mut result:u8=0;
    #for field in fields_of[Schema]{
        #if field.index()==1{
            let marker:Marker<field::Type> = Marker{unused:0};
            result=marker.tag();
        }
    }
    if result==10{0}else{1}
}
"#).unwrap();
    f.verify(true);
}

#[test]
fn nested_receiver_capacity_unifies_repeated_extents_and_const_only_patterns(){
 let f=Fixture::new();let src=r#"
struct Marker<T>{unused:u8}
trait Count{type Output;fn len(self)->usize;}
impl<T; N> Count for Marker<([T;N],[T;N])>{type Output=[T;N];fn len(self)->usize{N}}
fn main()->i32{let m:Marker<([u64;3],[u64;3])> = Marker{unused:0};if m.len()==3{0}else{1}}
"#;
 fs::write(f.0.join("main.hue"),src).unwrap();f.verify(true);
 fs::write(f.0.join("main.hue"),src.replace("[u64;3],[u64;3]","[u64;3],[u64;4]")).unwrap();f.verify(false);
 fs::write(f.0.join("main.hue"),r#"
struct Marker<T>{unused:u8}
trait Count{type Output;fn len(self)->usize;}
impl<; N> Count for Marker<[u64;N]>{type Output=[u64;N];fn len(self)->usize{N}}
fn main()->i32{let m:Marker<[u64;3]> = Marker{unused:0};if m.len()==3{0}else{1}}
"#).unwrap();f.verify(true);
}

#[test]
fn nested_heap_array_receiver_patterns_specialize(){
    let f=Fixture::new();
    fs::write(f.0.join("main.hue"),r#"
       struct Marker<T>{unused:u8}
       trait Kind{type Output;fn tag(self)->u8;}
       impl<T> Kind for Marker<@[T]>{type Output=T;fn tag(self)->u8{1}}
       fn main()->i32{let a:Marker<@[u64]> = Marker{unused:0};if a.tag()==1{0}else{1}}
    "#).unwrap();
    f.verify(true);
}

#[test]
fn trait_disjoint_contract_inherits_and_rejects_overlapping_call(){
 let f=Fixture::new();let src=r#"
struct Worker{dummy:u8}
trait Work{
    fn run(self,src:&[u8],out:&mut [u8])->bool req:[Disjoint(src,src.len(),out,out.len())];
}
impl Work for Worker{
    fn run(self,source:&[u8],dest:&mut [u8])->bool req:[Disjoint(source,source.len(),dest,dest.len())]{
        if source.len()==0||dest.len()==0{return false;}
        dest[0]=source[0];true
    }
}
fn main()->i32{
    let w=Worker{dummy:0};let src:[u8;1]=[9];let mut out:[u8;1]=[0];
    let ok=w.run(src[0..1],out[0..1]);if ok&&out[0]==9{0}else{1}
}
"#;
 fs::write(f.0.join("main.hue"),src).unwrap();f.verify(true);
 fs::write(f.0.join("main.hue"),src.replace("w.run(src[0..1],out[0..1])","w.run(out[0..1],out[0..1])")).unwrap();f.verify(false);
 fs::write(f.0.join("main.hue"),src.replace("Disjoint(source,source.len(),dest,dest.len())","Disjoint(source,1,dest,1)")).unwrap();f.verify(false);
}

#[test]
fn declaration_macro_preserves_public_function_parameter_and_result_types(){
 let f=Fixture::new();let src=r#"
use std::syntax::DeclListSyntax;
pub macro fn WithTypes(block:DeclListSyntax)->DeclListSyntax {
    let aliases=std::syntax::function_type_aliases(block,"sig_",1);
    std::syntax::concat_declarations(block,aliases)
}
#WithTypes[{
    pub fn process(ctx:u32,a:Option<[u64;2]>,b:i32)->Option<[u64;2]>{a}
    fn private(ctx:u32,a:u8)->u8{a}
    pub fn unit(ctx:u32){}
}]
fn main()->i32{
    let a:sig_process_arg_0 = Option::Some([7,8]);let b:sig_process_arg_1=9;
    let out:sig_process_result=process(0,a,b);if out==None{return 1;}let result=out.inner();
    let x:sig_unit_result=unit(0);
    if result[0]==7&&result[1]==8{0}else{2}
}
"#;
 fs::write(f.0.join("main.hue"),src).unwrap();f.verify(true);
 fs::write(f.0.join("main.hue"),src.replace("let b:sig_process_arg_1=9","let b:sig_private_arg_0=9")).unwrap();f.verify(false);
}


// A concrete associated output may use a private import in its implementing
// module. Every eagerly materialized bound instance must preserve this exact
// standard String identity without adding an import to the generic caller.
const CROSS_MODULE_CODEC: &str = r#"
pub struct VariantOf<T>{pub unused:u8}
pub trait Codec{type Output;pub fn encode(self,value:&Output)->bool;}
impl Codec for VariantOf<u64>{type Output=u64;fn encode(self,value:&Output)->bool{*value==7}}
impl Codec for VariantOf<@String>{type Output=@String;fn encode(self,value:&Output)->bool{(*value).as_string().len()==2}}
"#;
const CROSS_MODULE_CALLER: &str = r#"
use pkg::codec::{Codec,VariantOf};
fn encode_generic<C:Codec>(codec:C,value:&C::Output)->bool{codec.encode(value)}
fn main()->i32{let id:u64=7;let codec:VariantOf<u64>=VariantOf{unused:0};if encode_generic(codec,&id){0}else{1}}
"#;

#[test]
fn bound_associated_standard_string_keeps_its_declaring_module_identity() {
    let f=Fixture::new();
    let main=f.0.join("main.hue");
    let codec=f.0.join("codec.hue");
    fs::write(&main,CROSS_MODULE_CALLER).unwrap();
    let imported=format!("use std::string::String;\n{CROSS_MODULE_CODEC}");
    fs::write(&codec,&imported).unwrap();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
    assert!(f.verify(true)["verification_cache"]["persistent"]["hits"].as_u64().unwrap()>0);
    let alias=format!("use std::string::String as Text;\n{}",CROSS_MODULE_CODEC.replace("@String","@Text"));
    fs::write(&codec,&alias).unwrap();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
    fs::write(&codec,CROSS_MODULE_CODEC.replace("@String","@std::string::String")).unwrap();
    f.verify(true);
    fs::write(&codec,&imported).unwrap();
    fs::write(&main,CROSS_MODULE_CALLER.replace("fn encode_generic","struct String{tag:u64}\nfn encode_generic")).unwrap();
    f.verify(true);
    fs::write(&main,CROSS_MODULE_CALLER.replace("let id:u64=7","let id:bool=true")).unwrap();
    let rejected=f.verify(false);
    assert!(rejected["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-T004" && d["message"].as_str().unwrap().contains("expected &u64, found &bool")));
    assert!(!rejected["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-T001"));
    fs::write(&main,CROSS_MODULE_CALLER.replace("fn encode_generic","@fn encode_generic").replace("codec.encode(","codec.encode@(").replace("fn main","@fn main").replace("encode_generic(codec","encode_generic@(codec")).unwrap();
    fs::write(&codec,imported.replace("pub fn encode","pub @fn encode").replace(";fn encode(",";@fn encode(")).unwrap();
    f.verify(true);
}

#[test]
fn bound_associated_standard_string_survives_both_cross_package_directions() {
    let f=Fixture::new();
    let dependency=f.0.join("codecdep");
    fs::create_dir(&dependency).unwrap();
    fs::write(f.0.join("hue.toml"),"name=\"consumer\"\nentry=\"main.hue\"\n[dependencies]\ncodecdep=\"codecdep\"\n").unwrap();
    fs::write(dependency.join("hue.toml"),"name=\"codecdep\"\nentry=\"lib.hue\"\n").unwrap();
    fs::write(dependency.join("codec.hue"),format!("use std::string::String;\n{CROSS_MODULE_CODEC}")).unwrap();
    let reexport="pub use pkg::codec::{Codec,VariantOf};\n";
    fs::write(dependency.join("lib.hue"),reexport).unwrap();
    let consumer=CROSS_MODULE_CALLER.replace("pkg::codec","dep::codecdep::lib");
    fs::write(f.0.join("main.hue"),&consumer).unwrap();
    f.verify_entry(".",true);
    fs::write(dependency.join("lib.hue"),format!("{reexport}pub fn encode_generic<C:Codec>(codec:C,value:&C::Output)->bool{{codec.encode(value)}}")).unwrap();
    let from_dependency=consumer.replace("{Codec,VariantOf}","{Codec,VariantOf,encode_generic}").replace("fn encode_generic<C:Codec>(codec:C,value:&C::Output)->bool{codec.encode(value)}\n","");
    assert_ne!(from_dependency,consumer);
    fs::write(f.0.join("main.hue"),from_dependency).unwrap();
    f.verify_entry(".",true);
}

#[test]
fn transported_standard_string_does_not_accept_a_shadow_owner_or_break_record_binding() {
    let f=Fixture::new();
    let codec=f.0.join("codec.hue");
    let main=f.0.join("main.hue");
    let imported=format!("use std::string::String;\n{CROSS_MODULE_CODEC}");
    fs::write(&codec,&imported).unwrap();
    let reached=r#"
use pkg::codec::{Codec,VariantOf};
use std::string::String;
fn encode_generic<C:Codec>(codec:C,value:&C::Output)->bool{codec.encode(value)}
@fn main()->i32{
 let result=String::from@("hi");if result==None{return 2;}
 let text=result.inner();let codec:VariantOf<@String>=VariantOf{unused:0};
 let ok=encode_generic(codec,&text);~text;if ok{0}else{1}
}
"#;
    fs::write(&main,reached).unwrap();f.verify(true);
    let wrong=reached.replace("use std::string::String;","use std::string::String as Text;\nstruct String{tag:u64}")
        .replace("String::from@(\"hi\")","try_alloc@(String{tag:42})")
        .replace("VariantOf<@String>","VariantOf<@Text>");
    fs::write(&main,wrong).unwrap();
    let rejected=f.verify(false);
    assert!(rejected["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-T004" && d["message"].as_str().unwrap().contains("expected &@String, found &@pkg::main::String")));
    fs::write(f.0.join("model.hue"),"pub struct Payload{pub tag:u64}").unwrap();
    let custom=format!("use pkg::model::Payload;\n{}",CROSS_MODULE_CODEC.replace("@String","Payload").replace("(*value).as_string().len()==2","true"));
    fs::write(&codec,custom).unwrap();
    fs::write(&main,CROSS_MODULE_CALLER).unwrap();
    f.verify(true);
}

const BRACKET_OUTPUTS: &str = include_str!("../examples/associated_output_syntax/main.hue");

fn bracket_output_fixture()->Fixture {
    let f=Fixture::new();
    for (name,source) in [
        ("main.hue",BRACKET_OUTPUTS),
        ("protocol.hue",include_str!("../examples/associated_output_syntax/protocol.hue")),
        ("bridge.hue",include_str!("../examples/associated_output_syntax/bridge.hue")),
    ] {fs::write(f.0.join(name),source).unwrap();}
    f
}

#[test]
fn bracketed_outputs_project_and_filter_real_witnesses() {
    let f=bracket_output_fixture();
    let valid=f.verify(true);
    assert_eq!(valid["status"],"VERIFIED");
    assert_eq!(valid["audit"]["summary"]["unchecked_sites"],0);
    assert!(f.verify(true)["verification_cache"]["persistent"]["hits"].as_u64().unwrap()>0);
    for (source, diagnostic) in [
        (BRACKET_OUTPUTS.replace("exact(&counter)","exact(&wide)"), None),
        (BRACKET_OUTPUTS.replace("Iter[Item=u32]","Iter[Missing=u32]"), Some("unknown associated output")),
        (BRACKET_OUTPUTS.replace("Iter[Item=u32]","Iter[Item=u32,Item=u32]"), Some("specified more than once")),
        (BRACKET_OUTPUTS.replace("impl Iter[u32]","impl Iter[u32,u32]"), Some("too many associated outputs")),
        (BRACKET_OUTPUTS.replace("impl<T> Pair[Second=u8, First=T]","pub impl<T> Pair[Second=u8, First=T]"), Some("open associated impls remain unscoped")),
        (format!("{BRACKET_OUTPUTS}\nimpl Iter[u16] for Counter {{fn next(&self)->u16{{1}}}}"), Some("overlapping implementation")),
        (format!("{BRACKET_OUTPUTS}\ntrait Other[Item]{{pub fn get(&self)->Item;}} impl Other[u32] for Counter{{fn get(&self)->u32{{1}}}}"), Some("ambiguous associated output 'Item'")),
        (BRACKET_OUTPUTS.replace("Counter[Item]","Counter[Missing]"),Some("no in-scope trait witness")),
        ("trait Plain { fn value(&self)->u32; } struct Counter{n:u32} impl Plain[u32] for Counter {fn value(&self)->u32{self.n}} fn main(){}".to_owned(),Some("declares no associated outputs")),
    ] {
        fs::write(f.0.join("main.hue"),source).unwrap();
        let invalid=f.verify(false);
        if let Some(message)=diagnostic {
            assert!(invalid["diagnostics"].to_string().contains(message),"{message}: {invalid}");
        }
    }
    fs::write(f.0.join("main.hue"),BRACKET_OUTPUTS).unwrap();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
}

#[test]
#[ignore="requires native C tools"]
fn bracketed_outputs_source_free_native() {
    let f=bracket_output_fixture();
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from)
        .unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let executable=f.0.join(if cfg!(windows){"associated-output.exe"}else{"associated-output"});
    let result=Command::new(cli).current_dir(&f.0).args(["build","main.hue","--backend","c","--release","--out"])
        .arg(&executable).output().unwrap();
    assert!(result.status.success(),"{}\n{}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    for file in ["main.hue","protocol.hue","bridge.hue"] {fs::remove_file(f.0.join(file)).unwrap();}
    assert_eq!(Command::new(executable).current_dir(&f.0).status().unwrap().code(),Some(0));
}

const MIXED_OUTPUTS: &str=include_str!("../examples/associated_mixed_witness/main.hue");

#[test]
fn mixed_trait_application_selects_inputs_before_outputs() {
    let f=Fixture::new();
    let entry=f.0.join("main.hue");
    fs::write(&entry,MIXED_OUTPUTS).unwrap();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
    assert!(f.verify(true)["verification_cache"]["persistent"]["hits"].as_u64().unwrap()>0);
    for (source,description) in [
        (format!("{MIXED_OUTPUTS}\nimpl Graph<u32>[Node=u16] for Counter{{fn node(&self,input:u32)->u16{{1}}}}"),Some("overlapping implementation")),
        (MIXED_OUTPUTS.replace("let a=get32(&counter);","let a:Counter[Node]=get32(&counter);"),Some("ambiguous associated output")),
        (MIXED_OUTPUTS.replace("let e=get32(&input);","let e:InputOnly[Node]=get32(&input);"),Some("requires a trait bound specifying the caller input arguments")),
        (MIXED_OUTPUTS.replace("G:Graph<u16>[Node=u16]","G:Graph<u16>[Node=u32]"),None),
        (MIXED_OUTPUTS.replace("impl Graph<u32>[Node=u32]","impl Graph[Node=u32]"),Some("needs 1 caller input arguments")),
        (MIXED_OUTPUTS.replace("fn node(&self,input:u32)->u32 {input}","fn node(&self,input:u16)->u32 {1}"),None),
    ] {
        fs::write(&entry,source).unwrap();
        let invalid=f.verify(false);
        if let Some(message)=description {
            assert!(invalid["diagnostics"].to_string().contains(message),"{message}: {invalid}");
        }
    }
    fs::write(&entry,MIXED_OUTPUTS).unwrap();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
}

#[test]
#[ignore="requires native C tools"]
fn mixed_trait_application_source_free_native() {
    let f=Fixture::new();
    fs::write(f.0.join("main.hue"),MIXED_OUTPUTS).unwrap();
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from)
        .unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let executable=f.0.join(if cfg!(windows){"mixed-output.exe"}else{"mixed-output"});
    let result=Command::new(cli).current_dir(&f.0).args(["build","main.hue","--backend","c","--release","--out"])
        .arg(&executable).output().unwrap();
    assert!(result.status.success(),"{}\n{}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    fs::remove_file(f.0.join("main.hue")).unwrap();
    assert_eq!(Command::new(executable).current_dir(&f.0).status().unwrap().code(),Some(0));
}

fn scoped_output_fixture()->Fixture {
    let f=Fixture::new();
    let example=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/associated_scoped_witness");
    for name in ["main.hue","protocol.hue","model.hue","a.hue","b.hue","selected_b.hue"] {
        fs::copy(example.join(name),f.0.join(name)).unwrap();
    }
    f
}

#[test]
fn scoped_associated_outputs_never_select_by_output_constraint() {
    let f=scoped_output_fixture();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
    let app=f.0.join("main.hue");
    let controls=[
        ("use protocol::{Graph,get,get32};use model::Counter;use a as A;use b as B;fn main(){let c=Counter{value:0};let x=get32(&c);}","matches more than one implementation"),
        ("use protocol::{Graph,get32};use model::Counter;use a as A;use b as B;use impl B::Graph<u32> for Counter;fn main(){let c=Counter{value:0};let x=get32(&c);}","selected implementation does not satisfy"),
        ("use protocol::{Graph,get32};use model::Counter;use a as A;use b as B;use impl B::Graph<u32>[Node=u32] for Counter;fn main(){}","selected implementation does not satisfy"),
        ("use protocol::{Graph,get32};use model::Counter;use b as B;use a::marker as hidden_marker;fn main(){let c=Counter{value:0};let x=get32(&c);}","selected implementation does not satisfy"),
        ("use protocol::Graph;use model::Counter;use a as A;use b as B;fn main(){let x:Counter[Node]=7;}","ambiguous"),
        ("use protocol::{Graph,get32};use model::Counter;use a as A;use b as B;use impl A::Graph<u32> for Counter;use impl B::Graph<u32> for Counter;fn main(){}","use impl selection"),
    ];
    for (source,expected) in controls {
        fs::write(&app,source).unwrap();let rejected=f.verify(false);
        assert!(rejected["diagnostics"].to_string().contains(expected),"{expected}: {rejected}");
    }
    // Same owner and caller input is an overlap regardless of output choice.
    let provider=f.0.join("a.hue");
    let prior=fs::read_to_string(&provider).unwrap();
    fs::write(&provider,format!("{prior}\npub impl Graph<u32>[Node=u16] for Counter {{fn node(&self,input:u32)->u16{{1}}}}")).unwrap();
    fs::write(&app,"use protocol::Graph;use a as A;fn main(){}").unwrap();
    let overlap=f.verify(false);
    assert!(overlap["diagnostics"].to_string().contains("overlapping implementation"),"{overlap}");
}

#[test]
#[ignore="requires native C tools"]
fn scoped_associated_outputs_source_free_native() {
    let f=scoped_output_fixture();
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let executable=f.0.join(if cfg!(windows){"scoped-output.exe"}else{"scoped-output"});
    let output=Command::new(cli).current_dir(&f.0).args(["build","main.hue","--backend","c","--release","--out"]).arg(&executable).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    for name in ["main.hue","protocol.hue","model.hue","a.hue","b.hue","selected_b.hue"] {fs::remove_file(f.0.join(name)).unwrap();}
    assert_eq!(Command::new(executable).current_dir(&f.0).status().unwrap().code(),Some(0));
}

fn constrained_output_fixture()->Fixture {
    let f=Fixture::new();
    let example=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/associated_output_constraints");
    for name in ["main.hue","protocol.hue"]{fs::copy(example.join(name),f.0.join(name)).unwrap();}
    f
}

#[test]
fn declared_output_defaults_inference_and_bounds_use_actual_types(){
    let f=constrained_output_fixture();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
    let app=f.0.join("main.hue");
    let controls=[
        ("trait Maker[Item:Copy]{fn tag(&self)->u32;} struct Counter{value:u32} struct Owned{value:@u32} impl Maker[Owned] for Counter{fn tag(&self)->u32{1}} fn main(){}","violates declared Copy bound"),
        ("trait Marker{fn tag(&self)->u32;} trait Maker[Item:Marker]{fn tag(&self)->u32;} struct Counter{value:u32} impl Maker[u32] for Counter{fn tag(&self)->u32{1}} fn main(){}","violates declared bound"),
        ("trait Maker[Item:Missing]{fn tag(&self)->u32;} fn main(){}","bound is not a visible trait"),
        ("trait Maker[Item]{fn tag(&self)->u32;} struct Counter{value:u32} impl Maker[_] for Counter{fn tag(&self)->u32{1}} fn main(){}","cannot infer associated output"),
        ("trait Maker[Item]{fn first(&self)->Item;fn second(&self)->Item;} struct Counter{value:u32} impl Maker[_] for Counter{fn first(&self)->u32{1}fn second(&self)->u16{1}} fn main(){}","conflicting associated output types"),
        ("trait Maker[A=B,B=A]{fn tag(&self)->u32;} struct Counter{value:u32} impl Maker for Counter{fn tag(&self)->u32{1}} fn main(){}","cyclic or unresolved default"),
        ("trait Inner<T>[Out]{fn make(&self,t:T)->Out;} trait Maker[Item:Inner<u32>[Out=u32]]{fn tag(&self)->u32;} struct Counter{value:u32} impl Inner<u32>[Out=u16] for Counter{fn make(&self,t:u32)->u16{1}} impl Maker[Counter] for Counter{fn tag(&self)->u32{1}} fn main(){}","violates declared bound"),
    ];
    for (source,expected) in controls {
        fs::write(&app,source).unwrap();let rejected=f.verify(false);
        assert!(rejected["diagnostics"].to_string().contains(expected),"{expected}: {rejected}");
    }
}

#[test]
fn associated_output_trait_bound_uses_selected_provider_before_output_equality(){
    let f=scoped_output_fixture();let app=f.0.join("main.hue");
    let source="use protocol::Graph;use model::Counter;use a as A;use b as B;use impl B::Graph<u32> for Counter;trait Holder[Item:Graph<u32>[Node=u16]]{fn tag(&self)->u32;}struct HolderType{value:u32}impl Holder[Counter] for HolderType{fn tag(&self)->u32{1}}fn main(){}";
    fs::write(&app,source).unwrap();assert_eq!(f.verify(true)["status"],"VERIFIED");
    fs::write(&app,source.replace("use impl B::Graph","use impl A::Graph")).unwrap();
    let wrong=f.verify(false);assert!(wrong["diagnostics"].to_string().contains("violates declared bound"),"{wrong}");
    fs::write(&app,source.replace("use impl B::Graph<u32> for Counter;","")).unwrap();
    let ambiguous=f.verify(false);assert!(ambiguous["diagnostics"].to_string().contains("matches more than one implementation"),"{ambiguous}");
}

#[test]
#[ignore="requires native C tools"]
fn declared_output_defaults_inference_source_free_native(){
    let f=constrained_output_fixture();
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let executable=f.0.join(if cfg!(windows){"constrained-output.exe"}else{"constrained-output"});
    let output=Command::new(cli).current_dir(&f.0).args(["build","main.hue","--backend","c","--release","--out"]).arg(&executable).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    for name in ["main.hue","protocol.hue"]{fs::remove_file(f.0.join(name)).unwrap();}
    assert_eq!(Command::new(executable).current_dir(&f.0).status().unwrap().code(),Some(0));
}

fn input_parameter_fixture()->Fixture {
    let f=Fixture::new();
    let example=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/trait_input_parameters");
    for name in ["main.hue","protocol.hue"]{fs::copy(example.join(name),f.0.join(name)).unwrap();}
    f
}
#[test]
fn named_and_default_caller_inputs_select_exact_applications_and_validate_bounds(){
    let f=input_parameter_fixture();assert_eq!(f.verify(true)["status"],"VERIFIED");
    let app=f.0.join("main.hue");let valid=fs::read_to_string(&app).unwrap();
    let controls=[
        (valid.replace("Convert<Input=u16>[Out=u16]","Convert<Unknown=u16>[Out=u16]"),"unknown named or excessive caller input"),
        (valid.replace("Convert<Input=u16>[Out=u16]","Convert<Input=u16,Input=u32>[Out=u16]"),"specified more than once"),
        ("trait Plain<Input:Copy>{fn tag(&self)->u32;} struct Counter{value:u32} impl Plain for Counter{fn tag(&self)->u32{1}}fn main(){}".to_owned(),"needs 1 caller input arguments"),
        ("trait Plain<Input:Copy>{fn tag(&self)->u32;} struct Counter{value:u32} struct Owned{value:@u32} impl Plain<Owned> for Counter{fn tag(&self)->u32{1}}fn main(){}".to_owned(),"caller input 'Input' violates declared Copy bound"),
        ("trait Marker{fn tag(&self)->u32;} trait Plain<Input:Marker>[Out=u32]{fn tag(&self)->Out;} struct Counter{value:u32} impl Plain<u32> for Counter{fn tag(&self)->u32{1}}fn main(){}".to_owned(),"caller input 'Input' (u32) violates declared bound"),
        ("trait Plain<A=B,B=A>{fn tag(&self)->u32;} struct Counter{value:u32} impl Plain for Counter{fn tag(&self)->u32{1}}fn main(){}".to_owned(),"cyclic/unresolved default"),
        ("trait Plain<Input=Out>[Out=u32]{fn tag(&self)->u32;} struct Counter{value:u32} impl Plain for Counter{fn tag(&self)->u32{1}}fn main(){}".to_owned(),"cyclic/unresolved default"),
        ("trait Plain<Input:Missing>{fn tag(&self)->u32;} fn main(){}".to_owned(),"bound is not a visible trait"),
    ];
    for (source,expected) in controls{
        fs::write(&app,source).unwrap();let rejected=f.verify(false);assert!(rejected["diagnostics"].to_string().contains(expected),"{expected}: {rejected}");
    }
}
#[test]
fn named_caller_input_use_impl_preserves_scoped_witness(){
    let f=scoped_output_fixture();let app=f.0.join("main.hue");let valid=fs::read_to_string(&app).unwrap();
    fs::write(&app,valid.replace("A::Graph<u32>[Node=u32]","A::Graph<Input=u32>[Node=u32]")).unwrap();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
    let protocol=f.0.join("protocol.hue");let source=fs::read_to_string(&protocol).unwrap();
    fs::write(&protocol,source.replace("trait Graph<Input>","trait Graph<Input=u32>")).unwrap();
    fs::write(&app,valid.replace("A::Graph<u32>[Node=u32]","A::Graph[Node=u32]")).unwrap();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
}
#[test]
#[ignore="requires native C tools"]
fn named_default_caller_inputs_source_free_native(){
    let f=input_parameter_fixture();
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let executable=f.0.join(if cfg!(windows){"input-parameters.exe"}else{"input-parameters"});
    let output=Command::new(cli).current_dir(&f.0).args(["build","main.hue","--backend","c","--release","--out"]).arg(&executable).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    for name in ["main.hue","protocol.hue"]{fs::remove_file(f.0.join(name)).unwrap();}
    assert_eq!(Command::new(executable).current_dir(&f.0).status().unwrap().code(),Some(0));
}

#[test]
fn trait_parameter_defaults_and_bound_types_cannot_capture_other_module_names(){
    let f=input_parameter_fixture();let app=f.0.join("main.hue");let protocol=f.0.join("protocol.hue");
    // Declaration-local aliases are legitimate evidence, not caller names.
    fs::write(&protocol,"pub struct Actual{pub value:u32}type Local=Actual;pub trait Marker<Input>{pub fn tag(&self)->u32;}pub trait Source[Item=Local]{pub fn make(&self)->Item;}pub trait Factory<Input=Local>{pub fn make(&self,input:Input)->Input;}pub trait Checked[Item:Marker<Local>]{pub fn tag(&self)->u32;}").unwrap();
    fs::write(&app,"use protocol::{Source,Factory,Marker,Checked};struct Local{other:u8}struct Counter{value:u32}impl Source for Counter{fn make(&self)->protocol::Actual{protocol::Actual{value:7}}}impl Factory for Counter{fn make(&self,input:protocol::Actual)->protocol::Actual{input}}impl Marker<protocol::Actual> for Counter{fn tag(&self)->u32{1}}impl Checked[Counter] for Counter{fn tag(&self)->u32{7}}fn main(){}").unwrap();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
    for declaration in [
        "pub trait Source<Input=Missing>{pub fn tag(&self)->u32;}",
        "pub trait Source[Item=Missing]{pub fn tag(&self)->u32;}",
    ]{
        fs::write(&protocol,declaration).unwrap();
        fs::write(&app,"use protocol::Source;struct Missing{value:u32}struct Counter{value:u32}impl Source for Counter{fn tag(&self)->u32{7}}fn main(){}").unwrap();
        let rejected=f.verify(false);assert!(rejected["diagnostics"].to_string().contains("unknown type 'Missing' in its declaration scope"),"{rejected}");
        fs::write(&app,"use protocol::Source;fn main(){}").unwrap();
        let unused=f.verify(false);assert!(unused["diagnostics"].to_string().contains("unknown type 'Missing' in its declaration scope"),"{unused}");
    }
    fs::write(&protocol,"pub trait Marker<Input>{pub fn tag(&self)->u32;}pub trait Source[Item:Marker<Missing>]{pub fn tag(&self)->u32;}").unwrap();
    fs::write(&app,"use protocol::{Source,Marker};struct Missing{value:u32}struct Counter{value:u32}impl Marker<Missing> for Counter{fn tag(&self)->u32{1}}impl Source[Counter] for Counter{fn tag(&self)->u32{7}}fn main(){}").unwrap();
    let rejected=f.verify(false);assert!(rejected["diagnostics"].to_string().contains("unknown type 'Missing' in its declaration scope"),"{rejected}");
    // A type parameter is not a nominal generic type constructor.
    fs::write(&protocol,"pub trait Source<T,Input=T<u32>>{pub fn tag(&self)->u32;}").unwrap();
    fs::write(&app,"use protocol::Source;struct T<X>{value:X}struct Counter{value:u32}impl Source<u16> for Counter{fn tag(&self)->u32{7}}fn main(){}").unwrap();
    let rejected=f.verify(false);
    assert!(rejected["diagnostics"].to_string().contains("unknown type 'T' in its declaration scope"),"{rejected}");
}

#[test]
fn associated_default_projection_uses_declaration_scope_or_exact_parameter_bound(){
    let f=input_parameter_fixture();let app=f.0.join("main.hue");let protocol=f.0.join("protocol.hue");
    let consumer="use protocol::{Base,Source};trait Local[Out]{fn get(&self)->Out;}impl Local[u32] for Base{fn get(&self)->u32{self.value}}struct Counter{value:u32}impl Source for Counter{fn make(&self)->u32{7}}fn main(){}";
    fs::write(&protocol,"pub struct Base{pub value:u32}pub trait Source[Item=Base[Out]]{pub fn make(&self)->Item;}").unwrap();
    fs::write(&app,consumer).unwrap();
    let rejected=f.verify(false);assert!(rejected["diagnostics"].to_string().contains("no in-scope trait in its declaration scope"),"{rejected}");
    // A real declaration-local trait supplies its output. The caller's
    // independent same-named output trait is not a competing witness.
    fs::write(&protocol,"pub struct Base{pub value:u32}pub trait Declared[Out]{pub fn get(&self)->Out;}impl Declared[u32] for Base{fn get(&self)->u32{self.value}}pub trait Source[Item=Base[Out]]{pub fn make(&self)->Item;}").unwrap();
    fs::write(&app,consumer.replace("Local[u32]","Local[u16]").replace("fn get(&self)->u32{self.value}","fn get(&self)->u16{1}")).unwrap();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
    // The selected exported provider can be visible only to the
    // declaration module, not to the implementor consuming its default.
    fs::write(&protocol,"pub struct Base{pub value:u32}pub trait Declared[Out]{pub fn get(&self)->Out;}").unwrap();
    fs::write(f.0.join("scope_provider.hue"),"use protocol::{Base,Declared};pub impl Declared[u32] for Base{fn get(&self)->u32{self.value}}").unwrap();
    fs::write(f.0.join("scope_decl.hue"),"use protocol::{Base,Declared};use scope_provider as P;use impl P::Declared for Base;pub trait Source[Item=Base[Out]]{pub fn make(&self)->Item;}").unwrap();
    fs::write(&app,consumer.replace("use protocol::{Base,Source};","use protocol::Base;use scope_decl::Source;").replace("Local[u32]","Local[u16]").replace("fn get(&self)->u32{self.value}","fn get(&self)->u16{1}")).unwrap();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
    // A parameter's own interface determines its projection; an unrelated
    // output with the same name cannot overcome that selection.
    fs::write(&protocol,"pub trait Declared[Out]{pub fn get(&self)->Out;}pub trait Source<Input:Declared>[Item=Input[Out]]{pub fn make(&self)->Item;}").unwrap();
    fs::write(&app,"use protocol::{Declared,Source};struct Base{value:u32}struct Counter{value:u32}impl Declared[u32] for Base{fn get(&self)->u32{self.value}}trait Other[Out]{fn get(&self)->Out;}impl Other[u16] for Base{fn get(&self)->u16{1}}impl Source<Base> for Counter{fn make(&self)->u32{7}}fn main(){}").unwrap();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
}

fn trait_where_fixture()->Fixture {
    let f=Fixture::new();
    let example=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/trait_where_constraints");
    for name in ["main.hue","protocol.hue"]{fs::copy(example.join(name),f.0.join(name)).unwrap();}
    f
}
#[test]
fn trait_and_impl_where_constraints_check_actual_witnesses(){
    let f=trait_where_fixture();assert_eq!(f.verify(true)["status"],"VERIFIED");
    let app=f.0.join("main.hue");
    let controls=[
        ("trait Ready{fn ready(&self)->u32;}trait Plain{fn tag(&self)->u32;}struct C{value:u32}impl Plain for C where Self:Ready{fn tag(&self)->u32{1}}fn main(){}","implementation where predicate"),
        ("trait Plain where Self:Copy{fn tag(&self)->u32;}struct Owned{value:@u32}impl Plain for Owned{fn tag(&self)->u32{1}}fn main(){}","trait where predicate violates declared Copy bound"),
        ("trait A{fn tag(&self)->u32;}struct C{value:u32}impl A for C where Self:A{fn tag(&self)->u32{1}}fn main(){}","cyclic implementation"),
        ("trait A{fn a(&self)->u32;}trait B{fn b(&self)->u32;}struct C{value:u32}impl A for C where Self:B{fn a(&self)->u32{1}}impl B for C where Self:A{fn b(&self)->u32{1}}fn main(){}","cyclic implementation"),
        ("trait Wrap[Out]{fn tag(&self)->u32;}struct Boxed<T>{value:T}struct Owned{value:@u32}impl<T:Copy> Wrap[T] for Boxed<T>{fn tag(&self)->u32{1}}fn read(x:&Boxed<Owned>)->u32{x.tag()}fn main(){}","implementation parameter 'T' violates declared Copy bound"),
        ("trait Wrap[Out]{fn tag(&self)->u32;}struct C{value:u32}impl<T=U,U=T> Wrap[T] for C{fn tag(&self)->u32{1}}fn read(x:&C)->u32{x.tag()}fn main(){}","cyclic or unresolved implementation parameter default"),
        ("trait A[Item]{fn a(&self)->Item;}trait B[Item]{fn b(&self)->Item;}trait Holder<Input>[Out=Input[Item]]where Input:A,Input:B{fn make(&self)->Out;}struct C{value:u32}impl A[u32] for C{fn a(&self)->u32{1}}impl B[u16] for C{fn b(&self)->u16{1}}impl Holder<C> for C{fn make(&self)->u32{1}}fn main(){}","ambiguous associated output 'Item' across declared parameter bounds"),
        ("trait A where Missing:Copy{fn tag(&self)->u32;}fn main(){}","unknown type 'Missing'"),
        ("enum Shape{Circle{radius:f32},Rect{width:f32}}trait Area{fn area(&self)->f32;}impl Area for Shape where Self:Copy{fn area(&self:Shape::Circle)->f32{self.radius}fn area(&self:Shape::Rect)->f32{self.width}}fn main(){}","grouped variant implementation need standalone"),
        ("trait Wrap[Out]{fn tag(&self)->u32;}struct Boxed<T>{value:T}impl<T:Copy> Wrap[T] for Boxed<T>{fn tag(&self)->u32{1}}impl<T> Wrap[T] for Boxed<T> where T:Copy{fn tag(&self)->u32{2}}fn read(x:&Boxed<u32>)->u32{x.tag()}fn main(){}","overlapping implementation"),
    ];
    for (source,expected) in controls{
        fs::write(&app,source).unwrap();let rejected=f.verify(false);
        assert!(rejected["diagnostics"].to_string().contains(expected),"{expected}: {rejected}");
    }
    // Recursive unconditional associated obligations remain distinct from
    // a conditional implementation that attempts to prove its own premise.
    fs::write(&app,"trait Loop[Item:Loop]{fn tag(&self)->u32;}struct C{value:u32}impl Loop[C] for C{fn tag(&self)->u32{1}}fn main(){}").unwrap();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
    fs::write(&app,"enum Shape{Circle{radius:f32}}trait Area{fn area(&self)->f32;}impl Area for Shape::Circle where Self:Copy{fn area(&self)->f32{self.radius}}fn main(){}").unwrap();
    assert_eq!(f.verify(true)["status"],"VERIFIED");
    let subset="enum Shape{Circle{radius:f32},Rect{width:f32},Idle}trait Area where Shape[Circle]:Copy,Shape[Circle,Rect]:Copy{fn area(&self)->f32;}struct C{value:f32}impl Area for C{fn area(&self)->f32{self.value}}fn main(){}";
    fs::write(&app,subset).unwrap();assert_eq!(f.verify(true)["status"],"VERIFIED");
    fs::write(&app,subset.replace("Shape[Circle]:Copy","Shape[Missing]:Copy")).unwrap();
    let rejected=f.verify(false);assert!(rejected["diagnostics"].to_string().contains("Missing"),"{rejected}");
}
#[test]
#[ignore="requires native C tools"]
fn trait_where_constraints_source_free_native(){
    let f=trait_where_fixture();
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let executable=f.0.join(if cfg!(windows){"trait-where.exe"}else{"trait-where"});
    let output=Command::new(cli).current_dir(&f.0).args(["build","main.hue","--backend","c","--release","--out"]).arg(&executable).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    for name in ["main.hue","protocol.hue"]{fs::remove_file(f.0.join(name)).unwrap();}
    assert_eq!(Command::new(executable).current_dir(&f.0).status().unwrap().code(),Some(0));
}

fn pair_associated_fixture()->Fixture {
    let f=Fixture::new();
    let example=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/pair_associated_bounds");
    for name in ["main.hue","protocol.hue","model.hue","a.hue","b.hue"]{fs::copy(example.join(name),f.0.join(name)).unwrap();}
    f
}
#[test]
fn independent_pair_bounds_select_both_input_applications_before_output_equality(){
    let f=pair_associated_fixture();assert_eq!(f.verify(true)["status"],"VERIFIED");
    let app=f.0.join("main.hue");let valid=fs::read_to_string(&app).unwrap();
    for (source,expected) in [
        (valid.replace("use impl A::Graph<u32> for Counter;",""),"first generic trait bound"),
        (valid.replace("use impl A::Graph<u32> for Counter;","use impl B::Graph<u32> for Counter;"),"does not satisfy its associated output constraint"),
        (valid.replace("use impl A::Graph<u16> for Counter;",""),"second generic trait bound"),
        (valid.replace("use impl A::Graph<u16> for Counter;","use impl B::Graph<u16> for Counter;"),"does not satisfy its associated output constraint"),
        (valid.replace("use impl A::Graph<u32> for Counter;","use impl B::Graph<u32> for Counter;").replace("use impl A::Graph<u16> for Counter;",""),"second generic trait bound"),
    ]{
        fs::write(&app,source).unwrap();let rejected=f.verify(false);assert!(rejected["diagnostics"].to_string().contains(expected),"{expected}: {rejected}");
    }
    fs::write(&app,"use protocol::both;use model::Counter;use b as B;use a::marker;fn main(){let c=Counter{value:0};let p=both(c,c);}").unwrap();
    // Load A without importing its provider module; the visible B's output
    // constraints cannot choose the hidden A.
    let provider=f.0.join("a.hue");let src=fs::read_to_string(&provider).unwrap();fs::write(&provider,format!("{src}
pub fn marker()->u32{{1}}")).unwrap();
    let rejected=f.verify(false);assert!(rejected["diagnostics"].to_string().contains("does not satisfy its associated output constraint"),"{rejected}");
    // Even with no output-valid executable pair, keep the selected witness
    // constraint error rather than silently reporting only missing functions.
    fs::write(&app,"use protocol::both;use model::Counter;use b as B;fn main(){let c=Counter{value:0};let p=both(c,c);}").unwrap();
    let rejected=f.verify(false);assert!(rejected["diagnostics"].to_string().contains("does not satisfy its associated output constraint"),"{rejected}");
}
#[test]
#[ignore="requires native C tools"]
fn independent_pair_associated_bounds_source_free_native(){
    let f=pair_associated_fixture();
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let executable=f.0.join(if cfg!(windows){"pair-bounds.exe"}else{"pair-bounds"});
    let output=Command::new(cli).current_dir(&f.0).args(["build","main.hue","--backend","c","--release","--out"]).arg(&executable).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    for name in ["main.hue","protocol.hue","model.hue","a.hue","b.hue"]{fs::remove_file(f.0.join(name)).unwrap();}
    assert_eq!(Command::new(executable).current_dir(&f.0).status().unwrap().code(),Some(0));
}

#[test]
fn unused_associated_template_validates_dependent_signature_without_actual_witness(){
    let f=Fixture::new();let app=f.0.join("main.hue");
    let single="trait Iter[Item]{fn next(&self)->Item;} fn get<I:Iter>(value:&I)->I[Item]{value.next()} fn main(){}";
    let pair="trait Graph<Input>[Node]{fn node(self,input:Input)->Node;} fn both<A:Graph<u32>[Node=u32],B:Graph<u16>[Node=u16]>(a:A,b:B)->(A[Node],B[Node]){(a.node(7),b.node(11))} fn main(){}";
    for valid in [single.to_owned(),single.replace("I[Item]","I::Item"),pair.to_owned()] {
        fs::write(&app,valid).unwrap();assert_eq!(f.verify(true)["status"],"VERIFIED");
    }
    for invalid in [
        single.replace("I[Item]","I[Missing]"),
        single.replace("I[Item]","I::Missing"),
        single.replace("I[Item]","J[Item]"),
        single.replace("I[Item]","UnknownType"),
        pair.replace("B[Node]","B[Missing]"),
        "trait Iter[Item]{fn next(&self)->Item;} trait Other[Item]{fn other(&self)->Item;} fn get<I:Iter>(value:&I)->Other::Item<I>{value.next()} fn main(){}".to_owned(),
        "trait Iter[Item]{fn next(&self)->Item;} fn get<I:Iter,J:Copy>(value:&I)->J[Item]{value.next()} fn main(){}".to_owned(),
    ] {
        fs::write(&app,invalid).unwrap();let result=f.verify(false);assert_eq!(result["status"],"REJECTED","{result}");assert!(!result["diagnostics"].as_array().unwrap().is_empty(),"{result}");
    }
}
