use hue::{Session,Settings,native,ffi::LinkKind,target::SourceOs};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new()->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let p=std::env::temp_dir().join(format!("hue-gpu-provider-links-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&p).unwrap();Self(p)
    }
    fn check(&self,os:SourceOs,source:&str)->hue::Check {
        let p=self.0.join("main.hue");fs::write(&p,source).unwrap();
        let mut session=Session::default();session.set_source_os(os);
        let checked=session.check(&p,Settings::default());
        assert!(checked.diagnostics.is_empty(),"{source}: {:#?}",checked.diagnostics);checked
    }
}
impl Drop for Fixture {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

fn links(source:&native::NativeSource,name:&str,kind:LinkKind){
    let found:Vec<_>=source.links.iter().filter(|l|l.name==name).collect();
    assert_eq!(found.len(),1,"duplicate or missing library {name}");
    assert_eq!(found[0].kind,kind);assert!(found[0].dll_name.is_none());
}
fn no_gpu_link(source:&native::NativeSource){
    assert!(!source.links.iter().any(|l|matches!(l.name.as_str(),"vulkan-1"|"vulkan"|"hue_d3d12")));
}
fn provider_source(source:&native::NativeSource,backend:&str){
    let adapter=format!("hue_{backend}.c");let map=format!("map_{backend}.c");
    for file in [&adapter,&map] {
        assert_eq!(source.c_sources.iter().filter(|(p,_)|p.file_name().and_then(|n|n.to_str())==Some(file.as_str())).count(),1,"{file}");
    }
}
fn prepare(backend:&str)->String{
    // Native plan witness only: no fake shader execution. The unmodified real
    // gpu_map and typed-map examples are separate GPU execution regressions.
    format!(r#"use std::gpu;
use std::gpu::{backend};
@fn main()->i32 {{let words:[u32;1]=[0];let mut status:i32=0;
let k={backend}::prepare@(&words,1,1,&mut status);
if k.is_null(){{return status;}}gpu::close(k);0}}"#)
}
#[test]
fn reached_provider_has_only_its_target_loader_in_native_plan(){
    let f=Fixture::new();
    for (os,backend,name) in [(SourceOs::Windows,"vulkan","vulkan-1"),(SourceOs::Linux,"vulkan","vulkan"),(SourceOs::Windows,"d3d12","hue_d3d12")] {
        let c=f.check(os,&prepare(backend));let source=native::emit(&c).unwrap();
        links(&source,name,LinkKind::Dynamic);provider_source(&source,backend);
        assert_eq!(source.links.iter().filter(|l|matches!(l.name.as_str(),"vulkan-1"|"vulkan"|"hue_d3d12")).count(),1);
        if cfg!(windows)&&os==SourceOs::Windows {
            let object=native::emit_cranelift(&c,false,false).unwrap();links(&object.foreign,name,LinkKind::Dynamic);provider_source(&object.foreign,backend);
        }
    }
}
#[test]
fn import_or_unreached_gpu_provider_is_not_a_link_requirement(){
    let f=Fixture::new();
    for os in [SourceOs::Windows,SourceOs::Linux,SourceOs::Macos] {
        let c=f.check(os,"use std::gpu; fn main()->i32{0}");let source=native::emit(&c).unwrap();no_gpu_link(&source);assert!(source.c_sources.is_empty());
    }
    for os in [SourceOs::Windows,SourceOs::Linux] {
        let c=f.check(os,"use std::gpu::vulkan; fn main()->i32{0}");let source=native::emit(&c).unwrap();no_gpu_link(&source);assert!(source.c_sources.is_empty());
        let body=prepare("vulkan").replace("@fn main()","@fn unused()");let c=f.check(os,&format!("{body}\nfn main()->i32{{0}}"));let source=native::emit(&c).unwrap();no_gpu_link(&source);assert!(source.c_sources.is_empty());
    }
    let c=f.check(SourceOs::Windows,"use std::gpu::d3d12; fn main()->i32{0}");let source=native::emit(&c).unwrap();no_gpu_link(&source);assert!(source.c_sources.is_empty());
}
#[test]
fn user_module_name_and_foreign_call_do_not_spoof_std_provider(){
    let f=Fixture::new();let gpu=f.0.join("gpu");fs::create_dir(&gpu).unwrap();
    fs::write(gpu.join("vulkan.hue"),r#"use C "fixture.c"; pub trusted ffi fn value()->i32 effects:[];"#).unwrap();
    fs::write(gpu.join("fixture.c"),"int value(void){return 6;}").unwrap();
    let c=f.check(SourceOs::Windows,"use pkg::gpu::vulkan; fn main()->i32{vulkan::value()}");let source=native::emit(&c).unwrap();no_gpu_link(&source);assert_eq!(source.c_sources.len(),1);assert!(source.c_sources[0].0.ends_with("fixture.c"));
}
#[test]
fn explicit_link_and_renderer_adapter_are_deduplicated_and_explicit_kind_wins(){
    let f=Fixture::new();
    for (backend,name) in [("vulkan","vulkan-1"),("d3d12","hue_d3d12")] {
        for (kind_name,kind) in [("dynamic",LinkKind::Dynamic),("static",LinkKind::Static)] {
            let body=prepare(backend).replace("@fn main()","@fn map_kernel()");
            let text=format!(r#"#[link({kind_name}("{name}"))]
{body}
use std::render;
@fn main()->i32 {{let mut status:i32=0;
let d=std::render::{backend}::open_offscreen@(0,0,&mut status);if d.is_null(){{return status;}}render::shutdown(d);map_kernel@()}}"#);
            let c=f.check(SourceOs::Windows,&text);let source=native::emit(&c).unwrap();links(&source,name,kind);provider_source(&source,backend);
            if cfg!(windows){let object=native::emit_cranelift(&c,false,false).unwrap();links(&object.foreign,name,kind);provider_source(&object.foreign,backend);}
        }
    }
}
