//! Actual Apple Silicon child-process and argument/environment providers.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
use std::{env,fs,path::{Path,PathBuf},process::{Command,Stdio},thread,time::{Duration,Instant,SystemTime}};

struct Scratch(PathBuf);
impl Scratch{
    fn new()->Self{
        let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path=env::temp_dir().join(format!("hue-mac-process-{}-{stamp}",std::process::id()));
        fs::create_dir(&path).unwrap();Self(path)
    }
}
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn bounded_exit(command:&mut Command,description:&str){
    let mut child=command.stdout(Stdio::inherit()).stderr(Stdio::inherit()).spawn().unwrap();
    let deadline=Instant::now()+Duration::from_secs(10);
    loop{
        if let Some(status)=child.try_wait().unwrap(){assert!(status.success(),"{description}: {status}");break;}
        if Instant::now()>=deadline{let _=child.kill();let _=child.wait();panic!("{description} timed out");}
        thread::sleep(Duration::from_millis(10));
    }
}
fn strict_c(source:&Path,include:Option<&Path>,out:&Path){
    let mut cmd=Command::new("/usr/bin/xcrun");cmd.args(["-sdk","macosx","clang","-std=c17","-Wall","-Wextra","-Werror"]);
    if let Some(include)=include{cmd.arg("-I").arg(include);}
    let result=cmd.arg(source).arg("-o").arg(out).output().unwrap();assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));
}
#[test]
#[ignore="requires Apple Silicon and installed Apple C SDK"]
fn macos_child_capture_arguments_and_environment(){
    let scratch=Scratch::new();let root=Path::new(env!("CARGO_MANIFEST_DIR"));let fixture=root.join("tests/fixtures/macos");
    let work=scratch.0.join("work space ☃");let sources=scratch.0.join("source");let cache=scratch.0.join("cache");
    fs::create_dir(&work).unwrap();fs::create_dir(&sources).unwrap();
    strict_c(&root.join("examples/process_child/helper.c"),None,&work.join("process-argv-helper.exe"));
    strict_c(&fixture.join("process-helper.c"),None,&work.join("capture-helper.exe"));
    let provider=work.join("native-process");strict_c(&fixture.join("process-native.c"),Some(&root.join("std/src/process")),&provider);
    bounded_exit(Command::new(&provider).current_dir(&work),"strict C PID and closed-fd oracle");
    let inputs=[("child",root.join("examples/process_child/main.hue")),("capture-args",fixture.join("process-capture-args.hue")),("environment",root.join("examples/process_environment/main.hue"))];
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let mut artifacts=Vec::new();
    for (name,source) in inputs{
        let input=sources.join(format!("{name}.hue"));fs::copy(source,&input).unwrap();
        for profile in ["dev","release"]{
            let exe=work.join(format!("{name}-{profile}"));
            let mut cmd=Command::new(&cli);cmd.env("HUE_STD_PATH",root.join("std")).arg("build").arg(&input)
                .args(["--backend","c","--jobs","2","--json","--out"]).arg(&exe).arg("--shared-cache").arg(&cache);
            if profile=="release"{cmd.arg("--release");}
            let built=cmd.output().unwrap();assert!(built.status.success(),"{name}/{profile}: {}\n{}",String::from_utf8_lossy(&built.stdout),String::from_utf8_lossy(&built.stderr));
            artifacts.push((name,profile,exe));
        }
    }
    // Every artifact runs with its source and build cache removed. This is
    // an ordinary native executable, not a Hue runtime/compiler invocation.
    fs::remove_dir_all(&sources).unwrap();fs::remove_dir_all(&cache).unwrap();
    for (name,profile,exe) in artifacts{
        let mut cmd=Command::new(&exe);cmd.current_dir(&work).env_remove("HUE_STD_PATH")
            .env("HUE_TEST_ENVIRONMENT_VALUE_20261229","A☃ Z").env("HUE_TEST_ENVIRONMENT_EMPTY_20261229","").env_remove("HUE_TEST_ENVIRONMENT_MISSING_20261229");
        if name=="capture-args"{cmd.args(["","two words","☃","a\"\\"]);}
        bounded_exit(&mut cmd,&format!("{name}/{profile}"));
        println!("PASS macOS source-free C {name}/{profile}");
    }
}
