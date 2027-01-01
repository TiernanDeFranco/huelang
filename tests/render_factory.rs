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


#[test]
fn target_raster_macro_assigns_selected_program_shape_without_a_runtime_branch(){
    // These are type/schema-only stand-ins, never executable shader bytes.
    // The native D3D12 and Vulkan offscreen fixtures execute real artifacts.
    let f=Fixture::new(r#"
use std::render;
struct HDX {
    vertex_dxil:[u32;1],fragment_dxil:[u32;1],
    bindings:[render::AutoBind;0],draw_size:u32
}
struct Standard {
    vertex_bindless:[u32;1],fragment_bindless:[u32;1],
    vertex_fallback:[u32;1],fragment_fallback:[u32;1],
    bindings:[render::AutoBind;0],draw_size:u32
}
@fn main()->i32{
    let mut status:i32=0;
    let device=#render::open_offscreen[0,0,&mut status];
    if device.is_null(){return 1;}
    let state=render::RasterState{depth_compare:render::depth_off(),depth_write:0,
        blend_mode:render::blend_opaque(),cull_mode:render::cull_none(),front_face:render::front_ccw()};
    let mut pipeline:render::Pipeline=0;
    #if target_shader_backend("d3d12"){
        let program=HDX{vertex_dxil:[1],fragment_dxil:[2],bindings:[],draw_size:0};
        status=#render::target_raster_pipeline[device,program,&state,0,&mut pipeline];
    } #else{
        let program=Standard{vertex_bindless:[1],fragment_bindless:[2],vertex_fallback:[3],fragment_fallback:[4],bindings:[],draw_size:0};
        status=#render::target_raster_pipeline[device,program,&state,0,&mut pipeline];
    }
    render::shutdown(device);status
}
"#);
    let mut s=Session::default();s.set_shared_proof_cache_path(f.0.join("cache/raster-proofs.json"));
    for (os,backend,selected,other) in [
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("not-used-dxc")},"create_native_raster_pipeline","create_target_raster_pipeline"),
        (SourceOs::Windows,ShaderBackend::Vulkan,"create_target_raster_pipeline","create_native_raster_pipeline"),
        (SourceOs::Macos,ShaderBackend::Metal,"create_target_raster_pipeline","create_native_raster_pipeline"),
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("not-used-dxc")},"create_native_raster_pipeline","create_target_raster_pipeline"),
    ]{
        s.set_source_os(os);s.set_shader_backend(backend.clone());let c=f.check(&mut s);
        assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
        let entry=c.functions.iter().find(|f|f.signature.name=="main"||f.signature.name.ends_with("::main")).unwrap();
        let callees=entry.callees.iter().map(|&i|c.functions[i].signature.name.as_str()).collect::<Vec<_>>();
        assert!(callees.iter().any(|n|n.ends_with(selected)),"{callees:?}");
        assert!(!callees.iter().any(|n|n.ends_with(other)),"{callees:?}");
        let mut clean=Session::default();clean.set_source_os(os);clean.set_shader_backend(backend);
        assert_eq!(native::emit(&c).unwrap().units,native::emit(&f.check(&mut clean)).unwrap().units);
    }
}

