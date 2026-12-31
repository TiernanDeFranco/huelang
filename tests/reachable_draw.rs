use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture{
    fn new()->Self{
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let path=std::env::temp_dir().join(format!("hue-selected-draw-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();Self(path)
    }
    fn write(&self,text:&str)->PathBuf{let path=self.0.join("entry.huesl");fs::write(&path,text).unwrap();path}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const FULL:&str=include_str!("fixtures/huesl/reachable_draw.huesl");
#[test]
fn real_bake_pair_reflects_only_its_data_and_keeps_default_artifacts(){
    let f=Fixture::new();let source=f.write(FULL);
    let default=hue::shader_artifact(&source,&f.0).unwrap();
    assert_eq!(default.0["resources"].as_array().unwrap().len(),5);
    assert!(default.0["draw_bytes"].as_u64().unwrap()>4);
    let selected=hue::shader_artifact_reachable_draw(&source,&f.0).unwrap();
    assert_eq!(selected.0["draw_reflection"],"entry_reachable_v1");
    assert_eq!(selected.0["resources"],serde_json::json!([{"name":"bake_data","offset":0,"kind":"buffer"}]));
    assert_eq!(selected.0["draw_bytes"],4);
    assert_ne!(selected.0["layout_id"],default.0["layout_id"]);
    assert_eq!(&selected.1[..4],b"HSP1");
    assert_eq!(hue::shader_artifact(&source,&f.0).unwrap(),default);
    let again=hue::shader_artifact_reachable_draw(&source,&f.0).unwrap();assert_eq!(again,selected);
    // Removing a dormant declaration cannot affect the selected layout or blob.
    let changed=f.write(&FULL.replace("runtime_vertices[runtime_base]+runtime_lights[0u]+runtime_tint.x","runtime_vertices[runtime_base]+runtime_lights[0u]+runtime_tint.y"));
    let next=hue::shader_artifact_reachable_draw(&changed,&f.0).unwrap();
    assert_eq!(next.0["layout_id"],selected.0["layout_id"]);assert_eq!(next.1,selected.1);
}
#[test]
fn full_dormant_validation_and_transitive_resource_fields_are_mandatory(){
    let f=Fixture::new();
    let bad=f.write(&FULL.replace("runtime_tint.x","runtime_tint.not_a_member"));
    for result in [hue::shader_artifact(&bad,&f.0),hue::shader_artifact_reachable_draw(&bad,&f.0)]{assert!(result.is_err());}
    let source=f.write(&FULL.replace("return bake_texture(baked_input(in.uv));","return bake_texture(baked_input(in.uv))+runtime_shade(in.uv);"));
    let report=hue::shader_artifact_reachable_draw(&source,&f.0).unwrap().0;
    assert_eq!(report["resources"].as_array().unwrap().len(),5);
    assert!(report["draw_bytes"].as_u64().unwrap()>4);
    // Constant-dead control flow and an unused result remain syntactically
    // reachable; no optimizer-only dependency dropping in this projection.
    let source=f.write(&FULL.replace("return bake_texture(baked_input(in.uv));",
        "if false {let unused=runtime_shade(in.uv);}return bake_texture(baked_input(in.uv));"));
    let report=hue::shader_artifact_reachable_draw(&source,&f.0).unwrap().0;
    assert_eq!(report["resources"].as_array().unwrap().len(),5);
    assert!(report["draw_bytes"].as_u64().unwrap()>4);
    // A syntactic read in an otherwise retained helper still keeps its global.
    let source=f.write(&FULL.replace("let resolution=vec2f(bake_data[0u],bake_data[1u]);",
        "let dormant=runtime_vertices[0u];let resolution=vec2f(bake_data[0u],bake_data[1u]);"));
    let report=hue::shader_artifact_reachable_draw(&source,&f.0).unwrap().0;
    assert_eq!(report["resources"],serde_json::json!([{"name":"runtime_vertices","offset":0,"kind":"buffer"},{"name":"bake_data","offset":4,"kind":"buffer"}]));
}
#[test]
fn partial_value_layout_and_vertex_fragment_union_use_typed_identity(){
    let f=Fixture::new();
    fs::write(f.0.join("library.huesl"),"pub fn choose(x:f32)->f32{return x;}").unwrap();
    let selected=f.write(r#"
use "library.huesl"::{choose};
@draw var unused:u32;
@draw var scale:f32;
@draw var<storage,read> vertices:array<f32>;
@draw var tint:vec4f;
@draw var dead_matrix:mat3x3f;
struct Payload { unused:f32 }
fn dormant()->f32{return f32(unused)+dead_matrix[0][0];}
fn helper(v:Payload)->f32{return choose(v.unused)*scale;}
@vertex fn vs(@builtin(vertex_index) i:u32)->@builtin(position) vec4f{
    return vec4f(vertices[i],0.0,0.0,1.0);
}
@fragment fn fs()->@location(0) vec4f{return tint*helper(Payload(1.0));}
"#);
    let report=hue::shader_artifact_reachable_draw(&selected,&f.0).unwrap().0;
    assert_eq!(report["resources"],serde_json::json!([{"name":"vertices","offset":0,"kind":"buffer"}]));
    // handle + scalar, align vec4 to 16 bytes, total 32.
    assert_eq!(report["draw_bytes"],32);
    let zero=f.write(r#"@draw var bad:f32; fn dormant()->f32{return bad;}
@vertex fn vs()->@builtin(position) vec4f{return vec4f(0.0);}
@fragment fn fs()->@location(0) vec4f{return vec4f(1.0);}"#);
    let report=hue::shader_artifact_reachable_draw(&zero,&f.0).unwrap().0;
    assert_eq!(report["draw_bytes"],0);assert_eq!(report["resources"],serde_json::json!([]));
}
#[test]
#[ignore="requires installed DXC; native GPU oracle is separate"]
fn reachable_draw_dxil_matches_spirv_reflection(){
    let f=Fixture::new();let source=f.write(FULL);
    let dxc=PathBuf::from(std::env::var_os("HUE_TEST_DXC").unwrap());
    let report=hue::dxil_artifact_reachable_draw(&source,&f.0,&f.0.join("bake.hdx"),&dxc).unwrap();
    let vk=hue::shader_artifact_reachable_draw(&source,&f.0).unwrap().0;
    assert_eq!(report["layout_id"],vk["layout_id"]);assert_eq!(report["draw_bytes"],4);
    assert_eq!(report["resources"],serde_json::json!([{"name":"bake_data","offset":0,"slot":0,"kind":0}]));
    assert_eq!(report["draw_reflection"],"entry_reachable_v1");
    let generated=f.0.join("bake.hue");hue::dxil_module_reachable_draw(&source,&f.0,&generated,&dxc).unwrap();
    let text=fs::read_to_string(generated).unwrap();assert!(text.contains("pub bake_data: BufferHandle"));assert!(!text.contains("pub runtime_vertices:"));
}
