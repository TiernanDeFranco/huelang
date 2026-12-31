#![cfg(windows)]
use std::{env,fs,path::{Path,PathBuf},process::{Command,Output},time::SystemTime};
fn ok(output:Output,stage:&str)->Output{
    assert!(output.status.success(),"{stage}: exit {:?}\n{}\n{}",output.status.code(),String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));output
}
struct Scratch(PathBuf);
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

#[test]
#[ignore="requires installed DXC, Visual Studio x64 developer environment and real D3D12 GPU/debug layer"]
fn d3d12_generated_numeric_and_colliding_binding_names_sample_correct_resources(){
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=Scratch(env::temp_dir().join(format!("hue-d3d12-binding-names-{}-{stamp}",std::process::id())));fs::create_dir(&scratch.0).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let native=root.join("std/src/render/native");let fixture=root.join("tests/fixtures/d3d12");
    let shader=fixture.join("binding_names.huesl");let artifact=scratch.0.join("names.hdx");
    let dxc=PathBuf::from(env::var_os("HUE_TEST_DXC").expect("set HUE_TEST_DXC to installed dxc.exe"));
    let dx=hue::dxil_artifact(&shader,&fixture,&artifact,&dxc).unwrap();let (vk,spirv)=hue::shader_artifact(&shader,&fixture).unwrap();
    assert_eq!(&spirv[..4],b"HSP1");assert_eq!(dx["artifact"],"HDX1");
    for field in ["layout_id","draw_bytes"]{assert_eq!(dx[field],vk[field],"{field}");}
    assert_eq!(dx["draw_bytes"],16);
    let dx_resources=dx["resources"].as_array().unwrap();let vk_resources=vk["resources"].as_array().unwrap();
    assert_eq!(dx_resources.len(),4);assert_eq!(vk_resources.len(),4);
    for (slot,(a,b)) in dx_resources.iter().zip(vk_resources).enumerate(){
        assert_eq!(a["name"],b["name"]);assert_eq!(a["offset"],b["offset"]);assert_eq!(a["slot"],slot);
        assert_eq!(b["kind"],["buffer","texture","sampler"][a["kind"].as_u64().unwrap() as usize]);
    }
    let cl=env::var_os("HUE_TEST_MSVC_CL").unwrap_or_else(||"cl.exe".into());let core=scratch.0.join("oracle.obj");let provider=scratch.0.join("provider.obj");let exe=scratch.0.join("names-native.exe");
    ok(Command::new(&cl).current_dir(&scratch.0).args(["/nologo","/c","/TC","/std:c11","/W4","/WX","/O2","/MT","/D_CRT_SECURE_NO_WARNINGS","/I"])
        .arg(&native).arg(fixture.join("binding-names-gpu.c")).arg(format!("/Fo{}",core.display())).output().unwrap(),"native name mapping oracle");
    ok(Command::new(&cl).current_dir(&scratch.0).args(["/nologo","/c","/TP","/std:c++20","/EHsc","/O2","/MT","/I"])
        .arg(&native).arg(native.join("rhi_d3d12.cpp")).arg(format!("/Fo{}",provider.display())).output().unwrap(),"D3D12 provider");
    ok(Command::new(&cl).current_dir(&scratch.0).arg("/nologo").arg(&core).arg(&provider).arg(format!("/Fe{}",exe.display()))
        .args(["/link","d3d12.lib","dxgi.lib","dxguid.lib","user32.lib"]).output().unwrap(),"link binding names oracle");
    let output=ok(Command::new(&exe).arg(&artifact).output().unwrap(),"GPU binding names readback");
    let text=String::from_utf8_lossy(&output.stdout);assert!(text.contains("PASS D3D12 numeric/colliding resource names: 256 exact RGBA8 pixels, 4 distinct reflected slots, validation=0"),"{text}");println!("{text}");
}
