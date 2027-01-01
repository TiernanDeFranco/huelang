#[cfg(all(target_os="macos",target_arch="aarch64"))]
#[test]
#[ignore="requires offline Apple Metal SDK and actual M1/Tier2 GPU"]
fn metal_canvas_srgb_native_and_direct(){
    use std::{fs,path::Path,process::Command,time::SystemTime};
    let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch=std::env::temp_dir().join(format!("hue-metal-canvas-srgb-{}-{stamp}",std::process::id()));
    fs::create_dir(&scratch).unwrap();
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let fixture=root.join("tests/fixtures/metal_canvas_srgb");
    for profile in ["dev","release"]{
        let out=scratch.join(profile);
        let mut cmd=Command::new(env!("CARGO_BIN_EXE_hue"));
        cmd.env("HUE_STD_PATH",root.join("std")).args(["build","--backend","c","--shader-backend","metal","--jobs","2","--out"])
            .arg(&out).arg(fixture.join("main.hue"));
        if profile=="release"{cmd.arg("--release");}
        let built=cmd.output().unwrap();
        assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
        let output=Command::new(&out).current_dir(&scratch).env_remove("HUE_STD_PATH").env("PATH","").output().unwrap();
        assert!(output.status.success(),"{}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
        let log=String::from_utf8(output.stdout).unwrap();
        for mode in ["force=0 direct_only=0","force=1 direct_only=0","force=0 direct_only=1"]{
            assert!(log.contains(&format!("{mode} 1024 encoded + 1024 decoded pixels, blend/readback mismatches=0 sample mismatches=0")));
        }
        println!("{profile}\n{log}");
    }
    fs::remove_dir_all(scratch).unwrap();
}
