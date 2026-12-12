use hue::{Session, Settings, native};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path =
            env::temp_dir().join(format!("hue-slot-provider-{}-{stamp}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const EXAMPLE: &str = include_str!("../examples/custom_slot_provider/main.hue");
const GROWTH: &str = include_str!("../examples/custom_slot_growth/main.hue");
const SELECTOR: &str = "fn select(bytes: u64, alignment: u64, occupied: u64) -> u64";

#[test]
fn checked_slot_policy_accepts_hosted_and_freestanding() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    for source in [
        EXAMPLE.to_owned(),
        format!("[#target: {{ freestanding }}]\n{EXAMPLE}"),
    ] {
        fs::write(&entry, source).unwrap();
        let check = Session::default().check(&entry, Settings::default());
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    }
}

#[test]
fn malformed_hook_and_unsupported_ownership_are_rejected() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    let slots = format!("{SELECTOR} {{ 0 }}");
    for (source, expected) in [
        (
            "fn select(occupied: u64) -> u64 { 0 } fn main() {}".into(),
            "HUE-M014",
        ),
        (
            format!("{SELECTOR} req: [bytes == 8] {{ 0 }} fn main() {{}}"),
            "HUE-M014",
        ),
        (
            format!(
                "static mut state: u64 = 0; {SELECTOR} {{ state = occupied; 0 }} fn main() {{}}"
            ),
            "HUE-M014",
        ),
        (
            format!(
                "{slots} struct Arena {{ cursor: u64 }} @fn main() {{ let local = Arena {{ cursor: 0 }}; {{ [#allocator: {{ local }}] let a = try_alloc@(1); }} }}"
            ),
            "HUE-M014",
        ),
        (format!("{slots} @fn main() {{ let a = @1; }}"), "HUE-M014"),
        (
            format!("{slots} @fn main() {{ let a = @[1, 2]; }}"),
            "HUE-M014",
        ),
        (
            format!(
                "{slots} @fn main() {{ let big: [u64; 9] = [0, 0, 0, 0, 0, 0, 0, 0, 0]; let a = try_alloc@(big); }}"
            ),
            "HUE-M014",
        ),
        (
            format!(
                "{slots} @fn main() -> i32 {{ let a = try_alloc@(1); if a == None {{ return 0; }} let owner = a.inner(); let old = &*owner; ~owner; *old }}"
            ),
            "HUE-M003",
        ),
        (
            format!(
                "{slots} @fn main() {{ [#allocator: {{ std::alloc::Heap }}] let a = try_alloc@(1); }}"
            ),
            "HUE-M013",
        ),
    ] {
        fs::write(&path, format!("[#allocator: {{ select }}]\n{source}")).unwrap();
        let check = Session::default().check(&path, Settings::default());
        assert!(
            check
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == expected),
            "{source}\n{:#?}",
            check.diagnostics,
        );
    }
}

#[test]
fn both_native_lowerings_use_the_project_pool() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    fs::write(&entry, EXAMPLE).unwrap();
    let check = Session::default().check(&entry, Settings::default());
    let c = native::emit(&check).unwrap();
    let source = c.units.join("\n");
    assert!(source.contains("hue_c_slot_alloc(") && source.contains("hue_c_slot_release("));
    assert!(
        !source.contains("malloc(") && !source.contains("realloc(") && !source.contains("free(")
    );
    let direct = native::emit_cranelift(&check, true, false).unwrap();
    for generated in [&c, &direct.foreign] {
        let runtime = &generated.foreign_units.last().unwrap().text;
        assert!(
            runtime.contains("uint64_t payload") && runtime.contains("hue_t"),
            "{runtime}"
        );
        assert!(
            runtime.contains("atomic_compare_exchange_weak_explicit"),
            "{runtime}"
        );
        assert!(runtime.contains("atomic_fetch_and_explicit"), "{runtime}");
    }
}

#[test]
fn custom_arrays_check_issuer_scoping_and_lower_without_hosted_growth() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    fs::write(&entry, GROWTH).unwrap();
    let check = Session::default().check(&entry, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let c = native::emit(&check).unwrap();
    let source = c.units.join("\n");
    assert!(source.contains("hue_c_slot_resize("), "{source}");
    assert!(!source.contains("realloc("), "{source}");
    let allocator = &c.foreign_units.last().unwrap().text;
    assert!(
        allocator.contains("hue_c_pool hue_c_pools[2]"),
        "{allocator}"
    );
    assert!(allocator.contains("uint64_t array0[8]"), "{allocator}");
    assert!(allocator.contains("hue_c_issuer_pool(old) : hue_c_provider_pool(provider)"));
}

#[test]
#[ignore = "requires packaged Windows Hue or host C compiler"]
fn executes_custom_slot_provider_on_both_backends() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI"),
    };
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let executable = fixture.0.join("slot-provider.exe");
    for fixture in [EXAMPLE, GROWTH] {
        fs::write(&entry, fixture).unwrap();
        for backend in ["c", "cranelift"] {
            for release in [false, true] {
                let mut build = Command::new(&cli);
                build
                    .arg("build")
                    .arg(&entry)
                    .args(["--backend", backend, "--out"])
                    .arg(&executable);
                if release {
                    build.arg("--release");
                }
                let output = build.output().unwrap();
                assert!(
                    output.status.success(),
                    "{backend}: {}",
                    String::from_utf8_lossy(&output.stderr)
                );
                assert_eq!(
                    Command::new(&executable).status().unwrap().code(),
                    Some(0),
                    "{backend}"
                );
            }
        }
    }
}
