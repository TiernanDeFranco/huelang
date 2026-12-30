use serde_json::Value;
use std::{fs,path::PathBuf,process::Command,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture {
    fn new()->Self{
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let path=std::env::temp_dir().join(format!("hue-inherent-associated-{}-{}-{}",
            std::process::id(),std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos(),
            NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();Self(path)
    }
    fn write(&self,name:&str,source:&str){fs::write(self.0.join(name),source).unwrap();}
    fn verify(&self,expected:bool)->Value{
        let result=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&self.0)
            .args(["verify","main.hue","--deny-trust","--deny-unchecked","--shared-cache","cache","--json"])
            .output().unwrap();
        let report:Value=serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(result.status.success(),expected,"{report}");
        report
    }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

#[test]
fn generic_record_associated_calls_preserve_parameter_order_and_cache_identity(){
    let f=Fixture::new();
    let source=r"
        pub struct Pair<A,B>{pub a:A,pub b:B}
        impl<B,A> Pair<A,B>{
            pub fn new(a:A,b:B)->Self{Pair{a:a,b:b}}
        }
        pub struct Buffer<T;N>{pub data:[T;N]}
        impl<T;N> Buffer<T;N>{
            pub fn filled(value:T)->Self{Buffer{data:[value;N]}}
        }
    ";
    f.write("model.hue",source);
    f.write("main.hue",r"
        use pkg::model::{Pair,Buffer};
        fn main()->i32{
            let p=Pair::<i32,u8>::new(42,7);
            if p.a!=42 || p.b!=7{return 1;}
            let b=Buffer::<u16;2*3>::filled(23);
            if b.data[5]!=23{return 2;} 0
        }
    ");
    f.verify(true);
    let warm=f.verify(true);
    assert!(warm["verification_cache"]["persistent"]["hits"].as_u64().unwrap_or(0)>0,"{warm}");
    f.write("model.hue",&source.replace("impl<B,A>","impl<A,B>"));
    let edit=f.verify(true);
    assert!(edit["verification_cache"]["persistent"]["misses"].as_u64().unwrap_or(0)>0,"{edit}");
    f.write("main.hue",r"
        use pkg::model::Pair;
        fn main()->i32{let p=Pair::<i32>::new(42,7);p.a}
    ");
    f.verify(false);
}

#[test]
fn generic_associated_functions_reject_wrong_visibility_and_arguments(){
    let f=Fixture::new();
    f.write("model.hue",r"
        pub struct Cell<T>{pub x:T}
        impl<T> Cell<T>{
            fn private(x:T)->Self{Cell{x:x}}
            pub fn new(x:T)->Self{Cell{x:x}}
        }
    ");
    for source in [
        "use pkg::model::Cell; fn main()->i32 {let c=Cell::<i32>::private(1);c.x}",
        "use pkg::model::Cell; fn main()->i32 {let c=Cell::<i32>::new(1,2);c.x}",
        "use pkg::model::Cell; fn main()->i32 {let c=Cell::<i32>::new(true);c.x}",
        "use pkg::model::Cell; fn main()->i32 {let c=Cell::<i32>::missing(1);c.x}",
    ]{
        f.write("main.hue",source);f.verify(false);
    }
}

#[test]
fn symbolic_capacity_associated_calls_request_exact_instances_and_reject_overflow(){
    let f=Fixture::new();
    let source=r"
        struct Buffer<T;N>{data:[T;N]}
        impl<T;N> Buffer<T;N>{
            fn filled(value:T)->Self{Buffer{data:[value;N]}}
            fn refill(&self,value:T)->Self{Buffer::<T;N>::filled(value)}
        }
        fn make<T:Copy;N>(value:T)->Buffer<T;N*2>{
            Buffer::<T;N*2>::filled(value)
        }
        fn selector_only<;N>()->i32{
            let b=Buffer::<i32;N+1>::filled(42);
            b.data[0]
        }
        fn main()->i32{
            let b=make::<i32;3>(7);let q=b.refill(9);
            if q.data[5]!=9 || selector_only::<7>()!=42{return 1;}0
        }
    ";
    f.write("main.hue",source);f.verify(true);f.verify(true);
    f.write("main.hue",&source.replace("N*2","N*3").replace("q.data[5]","q.data[8]"));
    f.verify(true);
    f.write("main.hue",&source.replace("make::<i32;3>","make::<i32;4096>"));
    f.verify(false);
}

#[test]
fn independent_associated_method_parameters_infer_after_receiver_prefix(){
    let f=Fixture::new();
    let source=r"
        struct ResultPair<A,B>{a:A,b:B}
        struct Factory<T>{value:T}
        struct Phantom<U>{value:i32}
        impl<T> Factory<T>{
            fn pair<U:Copy>(a:T,b:U)->ResultPair<T,U>{ResultPair{a:a,b:b}}
            fn phantom<U:Copy>()->Phantom<U>{Phantom{value:0}}
        }
        struct Plain{unused:u8}
        impl Plain{fn wrap<U:Copy>(value:U)->Factory<U>{Factory{value:value}}}
        fn main()->i32{
            let a=Factory::<i32>::pair(42,true);
            let b=Plain::wrap(7);
            if a.a!=42 || !a.b || b.value!=7{return 1;}0
        }
    ";
    f.write("main.hue",&source);f.verify(true);f.verify(true);
    f.write("main.hue",&source.replace("Factory::<i32>::pair(42,true)","Factory::<i32>::pair(true,42)"));
    f.verify(false);
    f.write("main.hue",&source.replace("fn pair<U:Copy>","fn pair<T:Copy>"));
    f.verify(false);
    f.write("main.hue",&source.replace("let b=Plain::wrap(7);","let b=Plain::wrap(7);let _p=Factory::<i32>::phantom();"));
    f.verify(false);
}

#[test]
fn explicit_method_types_and_plain_type_calls_preserve_checked_arity(){
    let f=Fixture::new();
    let source=r"
        struct Cell<T>{value:T}
        struct Phantom<U>{value:i32}
        impl<T> Cell<T>{
            fn phantom<U:Copy>()->Phantom<U>{Phantom{value:8}}
            fn pass<U:Copy>(u:U)->U{u}
        }
        fn direct<T:Copy>(x:T)->T{x}
        fn main()->i32{
            let a=Cell::<i32>::phantom::<u8>();
            let b=Cell::<i32>::pass::<u16>(7);
            if a.value!=8 || b!=7 || direct::<u32>(9)!=9{return 1;}0
        }
    ";
    f.write("main.hue",source);f.verify(true);f.verify(true);
    f.write("main.hue",&source.replace("phantom::<u8>","phantom::<u8,u16>"));f.verify(false);
    f.write("main.hue",&source.replace("pass::<u16>(7)","pass::<u16>(true)"));f.verify(false);
    f.write("main.hue",&source.replace("direct::<u32>(9)","direct::<u32,u8>(9)"));f.verify(false);
}

#[test]
fn bare_explicit_type_selectors_are_resolved_by_the_callee() {
    let f=Fixture::new();
    let source=r"
        use pkg::model::Item;
        fn direct<T:Copy>(x:T)->T{x}
        fn forward<T:Copy>(x:T)->T{direct::<T>(x)}
        fn count<T:Copy;N>(x:T)->[T;N]{let y=direct::<T>(x);[y;N]}
        fn capacity<;N>()->usize{N}
        fn nested<;N>()->usize {capacity::<N>()}
        fn main()->i32{
            let a=direct::<Item>(Item{x:42});
            let b=forward(a);
            let c=count::<i32;3>(7);
            if b.x!=42 || c[2]!=7 || nested::<4>()!=4{return 1;}0
        }
    ";
    f.write("model.hue","pub struct Item{pub x:i32}");
    f.write("main.hue",source);f.verify(true);f.verify(true);
    f.write("model.hue","pub struct Item{pub x:bool}");f.verify(false);
    f.write("model.hue","pub struct Item{pub x:i32}");f.verify(true);
    f.write("main.hue",&source.replace("direct::<Item>","direct::<Missing>"));f.verify(false);
    f.write("main.hue",&source.replace("direct::<Item>","direct::<Item,Item>"));f.verify(false);
    f.write("main.hue",&source.replace("capacity::<N>()","capacity::<Item>()"));f.verify(false);
}

#[test]
fn concrete_and_partially_generic_associated_heads_match_exact_types() {
    let f=Fixture::new();
    let model=r"
        pub struct Cell<A,B>{pub a:A,pub b:B}
        pub struct First{pub x:i32}
        pub struct Second{pub x:i32}
        impl<T> Cell<T,u8>{pub fn new(a:T)->Self{Cell{a:a,b:8}}}
        impl<T> Cell<T,u16>{pub fn new(a:T)->Self{Cell{a:a,b:16}}}
        impl Cell<First,bool>{pub fn identify()->i32{21}}
        impl Cell<Second,bool>{pub fn identify()->i32{22}}
        impl Cell<i32,bool>{pub fn from<U:Copy>(a:i32,_extra:U)->Self{Cell{a:a,b:true}}}
    ";
    let source=r"
        use pkg::model::{Cell,First,Second};
        fn forward<T:Copy>(a:T)->Cell<T,u8>{Cell::<T,u8>::new(a)}
        fn main()->i32{
            let a=forward(42);let b=Cell::<i32,u16>::new(42);
            let c=Cell::<i32,bool>::from::<u16>(9,4);
            if a.b!=8 || b.b!=16 || !c.b || Cell::<First,bool>::identify()!=21 || Cell::<Second,bool>::identify()!=22{return 1;}0
        }
    ";
    f.write("model.hue",model);f.write("main.hue",source);f.verify(true);f.verify(true);
    f.write("main.hue",&source.replace("Cell::<First,bool>::identify()","Cell::<i32,bool>::identify()"));f.verify(false);
    f.write("main.hue",source);
    f.write("model.hue",&model.replace("Cell<T,u16>","Cell<T,u8>"));f.verify(false);
    f.write("model.hue",&model.replace("pub fn identify()->i32{21}","fn identify()->i32{21}"));f.verify(false);
    f.write("model.hue",model);f.verify(true);
}
