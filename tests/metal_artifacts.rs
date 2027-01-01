#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires installed Apple offline Metal SDK and a native GPU"]
fn metal_artifact_runs_on_native_gpu() {
    use std::{fs, path::Path, process::Command, time::SystemTime};
    let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-test-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let fixture=Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/metal");
    let lib=scratch.join("triangle.metallib");
    let report=hue::metal_artifact(&fixture.join("triangle.huesl"),&fixture,&lib).unwrap();
    assert_eq!(report["draw_size"],16);
    assert_eq!(report["immediates_buffer"],29);
    let entries=report["entries"].as_array().unwrap();
    let vertex=entries.iter().find(|e|e["stage"]=="vertex").unwrap()["entry"].as_str().unwrap();
    let fragment=entries.iter().find(|e|e["stage"]=="fragment").unwrap()["entry"].as_str().unwrap();
    let executable=scratch.join("gpu-test");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-fobjc-arc","-framework","Foundation","-framework","Metal"])
        .arg(fixture.join("triangle-gpu.m")).arg("-o").arg(&executable).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    let output=Command::new(executable).arg(&lib).args([vertex,fragment]).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("4096 exact RGBA pixels"));
    // Exercise the same artifact through the backend-neutral RHI dispatcher.
    let native=Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src/render/native");
    let rhi_exe=scratch.join("rhi-gpu");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg(fixture.join("rhi-gpu.m")).arg(native.join("rhi_metal.m")).arg(native.join("metal_frame_ring.m")).arg("-o").arg(&rhi_exe).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    let output=Command::new(&rhi_exe).arg(&lib).args([vertex,fragment]).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("16384 exact RGBA pixels"));
    // Apple Silicon: allocate reusable mapped Metal storage once and write
    // the actual shader input there. Hold three GPU frames in flight and
    // assert that CPU allocation cannot overwrite them.
    let native=Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src/render/native");
    let executable=scratch.join("frame-ring-gpu");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","Metal","-I"])
        .arg(&native).arg(fixture.join("frame-ring-gpu.m")).arg(native.join("metal_frame_ring.m")).arg("-o").arg(&executable).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    let output=Command::new(executable).arg(&lib).args([vertex,fragment]).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("16384 pixels, 3 in-flight slots protected"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("16384 spill pixels, 3 gated slots, retained page reuse, OOM rollback"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("16 spill-page bound with remaining byte budget, overflow refused"));
    // Do not replace a valid artifact when an unsupported shader fails.
    let before=fs::read(&lib).unwrap();
    let unsupported=scratch.join("unsupported.huesl");
    fs::write(&unsupported,"@compute @workgroup_size(257) fn transform(value: u32, index: u32) -> u32 { return value + index; }").unwrap();
    assert!(hue::metal_artifact(&unsupported,&scratch,&lib).is_err());
    assert_eq!(fs::read(&lib).unwrap(),before);
    let lib=scratch.join("textured.metallib");
    let report=hue::metal_artifact(&fixture.join("textured.huesl"),&fixture,&lib).unwrap();
    assert_eq!(report["binding_model"],"direct");
    assert_eq!(report["draw_size"],48);
    assert_eq!(report["buffer_size_slots"],serde_json::json!([0,1]));
    assert_eq!(report["sizes_buffer"],30);
    assert_eq!(report["bindings"][0]["min_bytes"],16);
    assert_eq!(report["bindings"][1]["min_bytes"],16);
    let entries=report["entries"].as_array().unwrap();
    let vertex=entries.iter().find(|e|e["stage"]=="vertex").unwrap()["entry"].as_str().unwrap();
    let fragment=entries.iter().find(|e|e["stage"]=="fragment").unwrap()["entry"].as_str().unwrap();
    let executable=scratch.join("textured-gpu");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-fobjc-arc","-framework","Foundation","-framework","Metal"])
        .arg(fixture.join("textured-gpu.m")).arg("-o").arg(&executable).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    let output=Command::new(executable).arg(&lib).args([vertex,fragment]).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("8192 exact RGBA pixels"));
    let output=Command::new(&rhi_exe).arg(&lib).args([vertex,fragment,"textured"]).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("16384 exact RGBA pixels"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("PASS ordered updates 20480 exact RGBA pixels"));
    println!("{}",String::from_utf8_lossy(&output.stdout));
    fs::remove_dir_all(scratch).unwrap();
}


#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires Apple offline Metal SDK and an active macOS desktop; briefly opens two self-closing test windows"]
fn metal_rhi_presents_native_cocoa_windows() {
    use std::{fs, path::Path, process::Command, time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-window-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture=root.join("tests/fixtures/metal");
    let native=root.join("std/src/render/native");
    let window=root.join("std/src/window");
    let lib=scratch.join("triangle.metallib");
    let report=hue::metal_artifact(&fixture.join("triangle.huesl"),&fixture,&lib).unwrap();
    let entries=report["entries"].as_array().unwrap();
    let vertex=entries.iter().find(|e|e["stage"]=="vertex").unwrap()["entry"].as_str().unwrap();
    let fragment=entries.iter().find(|e|e["stage"]=="fragment").unwrap()["entry"].as_str().unwrap();
    let map_source=root.join("examples/render_stages/src/map.huesl");
    let map_lib=scratch.join("map.metallib");
    let map_report=hue::metal_artifact(&map_source,map_source.parent().unwrap(),&map_lib).unwrap();
    let map_entry=map_report["entries"][0]["entry"].as_str().unwrap();
    let executable=scratch.join("window-rhi");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg("-I").arg(&window).arg(fixture.join("window-rhi.m")).arg(native.join("rhi_metal.m")).arg(native.join("metal_frame_ring.m")).arg(window.join("cocoa.m")).arg("-o").arg(&executable).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    let output=Command::new(executable).arg(&lib).args([vertex,fragment]).arg(&map_lib).arg(map_entry).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("4 presented frames, resize, hide/show, close, teardown, recreate"));
    assert!(String::from_utf8_lossy(&output.stdout).contains("PASS synchronous native compute queued behind shared-event-gated graphics"));
    fs::remove_dir_all(scratch).unwrap();
}


