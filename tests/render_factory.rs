use hue::{native,Session,Settings,ShaderBackend,target::SourceOs};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new(source:&str)->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let path=std::env::temp_dir().join(format!("hue-render-factory-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();
        let f=Self(path);f.write(source);f
    }
    fn write(&self,source:&str){fs::write(self.0.join("main.hue"),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

const WINDOW_PREFIX:&str=r#"
use std::{window,render};
use std::ffi::CStr;
@fn main()->i32 {
    let mut status:i32=0;
    let w=window::create@(CStr::literal("test"),100,100,&mut status);
    if w.is_null(){return 1;}
    let d=#render::open[w,0,0,&mut status];
    if d.is_null(){window::close(w);return 2;}
"#;
const WINDOW_SUFFIX:&str="    render::shutdown(d); window::close(w); 0 }";
const OFFSCREEN_PREFIX:&str=r#"
use std::render;
@fn main()->i32 {
    let mut status:i32=0;
    let d=#render::open_offscreen[0,0,&mut status];
    if d.is_null(){return 1;}
"#;
const OFFSCREEN_SUFFIX:&str="    render::shutdown(d); 0 }";

#[test]
fn window_factory_selects_only_the_matching_native_backend_in_warm_and_clean_sessions(){
    let f=Fixture::new(&format!("{WINDOW_PREFIX}{WINDOW_SUFFIX}"));
    let mut s=Session::default();
    s.set_shared_proof_cache_path(f.0.join("cache/proofs-v1.json"));
    for (os,backend,selected) in [
        (SourceOs::Macos,ShaderBackend::Metal,"hue_metal.m"),
        (SourceOs::Windows,ShaderBackend::Vulkan,"hue_vulkan.c"),
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("not-used-dxc")},"hue_d3d12.c"),
        (SourceOs::Macos,ShaderBackend::Metal,"hue_metal.m"),
    ] {
        s.set_source_os(os);s.set_shader_backend(backend.clone());
        let checked=f.check(&mut s);
        assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
        let source=native::emit(&checked).unwrap();
        for name in ["hue_metal.m","hue_vulkan.c","hue_d3d12.c"]{
            assert_eq!(source.c_sources.iter().any(|(p,_)|p.ends_with(name)),name==selected,"{selected} vs {name}");
        }
        let mut fresh=Session::default();fresh.set_source_os(os);fresh.set_shader_backend(backend);
        let clean=native::emit(&f.check(&mut fresh)).unwrap();
        assert_eq!(source.c_sources.iter().map(|(p,_)|p).collect::<Vec<_>>(),clean.c_sources.iter().map(|(p,_)|p).collect::<Vec<_>>());
    }
    // A macro invocation cannot supply a stale window to the selected factory.
    f.write(&format!("{}{}",WINDOW_PREFIX.replace("    let d=#render::open","    window::close(w); let d=#render::open"),WINDOW_SUFFIX));
    let checked=f.check(&mut s);assert!(!checked.diagnostics.is_empty());assert!(native::emit(&checked).is_err());
    f.write(&format!("{WINDOW_PREFIX}{WINDOW_SUFFIX}"));
    for (os,backend) in [(SourceOs::Linux,ShaderBackend::Vulkan),(SourceOs::Macos,ShaderBackend::Vulkan),(SourceOs::Windows,ShaderBackend::Metal)] {
        s.set_source_os(os);s.set_shader_backend(backend.clone());
        let checked=f.check(&mut s);assert!(!checked.diagnostics.is_empty());assert!(native::emit(&checked).is_err());
    }
}

#[test]
fn offscreen_factory_selects_matching_backend_and_no_window_borrow() {
    let f=Fixture::new(&format!("{OFFSCREEN_PREFIX}{OFFSCREEN_SUFFIX}"));
    let mut s=Session::default();
    s.set_shared_proof_cache_path(f.0.join("cache/proofs-v1.json"));
    for (os,backend,selected,symbol) in [
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("not-used-dxc")},"hue_d3d12.c","hue_render_d3d12_open_offscreen"),
        (SourceOs::Macos,ShaderBackend::Metal,"hue_metal.m","hue_render_metal_open_offscreen"),
        (SourceOs::Windows,ShaderBackend::Vulkan,"hue_vulkan.c","hue_render_vulkan_open_offscreen"),
        (SourceOs::Linux,ShaderBackend::Vulkan,"hue_vulkan.c","hue_render_vulkan_open_offscreen"),
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("not-used-dxc")},"hue_d3d12.c","hue_render_d3d12_open_offscreen"),
    ] {
        s.set_source_os(os);s.set_shader_backend(backend.clone());
        let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
        let source=native::emit(&checked).unwrap();
        for name in ["hue_metal.m","hue_vulkan.c","hue_d3d12.c"]{
            assert_eq!(source.c_sources.iter().any(|(p,_)|p.ends_with(name)),name==selected,"{selected} vs {name}");
        }
        assert!(source.units.join("\n").contains(symbol));
        if os==SourceOs::Linux {
            assert!(!source.c_sources.iter().any(|(p,_)|p.ends_with("window/native.c")||p.ends_with("window/x11.c")));
        }
        let mut fresh=Session::default();fresh.set_source_os(os);fresh.set_shader_backend(backend);
        let clean=native::emit(&f.check(&mut fresh)).unwrap();
        assert_eq!(source.c_sources.iter().map(|(p,_)|p).collect::<Vec<_>>(),clean.c_sources.iter().map(|(p,_)|p).collect::<Vec<_>>());
    }
    for (os,backend) in [(SourceOs::Linux,ShaderBackend::Metal),(SourceOs::Macos,ShaderBackend::Vulkan),(SourceOs::Windows,ShaderBackend::Metal)] {
        s.set_source_os(os);s.set_shader_backend(backend);
        let checked=f.check(&mut s);assert!(!checked.diagnostics.is_empty());assert!(native::emit(&checked).is_err());
    }
}

