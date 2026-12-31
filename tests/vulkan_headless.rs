#![cfg(windows)]
use std::{env,fs,path::{Path,PathBuf},process::{Command,Output},time::SystemTime};
fn ok(out:Output,stage:&str)->Output{
    assert!(out.status.success(),"{stage}: {:?}\n{}\n{}",out.status.code(),String::from_utf8_lossy(&out.stdout),String::from_utf8_lossy(&out.stderr));out
}
struct Scratch(PathBuf);
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
#[test]
#[ignore="requires Vulkan GPU, Vulkan headers/MinGW import library, bundled Clang and portable CLI"]
fn real_surface_free_vulkan_raster_and_public_factory(){
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=Scratch(env::temp_dir().join(format!("hue-vulkan-headless-{}-{stamp}",std::process::id())));
    fs::create_dir(&scratch.0).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let native=root.join("std/src/render/native");
    let fixture=root.join("tests/fixtures/vulkan");
    let shader=root.join("tests/fixtures/d3d12/offscreen_factory.huesl");
    let (report,bytes)=hue::shader_artifact(&shader,shader.parent().unwrap()).unwrap();
    assert_eq!(&bytes[..4],b"HSP1");assert_eq!(report["draw_bytes"],4);
    let artifact=scratch.0.join("offscreen.hsp");fs::write(&artifact,bytes).unwrap();
    let sdk=PathBuf::from(env::var_os("HUE_TEST_VULKAN_MINGW").expect("set HUE_TEST_VULKAN_MINGW to Vulkan MinGW headers/import library root"));
    let clang=PathBuf::from(env::var_os("HUE_TEST_CUSTOM_CC").expect("set HUE_TEST_CUSTOM_CC to bundled Windows Clang"));
    let exe=scratch.0.join("native.exe");
    ok(Command::new(clang).current_dir(&scratch.0).args(["-std=c11","-O2","-I"])
        .arg(&native).arg("-I").arg(sdk.join("include")).arg(fixture.join("offscreen-factory-gpu.c"))
        .arg("-L").arg(sdk.join("lib")).args(["-lvulkan-1","-luser32","-o"]).arg(&exe).output().unwrap(),"native Vulkan WSI spy oracle");
    let out=ok(Command::new(&exe).arg(&artifact).output().unwrap(),"actual Vulkan windowless/hidden-window control");
    let text=String::from_utf8_lossy(&out.stdout);assert_eq!(text.matches("175 RGBA8_SRGB pixels, ten frames, no WSI/sem/window, swap pass rejected safely").count(),2,"{text}");
    assert!(text.contains("PASS existing hidden-window factory and actual WSI control"),"{text}");
    assert!(text.contains("PASS Vulkan selected physical identity, independent opens, actual modes and unchanged draw"),"{text}");
    let stderr=String::from_utf8_lossy(&out.stderr);
    assert!(!stderr.contains("Vulkan validation error"),"{stderr}");println!("{text}\n{stderr}");
    let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("set HUE_TEST_PORTABLE_CLI"));
    for backend in ["c","cranelift"]{
        for profile in ["dev","release"]{
            let project=scratch.0.join(format!("{backend}-{profile}-source"));fs::create_dir(&project).unwrap();
            fs::copy(&shader,project.join("offscreen_factory.huesl")).unwrap();
            fs::copy(fixture.join("offscreen-factory-main.hue"),project.join("main.hue")).unwrap();
            let output=scratch.0.join(format!("{backend}-{profile}.exe"));
            let cache=scratch.0.join(format!("{backend}-{profile}-cache"));
            let mut build=Command::new(&cli);build.current_dir(&project).env("HUE_STD_PATH",root.join("std"))
                .args(["build","main.hue","--shader-backend","vulkan","--backend",backend,"--c-include"]).arg(sdk.join("include"))
                .arg("--c-library-path").arg(sdk.join("lib")).args(["--jobs","2","--shared-cache"]).arg(&cache).arg("--out").arg(&output);
            if profile=="release"{build.arg("--release");}
            ok(build.output().unwrap(),"public Vulkan headless factory build");
            fs::remove_dir_all(&project).unwrap();if cache.exists(){fs::remove_dir_all(&cache).unwrap();}
            let out=ok(Command::new(output).current_dir(&scratch.0).env("PATH","").env_remove("HUE_STD_PATH").output().unwrap(),"source-free Vulkan headless render");
            assert!(!String::from_utf8_lossy(&out.stderr).contains("Vulkan validation error"));
        }
    }
}

