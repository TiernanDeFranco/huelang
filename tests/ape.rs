use std::{
    env, fs,
    path::PathBuf,
    process::{Command, Output},
    sync::atomic::{AtomicU64, Ordering},
    time::SystemTime,
};

const MANIFEST: &str = include_str!("../examples/ape_cli/hue.toml");
const SAMPLE: &str = include_str!("../examples/ape_cli/main.hue");

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let root =
            env::temp_dir().join(format!("hue-ape-{}-{stamp}-{sequence}", std::process::id()));
        fs::create_dir(&root).unwrap();
        fs::write(root.join("hue.toml"), MANIFEST).unwrap();
        fs::write(root.join("main.hue"), source).unwrap();
        Self(root)
    }

    fn hue(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hue"));
        command.current_dir(&self.0).args(args);
        command
    }

    fn without_tools(&self, args: &[&str]) -> Output {
        self.hue(args)
            .env("HUE_COSMOCC", self.0.join("not-installed"))
            .output()
            .unwrap()
    }

    fn rejects(&self, args: &[&str], terms: &[&str]) {
        let out = self.without_tools(args);
        let message = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(!out.status.success(), "{args:?}: {message}");
        // Ignore fixture paths (which themselves contain "ape") in diagnostics.
        let diagnostic = message.replace(self.0.to_string_lossy().as_ref(), "");
        for term in terms {
            assert!(
                diagnostic
                    .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '_' | '-')))
                    .any(|word| word.eq_ignore_ascii_case(term)),
                "{args:?}: expected {term:?} in {message}"
            );
        }
        assert!(
            !message.contains("not-installed"),
            "unexpected tool invocation: {message}"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn report(out: Output) -> serde_json::Value {
    assert!(
        out.status.success(),
        "{}: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

#[test]
fn ape_checks_lp64_contracts_without_invoking_cosmocc() {
    let fixture = Fixture::new(SAMPLE);
    let checked = report(fixture.without_tools(&["check", "--json"]));
    assert_eq!(checked["configuration"]["target"], "hosted");
    assert_eq!(checked["configuration"]["build_target"], "ape");
    assert_eq!(checked["configuration"]["c_abi"], "sysv64");

    fs::write(
        fixture.0.join("main.hue"),
        SAMPLE.replace("next_slot(2)", "next_slot(3)"),
    )
    .unwrap();
    fixture.rejects(&["check"], &["next_slot", "HUE-M009"]);
}

#[test]
fn ape_rejects_other_backends_and_firmware_before_linking() {
    let fixture = Fixture::new("fn main() -> i32 { 0 }");
    fixture.rejects(&["build", "--backend", "cranelift"], &["ape", "C"]);
    fixture.rejects(
        &["build", "--firmware", "x86_64-qemu", "--out", "qemu.bin"],
        &["ape"],
    );
    fs::write(
        fixture.0.join("hue.toml"),
        format!("{MANIFEST}\nbackend = \"cranelift\"\n"),
    )
    .unwrap();
    fixture.rejects(&["build"], &["ape", "C"]);
    fs::write(
        fixture.0.join("hue.toml"),
        format!("{MANIFEST}\nenvironment = \"freestanding\"\n"),
    )
    .unwrap();
    fixture.rejects(&["check"], &["ape", "hosted"]);
}

#[test]
fn ape_rejects_host_abi_and_trusted_c() {
    let fixture = Fixture::new("#[c_abi(win64)]\nfn main() -> i32 { 0 }");
    fixture.rejects(&["check"], &["ape", "sysv64"]);
    fs::write(
        fixture.0.join("main.hue"),
        "fn main() -> i32 { trusted C() -> i32 effects: [] { return 42; } }",
    )
    .unwrap();
    fixture.rejects(&["build"], &["ape", "C"]);
}

#[test]
fn ape_without_a_driver_preserves_the_previous_artifact() {
    let fixture = Fixture::new("fn main() -> i32 { 0 }");
    let artifact = fixture.0.join("previous.com");
    fs::write(&artifact, b"previous").unwrap();
    let result = fixture
        .hue(&["build", "--out", "previous.com", "--json"])
        .env_remove("HUE_COSMOCC")
        .env(
            "HUE_APE_CACHE",
            format!("/tmp/{}", fixture.0.file_name().unwrap().to_string_lossy()),
        )
        .output()
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stdout).contains("HUE_COSMOCC"));
    assert_eq!(fs::read(artifact).unwrap(), b"previous");
    fixture.rejects(&["build", "--out", "wrong.exe"], &["ape", "com"]);
    fixture.rejects(&["build", "--linker", "host"], &["ape", "linker"]);
}

#[test]
fn ape_proofs_do_not_cross_into_same_abi_hosted_builds() {
    let fixture = Fixture::new("#[c_abi(sysv64)]\nfn main() -> i32 { let n = 4; #[assert(n < 5)]; 0 }");
    let hits = || {
        let checked =
            report(fixture.without_tools(&["check", "--json", "--proof-cache", "shared.proof"]));
        checked["verification_cache"]["persistent"]["hits"]
            .as_u64()
            .unwrap()
    };
    assert_eq!(hits(), 0);
    assert_eq!(hits(), 1);
    fs::write(fixture.0.join("hue.toml"), "name = \"ape_cli\"\n").unwrap();
    assert_eq!(hits(), 0);
    assert_eq!(hits(), 1);
}

#[test]
fn ape_build_publishes_a_single_com_when_cosmocc_is_configured() {
    if env::var_os("HUE_COSMOCC").is_none() {
        eprintln!("skipping APE link: set HUE_COSMOCC to the x86_64-unknown-cosmo-cc driver");
        return;
    }
    let fixture = Fixture::new(SAMPLE);
    let built = report(fixture.hue(&["build", "--json"]).output().unwrap());
    assert_eq!(built["native"]["backend"], "c");
    assert_eq!(built["native"]["target"], "ape");
    assert_eq!(built["native"]["c_abi"], "sysv64");
    let dev = fixture.0.join("target/hue/dev");
    let artifact = dev.join("ape_cli.com");
    let bytes = fs::read(&artifact).unwrap();
    assert!(
        bytes.starts_with(b"MZ"),
        "expected a Windows-compatible APE"
    );
    assert_eq!(built["native"]["output_bytes"], bytes.len());
    let files: Vec<_> = fs::read_dir(dev)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|p| p.is_file())
        .collect();
    assert_eq!(files, [artifact]);
}

