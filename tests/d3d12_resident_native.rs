#![cfg(windows)]
use std::{env,fs,path::{Path,PathBuf},process::{Command,Output},time::SystemTime};
struct Scratch(PathBuf);
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn ok(out:Output,stage:&str)->Output{assert!(out.status.success(),"{stage}: {:?}\n{}\n{}",out.status.code(),String::from_utf8_lossy(&out.stdout),String::from_utf8_lossy(&out.stderr));out}
#[test]
#[ignore="requires installed DXC, MSVC native GPU/debug layer and portable CLI"]
fn native_d3d12_resident_compute_to_raster(){
    let scratch=Scratch(env::temp_dir().join(format!("hue-d3d12-resident-native-{}-{}",std::process::id(),SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos())));fs::create_dir(&scratch.0).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let native=root.join("std/src/render/native");let fixtures=root.join("tests/fixtures/vulkan");let oracle=root.join("tests/fixtures/d3d12");let dxc=PathBuf::from(env::var_os("HUE_TEST_DXC").expect("explicit DXC"));
    let mut artifacts=Vec::new();
    for tag in ["first","second","draw"]{let source=fixtures.join(format!("resident-{tag}.huesl"));let ext=if tag=="draw"{"hdx"}else{"hcr"};let path=scratch.0.join(format!("{tag}.{ext}"));let report=hue::dxil_artifact(&source,&fixtures,&path,&dxc).unwrap();if tag!="draw"{assert_eq!(report["artifact"],"HCR1");assert_eq!(report["backend"],"d3d12");}artifacts.push(path);}
    let (_,vulkan)=hue::shader_artifact(&fixtures.join("resident-first.huesl"),&fixtures).unwrap();let wrong=scratch.0.join("wrong.hcr");fs::write(&wrong,vulkan).unwrap();artifacts.push(wrong);
    let cl=env::var_os("HUE_TEST_MSVC_CL").unwrap_or_else(||"cl.exe".into());let c=scratch.0.join("oracle.obj");let cpp=scratch.0.join("observer.obj");let exe=scratch.0.join("resident.exe");
    ok(Command::new(&cl).current_dir(&scratch.0).args(["/nologo","/c","/TC","/std:c11","/W4","/WX","/O2","/MT","/D_CRT_SECURE_NO_WARNINGS","/I"]).arg(&native).arg(oracle.join("resident-gpu.c")).arg(format!("/Fo{}",c.display())).output().unwrap(),"resident GPU oracle");
    ok(Command::new(&cl).current_dir(&scratch.0).args(["/nologo","/c","/TP","/std:c++20","/EHsc","/O2","/MT","/I"]).arg(&native).arg(oracle.join("resident-provider-oracle.cpp")).arg(format!("/Fo{}",cpp.display())).output().unwrap(),"actual private provider observer");
    ok(Command::new(&cl).current_dir(&scratch.0).arg("/nologo").arg(c).arg(cpp).arg(format!("/Fe{}",exe.display())).args(["/link","d3d12.lib","dxgi.lib","dxguid.lib","user32.lib"]).output().unwrap(),"native resident link");
    let run=ok(Command::new(exe).args(artifacts).output().unwrap(),"actual D3D resident compute to raster and creation failure");let text=String::from_utf8_lossy(&run.stdout);let stderr=String::from_utf8_lossy(&run.stderr);
    assert!(text.contains("PASS D3D12 resident two compute stages -> raster: 35 GPU-only pixels, five frames")&&text.contains("PASS cap 64/65, frame-ring reuse, stale generation, actual GPU zero initialization")&&text.contains("PASS D3D12 real accepted creation transfer timeout retains both objects"),"{text}");assert!(!stderr.contains("D3D12 validation ERROR"),"{stderr}");println!("{text}\n{stderr}");
    // Ordinary provider DLL, no test hooks or substituted wait.
    let provider=scratch.0.join("provider.obj");ok(Command::new(&cl).current_dir(&scratch.0).args(["/nologo","/c","/TP","/std:c++20","/EHsc","/O2","/MT","/I"]).arg(&native).arg(native.join("rhi_d3d12.cpp")).arg(format!("/Fo{}",provider.display())).output().unwrap(),"ordinary resident provider");
    let def=native.join("hue_d3d12.def");let dll=scratch.0.join("hue_d3d12.dll");ok(Command::new(&cl).current_dir(&scratch.0).arg("/nologo").arg("/LD").arg(provider).args(["/link","d3d12.lib","dxgi.lib","dxguid.lib","user32.lib"]).arg(format!("/OUT:{}",dll.display())).arg(format!("/IMPLIB:{}",scratch.0.join("hue_d3d12.lib").display())).arg(format!("/DEF:{}",def.display())).output().unwrap(),"ordinary provider DLL");
    let dlltool=env::var_os("HUE_TEST_DLLTOOL").unwrap_or_else(||"C:/msys64/mingw64/bin/dlltool.exe".into());ok(Command::new(dlltool).current_dir(&scratch.0).arg("-d").arg(def).args(["-D","hue_d3d12.dll","-l","libhue_d3d12.dll.a"]).output().unwrap(),"GNU provider import");
    let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("portable CLI"));
    let original=fs::read_to_string(fixtures.join("resident-main.hue")).unwrap();let link="dynamic(\"vulkan-1\")";let main="@fn main()->i32 {let a=exercise@(0);if a!=0{return a;}exercise@(1)}";assert_eq!(original.matches(link).count(),1);assert_eq!(original.matches(main).count(),1);
    let source=original.replace(link,"dynamic(\"hue_d3d12\")").replace(main,"@fn main()->i32 {exercise@(0)}");
    for backend in ["c","cranelift"]{for profile in ["dev","release"]{
        let project=scratch.0.join(format!("{backend}-{profile}-source"));fs::create_dir(&project).unwrap();for tag in ["first","second","draw"]{fs::copy(fixtures.join(format!("resident-{tag}.huesl")),project.join(format!("resident_{tag}.huesl"))).unwrap();}fs::write(project.join("main.hue"),&source).unwrap();let output=scratch.0.join(format!("{backend}-{profile}.exe"));
        let mut build=Command::new(&cli);build.current_dir(&project).env("HUE_STD_PATH",root.join("std")).args(["build","main.hue","--shader-backend","d3d12","--dxc"]).arg(&dxc).args(["--backend",backend,"--c-library-path"]).arg(&scratch.0).args(["--jobs","1","--out"]).arg(&output);if profile=="release"{build.arg("--release");}ok(build.output().unwrap(),"public resident build");fs::remove_dir_all(&project).unwrap();let result=ok(Command::new(output).current_dir(&scratch.0).env("PATH","").env_remove("HUE_STD_PATH").output().unwrap(),"source-free public D3D12 resident compute/raster");assert!(!String::from_utf8_lossy(&result.stderr).contains("D3D12 validation ERROR"));
    }}
}

