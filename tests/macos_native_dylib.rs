//! Actual macOS arm64 trusted local plugin ABI, no external libraries.
#![cfg(all(target_os="macos",target_arch="aarch64"))]
use std::{env,fs,path::{Path,PathBuf},process::Command,time::SystemTime};
struct Scratch(PathBuf);
impl Scratch{
    fn new()->Self{
        let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path=env::temp_dir().join(format!("hue-mac-dylib-{}-{stamp}",std::process::id()));fs::create_dir(&path).unwrap();Self(path)
    }
}
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn expect_exit(exe:&Path,work:&Path,expected:i32){
    let out=Command::new(exe).current_dir(work).env_remove("HUE_STD_PATH").output().unwrap();assert_eq!(out.status.code(),Some(expected),"{}: {out:?}",exe.display());
}
fn run(command:&mut Command){let out=command.output().unwrap();assert!(out.status.success(),"{out:?}");}
#[test]
#[ignore="requires Apple Silicon and installed Apple C SDK"]
fn macos_trusted_local_dylib_is_runtime_only_and_source_free(){
    let scratch=Scratch::new();let root=Path::new(env!("CARGO_MANIFEST_DIR"));let source=scratch.0.join("sources");let work=scratch.0.join("trusted plugin ☃");let cache=scratch.0.join("cache");
    fs::create_dir(&source).unwrap();fs::create_dir(&work).unwrap();
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let example=root.join("examples/dylib");
    for name in ["main.hue","adapter.c","plugin.hue"]{fs::copy(example.join(name),source.join(name)).unwrap();}
    let strict=Command::new("/usr/bin/xcrun").args(["-sdk","macosx","clang","-std=c17","-Wall","-Wextra","-Werror","-fsyntax-only"])
        .arg(root.join("std/src/dylib/native.c")).arg(source.join("adapter.c")).output().unwrap();assert!(strict.status.success(),"{strict:?}");
    let plugin=work.join("plugin.dylib");let absolute=plugin.to_str().unwrap();
    // Exact known ABI from the example adapter; verify independent native
    // references and two path spellings, not arbitrary symbol invocation.
    let checks=r#"
use std::ffi::CStr;
use std::dylib::{open,has,close,ok,invalid_path,open_failed};
use C "adapter.c";
trusted ffi @fn plugin_transform(handle:^mut (),value:i32,out:&mut i32)->i32
    effects:[Alloc,BorrowHandle(handle,close),Write(out)];
@fn main()->i32{
    let mut status:i32=99;
    let bare=open@(CStr::literal("plugin.dylib"),&mut status);
    if !bare.is_null(){close(bare);return 1;}
    if status!=invalid_path(){return 2;}
    let relative=open@(CStr::literal("../plugin.dylib"),&mut status);
    if !relative.is_null(){close(relative);return 3;}
    if status!=invalid_path(){return 4;}
    let missing=open@(CStr::literal("./nonexistent.dylib"),&mut status);
    if !missing.is_null(){close(missing);return 5;}
    if status!=open_failed(){return 6;}
    let first=open@(CStr::literal("./plugin.dylib"),&mut status);
    if first.is_null(){return 7;}
    let second=open@(CStr::literal(ABSOLUTE),&mut status);
    close(first);
    if second.is_null(){return 8;}
    let good=has@(second,CStr::literal("transform"));let absent=has@(second,CStr::literal("missing"));let empty=has@(second,CStr::literal(""));
    let mut answer:i32=99;
    let failed=plugin_transform@(second,17,&mut answer);
    close(second);
    if good!=1||absent!=0||empty!=0||failed!=0||answer!=42||status!=ok(){return 9;}
    0
}
"#.replace("ABSOLUTE",&format!("{absolute:?}"));fs::write(source.join("checks.hue"),checks).unwrap();
    fs::write(source.join("other.hue"),"ffi export fn other(n:i32)->i32{n}").unwrap();
    let mut hosts=Vec::new();let mut checks=Vec::new();
    for profile in ["dev","release"]{for name in ["main","checks"]{
        let exe=work.join(format!("{name}-{profile}"));
        let mut cmd=Command::new(&cli);cmd.env("HUE_STD_PATH",root.join("std")).arg("build").arg(source.join(format!("{name}.hue")))
            .args(["--backend","c","--jobs","2","--json","--out"]).arg(&exe).arg("--shared-cache").arg(&cache);
        if profile=="release"{cmd.arg("--release");}run(&mut cmd);
        let dependencies=Command::new("/usr/bin/otool").arg("-L").arg(&exe).output().unwrap();assert!(dependencies.status.success());
        assert!(!String::from_utf8_lossy(&dependencies.stdout).contains("plugin.dylib"),"host must not link the plugin");
        if name=="main"{expect_exit(&exe,&work,10);hosts.push(exe);}else{checks.push(exe);}
    }}
    assert!(!plugin.exists());
    let other=work.join("other.dylib");
    for (name,output) in [("plugin",&plugin),("other",&other)]{
        run(Command::new(&cli).env("HUE_STD_PATH",root.join("std")).arg("lib").arg("build").arg(source.join(format!("{name}.hue"))).args(["--kind","dynamic","--out"]).arg(output));
        let file=Command::new("/usr/bin/file").arg(output).output().unwrap();assert!(file.status.success());
        let format=String::from_utf8_lossy(&file.stdout);assert!(format.contains("Mach-O 64-bit dynamically linked shared library arm64"),"{format}");
    }
    // Native executable and dylib bytes remain, not compiler- or source-backed
    // execution. Remove only the test-owned source, cache and generated headers.
    fs::remove_dir_all(&source).unwrap();fs::remove_dir_all(&cache).unwrap();
    for path in [&plugin,&other]{fs::remove_file(path.with_extension("h")).unwrap();}
    for exe in &hosts{expect_exit(exe,&work,0);println!("PASS macOS source-free host {} typed 17->42",exe.display());}
    for exe in &checks{expect_exit(exe,&work,0);println!("PASS macOS source-free independent refs, relative/absolute Unicode paths, missing/empty symbols and invalid paths");}
    fs::copy(&other,&plugin).unwrap();
    for exe in &hosts{expect_exit(exe,&work,11);println!("PASS same host rejects alternate local dylib without transform");}
    fs::remove_file(&plugin).unwrap();for exe in &hosts{expect_exit(exe,&work,10);}
}