const FILE_IO: &str = r#"
use std::ffi::CStr;
use std::fs::{File,FileSystem,read_all,write_all,ok};

@fn main() -> i32 {
    let mut data: [u8; 1] = [0];
    let read = File::read_all@(CStr::literal("input.bin"), &mut data);
    if read.status != ok() || read.bytes != 1 { return 1; }
    if data[0] != 42 { return 2; }
    let provider = FileSystem::read_all@(CStr::literal("input.bin"), &mut data);
    let alias = read_all@(CStr::literal("input.bin"), &mut data);
    if provider.status != ok() || provider.bytes != 1 || alias.status != ok() || alias.bytes != 1 { return 4; }

    let written = File::write_all@(CStr::literal("output.bin"), &data);
    if written.status != ok() || written.bytes != 1 { return 3; }
    let direct=FileSystem::write_all@(CStr::literal("output.bin"),&data);
    let alias=write_all@(CStr::literal("output.bin"),&data);
    if direct.status!=ok()||direct.bytes!=1||alias.status!=ok()||alias.bytes!=1{return 5;}
    0
}
"#;

#[test]
fn ape_whole_file_provider_aliases_check_without_cosmocc() {
    // The ordinary driver checks both source OS projections with the same
    // SysV64 ABI before locating the external Cosmopolitan toolchain.
    let fixture = Fixture::new(FILE_IO);
    report(fixture.without_tools(&["check", "--json"]));
    for unsupported in [
        r#"use std::fs::FileSystem;@fn main(){let path:[u8;1]=[42];let mut data:[u8;1]=[0];let _r=FileSystem::read_all_path@(&path,&mut data);}"#,
        r#"use std::fs::File;@fn main(){let path:[u8;1]=[42];let data:[u8;1]=[0];let _r=File::write_all_path@(&path,&data);}"#,
        r#"use std::fs::write_all;use std::ffi::CStr;@fn main(){let data:[u8;1]=[0];let cb=write_all;let _r=cb@(CStr::literal("out.bin"),&data);}"#,
    ] {
        fs::write(fixture.0.join("main.hue"),unsupported).unwrap();
        fixture.rejects(&["check"], &["HUE-PKG004", "ape"]);
    }
    for unsupported in [
        r#"use std::fs::File; use std::ffi::CStr;
@fn main(){let mut status:i32=0;let f=File::open@(CStr::literal("input.bin"),0,&mut status);if !f.is_null(){File::close(f);}}"#,
        r#"use std::fs::File;
fn main(){let close=File::close;}"#,
        r#"use std::fs::FileSystem; use std::ffi::CStr;
@fn main(){let mut status:i32=0;let f=FileSystem::open@(CStr::literal("input.bin"),0,&mut status);if !f.is_null(){FileSystem::close(f);}}"#,
        r#"use std::fs::{hue_fs_open,hue_fs_close};use std::ffi::CStr;
@fn main(){let mut status:i32=0;let f=hue_fs_open@(CStr::literal("input.bin"),0,&mut status);if !f.is_null(){hue_fs_close(f);}}"#,
        r#"use std::fs::File; use std::ffi::CStr;
@fn main(){let mut data:[u8;1]=[0];let read=File::read_all;let result=read@(CStr::literal("input.bin"),&mut data);}"#,
        r#"use std::fs::{File,FileSystem};use std::ffi::CStr;
@fn main(){let data:[u8;1]=[42];let mut status:i32=0;let f=File::create@(CStr::literal("output.bin"),0,&mut status);if !f.is_null(){let _n=FileSystem::write_all_bytes@(f,&data,&mut status);File::close(f);}}"#,
        r#"use std::fs::Directory;use std::ffi::CStr;
@fn main(){let mut status:i32=0;let d=Directory::open@(CStr::literal("."),&mut status);if !d.is_null(){Directory::close(d);}}"#,
        r#"use std::fs::{FileMetadata,path_metadata};use std::ffi::CStr;
@fn main(){let mut info=FileMetadata{bytes:0,modified_seconds:0,kind:0};let _status=path_metadata@(CStr::literal("input.bin"),&mut info);}"#,
    ] {
        fs::write(fixture.0.join("main.hue"),unsupported).unwrap();
        let result=fixture.without_tools(&["check"]);
        assert!(!result.status.success(),"unexpected APE native/indirect authority: {unsupported}");
        assert!(!String::from_utf8_lossy(&result.stderr).contains("not-installed"));
    }
}

