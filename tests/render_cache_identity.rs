use hue::{native,Session,Settings,ShaderBackend,target::SourceOs};
use std::{fs,path::PathBuf};
#[test]
fn selected_cache_identity_type_and_handle_contract(){
    let root=std::env::temp_dir().join(format!("hue-render-cache-identity-{}",std::process::id()));
    fs::create_dir_all(&root).unwrap();
    let prefix=r#"
use std::render;
@fn main()->i32 {
    let mut status:i32=0;
    let d=#render::open_offscreen[0,0,&mut status];
    if d.is_null(){return 1;}
    let mut identity=render::CacheIdentity{schema:0,backend:0,vendor_id:0,device_id:0,subsystem_id:0,revision:0,api_version:0,driver_implementation:0,driver_conformance:0,feature_level:0,shader_model:0,binding_tier:0,node_count:0,bindless:0,feature_flags:0,reserved:0,driver_version:0,pipeline_cache_uuid:[0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0]};
"#;
    let source=format!("{prefix}let result=render::cache_identity@(d,&mut identity); render::shutdown(d); result }}");
    fs::write(root.join("main.hue"),&source).unwrap();
    let mut s=Session::default();
    for (os,backend) in [
        (SourceOs::Windows,ShaderBackend::D3d12{dxc:PathBuf::from("unused-dxc")}),
        (SourceOs::Windows,ShaderBackend::Vulkan),
        (SourceOs::Linux,ShaderBackend::Vulkan),
        (SourceOs::Macos,ShaderBackend::Metal),
    ] {
        s.set_source_os(os);s.set_shader_backend(backend);
        let checked=s.check(&root.join("main.hue"),Settings::default());
        assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
        assert!(native::emit(&checked).unwrap().units.join("\n").contains("hue_render_cache_identity"));
    }
    fs::write(root.join("main.hue"),format!("{prefix}render::shutdown(d); render::cache_identity@(d,&mut identity) }}")).unwrap();
    let checked=s.check(&root.join("main.hue"),Settings::default());
    assert!(!checked.diagnostics.is_empty(),"closed device must be rejected");
    assert!(native::emit(&checked).is_err());
    fs::write(root.join("main.hue"),source.replace("render::cache_identity@(d,&mut identity)","render::cache_identity(d,&mut identity)")).unwrap();
    let missing=s.check(&root.join("main.hue"),Settings::default());
    assert!(missing.diagnostics.iter().any(|d|d.code=="HUE-T018"),"{:#?}",missing.diagnostics);
    assert!(native::emit(&missing).is_err());
    let ordinary=format!("{}\nfn nonalloc(d:render::Device, identity:&mut render::CacheIdentity)->i32 effects:[BorrowHandle(d,render::shutdown),Write(identity)] {{render::cache_identity@(d,identity)}}",source.replace("render::cache_identity@(d,&mut identity)","nonalloc(d,&mut identity)"));
    fs::write(root.join("main.hue"),ordinary).unwrap();
    let nonalloc=s.check(&root.join("main.hue"),Settings::default());
    assert!(nonalloc.diagnostics.iter().any(|d|d.code=="HUE-M018"),"{:#?}",nonalloc.diagnostics);
    assert!(native::emit(&nonalloc).is_err());
    fs::remove_dir_all(&root).unwrap();
}