#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires Apple offline Metal SDK and native GPU"]
fn metal_rhi_tier2_artifacts_and_direct_fallback() {
    use std::{fs, path::Path, process::Command, time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-bindless-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture=root.join("tests/fixtures/metal");
    let native=root.join("std/src/render/native");
    let direct=scratch.join("texture-direct.metallib");
    let indirect=scratch.join("texture-bindless.metallib");
    let input=fixture.join("bindless_texture.huesl");
    let d=hue::metal_artifact(&input,&fixture,&direct).unwrap();
    let b=hue::metal_bindless_artifact(&input,&fixture,&indirect).unwrap();
    assert_eq!(b["binding_model"],"tier2_argument_tables");
    assert_eq!(b["heap_capacities"],serde_json::json!([512,256,128]));
    for key in ["layout_id","bindings","draw_size","immediates_buffer"] { assert_eq!(b[key],d[key]); }
    assert_eq!(b["draw_size"],32);
    let entries=|report: &serde_json::Value| {
        let e=report["entries"].as_array().unwrap();
        [e.iter().find(|e|e["stage"]=="vertex").unwrap()["entry"].as_str().unwrap().to_owned(),
         e.iter().find(|e|e["stage"]=="fragment").unwrap()["entry"].as_str().unwrap().to_owned()]
    };
    let de=entries(&d);let be=entries(&b);
    let executable=scratch.join("texture-bindless-rhi");
    let build=|source:&str,executable:&Path| {
        let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
            .arg(&native).arg(fixture.join(source)).arg(native.join("rhi_metal.m")).arg(native.join("metal_frame_ring.m")).arg("-o").arg(executable).output().unwrap();
        assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    };
    build("texture-bindless-rhi.m",&executable);
    for force in [false,true] {
        let mut cmd=Command::new(&executable);
        cmd.arg(&direct).args(&de).arg(&indirect).args(&be);
        if force {cmd.arg("force");}
        let output=cmd.output().unwrap();
        assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("28672 exact RGBA pixels"));
    }
    // Pointer escapes remain outside the guarded native subset. Failure must
    // preserve a valid artifact, and the direct shader remains available.
    let before=fs::read(&indirect).unwrap();
    let pointer=fixture.join("storage_pointer.huesl");
    let err=hue::metal_bindless_artifact(&pointer,&fixture,&indirect).unwrap_err();
    assert!(err.contains("storage element pointer escape"));
    assert_eq!(fs::read(&indirect).unwrap(),before);
    hue::metal_artifact(&pointer,&fixture,&scratch.join("pointer-direct.metallib")).unwrap();
    // A separately reviewed native MSL witness exercises real storage GPU
    // addresses + texture/sampler IDs and runtime element/descriptor guards.
    let air=scratch.join("manual.air");
    let manual=scratch.join("manual.metallib");
    let output=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","metal","-Werror","-std=macos-metal2.4","-c"])
        .arg(fixture.join("bindless.metal")).arg("-o").arg(&air).output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
    let output=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","metallib"]).arg(&air).arg("-o").arg(&manual).output().unwrap();
    assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
    let full_direct=scratch.join("full-direct.metallib");
    let fd=hue::metal_artifact(&fixture.join("textured.huesl"),&fixture,&full_direct).unwrap();
    let fe=entries(&fd);
    let full_exe=scratch.join("rhi-gpu");
    build("rhi-gpu.m",&full_exe);
    for force in [false,true] {
        let mut cmd=Command::new(&full_exe);
        cmd.arg(&full_direct).args(&fe).arg("textured").arg(&manual);
        if force {cmd.arg("force");}
        let output=cmd.output().unwrap();
        assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("16384 exact RGBA pixels"));
        assert!(String::from_utf8_lossy(&output.stdout).contains("PASS ordered updates 20480 exact RGBA pixels"));
        println!("{}",String::from_utf8_lossy(&output.stdout));
    }
    // Actual compiler-produced storage/texture/sampler artifact, not the
    // separately handwritten witness. Both use the identical direct layout.
    let generated=scratch.join("full-native.metallib");
    let gn=hue::metal_bindless_artifact(&fixture.join("textured.huesl"),&fixture,&generated).unwrap();
    for key in ["layout_id","bindings","draw_size","buffer_size_slots"]{assert_eq!(gn[key],fd[key]);}
    let ne=entries(&gn);
    for force in [false,true]{
        let mut cmd=Command::new(&full_exe);
        cmd.arg(&full_direct).args(&fe).arg("textured").arg(&generated).args(&ne);
        if force{cmd.arg("force");}
        let output=cmd.output().unwrap();
        assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("PASS ordered updates 20480 exact RGBA pixels"));
        assert!(String::from_utf8_lossy(&output.stdout).contains(if force{"mode=direct"}else{"mode=native argument tables"}));
        println!("compiler storage: {}",String::from_utf8_lossy(&output.stdout));
    }
    let spill=scratch.join("spill-upload-rhi");
    build("spill-upload-rhi.m",&spill);
    for force in [false,true]{
        let mut cmd=Command::new(&spill);
        cmd.arg(&full_direct).args(&fe).arg(&generated).args(&ne);
        if force{cmd.arg("force");}
        let output=cmd.output().unwrap();
        assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        let log=String::from_utf8_lossy(&output.stdout);
        assert!(log.contains("24576 exact RGBA pixels"));
        println!("{log}");
    }
    // The fixture uses actual compiler artifacts and the RHI, with private
    // backend state only for a shared-event gate and allocation observation.
    // Include rhi_metal.m inside the fixture; no production test hooks.
    let ordered=scratch.join("ordered-update-spill");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-O2","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg(fixture.join("ordered-update-spill-gpu.m")).arg(native.join("metal_frame_ring.m")).arg("-o").arg(&ordered).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    for force in ["0","1"] {
        let output=Command::new(&ordered).arg(&full_direct).args(&fe).arg(&generated).args(&ne).args([force,"1"]).output().unwrap();
        assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        let log=String::from_utf8_lossy(&output.stdout);
        assert!(log.contains("12288 exact RGBA pixels, 12 frames (three gated slots)"));
        assert!(log.contains("staging length=6 bytes=0, warm length=6 bytes=0"));
        assert!(log.contains("1792 exact RGBA pixels, dedicated over-budget, injected spill OOM fallback and double OOM refusal/recovery"));
        println!("{log}");
    }
    let mixed=scratch.join("mixed-capacity");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-O2","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg(fixture.join("mixed-capacity-gpu.m")).arg(native.join("metal_frame_ring.m")).arg("-o").arg(&mixed).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    for force in ["0","1"] {
        let output=Command::new(&mixed).arg(&full_direct).args(&fe).arg(&generated).args(&ne).arg(force).output().unwrap();
        assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        let log=String::from_utf8_lossy(&output.stdout);
        let sampler_count=if force=="0"{128}else{256};
        assert!(log.contains(&format!("buffers=256 textures=256 samplers={sampler_count} transient=256")));
        assert!(log.contains("1280 exact RGBA pixels, highest slots and same-index kind retirement"));
        println!("{log}");
    }
    fs::remove_dir_all(scratch).unwrap();
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires Apple offline Metal SDK, native GPU and active desktop"]
fn hue_imports_metal_shaders_and_renders_through_std() {
    use std::{fs, path::Path, process::Command, time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-std-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let exe=scratch.join("triangle");
    let build=|| {
        let output=Command::new(env!("CARGO_BIN_EXE_hue"))
            .env("HUE_STD_PATH",root.join("std"))
            .arg("build").arg(root.join("examples/render_metal_triangle"))
            .args(["--shader-backend","metal","--backend","c","--jobs","2","--json","--out"])
            .arg(&exe).arg("--shared-cache").arg(scratch.join("cache")).output().unwrap();
        assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        let json:serde_json::Value=serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(json["ok"],true);
    };
    build();
    // A second independent build exercises loading the same shader packets from cache.
    build();
    let output=Command::new(exe).output().unwrap();
    assert!(output.status.success(),"exit {:?}\n{}\n{}",output.status.code(),String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    fs::remove_dir_all(scratch).unwrap();
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires Apple offline Metal SDK and native GPU"]
fn hue_metal_indexed_depth_and_blend() {
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-indexed-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let exe=scratch.join("indexed");
    let output=Command::new(env!("CARGO_BIN_EXE_hue"))
        .env("HUE_STD_PATH",root.join("std"))
        .arg("build").arg(root.join("examples/render_metal_indexed"))
        .args(["--shader-backend","metal","--backend","c","--jobs","2","--json","--out"])
        .arg(&exe).arg("--shared-cache").arg(scratch.join("cache")).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    let json:serde_json::Value=serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["ok"],true);
    let output=Command::new(exe).output().unwrap();
    assert!(output.status.success(),"exit {:?}\n{}\n{}",output.status.code(),String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    fs::remove_dir_all(scratch).unwrap();
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires Apple offline Metal SDK and native GPU"]
fn hue_metal_hdr_tone_map_and_depth() {
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-hdr-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let exe=scratch.join("hdr");
    let output=Command::new(env!("CARGO_BIN_EXE_hue"))
        .env("HUE_STD_PATH",root.join("std"))
        .arg("build").arg(root.join("examples/render_metal_hdr"))
        .args(["--backend","c","--jobs","2","--json","--out"])
        .arg(&exe).arg("--shared-cache").arg(scratch.join("cache")).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    let json:serde_json::Value=serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["ok"],true);
    let output=Command::new(exe).output().unwrap();
    assert!(output.status.success(),"exit {:?}\n{}\n{}",output.status.code(),String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    // The portable factory refuses a mismatched shader artifact at check
    // time. Keep the direct low-level factory test as a separate witness
    // that the native RHI also refuses incompatible artifact bytes.
    let rejected=Command::new(env!("CARGO_BIN_EXE_hue"))
        .env("HUE_STD_PATH",root.join("std"))
        .arg("verify").arg(root.join("examples/render_metal_hdr"))
        .args(["--shader-backend","vulkan","--json"]).output().unwrap();
    assert!(!rejected.status.success(),"portable factory must reject Mac/SPIR-V");
    let explicit=scratch.join("explicit-metal");
    fs::create_dir_all(explicit.join("src/shaders")).unwrap();
    let example=root.join("examples/render_metal_hdr");
    for file in ["hue.toml","src/shaders/scene.huesl","src/shaders/post.huesl"]{
        fs::copy(example.join(file),explicit.join(file)).unwrap();
    }
    let source=fs::read_to_string(example.join("src/main.hue")).unwrap()
        .replace("use std::render::target;","use std::render::{metal,target};")
        .replace("#render::open_offscreen[force,0,&mut status]","metal::open_offscreen@(force,0,&mut status)");
    fs::write(explicit.join("src/main.hue"),source).unwrap();
    let wrong=scratch.join("hdr-vulkan");
    let output=Command::new(env!("CARGO_BIN_EXE_hue"))
        .env("HUE_STD_PATH",root.join("std"))
        .arg("build").arg(&explicit)
        .args(["--shader-backend","vulkan","--backend","c","--jobs","2","--json","--out"])
        .arg(&wrong).arg("--shared-cache").arg(scratch.join("cache")).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    let output=Command::new(wrong).output().unwrap();
    assert_eq!(output.status.code(),Some(255),"SPIR-V must fail as an invalid native Metal pipeline: {output:?}");
    fs::remove_dir_all(scratch).unwrap();
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires Apple offline Metal SDK and native GPU"]
fn hue_metal_compute_map() {
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-compute-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let example=root.join("examples/render_metal_compute");
    let project=scratch.join("source");
    fs::create_dir_all(project.join("src/shaders")).unwrap();
    for file in ["hue.toml","src/main.hue","src/shaders/map.huesl","src/shaders/triangle.huesl"]{
        fs::copy(example.join(file),project.join(file)).unwrap();
    }
    let exe=scratch.join("compute");
    let cache=scratch.join("cache");
    let output=Command::new(env!("CARGO_BIN_EXE_hue"))
        .env("HUE_STD_PATH",root.join("std"))
        .arg("build").arg(&project)
        .args(["--shader-backend","metal","--backend","c","--jobs","2","--json","--out"])
        .arg(&exe).arg("--shared-cache").arg(&cache).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    let json:serde_json::Value=serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(json["ok"],true);
    // The executable must have no need for the private source, generated
    // shader cache, or PATH tool discovery at runtime.
    fs::remove_dir_all(project).unwrap();
    if cache.exists(){fs::remove_dir_all(cache).unwrap();}
    let output=Command::new(exe).current_dir(&scratch).env("PATH","").env_remove("HUE_STD_PATH").output().unwrap();
    assert!(output.status.success(),"exit {:?}\n{}\n{}",output.status.code(),String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));

    let map=scratch.join("map.huesl");
    let source=fs::read_to_string(example.join("src/shaders/map.huesl")).unwrap().replace("workgroup_size(64)","workgroup_size(7)");
    fs::write(&map,source).unwrap();
    let lib=scratch.join("map.metallib");
    let report=hue::metal_artifact(&map,&scratch,&lib).unwrap();
    assert_eq!(report["kind"],"compute");
    assert_eq!(report["binding_model"],"direct");
    assert_eq!(report["workgroup_size"],7);
    assert_eq!(report["buffer_size_slots"],serde_json::json!([0,1]));
    let entry=report["entries"][0]["entry"].as_str().unwrap();
    let before=fs::read(&lib).unwrap();
    assert!(hue::metal_bindless_artifact(&map,&scratch,&lib).unwrap_err().contains("direct storage"));
    assert_eq!(fs::read(&lib).unwrap(),before);
    let native=root.join("std/src/render/native");
    let executable=scratch.join("native-map");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg(root.join("tests/fixtures/metal/compute-gpu.m")).arg(native.join("rhi_metal.m")).arg(native.join("metal_frame_ring.m")).arg("-o").arg(&executable).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    for force in [false,true] {
        let mut cmd=Command::new(&executable);
        cmd.arg(&lib).arg(entry);if force{cmd.arg("force");}
        let output=cmd.output().unwrap();
        assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("243 exact u32 outputs, width 7"));
        println!("{}",String::from_utf8_lossy(&output.stdout));
    }
    fs::remove_dir_all(scratch).unwrap();
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires Apple offline Metal SDK and native GPU"]
fn metal_checked_storage_bounds_and_cache() {
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-storage-bounds-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture=root.join("tests/fixtures/metal");
    let native=root.join("std/src/render/native");
    let direct=scratch.join("direct.metallib");
    let indirect=scratch.join("native.metallib");
    let input=fixture.join("storage_bounds.huesl");
    let d=hue::metal_artifact(&input,&fixture,&direct).unwrap();
    let n=hue::metal_bindless_artifact(&input,&fixture,&indirect).unwrap();
    assert_eq!(d["bindings"][0]["min_bytes"],48);
    assert_eq!(n["binding_model"],"tier2_argument_tables");
    for key in ["layout_id","bindings","draw_size","buffer_size_slots"]{assert_eq!(d[key],n[key]);}
    let entries=|report:&serde_json::Value|{
        [report["entries"][0]["entry"].as_str().unwrap().to_owned(),
         report["entries"][1]["entry"].as_str().unwrap().to_owned()]
    };
    let de=entries(&d);let ne=entries(&n);
    let exe=scratch.join("bounds");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg(fixture.join("storage-bounds-gpu.m")).arg(native.join("rhi_metal.m")).arg(native.join("metal_frame_ring.m")).arg("-o").arg(&exe).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    for force in [false,true]{
        let mut cmd=Command::new(&exe);cmd.arg(&direct).args(&de).arg(&indirect).args(&ne);
        if force{cmd.arg("force");}
        let out=cmd.output().unwrap();
        assert!(out.status.success(),"{}\\n{}",String::from_utf8_lossy(&out.stdout),String::from_utf8_lossy(&out.stderr));
        assert!(String::from_utf8_lossy(&out.stdout).contains("5376 exact RGBA pixels"));
        println!("{}",String::from_utf8_lossy(&out.stdout));
    }

    // The lexer splits && into adjacent ampersands. These are value reads
    // on the right of a logical operator, not references escaping the guard.
    // Re-run the complete native oracle, including invalid element indices
    // and boundary descriptors, on the equivalent finite test data.
    let logical=scratch.join("logical.huesl");
    let source=fs::read_to_string(&input).unwrap();
    let replacement=source.replace("if mode==0u {","if mode==0u && left[selection].tag.x>=0.0 && right[selection].tag.x>=0.0 {");
    assert_ne!(source,replacement);
    fs::write(&logical,replacement).unwrap();
    let ld=scratch.join("logical-direct.metallib");
    let ln=scratch.join("logical-native.metallib");
    let ldr=hue::metal_artifact(&logical,&scratch,&ld).unwrap();
    let lnr=hue::metal_bindless_artifact(&logical,&scratch,&ln).unwrap();
    assert_eq!(lnr["binding_model"],"tier2_argument_tables");
    for key in ["layout_id","bindings","draw_size","buffer_size_slots"]{assert_eq!(ldr[key],lnr[key]);assert_eq!(ldr[key],d[key]);}
    for force in [false,true]{
        let mut cmd=Command::new(&exe);cmd.arg(&ld).args(entries(&ldr)).arg(&ln).args(entries(&lnr));
        if force{cmd.arg("force");}
        let output=cmd.output().unwrap();
        assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("5376 exact RGBA pixels"));
        println!("logical-and: {}",String::from_utf8_lossy(&output.stdout));
    }

    // Automatic imports must cache the guarded native source, not reuse
    // an old direct-only packet. Editing the same module to an unsupported
    // pointer shape must remove the native words even with a warm cache;
    // editing it back must restore them.
    let project=scratch.join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("hue.toml"),"name = \"metal_storage_cache\"\nversion = \"0.1.0\"\n").unwrap();
    let shader=project.join("src/check.huesl");
    let source=fs::read_to_string(fixture.join("storage_pointer.huesl")).unwrap();
    let supported=source.replace("let pointer = &records[0];\n    return *pointer;","return records[0];");
    let program=project.join("src/main.hue");
    let cache=scratch.join("cache");
    let app=scratch.join("app");
    for (source,expect_native) in [(&supported,true),(&supported,true),(&source,false),(&supported,true)]{
        fs::write(&shader,source).unwrap();
        let test=if expect_native{"p.vertex_bindless.len()>0 && p.fragment_bindless.len()>0"}
                    else{"p.vertex_bindless.len()==0 && p.fragment_bindless.len()==0"};
        fs::write(&program,format!("use pkg::check;\nfn main()->i32 {{ let p=check::program(); if {test} {{0}} else {{1}} }}\n")).unwrap();
        let built=Command::new(env!("CARGO_BIN_EXE_hue")).env("HUE_STD_PATH",root.join("std"))
            .arg("build").arg(&project).args(["--shader-backend","metal","--backend","c","--jobs","2","--json","--out"])
            .arg(&app).arg("--shared-cache").arg(&cache).output().unwrap();
        assert!(built.status.success(),"{}\\n{}",String::from_utf8_lossy(&built.stdout),String::from_utf8_lossy(&built.stderr));
        assert!(Command::new(&app).status().unwrap().success());
    }
    fs::remove_dir_all(scratch).unwrap();
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires Apple offline Metal SDK and native GPU"]
fn metal_texture_chain_native_and_direct() {
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-mips-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture=root.join("tests/fixtures/metal");
    let native=root.join("std/src/render/native");
    let direct=scratch.join("mips-direct.metallib");
    let indirect=scratch.join("mips-native.metallib");
    let input=fixture.join("texture_chain.huesl");
    let d=hue::metal_artifact(&input,&fixture,&direct).unwrap();
    let b=hue::metal_bindless_artifact(&input,&fixture,&indirect).unwrap();
    for key in ["layout_id","bindings","draw_size"]{assert_eq!(d[key],b[key]);}
    assert_eq!(d["draw_size"],32);
    let entries=|report: &serde_json::Value| {
        let e=report["entries"].as_array().unwrap();
        [e.iter().find(|e|e["stage"]=="vertex").unwrap()["entry"].as_str().unwrap().to_owned(),
         e.iter().find(|e|e["stage"]=="fragment").unwrap()["entry"].as_str().unwrap().to_owned()]
    };
    let de=entries(&d);let be=entries(&b);
    let executable=scratch.join("texture-chain");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg(fixture.join("texture-chain-gpu.m")).arg(native.join("rhi_metal.m")).arg(native.join("metal_frame_ring.m")).arg("-o").arg(&executable).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    for force in [false,true] {
        let mut cmd=Command::new(&executable);
        cmd.arg(&direct).args(&de).arg(&indirect).args(&be);
        if force{cmd.arg("force");}
        let output=cmd.output().unwrap();
        assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        let log=String::from_utf8_lossy(&output.stdout);
        assert!(log.contains(if log.contains("BC=1"){"4864 pixels"}else{"3072 pixels"}));
        println!("{log}");
    }
    // Exercise the ordinary high-level Hue interface through fresh and
    // warm build-cache runs, without opening any Cocoa windows.
    let project=scratch.join("project");
    fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("hue.toml"),"name = \"metal_texture_chain\"\nversion = \"0.1.0\"\n").unwrap();
    fs::copy(fixture.join("texture-chain-main.hue"),project.join("src/main.hue")).unwrap();
    fs::copy(&input,project.join("src/texture_chain.huesl")).unwrap();
    let app=scratch.join("app");
    for _ in 0..2{
        let output=Command::new(env!("CARGO_BIN_EXE_hue")).env("HUE_STD_PATH",root.join("std"))
            .arg("build").arg(&project).args(["--shader-backend","metal","--backend","c","--jobs","2","--json","--out"])
            .arg(&app).arg("--shared-cache").arg(scratch.join("cache")).output().unwrap();
        assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        let output=Command::new(&app).output().unwrap();
        assert!(output.status.success(),"exit {:?}\n{}\n{}",output.status.code(),String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    }
    fs::remove_dir_all(scratch).unwrap();
}


#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires Apple offline Metal SDK and native GPU (no desktop window)"]
fn metal_handles_survive_old_global_lifetime_ceiling() {
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-lifetime-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture=root.join("tests/fixtures/metal");
    let native=root.join("std/src/render/native");
    let lib=scratch.join("triangle.metallib");
    let report=hue::metal_artifact(&fixture.join("triangle.huesl"),&fixture,&lib).unwrap();
    let entries=report["entries"].as_array().unwrap();
    let vertex=entries.iter().find(|e|e["stage"]=="vertex").unwrap()["entry"].as_str().unwrap();
    let fragment=entries.iter().find(|e|e["stage"]=="fragment").unwrap()["entry"].as_str().unwrap();
    let exe=scratch.join("lifetime");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-O2","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg(fixture.join("handle-lifetime-gpu.m")).arg(native.join("rhi_metal.m")).arg(native.join("metal_frame_ring.m")).arg("-o").arg(&exe).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    let output=Command::new(exe).arg(&lib).args([vertex,fragment]).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    let receipt=String::from_utf8_lossy(&output.stdout);
    assert!(receipt.contains("1100000 unique native upload handles over 5500 frames"));
    assert!(receipt.contains("4096 exact RGBA pixels; slots=256/256"),"{receipt}");
    println!("{receipt}");
    fs::remove_dir_all(scratch).unwrap();
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires native Apple Metal GPU (no desktop window)"]
fn metal_slot_generation_boundaries_and_reservation_rollback() {
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-genbound-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture=root.join("tests/fixtures/metal");
    let native=root.join("std/src/render/native");
    let exe=scratch.join("bounds");
    // Fixture includes rhi_metal.m internally to inject only the generation
    // counters and one native allocation failure, with no production hooks.
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-O2","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg(fixture.join("handle-generation-bounds.m")).arg(native.join("metal_frame_ring.m")).arg("-o").arg(&exe).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    let output=Command::new(exe).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    let receipt=String::from_utf8_lossy(&output.stdout);
    assert!(receipt.contains("8000 concurrent native buffer handles, reservation, capacity and target OOM rollback"));
    println!("{receipt}");
    fs::remove_dir_all(scratch).unwrap();
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires Apple offline Metal SDK and a native offscreen GPU"]
fn metal_additive_straight_alpha_matches_unorm_and_hdr(){
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-additive-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture=root.join("tests/fixtures/metal");
    let native=root.join("std/src/render/native");
    let input=fixture.join("bindless_texture.huesl");
    let direct=scratch.join("direct.metallib");let indirect=scratch.join("native.metallib");
    let d=hue::metal_artifact(&input,&fixture,&direct).unwrap();
    let b=hue::metal_bindless_artifact(&input,&fixture,&indirect).unwrap();
    for key in ["layout_id","bindings","draw_size"]{assert_eq!(d[key],b[key]);}
    assert_eq!(d["draw_size"],32);
    let entries=|report:&serde_json::Value|{
        let e=report["entries"].as_array().unwrap();
        [e.iter().find(|v|v["stage"]=="vertex").unwrap()["entry"].as_str().unwrap().to_owned(),
         e.iter().find(|v|v["stage"]=="fragment").unwrap()["entry"].as_str().unwrap().to_owned()]
    };
    let de=entries(&d);let ne=entries(&b);
    let exe=scratch.join("additive-native");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg(fixture.join("additive-gpu.m")).arg(native.join("rhi_metal.m")).arg(native.join("metal_frame_ring.m")).arg("-o").arg(&exe).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    for force in [false,true]{
        let mut cmd=Command::new(&exe);cmd.arg(&direct).args(&de).arg(&indirect).args(&ne);
        if force{cmd.arg("force");}
        let result=cmd.output().unwrap();
        assert!(result.status.success(),"{}\n{}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
        let output=String::from_utf8_lossy(&result.stdout);
        assert!(output.contains("4096 exact RGBA8 and 3072 exact RGBA16_FLOAT pixels"),"{output}");
        assert!(output.contains(if force{"mode=direct"}else{"mode=native argument tables"}),"{output}");
        println!("{output}");
    }
    let project=scratch.join("project");fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("hue.toml"),"name = \"metal_additive\"\nversion = \"0.1.0\"\n").unwrap();
    fs::copy(fixture.join("additive-main.hue"),project.join("src/main.hue")).unwrap();
    fs::copy(&input,project.join("src/additive.huesl")).unwrap();
    let cache=scratch.join("cache");let app=scratch.join("app");
    for _ in 0..2{
        let built=Command::new(env!("CARGO_BIN_EXE_hue")).env("HUE_STD_PATH",root.join("std"))
            .arg("build").arg(&project).args(["--shader-backend","metal","--backend","c","--jobs","2","--json","--out"])
            .arg(&app).arg("--shared-cache").arg(&cache).output().unwrap();
        assert!(built.status.success(),"{}\n{}",String::from_utf8_lossy(&built.stdout),String::from_utf8_lossy(&built.stderr));
        let result=Command::new(&app).output().unwrap();
        assert!(result.status.success(),"exit {:?}\n{}\n{}",result.status.code(),String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    }
    fs::remove_dir_all(&project).unwrap();fs::remove_dir_all(&cache).unwrap();
    let result=Command::new(&app).env_remove("HUE_STD_PATH").output().unwrap();
    assert!(result.status.success(),"exit {:?}\n{}",result.status.code(),String::from_utf8_lossy(&result.stderr));
    fs::remove_dir_all(scratch).unwrap();
}

#[test]
#[ignore = "requires Apple offline Metal SDK and a native offscreen GPU"]
fn metal_prewarmed_pipeline_replacement_preserves_in_flight_draws(){
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-replace-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture=root.join("tests/fixtures/metal");
    let native=root.join("std/src/render/native");
    let input=fixture.join("bindless_texture.huesl");
    let direct=scratch.join("direct.metallib");let indirect=scratch.join("native.metallib");
    let d=hue::metal_artifact(&input,&fixture,&direct).unwrap();
    let b=hue::metal_bindless_artifact(&input,&fixture,&indirect).unwrap();
    for key in ["layout_id","bindings","draw_size"]{assert_eq!(d[key],b[key]);}
    assert_eq!(d["draw_size"],32);
    let entries=|report:&serde_json::Value|{
        let e=report["entries"].as_array().unwrap();
        [e.iter().find(|v|v["stage"]=="vertex").unwrap()["entry"].as_str().unwrap().to_owned(),
         e.iter().find(|v|v["stage"]=="fragment").unwrap()["entry"].as_str().unwrap().to_owned()]
    };
    let de=entries(&d);let ne=entries(&b);
    let exe=scratch.join("pipeline-replace-native");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg(fixture.join("pipeline-replace-gpu.m")).arg(native.join("rhi_metal.m")).arg(native.join("metal_frame_ring.m")).arg(native.join("hue_reload.c")).arg("-o").arg(&exe).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    for force in [false,true]{
        let mut cmd=Command::new(&exe);cmd.arg(&direct).args(&de).arg(&indirect).args(&ne);
        if force{cmd.arg("force");}
        let result=cmd.output().unwrap();
        assert!(result.status.success(),"{}\n{}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
        let output=String::from_utf8_lossy(&result.stdout);
        assert!(output.contains("8192 exact replacement pixels"),"{output}");
        assert!(output.contains(if force{"mode=direct"}else{"mode=native"}),"{output}");
        println!("{output}");
    }
    let project=scratch.join("project");fs::create_dir_all(project.join("src")).unwrap();
    fs::write(project.join("hue.toml"),"name = \"metal_replace\"\nversion = \"0.1.0\"\n").unwrap();
    fs::copy(fixture.join("pipeline-replace-main.hue"),project.join("src/main.hue")).unwrap();
    fs::copy(&input,project.join("src/additive.huesl")).unwrap();
    let cache=scratch.join("cache");let app=scratch.join("app");
    for _ in 0..2{
        let built=Command::new(env!("CARGO_BIN_EXE_hue")).env("HUE_STD_PATH",root.join("std"))
            .arg("build").arg(&project).args(["--shader-backend","metal","--backend","c","--jobs","2","--json","--out"])
            .arg(&app).arg("--shared-cache").arg(&cache).output().unwrap();
        assert!(built.status.success(),"{}\n{}",String::from_utf8_lossy(&built.stdout),String::from_utf8_lossy(&built.stderr));
        let result=Command::new(&app).output().unwrap();
        assert!(result.status.success(),"exit {:?}\n{}\n{}",result.status.code(),String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    }
    fs::remove_dir_all(&project).unwrap();fs::remove_dir_all(&cache).unwrap();
    let result=Command::new(&app).env_remove("HUE_STD_PATH").output().unwrap();
    assert!(result.status.success(),"exit {:?}\n{}",result.status.code(),String::from_utf8_lossy(&result.stderr));
    fs::remove_dir_all(scratch).unwrap();
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires Apple offline Metal SDK and native GPU"]
fn metal_storage_shapes_at_last_transient_descriptor(){
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-storage-shapes-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture=root.join("tests/fixtures/metal");let native=root.join("std/src/render/native");
    let exe=scratch.join("shapes");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg(fixture.join("storage-shapes-gpu.m")).arg(native.join("rhi_metal.m")).arg(native.join("metal_frame_ring.m")).arg("-o").arg(&exe).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    let template=r#"@draw var<storage,read> items: array<TYPE>;
@draw var idx:u32;
@draw var lane:u32;
@draw var mode:u32;
@vertex fn vertex(@builtin(vertex_index) i:u32)->@builtin(position) vec4f {
    let p=array<vec2f,3>(vec2f(-1,-1),vec2f(3,-1),vec2f(-1,3));return vec4f(p[i],0,1);
}
@fragment fn fragment()->@location(0) vec4f {
    if mode==1u{return vec4f(f32(arrayLength(&items))/4.0,0,0,1);} return VALUE;
}"#;
    for (ty,value,stride) in [
        ("u32","vec4f(f32(items[i32(idx)])/255.0,0,0,1)",4),
        ("vec3f","vec4f(items[i32(idx)],1)",16),
        ("array<vec4f,2>","items[i32(idx)][lane]",32),
        ("mat4x4f","items[i32(idx)][lane]",64),
    ]{
        let input=scratch.join(format!("shape-{stride}.huesl"));
        fs::write(&input,template.replace("TYPE",ty).replace("VALUE",value)).unwrap();
        let direct=scratch.join(format!("direct-{stride}.metallib"));let indirect=scratch.join(format!("native-{stride}.metallib"));
        let d=hue::metal_artifact(&input,&scratch,&direct).unwrap();let n=hue::metal_bindless_artifact(&input,&scratch,&indirect).unwrap();
        for key in ["layout_id","bindings","draw_size","buffer_size_slots"]{assert_eq!(d[key],n[key]);}
        assert_eq!(d["bindings"][0]["min_bytes"],stride);assert_eq!(d["draw_size"],16);
        assert_eq!(n["binding_model"],"tier2_argument_tables");
        let entries=|report:&serde_json::Value|{
            let e=report["entries"].as_array().unwrap();
            [e.iter().find(|v|v["stage"]=="vertex").unwrap()["entry"].as_str().unwrap().to_owned(),
             e.iter().find(|v|v["stage"]=="fragment").unwrap()["entry"].as_str().unwrap().to_owned()]
        };
        let de=entries(&d);let ne=entries(&n);
        for force in [false,true]{
            let mut cmd=Command::new(&exe);cmd.arg(&direct).args(&de).arg(&indirect).args(&ne).arg(stride.to_string());
            if force{cmd.arg("force");}
            let result=cmd.output().unwrap();
            assert!(result.status.success(),"{ty}\n{}\n{}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
            let output=String::from_utf8_lossy(&result.stdout);
            assert!(output.contains("4096 exact RGBA pixels, persistent slot0, transient slot511"),"{output}");
            assert!(output.contains(if force{"mode=direct"}else{"mode=native"}),"{output}");
            println!("{output}");
        }
    }
    fs::remove_dir_all(scratch).unwrap();
}

#[cfg(all(target_os="macos",target_arch="aarch64"))]
#[test]
#[ignore="requires Apple offline Metal SDK and actual Tier2 GPU"]
fn metal_texture_load_checked_native_and_direct(){
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-texload-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture=root.join("tests/fixtures/metal");
    let native=root.join("std/src/render/native");
    let run=|cmd:&mut Command|{
        let out=cmd.output().unwrap();
        assert!(out.status.success(),"{}\n{}",String::from_utf8_lossy(&out.stdout),String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    let exe=scratch.join("texture-load");
    run(Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg(fixture.join("texture-load-gpu.m")).arg(native.join("rhi_metal.m")).arg(native.join("metal_frame_ring.m")).arg("-o").arg(&exe));
    let raw=scratch.join("texture-load-raw");
    run(Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","Metal"])
        .arg(fixture.join("texture-load-raw-gpu.m")).arg("-o").arg(&raw));
    let entries=|report:&serde_json::Value|{
        let e=report["entries"].as_array().unwrap();
        ["vertex","fragment"].map(|stage|e.iter().find(|e|e["stage"]==stage).unwrap()["entry"].as_str().unwrap().to_owned())
    };
    for(name,kind,size) in [("present_texture_load","present",4),("texture_load_bounds","bounds",20)] {
        let input=fixture.join(format!("{name}.huesl"));
        let d=scratch.join(format!("{name}-direct.metallib"));
        let b=scratch.join(format!("{name}-native.metallib"));
        let dr=hue::metal_artifact(&input,&fixture,&d).unwrap();
        let br=hue::metal_bindless_artifact(&input,&fixture,&b).unwrap();
        for key in ["bindings","layout_id","draw_size","source_graph_blake3"]{assert_eq!(dr[key],br[key]);}
        assert_eq!(dr["draw_size"],size);assert_eq!(br["binding_model"],"tier2_argument_tables");
        let de=entries(&dr);let be=entries(&br);
        for mode in ["direct","native"]{
            let log=run(Command::new(&exe).arg(&d).args(&de).arg(&b).args(&be).args([kind,mode]));
            assert!(log.contains(&format!("mode={mode} exact/tolerance pixel checks; stale handle refused; slots=0,255")));
            println!("{log}");
        }
        if kind=="bounds"{
            let log=run(Command::new(&raw).arg(&b).args(&be));
            assert!(log.contains("144 exact pixels including physical slots 0/255, invalid descriptors 256/4095 read zero"));
            println!("{log}");
        }
    }
    // Leave unsupported texture operation combinations explicitly rejected;
    // no global Restrict policy or unproven resource escape.
    let unsupported=scratch.join("unsupported.huesl");
    let bounds=fs::read_to_string(fixture.join("texture_load_bounds.huesl")).unwrap();
    fs::write(&unsupported,bounds.replace("textureDimensions(picture)","textureDimensions(picture,0)")).unwrap();
    let d=scratch.join("unsupported-direct.metallib");
    let n=scratch.join("unsupported-native.metallib");
    hue::metal_artifact(&unsupported,&scratch,&d).unwrap();
    assert!(hue::metal_bindless_artifact(&unsupported,&scratch,&n).unwrap_err().contains("texture use outside canonical dimension/load"));
    assert!(!n.exists());
    // High-level standard import has to compile both offline variants; this
    // was the actual original failure in Perro's unchanged present shader.
    let source=scratch.join("source");
    fs::create_dir(&source).unwrap();
    fs::copy(fixture.join("present_texture_load.huesl"),source.join("present.huesl")).unwrap();
    fs::write(source.join("main.hue"),"use pkg::present;\n@fn main()->i32 { let shader=present::program(); if shader.draw_size==4 {0}else{1} }\n").unwrap();
    let app=scratch.join("import");
    for _ in 0..2{
        run(Command::new(env!("CARGO_BIN_EXE_hue")).env("HUE_STD_PATH",root.join("std")).arg("build").arg(source.join("main.hue"))
            .args(["--backend","c","--shader-backend","metal","--jobs","2","--out"]).arg(&app).arg("--shared-cache").arg(scratch.join("cache")));
        run(&mut Command::new(&app));
    }
    fs::remove_dir_all(scratch).unwrap();
}

#[cfg(all(target_os="macos",target_arch="aarch64"))]
#[test]
fn metal_mixed_storage_texture_load_and_explicit_gradient_guards(){
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-mixed-load-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture=root.join("tests/fixtures/metal");
    let run=|cmd:&mut Command|{
        let out=cmd.output().unwrap();
        assert!(out.status.success(),"{}\n{}",String::from_utf8_lossy(&out.stdout),String::from_utf8_lossy(&out.stderr));
        String::from_utf8(out.stdout).unwrap()
    };
    let shader=fixture.join("mixed_load_grad.huesl");
    let direct=scratch.join("direct.metallib");let native=scratch.join("native.metallib");
    let d=hue::metal_artifact(&shader,&fixture,&direct).unwrap();
    let n=hue::metal_bindless_artifact(&shader,&fixture,&native).unwrap();
    for key in ["layout_id","bindings","draw_size","buffer_size_slots"]{assert_eq!(d[key],n[key]);}
    let entries=n["entries"].as_array().unwrap();
    let v=entries.iter().find(|e|e["stage"]=="vertex").unwrap()["entry"].as_str().unwrap();
    let f=entries.iter().find(|e|e["stage"]=="fragment").unwrap()["entry"].as_str().unwrap();
    let raw=scratch.join("mixed-load-raw");
    run(Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","Metal"])
        .arg(fixture.join("mixed-load-raw-gpu.m")).arg("-o").arg(&raw));
    assert!(run(Command::new(&raw).arg(&native).args([v,f])).contains("208 exact pixels"));
    // Implicit derivatives cannot be moved into the divergent descriptor
    // guard. Direct remains valid; native must refuse rather than clamp to
    // a different texture/sampler.
    let method=fs::read_to_string(&shader).unwrap();
    let unsupported=scratch.join("unsupported.huesl");
    fs::write(&unsupported,method.replace("textureSampleGrad(picture,filtering,vec2f(0.5),vec2f(0.0),vec2f(0.0))","textureSample(picture,filtering,vec2f(0.5))")).unwrap();
    // Branch is controlled by uniform draw mode in this fixture; implicit
    // sampling is valid direct and deliberately outside the native lowerer.
    hue::metal_artifact(&unsupported,&scratch,&scratch.join("unsupported-direct.metallib")).unwrap();
    assert!(hue::metal_bindless_artifact(&unsupported,&scratch,&scratch.join("unsupported-native.metallib")).unwrap_err().contains("texture use outside canonical dimension/load"));
    fs::remove_dir_all(scratch).unwrap();
}