#[test]
fn ape_reads_and_writes_a_byte_in_a_private_directory() {
    if env::var_os("HUE_COSMOCC").is_none() {
        eprintln!("skipping APE file I/O: set HUE_COSMOCC to the x86_64-unknown-cosmo-cc driver");
        return;
    }

    let fixture = Fixture::new(FILE_IO);
    report(fixture.hue(&["build", "--json"]).output().unwrap());
    let artifact = fixture.0.join("target/hue/dev/ape_cli.com");
    let run = fixture.0.join("run");
    fs::create_dir(&run).unwrap();
    fs::write(run.join("input.bin"), [42]).unwrap();
    #[cfg(windows)]
    let mut command = Command::new(&artifact);
    // Linux can use APE's documented shell entry without a binfmt registration.
    #[cfg(not(windows))]
    let mut command = {
        let mut shell = Command::new("/bin/bash");
        shell.arg(&artifact);
        shell
    };
    let result = command.current_dir(&run).output().unwrap();
    assert!(result.status.success(), "{result:?}");
    assert_eq!(fs::read(run.join("output.bin")).unwrap(), [42]);

    let invalid = fixture.0.join("invalid");
    fs::create_dir(&invalid).unwrap();
    fs::write(invalid.join("input.bin"), [43]).unwrap();
    let rejected = command.current_dir(&invalid).output().unwrap();
    // Cosmopolitan 4.0.2 exposes different numeric failure codes on
    // Windows and Linux, so check success/failure and the side effect.
    assert!(!rejected.status.success());
    assert!(!invalid.join("output.bin").exists());
}