#[test]
#[ignore="requires Vulkan GPU, Vulkan headers/MinGW import library and bundled Clang"]
fn terminal_vulkan_resource_lifetime(){
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=Scratch(env::temp_dir().join(format!("hue-vulkan-terminal-{}-{stamp}",std::process::id())));
    fs::create_dir(&scratch.0).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let native=root.join("std/src/render/native");
    let sdk=PathBuf::from(env::var_os("HUE_TEST_VULKAN_MINGW").expect("installed Vulkan SDK"));
    let clang=PathBuf::from(env::var_os("HUE_TEST_CUSTOM_CC").expect("bundled Clang"));
    let exe=scratch.0.join("terminal-native.exe");
    ok(Command::new(clang).current_dir(&scratch.0).args(["-std=c11","-O2","-I"])
        .arg(&native).arg("-I").arg(sdk.join("include")).arg(root.join("tests/fixtures/vulkan/terminal-lifetime.c"))
        .arg("-L").arg(sdk.join("lib")).args(["-lvulkan-1","-luser32","-o"]).arg(&exe).output().unwrap(),"Vulkan terminal lifetime oracle");
    let out=ok(Command::new(exe).output().unwrap(),"real Vulkan resources and injected completion results");
    let text=String::from_utf8_lossy(&out.stdout);
    assert_eq!(text.matches("PASS Vulkan terminal slot and unknown completion retain native ownership").count(),2,"{text}");
    assert_eq!(text.matches("PASS actual accepted readback transfer failure keeps staging/source and caller bytes untouched").count(),2,"{text}");
    assert!(text.contains("PASS Vulkan shutdown acquire failure and terminal retirement protocol"),"{text}");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("Vulkan validation error"));
    println!("{text}");
}

#[test]
#[ignore="requires native Vulkan GPU and bundled Clang with Vulkan headers/import library"]
fn real_vulkan_resident_compute_to_raster(){
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=Scratch(env::temp_dir().join(format!("hue-vulkan-resident-{}-{stamp}",std::process::id())));
    fs::create_dir(&scratch.0).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let native=root.join("std/src/render/native");let fixtures=root.join("tests/fixtures/vulkan");
    let mut artifacts=Vec::new();
    for name in ["resident-first","resident-second","resident-draw"]{
        let source=fixtures.join(format!("{name}.huesl"));let (report,bytes)=hue::shader_artifact(&source,&fixtures).unwrap();
        if name=="resident-draw"{assert_eq!(report["draw_bytes"],4);assert_eq!(&bytes[..4],b"HSP1");}
        else{assert_eq!(report["artifact"],"HCR1");assert_eq!(report["bindings"][0]["stride"],48);assert_eq!(report["dispatch_extent"],35);}
        let path=scratch.0.join(format!("{name}.artifact"));fs::write(&path,bytes).unwrap();artifacts.push(path);
    }
    let sdk=PathBuf::from(env::var_os("HUE_TEST_VULKAN_MINGW").expect("set HUE_TEST_VULKAN_MINGW"));
    let clang=PathBuf::from(env::var_os("HUE_TEST_CUSTOM_CC").expect("set HUE_TEST_CUSTOM_CC"));let exe=scratch.0.join("resident.exe");
    ok(Command::new(clang).current_dir(&scratch.0).args(["-std=c11","-O2","-I"]).arg(native).arg("-I").arg(sdk.join("include"))
        .arg(fixtures.join("resident-gpu.c")).arg("-L").arg(sdk.join("lib")).args(["-lvulkan-1","-luser32","-o"]).arg(&exe).output().unwrap(),"native resident fixture");
    let out=ok(Command::new(exe).args(artifacts).output().unwrap(),"real GPU-resident dispatch and raster");
    let text=String::from_utf8_lossy(&out.stdout);assert_eq!(text.matches("PASS resident two compute stages -> raster: 35 GPU-only pixels, five frames").count(),2,"{text}");
    assert_eq!(text.matches("PASS cap 64/65, frame-ring reuse, stale generation, actual GPU zero initialization").count(),2,"{text}");
    assert!(text.contains("PASS accepted creation transfer failure retains staging and destination until verified shutdown"),"{text}");
    let stderr=String::from_utf8_lossy(&out.stderr);assert!(!stderr.contains("Vulkan validation error"),"{stderr}");println!("{text}\n{stderr}");
    let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("set HUE_TEST_PORTABLE_CLI"));
    for backend in ["c","cranelift"]{
        for profile in ["dev","release"]{
            let project=scratch.0.join(format!("{backend}-{profile}-source"));fs::create_dir(&project).unwrap();
            for tag in ["first","second","draw"]{fs::copy(fixtures.join(format!("resident-{tag}.huesl")),project.join(format!("resident_{tag}.huesl"))).unwrap();}
            fs::copy(fixtures.join("resident-main.hue"),project.join("main.hue")).unwrap();
            let output=scratch.0.join(format!("{backend}-{profile}.exe"));let cache=scratch.0.join("public-cache");
            let mut build=Command::new(&cli);build.current_dir(&project).env("HUE_STD_PATH",root.join("std"))
                .args(["build","main.hue","--shader-backend","vulkan","--backend",backend,"--c-include"]).arg(sdk.join("include"))
                .arg("--c-library-path").arg(sdk.join("lib")).args(["--jobs","1","--shared-cache"]).arg(cache).arg("--out").arg(&output);
            if profile=="release"{build.arg("--release");}
            ok(build.output().unwrap(),"public resident build");fs::remove_dir_all(&project).unwrap();
            let out=ok(Command::new(output).current_dir(&scratch.0).env("PATH","").env_remove("HUE_STD_PATH").output().unwrap(),"source-free resident compute/raster");
            assert!(!String::from_utf8_lossy(&out.stderr).contains("Vulkan validation error"));
        }
    }
}

