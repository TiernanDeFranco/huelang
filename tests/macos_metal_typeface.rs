#[cfg(all(target_os="macos",target_arch="aarch64"))]
#[test]
#[ignore="requires actual Apple Metal GPU, CoreText SDK and installed supplemental Arial.ttf"]
fn metal_typeface_native_and_direct(){
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-typeface-{}-{stamp}",std::process::id()));
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture=root.join("tests/fixtures/metal_typeface");
    let font=Path::new("/System/Library/Fonts/Supplemental/Arial.ttf");
    assert!(font.is_file(),"Apple supplemental Arial test font is required");
    fs::create_dir(&scratch).unwrap();
    let run=scratch.join("source-free");fs::create_dir(&run).unwrap();
    let source=scratch.join("src");fs::create_dir(&source).unwrap();
    for name in ["main.hue","verify.c","path_and_fallback.hue"]{
        fs::copy(fixture.join(name),source.join(name)).unwrap();
    }
    fs::copy(font,source.join("fixture.ttf")).unwrap();
    let raster=scratch.join("raster-oracle");
    let built=Command::new("/usr/bin/xcrun").args(["--sdk","macosx","clang","-Wall","-Wextra","-Werror","-I"])
        .arg(root.join("std/src/render/native")).arg(fixture.join("raster-oracle.c"))
        .args(["-framework","CoreText","-framework","CoreGraphics","-framework","CoreFoundation","-o"]).arg(&raster).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    let result=Command::new(raster).arg(font).output().unwrap();
    assert!(result.status.success(),"{}\n{}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    println!("{}",String::from_utf8_lossy(&result.stdout));
    for profile in ["dev","release"]{
        for (name,input) in [("font","main.hue"),("fallback","path_and_fallback.hue")]{
            let out=run.join(format!("{name}-{profile}"));
            let mut cmd=Command::new(env!("CARGO_BIN_EXE_hue"));
            cmd.env("HUE_STD_PATH",root.join("std")).args(["build","--backend","c","--shader-backend","metal","--jobs","2","--out"])
                .arg(&out).arg(source.join(input));
            if profile=="release"{cmd.arg("--release");}
            let built=cmd.output().unwrap();
            assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
            let dylibs=Command::new("/usr/bin/otool").arg("-L").arg(&out).output().unwrap();
            assert!(dylibs.status.success()&&String::from_utf8_lossy(&dylibs.stdout).contains("CoreText.framework"));
        }
    }
    // The compiled byte-face tests are source independent. Path tests use
    // the explicitly requested local installed font, not this source copy.
    fs::remove_file(source.join("fixture.ttf")).unwrap();
    for profile in ["dev","release"]{
        for name in ["font","fallback"]{
            let out=run.join(format!("{name}-{profile}"));
            let output=Command::new(&out).current_dir(&run).env_remove("HUE_STD_PATH").env("PATH","").output().unwrap();
            assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
            let log=String::from_utf8(output.stdout).unwrap();
            if name=="font"{
                for force in [0,1]{
                    assert!(log.contains(&format!("native font force={force}")));
                    assert!(log.contains(&format!("native font clip force={force}")));
                }
            }
            println!("{name} {profile}\n{log}");
        }
    }
    // Reaching only the Metal canvas must not directly link CoreText.
    let no_font=run.join("no-font-canvas");
    let built=Command::new(env!("CARGO_BIN_EXE_hue")).env("HUE_STD_PATH",root.join("std"))
        .args(["build","--backend","c","--shader-backend","metal","--jobs","2","--out"])
        .arg(&no_font).arg(root.join("tests/fixtures/metal_canvas/main.hue")).output().unwrap();
    assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
    let libs=Command::new("/usr/bin/otool").arg("-L").arg(&no_font).output().unwrap();
    assert!(libs.status.success()&&!String::from_utf8_lossy(&libs.stdout).contains("CoreText.framework"));
    let native=Command::new(no_font).current_dir(&run).env_remove("HUE_STD_PATH").env("PATH","").output().unwrap();
    assert!(native.status.success(),"{}",String::from_utf8_lossy(&native.stderr));
    fs::remove_dir_all(scratch).unwrap();
}
