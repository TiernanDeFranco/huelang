use hue::{Check, Session, Settings, native};
use std::{fs, path::PathBuf, process::Command, time::UNIX_EPOCH};

const PRODUCER: &str = include_str!("../examples/initialized_prefix/sequence/lib.hue");
const CALLER: &str = include_str!("../examples/initialized_prefix/main.hue");

struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let nonce = UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = std::env::temp_dir().join(format!("hue-prefix-{}-{nonce}", std::process::id()));
        fs::create_dir_all(root.join("sequence")).unwrap();
        fs::write(
            root.join("hue.toml"),
            include_str!("../examples/initialized_prefix/hue.toml"),
        )
        .unwrap();
        fs::write(
            root.join("sequence/hue.toml"),
            include_str!("../examples/initialized_prefix/sequence/hue.toml"),
        )
        .unwrap();
        fs::write(root.join("sequence/lib.hue"), PRODUCER).unwrap();
        fs::write(root.join("main.hue"), CALLER).unwrap();
        Self(root)
    }

    fn check(&self, session: &mut Session, producer: &str, caller: &str) -> Check {
        // Single compilation unit for the in-memory incremental API; the CLI
        // tests below exercise the actual package/lockfile boundary.
        let source = format!(
            "{producer}\n{}",
            caller.replace("use sequence::lib::indices;", "")
        );
        let source = source.replace("pub fn indices", "fn indices");
        let file = self.0.join("checks.hue");
        fs::write(&file, source).unwrap();
        session.check(&file, Settings::default())
    }

    fn cli(&self, executable: &std::path::Path, args: &[&str], success: bool) -> String {
        let out = Command::new(executable)
            .args(args)
            .current_dir(&self.0)
            .output()
            .unwrap();
        let log = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(out.status.success(), success, "{args:?}: {log}");
        log
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn exported_prefix_rechecks_after_producer_change() {
    let dir = Scratch::new();
    let cli = std::path::Path::new(env!("CARGO_BIN_EXE_hue"));
    dir.cli(cli, &["lock"], true);
    let args = [
        "verify",
        "--locked",
        "--json",
        "--proof-cache",
        "prefix.cache",
        "--cache-explain",
    ];
    dir.cli(cli, &args, true);
    assert!(dir.cli(cli, &args, true).contains("persistent_hit"));
    fs::write(
        dir.0.join("sequence/lib.hue"),
        PRODUCER.replace("dst[i] = i;", ""),
    )
    .unwrap();
    assert!(dir.cli(cli, &args, false).contains("HUE-M090"));
    fs::write(dir.0.join("sequence/lib.hue"), PRODUCER).unwrap();
    dir.cli(cli, &args, true);
}

#[test]
fn symbolic_output_uses_one_store_and_no_verification_loop() {
    let dir = Scratch::new();
    let check = dir.check(&mut Session::default(), PRODUCER, CALLER);
    assert!(check.diagnostics.is_empty(), "{:?}", check.diagnostics);
    let producer = &check.reports[0];
    assert!(producer.states <= 8);
    assert!(!producer.write_footprint.unknown);
    assert_eq!(producer.write_footprint.writes.len(), 1);
    assert_eq!(producer.write_footprint.writes[0].parameter, 0);
    assert!(producer.write_footprint.writes[0].projections.is_empty());
    let c = native::emit(&check).unwrap().units.join("\n");
    assert!(!c.contains("memset("), "{c}");
    let clif = native::emit_cranelift(&check, false, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    assert!(!clif.contains("memset"), "{clif}");
    assert_eq!(
        clif.lines()
            .filter(|line| line.trim_start().starts_with("store"))
            .count(),
        1,
        "{clif}"
    );
}

#[test]
fn rejected_producers_and_callers_do_not_acquire_prefix_facts() {
    let dir = Scratch::new();
    let mut session = Session::default();
    for (producer, caller, code) in [
        (
            PRODUCER.replace("dst[i] = i;", ""),
            CALLER.to_owned(),
            "HUE-M090",
        ),
        (
            PRODUCER.replace("i: usize = 0", "i: usize = 1"),
            CALLER.to_owned(),
            "HUE-M090",
        ),
        (
            PRODUCER.replace("dst[i] = i;", "dst[i] = dst[i];"),
            CALLER.to_owned(),
            "HUE-M090",
        ),
        (
            PRODUCER.replace("dst[i] = i;", "if i > 0 { dst[i] = i; }"),
            CALLER.to_owned(),
            "HUE-M090",
        ),
        (
            PRODUCER
                .replace("\r\n", "\n")
                .replace("    i\n}", "    1\n}"),
            CALLER.to_owned(),
            "HUE-M009",
        ),
        (
            PRODUCER.to_owned(),
            CALLER.replace("n <= 512", "n <= 513"),
            "HUE-M001",
        ),
        (
            PRODUCER.to_owned(),
            CALLER.replace("last(ready)", "buffer[n]"),
            "HUE-M002",
        ),
        (
            PRODUCER.to_owned(),
            CALLER.replace("last(ready)", "last(&buffer)"),
            "HUE-M002",
        ),
        (
            PRODUCER.to_owned(),
            CALLER.replace("0..written", "0..written + 1"),
            "HUE-M001",
        ),
        (
            PRODUCER.to_owned(),
            CALLER
                .replace("let written =", "let mut written =")
                .replace("let ready:", "written = 512; let ready:"),
            "HUE-M001",
        ),
        (
            PRODUCER.to_owned(),
            CALLER
                .replace("let written =", "let raw = ^mut buffer; let written =")
                .replace("last(ready)", "last(raw.as_ref())"),
            "HUE-M002",
        ),
        (
            PRODUCER.to_owned(),
            CALLER
                .replace("let written =", "let raw = ^mut buffer; let written =")
                .replace("last(ready)", "#[assert(Initialized(raw, 512))]; last(ready)"),
            "HUE-M009",
        ),
    ] {
        let edited = dir.check(&mut session, &producer, &caller);
        let cold = dir.check(&mut Session::one_shot(), &producer, &caller);
        assert_eq!(edited.diagnostics, cold.diagnostics);
        assert!(
            edited.diagnostics.iter().any(|d| d.code == code),
            "{producer}\n{caller}\n{:?}",
            edited.diagnostics
        );
        assert!(native::emit(&edited).is_err());
        assert!(native::emit_cranelift(&edited, false, false).is_err());
    }
}

#[test]
fn prefix_keeps_identity_through_reborrows_and_other_checked_writes() {
    let dir = Scratch::new();
    let caller = CALLER.replace("fn sample(", "fn set(data: &mut [usize]) { if data.len() > 0 { data[0] = 7; } }\nfn sample(")
        .replace("last(ready)", "set(buffer[0..written]); #[assert(buffer.len() == 512)]; #[assert(Readable(ready, n))]; last(ready)");
    let mut session = Session::default();
    let checked = dir.check(&mut session, PRODUCER, &caller);
    assert!(checked.diagnostics.is_empty(), "{:?}", checked.diagnostics);
    let stale = caller.replace(
        "set(buffer[0..written]);",
        "if ready.len() > 0 { if ready[0] == 0 { set(buffer[0..written]); #[assert(ready[0] == 0)]; } }",
    );
    let bad = dir.check(&mut session, PRODUCER, &stale);
    assert!(
        bad.diagnostics.iter().any(|d| d.code == "HUE-M009"),
        "{:?}",
        bad.diagnostics
    );
}

#[test]
#[ignore = "needs the portable Windows toolchain or native Linux C tools"]
fn runtime_empty_partial_and_full_prefix() {
    let dir = Scratch::new();
    let cli = std::env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    dir.cli(&cli, &["lock"], true);
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let mut args = vec!["run", "--locked", "--backend", backend];
            if release {
                args.push("--release");
            }
            dir.cli(&cli, &args, true);
        }
    }
}
