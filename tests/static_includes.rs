use hue::{Session, Settings, native};
use std::{fs, path::PathBuf, sync::atomic::{AtomicUsize, Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new(source: &str, bytes: &[u8]) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!("hue-static-includes-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("main.hue"), source).unwrap();
        fs::write(path.join("data.bin"),bytes).unwrap();
        Self(path)
    }
    fn check(&self) -> hue::Check { Session::one_shot().check(&self.0.join("main.hue"),Settings::default()) }
}
impl Drop for Fixture { fn drop(&mut self) { let _=fs::remove_dir_all(&self.0); } }
const SOURCE: &str = r#"
#[asset(data = "data.bin")]
fn first(b: &[u8]) -> u8 req: [b.len() >= 1] { b[0] }
fn second() -> u8 { let b = #include["data.bin"]; b[1] }
fn main() -> i32 {
    let bytes = #include[data];
    #[assert(bytes.len() == 4096)];
    if first(bytes) != 255 || second() != 128 || bytes[4095] != 17 { return 1; }
    0
}
"#;
fn large() -> Vec<u8> { let mut a=vec![255u8;4096];a[1]=128;a[2]=0;a[4095]=17;a }
#[test]
fn pooled_blob_has_exact_extent_and_native_read_only_storage() {
    let bytes=large(); let fixture=Fixture::new(SOURCE,&bytes);let checked=fixture.check();
    assert!(checked.diagnostics.is_empty(), "{:#?}",checked.diagnostics);
    assert!(checked.summaries.iter().all(|s| !s.effects.may_allocate && !s.assumes_foreign_contracts));
    let emitted=native::emit(&checked).unwrap();
    let source=emitted.units.join("\n");
    assert_eq!(source.matches("const uint8_t hue_asset_").count(),1);
    assert!(source.contains("[4096]"));
    assert!(source.contains("\\377\\200\\000"));
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))] {
        use object::{Object,ObjectSection,SectionKind};
        let n=native::emit_cranelift(&checked,false,false).unwrap();
        let file=object::File::parse(n.code.bytes.as_slice()).unwrap();
        let count=file.sections().filter(|s|s.kind()==SectionKind::ReadOnlyData).map(|s|s.data().unwrap().windows(bytes.len()).filter(|w|*w==bytes.as_slice()).count()).sum::<usize>();
        assert_eq!(count,1,"one exact read-only native blob");
    }
}
#[test]
fn rejects_oob_mutation_undeclared_invalid_text_and_missing_file() {
    for (source,data) in [
        ("#[asset(data=\"data.bin\")] fn main(){ let b=#include[data]; let x=b[2]; }", vec![0,1]),
        ("#[asset(data=\"data.bin\")] fn main(){ let b=#include[data]; b[0]=0; }", vec![1]),
        ("fn main(){ let b=#include[\"../data.bin\"]; }", vec![1]),
        ("#[asset(data=\"data.bin\")] fn main(){ let b=#include[data,text]; }", vec![255]),
        ("#[asset(data=\"missing.bin\")] fn main(){ let b=#include[data]; }", vec![1]),
        ("#[asset(data=\"../data.bin\")] fn main(){ let b=#include[data]; }", vec![1]),
        ("#[asset(data=\"data.bin\")] fn main(){ let b=#include[data]; let x=b[0]; }", vec![]),
    ] {
        let fixture=Fixture::new(source,&data);let checked=fixture.check();
        assert!(!checked.diagnostics.is_empty(),"accepted {source}");
        assert!(native::emit(&checked).is_err());
    }
}
#[test]
fn changing_length_invalidates_warm_proof_and_same_length_change_changes_native_data() {
    let fixture=Fixture::new(SOURCE,&large());let path=fixture.0.join("main.hue");let mut session=Session::default();
    let first=session.check(&path,Settings::default());assert!(first.diagnostics.is_empty(),"{:#?}",first.diagnostics);
    let mut replacement=large();replacement[1]=129;fs::write(fixture.0.join("data.bin"),&replacement).unwrap();
    let changed=session.check(&path,Settings::default());assert!(changed.diagnostics.is_empty(),"{:#?}",changed.diagnostics);
    assert_ne!(native::emit(&first).unwrap().units,native::emit(&changed).unwrap().units);
    fs::write(fixture.0.join("data.bin"),vec![255,128]).unwrap();
    let short=session.check(&path,Settings::default());assert!(!short.diagnostics.is_empty());
    assert_eq!(short.diagnostics,fixture.check().diagnostics);
}
#[test]
fn empty_and_valid_utf8_use_exact_lengths() {
    for (source,bytes) in [
        ("#[asset(data=\"data.bin\")] fn main(){let b=#include[data]; #[assert(b.len()==0)];}",vec![]),
        ("#[asset(data=\"data.bin\")] fn main(){let s=#include[data,text]; #[assert(s.len()==3)];}","é\0".as_bytes().to_vec()),
    ] {
        let checked=Fixture::new(source,&bytes).check();assert!(checked.diagnostics.is_empty(),"{source}: {:#?}",checked.diagnostics);
        assert!(native::emit(&checked).is_ok());
    }
}
#[test]
#[ignore="requires native C compiler and linker; Windows packaged toolchain beside CLI"]
fn both_native_backends_run_without_source_assets_and_build_cache_tracks_edits() {
    let fixture=Fixture::new(SOURCE,&large());let path=fixture.0.join("main.hue");
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for backend in ["c","cranelift"] {
        fs::write(fixture.0.join("data.bin"),large()).unwrap();
        let out=fixture.0.join(format!("{backend}.exe"));
        let build=|| std::process::Command::new(&cli).current_dir(&fixture.0).arg("build").arg(&path).args(["--backend",backend,"--release","--out"]).arg(&out).output().unwrap();
        let b=build();assert!(b.status.success(),"{}",String::from_utf8_lossy(&b.stderr));
        fs::remove_file(fixture.0.join("data.bin")).unwrap();
        assert_eq!(std::process::Command::new(&out).status().unwrap().code(),Some(0));
        let mut replacement=large();replacement[1]=129;fs::write(fixture.0.join("data.bin"),replacement).unwrap();
        let b=build();assert!(b.status.success(),"{}",String::from_utf8_lossy(&b.stderr));
        fs::remove_file(fixture.0.join("data.bin")).unwrap();
        assert_eq!(std::process::Command::new(&out).status().unwrap().code(),Some(1));
    }
}
#[test]
fn explicit_literal_path_declares_and_pools_near_quota_asset_without_aggregate_expansion() {
    use std::time::Instant;
    let n=1024*1024;let mut x=0x716f1281u32;let bytes:Vec<u8>=(0..n).map(|_|{x^=x<<13;x^=x>>17;x^=x<<5;x as u8}).collect();
    let source=r#"
        fn a() -> u8 { let data = #include["data.bin"]; data[5] }
        fn main() -> i32 {
            let data = #include["data.bin"];
            #[assert(data.len()==1048576)];
            if data[1048575]==a(){return 1;}
            0
        }
    "#;
    let fixture=Fixture::new(source,&bytes);let start=Instant::now();let checked=fixture.check();let verify=start.elapsed();
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert_eq!(checked.project.assets.len(),1);
    assert_eq!(checked.project.assets.values().next().unwrap().bytes.len(),n);
    assert!(checked.summaries.iter().all(|s| !s.effects.may_allocate && !s.assumes_foreign_contracts));
    let start=Instant::now();let c=native::emit(&checked).unwrap();let ctime=start.elapsed();
    let source=c.units.join("\n");assert_eq!(source.matches("const uint8_t hue_asset_").count(),1);
    assert!(source.contains("[1048576]"));assert!(source.len() <= 4*n + 65536, "only one C literal plus code: {} bytes",source.len());
    eprintln!("{}-byte asset, verified {:?}, C emitted {} bytes in {:?}",n,verify,source.len(),ctime);
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))] {
        use object::{Object,ObjectSection,SectionKind};let start=Instant::now();
        let native=native::emit_cranelift(&checked,false,false).unwrap();let elapsed=start.elapsed();
        let file=object::File::parse(native.code.bytes.as_slice()).unwrap();
        let count=file.sections().filter(|s|s.kind()==SectionKind::ReadOnlyData).map(|s|s.data().unwrap().windows(bytes.len()).filter(|w|*w==bytes.as_slice()).count()).sum::<usize>();
        assert_eq!(count,1);assert!(native.code.bytes.len()<n+128*1024);
        eprintln!("Cranelift object: {} bytes (+{} overhead), emitted {:?}",native.code.bytes.len(),native.code.bytes.len()-n,elapsed);
    }
    fs::write(fixture.0.join("data.bin"),vec![0;n+1]).unwrap();let over=fixture.check();assert!(over.diagnostics.iter().any(|d|d.code=="HUE-X016"));
}
#[test]
fn equivalent_canonical_declarations_share_the_same_snapshot_and_quota() {
    // Two names for the same real file are still a single one-MiB input.
    let fixture=Fixture::new(r#"
        #[asset(a="data.bin")]
        #[asset(b="data.bin")]
        fn main(){ let left=#include[a]; let right=#include[b]; #[assert(left.len()==right.len())]; }
    "#,&vec![0;1024*1024]);
    let checked=fixture.check();assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let a=&checked.project.assets["a"];let b=&checked.project.assets["b"];
    assert!(std::sync::Arc::ptr_eq(&a.bytes,&b.bytes));
}
#[test]
fn literal_directory_rejected_and_dependency_cannot_read_entry_files() {
    let fixture=Fixture::new("fn main(){ let b=#include[\"dir\"]; }",b"secret");
    fs::create_dir(fixture.0.join("dir")).unwrap();
    let checked=fixture.check();assert!(checked.diagnostics.iter().any(|d|d.code=="HUE-X016"));
    let dependency=Fixture::new("fn main(){}", b"dependency own data");
    fs::write(dependency.0.join("lib.hue"),"pub fn read()->u8{let b=#include[\"data.bin\"];b[0]}").unwrap();
    fs::write(fixture.0.join("main.hue"),"use dep::foreign::lib::read; fn main()->i32{if read()==0{return 1;}0}").unwrap();
    let output=std::process::Command::new(env!("CARGO_BIN_EXE_hue")).arg("verify").arg(fixture.0.join("main.hue")).args(["--json","--extern"]).arg(format!("foreign={}",dependency.0.join("lib.hue").display())).output().unwrap();
    let result:serde_json::Value=serde_json::from_slice(&output.stdout).unwrap();
    assert!(result["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-X016"),"{result:#}");
}
#[test]
fn symlink_inside_deduplicates_snapshot_and_escape_is_rejected() {
    let fixture=Fixture::new(r#"
        fn main(){ let a=#include["data.bin"];let b=#include["alias.bin"];#[assert(a.len()==b.len())];}
    "#,&vec![5;1024*1024]);
    #[cfg(unix)] use std::os::unix::fs::symlink as link;
    #[cfg(windows)] use std::os::windows::fs::symlink_file as link;
    #[cfg(any(unix,windows))] {
        if let Err(error)=link(fixture.0.join("data.bin"),fixture.0.join("alias.bin")) {
            // Windows restricts symlink creation without Developer Mode. The
            // canonical check still runs on platforms that permit this fixture.
            eprintln!("symlink fixture unavailable: {error}");return;
        }
        let checked=fixture.check();assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
        let mut inputs=checked.project.assets.values();let a=inputs.next().unwrap();let b=inputs.next().unwrap();assert!(std::sync::Arc::ptr_eq(&a.bytes,&b.bytes));
        let outside=Fixture::new("fn main(){}",b"not an input");
        fs::remove_file(fixture.0.join("alias.bin")).unwrap();link(outside.0.join("data.bin"),fixture.0.join("alias.bin")).unwrap();
        let rejected=fixture.check();assert!(rejected.diagnostics.iter().any(|d|d.code=="HUE-X016"));
    }
}

#[cfg(windows)]
#[test]
fn windows_directory_junction_alias_is_pooled_and_escape_rejected() {
    let fixture=Fixture::new(r#"fn main(){let a=#include["inside/data.bin"];let b=#include["alias/data.bin"];#[assert(a.len()==b.len())];}"#,b"wrong file");
    let inside=fixture.0.join("inside");fs::create_dir(&inside).unwrap();fs::write(inside.join("data.bin"),vec![5;1024*1024]).unwrap();
    let alias=fixture.0.join("alias");
    let junction=|target:&std::path::Path| std::process::Command::new("powershell.exe").args(["-NoProfile","-NonInteractive","-Command","& { param($p,$t) New-Item -ItemType Junction -Path $p -Target $t -ErrorAction Stop | Out-Null }"]).arg(&alias).arg(target).status().unwrap().success();
    assert!(junction(&inside),"could not create in-root directory junction");
    let checked=fixture.check();assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let mut files=checked.project.assets.values();let a=files.next().unwrap();let b=files.next().unwrap();assert!(std::sync::Arc::ptr_eq(&a.bytes,&b.bytes));
    fs::remove_dir(&alias).unwrap();
    let outside=Fixture::new("fn main(){}",b"outside secret");
    assert!(junction(&outside.0),"could not create outside directory junction");
    let rejected=fixture.check();assert!(rejected.diagnostics.iter().any(|d|d.code=="HUE-X016"),"{:#?}",rejected.diagnostics);
    fs::remove_dir(&alias).unwrap();
}
