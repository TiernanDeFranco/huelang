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