#[test]
fn depth_macro_selects_only_depth_program_fields_without_a_runtime_branch(){
    // These are type/schema-only stand-ins, never executable shader bytes.
    // The native D3D12 and Vulkan offscreen fixtures execute real artifacts.
    let f=Fixture::new(r#"
use std::render;
struct HDX {
    depth_vertex_dxil:[u32;1],depth_fragment_dxil:[u32;1],
    bindings:[render::AutoBind;0],draw_size:u32
}
struct Standard {
    depth_vertex_bindless:[u32;1],depth_fragment_bindless:[u32;1],
    depth_vertex_fallback:[u32;1],depth_fragment_fallback:[u32;1],
    bindings:[render::AutoBind;0],draw_size:u32
}
@fn main()->i32{
    let mut status:i32=0;
    let device=#render::open_offscreen[0,0,&mut status];
    if device.is_null(){return 1;}
    let state=render::RasterState{depth_compare:render::depth_less(),depth_write:1,
        blend_mode:render::blend_opaque(),cull_mode:render::cull_none(),front_face:render::front_ccw()};
    let mut pipeline:render::Pipeline=0;
    #if target_shader_backend("d3d12"){
        let program=HDX{depth_vertex_dxil:[1],depth_fragment_dxil:[2],bindings:[],draw_size:0};
        status=#render::depth_pipeline[device,program,&state,&mut pipeline];
    } #else{
        let program=Standard{depth_vertex_bindless:[1],depth_fragment_bindless:[2],depth_vertex_fallback:[3],depth_fragment_fallback:[4],bindings:[],draw_size:0};
        status=#render::depth_pipeline[device,program,&state,&mut pipeline];
    }
    render::shutdown(device);status
}
"#);
    let good=fs::read_to_string(f.0.join("main.hue")).unwrap();
    let mut s=Session::default();s.set_shared_proof_cache_path(f.0.join("cache/raster-proofs.json"));
    for (os,backend,selected,other) in [
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("not-used-dxc")},"create_native_raster_pipeline","create_target_raster_pipeline"),
        (SourceOs::Windows,ShaderBackend::Vulkan,"create_target_raster_pipeline","create_native_raster_pipeline"),
        (SourceOs::Macos,ShaderBackend::Metal,"create_target_raster_pipeline","create_native_raster_pipeline"),
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("not-used-dxc")},"create_native_raster_pipeline","create_target_raster_pipeline"),
    ]{
        f.write(&good);
        s.set_source_os(os);s.set_shader_backend(backend.clone());let c=f.check(&mut s);
        assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
        let entry=c.functions.iter().find(|f|f.signature.name=="main"||f.signature.name.ends_with("::main")).unwrap();
        let callees=entry.callees.iter().map(|&i|c.functions[i].signature.name.as_str()).collect::<Vec<_>>();
        assert!(callees.iter().any(|n|n.ends_with(selected)),"{callees:?}");
        assert!(!callees.iter().any(|n|n.ends_with(other)),"{callees:?}");
        let mut clean=Session::default();clean.set_source_os(os);clean.set_shader_backend(backend);
        assert_eq!(native::emit(&c).unwrap().units,native::emit(&f.check(&mut clean)).unwrap().units);
        // Ordinary Program fields cannot be used by depth_pipeline, and depth
        // fields cannot be used by the ordinary color macro.
        for bad in [good.replace("depth_vertex_", "vertex_").replace("depth_fragment_", "fragment_"),
                    good.replace("#render::depth_pipeline[device,program,&state,&mut pipeline]", "#render::target_raster_pipeline[device,program,&state,0,&mut pipeline]")] {
            f.write(&bad);let rejected=f.check(&mut s);
            assert!(!rejected.diagnostics.is_empty(),"wrong program class accepted");
            assert!(native::emit(&rejected).is_err());
        }
    }
}

#[test]
fn optional_r8_target_capability_and_handle_contract() {
    let tail=r#"
    let features=target::capabilities(d);
    if features.bit_and(target::capability_r8_color_only()) == 0 {
        render::shutdown(d); return 0;
    }
    let mut t:target::Target=0;
    let mut tex:render::Texture=0;
    let made=target::create@(d,5,3,1,target::format_r8_unorm(),&mut t,&mut tex);
    if made==0 {
        let mut pixels:[u8;21]=[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0];
        target::readback@(d,t,&mut pixels,7);
        target::destroy(d,t);
    }
"#;
    let prefix=OFFSCREEN_PREFIX.replace("use std::render;","use std::render; use std::render::target;");
    let source=format!("{prefix}{tail}{OFFSCREEN_SUFFIX}");
    let f=Fixture::new(&source);let mut s=Session::default();
    for (os,backend) in [(SourceOs::Windows,ShaderBackend::Vulkan),
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("unused-dxc")}),
        (SourceOs::Linux,ShaderBackend::Vulkan),(SourceOs::Macos,ShaderBackend::Metal)]{
        s.set_source_os(os);s.set_shader_backend(backend);
        let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
        let emitted=native::emit(&checked).unwrap();
        let units=emitted.units.join("\n");
        assert!(units.contains("hue_render_target_capabilities"));
        assert!(units.contains("hue_render_create_target"));
    }
    f.write(&source.replace("let features=target::capabilities(d);","render::shutdown(d); let features=target::capabilities(d);"));
    let checked=f.check(&mut s);assert!(!checked.diagnostics.is_empty());assert!(native::emit(&checked).is_err());
}