#[test]
fn macro_acquire_is_checked_at_the_real_call_site(){
    let f=Fixture::new(&format!("{OFFSCREEN_PREFIX}{OFFSCREEN_SUFFIX}"));
    let mut s=Session::default();
    for (os,backend) in [(SourceOs::Macos,ShaderBackend::Metal),(SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("not-used-dxc")})] {
        s.set_source_os(os);s.set_shader_backend(backend);
        f.write(&format!("{OFFSCREEN_PREFIX}{OFFSCREEN_SUFFIX}"));
        let valid=f.check(&mut s);assert!(valid.diagnostics.is_empty(),"{:#?}",valid.diagnostics);
        assert!(native::emit(&valid).is_ok());
        for tail in [
            "0 }", // leak
            "render::shutdown(d); render::shutdown(d); 0 }",
            "render::shutdown(d); let caps=render::capabilities(d); 0 }",
        ]{
            f.write(&format!("{OFFSCREEN_PREFIX}{tail}"));
            let checked=f.check(&mut s);assert!(!checked.diagnostics.is_empty(),"{tail} accepted");assert!(native::emit(&checked).is_err());
        }
    }
}

#[test]
fn macro_target_queries_remain_parser_builtins_not_definition_module_calls(){
    let f=Fixture::new(r#"
use choices::pick;
fn main()->i32 { #pick[] }
"#);
    fs::write(f.0.join("choices.hue"),r#"
pub fn target_os()->i32{77}
pub macro pick { () => {{
    let target_os=17;
    #if target_hosted() && target_os("windows") && target_shader_backend("d3d12")
        && (target_arch("x86_64") || target_arch("aarch64"))
        && (target_abi("win64") || target_abi("sysv64") || target_abi("apple_arm64") || target_abi("aapcs64"))
        && !target_feature("never_enabled") {
        target_os
    } #else {
        #if target_hosted() && target_os("macos") && target_shader_backend("metal") {23}
        #else {pkg::choices::target_os()}
    }
}} }
"#).unwrap();
    let mut s=Session::default();
    for (os,backend,expected) in [
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("not-used-dxc")},17),
        (SourceOs::Macos,ShaderBackend::Metal,23),
        (SourceOs::Macos,ShaderBackend::Vulkan,77),
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("not-used-dxc")},17)
    ]{
        s.set_source_os(os);s.set_shader_backend(backend.clone());
        // Prove selected value and cache changes, not only parsed expansion.
        f.write(&format!("use choices::pick; fn main(){{let result=#pick[]; #[assert(result=={expected})];}}"));
        let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    }
}