#[test]
#[ignore="requires actual D3D12 GPU/debug layer, installed DXC/MSVC and portable CLI"]
fn native_d3d12_sealed_indexed_compaction(){
    let scratch=Scratch(env::temp_dir().join(format!("hue-d3d12-compaction-native-{}-{}",std::process::id(),SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos())));
    fs::create_dir(&scratch.0).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let native=root.join("std/src/render/native");
    let fixtures=root.join("tests/fixtures/vulkan");let oracle=root.join("tests/fixtures/d3d12");
    let dxc=PathBuf::from(env::var_os("HUE_TEST_DXC").expect("explicit DXC"));
    let mut artifacts=Vec::new();
    for tag in ["mask","draw"]{
        let source=fixtures.join(format!("compaction-{tag}.huesl"));let ext=if tag=="mask"{"hcr"}else{"hdx"};
        let path=scratch.0.join(format!("{tag}.{ext}"));
        let report=hue::dxil_artifact(&source,&fixtures,&path,&dxc).unwrap();
        if tag=="mask"{assert_eq!(report["artifact"],"HCR1");assert_eq!(report["backend"],"d3d12");}
        else{assert_eq!(report["draw_bytes"],4);}
        artifacts.push(path);
    }
    let cl=env::var_os("HUE_TEST_MSVC_CL").unwrap_or_else(||"cl.exe".into());
    let c=scratch.0.join("oracle.obj");let cpp=scratch.0.join("observer.obj");let exe=scratch.0.join("compaction.exe");
    ok(Command::new(&cl).current_dir(&scratch.0).args(["/nologo","/c","/TC","/std:c11","/W4","/WX","/O2","/MT","/D_CRT_SECURE_NO_WARNINGS","/I"])
        .arg(&native).arg(oracle.join("compaction-gpu.c")).arg(format!("/Fo{}",c.display())).output().unwrap(),"compaction GPU oracle");
    ok(Command::new(&cl).current_dir(&scratch.0).args(["/nologo","/c","/TP","/std:c++20","/EHsc","/O2","/MT","/I"])
        .arg(&native).arg(oracle.join("compaction-provider-oracle.cpp")).arg(format!("/Fo{}",cpp.display())).output().unwrap(),"actual private compaction observer");
    ok(Command::new(&cl).current_dir(&scratch.0).arg("/nologo").arg(c).arg(cpp).arg(format!("/Fe{}",exe.display()))
        .args(["/link","d3d12.lib","dxgi.lib","dxguid.lib","user32.lib"]).output().unwrap(),"native compaction link");
    let run=ok(Command::new(exe).args(artifacts).output().unwrap(),"actual D3D sealed compaction and indexed indirect draw");
    let text=String::from_utf8_lossy(&run.stdout);let stderr=String::from_utf8_lossy(&run.stderr);
    assert!(text.contains("PASS D3D12 sealed indexed compaction: six reused frames")&&text.contains("PASS D3D12 accepted compaction frame retirement"),"{text}");
    assert_eq!(text.matches("exact RGBA8_SRGB stable rank pixels").count(),6,"{text}");
    assert!(!stderr.contains("D3D12 validation ERROR"),"{stderr}");
    // Ordinary provider DLL, no test-only macros or wait substitution.
    let provider=scratch.0.join("provider.obj");
    ok(Command::new(&cl).current_dir(&scratch.0).args(["/nologo","/c","/TP","/std:c++20","/EHsc","/O2","/MT","/I"])
        .arg(&native).arg(native.join("rhi_d3d12.cpp")).arg(format!("/Fo{}",provider.display())).output().unwrap(),"ordinary compaction provider");
    let def=native.join("hue_d3d12.def");let dll=scratch.0.join("hue_d3d12.dll");
    ok(Command::new(&cl).current_dir(&scratch.0).arg("/nologo").arg("/LD").arg(provider).args(["/link","d3d12.lib","dxgi.lib","dxguid.lib","user32.lib"])
        .arg(format!("/OUT:{}",dll.display())).arg(format!("/IMPLIB:{}",scratch.0.join("hue_d3d12.lib").display()))
        .arg(format!("/DEF:{}",def.display())).output().unwrap(),"ordinary provider DLL");
    let dlltool=env::var_os("HUE_TEST_DLLTOOL").unwrap_or_else(||"C:/msys64/mingw64/bin/dlltool.exe".into());
    ok(Command::new(dlltool).current_dir(&scratch.0).arg("-d").arg(def).args(["-D","hue_d3d12.dll","-l","libhue_d3d12.dll.a"]).output().unwrap(),"GNU provider import");
    let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("portable CLI"));
    let original=fs::read_to_string(fixtures.join("compaction-main.hue")).unwrap();
    let link="dynamic(\"vulkan-1\")";let main="@fn main()->i32 {let a=exercise@(0);if a!=0{return a;}exercise@(1)}";
    assert_eq!(original.matches(link).count(),1);assert_eq!(original.matches(main).count(),1);
    let source=original.replace(link,"dynamic(\"hue_d3d12\")").replace(main,"@fn main()->i32 {exercise@(0)}");
    for backend in ["c","cranelift"]{
        let project=scratch.0.join(format!("{backend}-source"));fs::create_dir(&project).unwrap();
        fs::write(project.join("main.hue"),&source).unwrap();
        fs::copy(fixtures.join("compaction-public-draw.huesl"),project.join("compaction_public_draw.huesl")).unwrap();
        let output=scratch.0.join(format!("{backend}.exe"));
        let mut build=Command::new(&cli);build.current_dir(&project).env("HUE_STD_PATH",root.join("std"))
            .args(["build","main.hue","--shader-backend","d3d12","--dxc"]).arg(&dxc)
            .args(["--backend",backend,"--c-library-path"]).arg(&scratch.0).args(["--jobs","1","--out"]).arg(&output);
        if backend=="cranelift"{build.arg("--release");}
        ok(build.output().unwrap(),"public D3D compaction build");fs::remove_dir_all(&project).unwrap();
        let result=ok(Command::new(output).current_dir(&scratch.0).env("PATH","").env_remove("HUE_STD_PATH").output().unwrap(),"source-free public D3D12 compacted draw");
        assert!(!String::from_utf8_lossy(&result.stderr).contains("D3D12 validation ERROR"));
    }
}