#[test]
fn explicit_attachment_pass_has_device_and_descriptor_contract() {
    let tail=r#"
    let features=target::capabilities(d);
    if features.bit_and(target::capability_depth_only_d32())==0 {
        render::shutdown(d);return 0;
    }
    let pass=target::AttachmentPass{color_op:target::attachment_omit(),depth_op:target::attachment_clear(),color_clear:[0.0,0.0,0.0,0.0],depth_clear:1.0};
    let mut hdr:target::Target=0;
    let mut color:render::Texture=0;
    let mut depth:render::Texture=0;
    if target::create_with_depth@(d,9,7,1,target::format_rgba16_float(),&mut hdr,&mut color,&mut depth)==0 {
        if render::begin_frame@(d)==0 {
            if target::begin_pass(d,hdr,&pass)==0 {target::end(d);}
            render::end_frame(d);
        }
        target::destroy(d,hdr);
    }
"#;
    let prefix=OFFSCREEN_PREFIX.replace("use std::render;","use std::render; use std::render::target;");
    let source=format!("{prefix}{tail}{OFFSCREEN_SUFFIX}");
    let f=Fixture::new(&source);let mut s=Session::default();
    for (os,backend) in [(SourceOs::Windows,ShaderBackend::Vulkan),
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("unused-dxc")}),
        (SourceOs::Linux,ShaderBackend::Vulkan),(SourceOs::Macos,ShaderBackend::Metal)]{
        s.set_source_os(os);s.set_shader_backend(backend);
        let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
        let units=native::emit(&checked).unwrap().units.join("\n");
        assert!(units.contains("hue_render_begin_target_pass"));
    }
    f.write(&source.replace("let features=target::capabilities(d);","render::shutdown(d);let features=target::capabilities(d);"));
    let checked=f.check(&mut s);assert!(!checked.diagnostics.is_empty());assert!(native::emit(&checked).is_err());
}


#[test]
fn canvas_macros_select_stage_pairs_for_backend_without_runtime_branch() {
    let prefix=r#"
use std::render;
use std::render::{batch,target};
use std::render::AutoBind;
"#;
    let body=r#"
@fn main()->i32 {
    let mut status:i32=0;
    let d=#render::open_offscreen[0,0,&mut status];
    if d.is_null(){return 1;}
    let g=program();
    let a=#batch::open_canvas[d,g,&mut status];
    if a.is_null(){render::shutdown(d);return 2;}
    batch::close(a);
    let b=#batch::open_canvas_target[d,g,target::format_rgba8_srgb(),&mut status];
    if b.is_null(){render::shutdown(d);return 3;}
    batch::close(b);render::shutdown(d);0
}
"#;
    let dxil=r#"
struct Program { vertex_dxil:[u32;1], fragment_dxil:[u32;1], bindings:[AutoBind;0] }
fn program()->Program { Program{vertex_dxil:[1],fragment_dxil:[2],bindings:[]} }
"#;
    let variants=r#"
struct Program { vertex_bindless:[u32;1],fragment_bindless:[u32;1],vertex_fallback:[u32;1],fragment_fallback:[u32;1],bindings:[AutoBind;0] }
fn program()->Program { Program{vertex_bindless:[1],fragment_bindless:[2],vertex_fallback:[3],fragment_fallback:[4],bindings:[]} }
"#;
    for (os,backend,program,open,target) in [
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("unused-dxc")},dxil,"hue_draw_open_native(","hue_draw_open_native_target("),
        (SourceOs::Windows,ShaderBackend::Vulkan,variants,"hue_draw_open(","hue_draw_open_target("),
        (SourceOs::Macos,ShaderBackend::Metal,variants,"hue_draw_open(","hue_draw_open_target(")
    ] {
        let f=Fixture::new(&format!("{prefix}{program}{body}"));
        let mut session=Session::default(); session.set_source_os(os);session.set_shader_backend(backend);
        let check=f.check(&mut session);assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        let emission=native::emit(&check).unwrap();let c=emission.units.join("\n");
        assert!(c.contains(open)&&c.contains(target),"selected calls {open} and {target} missing");
    }
}