#[test]
#[ignore="requires actual Vulkan GPU, bundled Clang, SDK and portable CLI"]
fn real_vulkan_sealed_indexed_compaction(){
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=Scratch(env::temp_dir().join(format!("hue-vulkan-compaction-{}-{stamp}",std::process::id())));
    fs::create_dir(&scratch.0).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let native=root.join("std/src/render/native");let fixtures=root.join("tests/fixtures/vulkan");
    let mut artifacts=Vec::new();
    for name in ["compaction-mask","compaction-draw"]{
        let source=fixtures.join(format!("{name}.huesl"));let (report,bytes)=hue::shader_artifact(&source,&fixtures).unwrap();
        if name=="compaction-draw"{assert_eq!(report["draw_bytes"],4);assert_eq!(&bytes[..4],b"HSP1");}
        else{assert_eq!(&bytes[..4],b"HCR1");assert_eq!(report["dispatch_extent"],65536);}
        let path=scratch.0.join(format!("{name}.artifact"));fs::write(&path,bytes).unwrap();artifacts.push(path);
    }
    let sdk=PathBuf::from(env::var_os("HUE_TEST_VULKAN_MINGW").expect("installed Vulkan SDK"));
    let clang=PathBuf::from(env::var_os("HUE_TEST_CUSTOM_CC").expect("bundled Clang"));
    let exe=scratch.0.join("compaction.exe");
    ok(Command::new(clang).current_dir(&scratch.0).args(["-std=c11","-O2","-I"]).arg(native).arg("-I").arg(sdk.join("include"))
        .arg(fixtures.join("compaction-gpu.c")).arg("-L").arg(sdk.join("lib")).args(["-lvulkan-1","-luser32","-o"]).arg(&exe).output().unwrap(),"native compaction oracle");
    let out=ok(Command::new(exe).args(artifacts).output().unwrap(),"actual sealed compute -> indexed indirect raster");
    let text=String::from_utf8_lossy(&out.stdout);
    assert_eq!(text.matches("PASS sealed indexed compaction: six reused frames").count(),2,"{text}");
    assert_eq!(text.matches("exact RGBA8_SRGB stable rank pixels").count(),12,"{text}");
    assert!(!String::from_utf8_lossy(&out.stderr).contains("Vulkan validation error"));
    let cli=PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("portable CLI"));
    for backend in ["c","cranelift"]{
        let project=scratch.0.join(format!("{backend}-source"));fs::create_dir(&project).unwrap();
        fs::copy(fixtures.join("compaction-main.hue"),project.join("main.hue")).unwrap();
        fs::copy(fixtures.join("compaction-public-draw.huesl"),project.join("compaction_public_draw.huesl")).unwrap();
        let output=scratch.0.join(format!("{backend}.exe"));let cache=scratch.0.join("public-cache");
        let mut build=Command::new(&cli);build.current_dir(&project).env("HUE_STD_PATH",root.join("std"))
            .args(["build","main.hue","--shader-backend","vulkan","--backend",backend,"--c-include"]).arg(sdk.join("include"))
            .arg("--c-library-path").arg(sdk.join("lib")).args(["--jobs","1","--shared-cache"]).arg(cache).arg("--out").arg(&output);
        if backend=="cranelift"{build.arg("--release");}
        ok(build.output().unwrap(),"public compacted draw build");fs::remove_dir_all(&project).unwrap();
        ok(Command::new(output).current_dir(&scratch.0).env("PATH","").env_remove("HUE_STD_PATH").output().unwrap(),"source-free actual compacted draw");
    }
}
