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
    // Do not replace a valid artifact when an unsupported shader fails.
    let before=fs::read(&lib).unwrap();
    let unsupported=scratch.join("unsupported.huesl");
    fs::write(&unsupported,"@compute @workgroup_size(64) fn transform(value: u32, index: u32) -> u32 { return value + index; }").unwrap();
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
    let executable=scratch.join("window-rhi");
    let built=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-Wall","-Wextra","-Werror","-framework","Foundation","-framework","AppKit","-framework","QuartzCore","-framework","Metal","-I"])
        .arg(&native).arg("-I").arg(&window).arg(fixture.join("window-rhi.m")).arg(native.join("rhi_metal.m")).arg(native.join("metal_frame_ring.m")).arg(window.join("cocoa.m")).arg("-o").arg(&executable).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    let output=Command::new(executable).arg(&lib).args([vertex,fragment]).output().unwrap();
    assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
    assert!(String::from_utf8_lossy(&output.stdout).contains("4 presented frames, resize, hide/show, close, teardown, recreate"));
    fs::remove_dir_all(scratch).unwrap();
}
