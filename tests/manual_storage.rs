use hue::{Session, Settings, VerificationStatus, native};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let now = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!("hue-manual-{}-{now}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn example() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/manual_storage")
}

#[test]
fn manual_storage_uses_checked_inline_data_on_both_backends() {
    let check = Session::default().check(&example(), Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    for (summary, function) in check.summaries.iter().zip(&check.project.functions) {
        if check.project.is_std_module(function.module) {
            continue;
        }
        assert_eq!(summary.status, VerificationStatus::Verified);
        assert!(!summary.effects.may_allocate);
        assert!(!summary.assumes_foreign_contracts);
    }
    let c = native::emit(&check).unwrap().units.join("\n");
    assert!(!c.contains("malloc(") && !c.contains("free("));
    let clif = native::emit_cranelift(&check, true, false).unwrap();
    assert!(!clif.code.bytes.is_empty());
}

#[test]
fn writes_through_a_record_with_inline_storage_invalidate_alias_facts() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    let source = r#"
struct Storage { bytes: [u8; 4], capacity: usize, }
fn update(storage: &mut Storage) {
    (*storage).bytes[0] = 9;
}
fn main() {
    let mut storage = Storage { bytes: [1, 2, 3, 4], capacity: 4 };
    let byte = &storage.bytes[0];
    #[assert(*byte == 1)];
    update(&mut storage);
    #[assert(storage.capacity == 4)];
}
"#;
    let mut session = Session::default();
    let settings = Settings::default();
    fs::write(&path, source).unwrap();
    assert!(session.check(&path, settings).diagnostics.is_empty());
    fs::write(
        &path,
        source.replace("#[assert(storage.capacity == 4)];", "#[assert(*byte == 1)];"),
    )
    .unwrap();
    let warm = session.check(&path, settings);
    let fresh = Session::default().check(&path, settings);
    assert_eq!(warm.diagnostics, fresh.diagnostics);
    assert_eq!(warm.diagnostics[0].code, "HUE-M009");
    assert_eq!(warm.diagnostics[0].status.as_deref(), Some("UNPROVEN"));
    assert!(native::emit(&warm).is_err());
    assert!(native::emit_cranelift(&warm, false, false).is_err());
}

#[test]
fn backing_references_cannot_escape_local_storage() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    fs::write(
        &path,
        r#"
struct Storage { bytes: [u8; 4], }
fn dangling() -> &u8 {
    let storage = Storage { bytes: [1, 2, 3, 4] };
    &storage.bytes[0]
}
"#,
    )
    .unwrap();
    let check = Session::default().check(&path, Settings::default());
    assert!(check.diagnostics.iter().any(|err| err.code == "HUE-M004"));
}

#[test]
fn fixed_buffer_slice_escape_reports_the_backing_and_view_lifetimes() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    fs::write(
        &path,
        r#"
        use std::alloc::FixedBuffer;
        use std::alloc::reserve_bytes;
        fn leak() -> &[u8] {
            let bytes: [u8; 4] = [1, 2, 3, 4];
            let end = reserve_bytes(&bytes, FixedBuffer { used: 0 }, 4);
            if end != None { return bytes[0..end.inner()]; }
            bytes[0..0]
        }
        fn main() {}
        "#,
    )
    .unwrap();
    let checked = Session::one_shot().check(&path, Settings::default());
    let error = checked
        .diagnostics
        .iter()
        .find(|error| {
            error.code == "HUE-M004"
                && error.related.iter().any(|note| {
                    checked.sources.files[note.span.file].text[note.span.start..note.span.end]
                        .contains("bytes[0..end.inner()]")
                })
        })
        .unwrap_or_else(|| panic!("{:#?}", checked.diagnostics));
    for context in ["originated", "created", "left its lexical scope"] {
        assert!(
            error
                .related
                .iter()
                .any(|note| note.message.contains(context))
        );
    }
    assert!(!error.required.is_empty());
    assert!(error.help.iter().any(|help| {
        help.contains("backing buffer in the caller") && help.contains("return a count")
    }));
    assert!(native::emit(&checked).is_err());
    assert!(native::emit_cranelift(&checked, false, false).is_err());
}

#[test]
fn public_storage_coordinates_expose_only_proved_scalar_ranges() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    let source = r#"
use std::alloc::{Reservation, length, start};
use std::alloc::scratch;
fn inspect(r: Reservation, s: scratch::Region) {
    #[assert(start(r) < 64)];
    #[assert(length(r) > 0)];
    #[assert(length(r) <= 64)];
    #[assert(scratch::len(s) > 0)];
}
"#;
    fs::write(&path, source).unwrap();
    let check = Session::one_shot().check(&path, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    fs::write(&path, source.replace("length(r) <= 64", "length(r) < 64")).unwrap();
    let check = Session::one_shot().check(&path, Settings::default());
    assert!(
        check.diagnostics.iter().any(|d| d.code == "HUE-M009"),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
fn malformed_reservation_and_lease_constructors_are_rejected_at_source() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    for (source, from, to) in [
        (
            include_str!("../std/src/alloc.hue"),
            "offset: start * 16,",
            "offset: 64,",
        ),
        (
            include_str!("../std/src/alloc.hue"),
            "bytes: bytes,",
            "bytes: 0,",
        ),
        (
            include_str!("../std/src/alloc/pool.hue"),
            "slot: index,",
            "slot: 4,",
        ),
        (
            include_str!("../std/src/alloc/scratch.hue"),
            "size: size,",
            "size: 0,",
        ),
    ] {
        // Only the copied module's own constructors are under test; these
        // unrelated sibling re-exports do not exist in the standalone file.
        let local = source.replace("pub use pool::Pool;", "")
            .replace("pub use self::inline_arena::InlineArena;", "");
        fs::write(&path, &local).unwrap();
        let mut session = Session::default();
        let check = session.check(&path, Settings::default());
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        let broken = local.replace(from, to);
        assert_ne!(broken, local);
        fs::write(&path, broken).unwrap();
        let check = session.check(&path, Settings::default());
        assert!(
            check
                .diagnostics
                .iter()
                // The comparison is contradictory even when the path to
                // the constructor has only been explored symbolically.
                .any(|d| d.code == "HUE-M024" && d.contradiction && !d.known.is_empty()),
            "{from} {:#?}",
            check.diagnostics
        );
        assert!(native::emit(&check).is_err());
    }
}

#[test]
fn pool_release_rejects_an_arena_coordinate() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    fs::write(
        &path,
        r#"
use std::alloc::arena;
use std::alloc::pool;
use std::alloc::reserve;

fn main() {
    let mut scratch = arena();
    let mut slots = pool::new();
    let region = reserve(&mut scratch, 1);
    if region != None {
        pool::release(&mut slots, region.inner());
    }
}
"#,
    )
    .unwrap();
    let check = Session::default().check(&path, Settings::default());
    assert!(
        check.diagnostics.iter().any(|err| err.code == "HUE-T004"),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix host C compiler"]
fn arena_growth_reset_and_pool_reuse_execute_on_both_backends() {
    execute_storage_example(example());
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix host C compiler"]
fn bounded_storage_edges_execute_on_both_backends() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let body = include_str!("pass/std_freestanding_scratch.hue")
        .strip_prefix("#[target(freestanding)]")
        .unwrap();
    fs::write(&entry, body).unwrap();
    execute_storage_example(entry);
}

fn execute_storage_example(entry: PathBuf) {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI"),
    };
    let fixture = Fixture::new();
    let artifact = fixture.0.join("allocator.exe");
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let mut build = Command::new(&cli);
            build.arg("build").arg(&entry);
            build.args(["--backend", backend, "--out"]).arg(&artifact);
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
                Command::new(&artifact).status().unwrap().code(),
                Some(0),
                "{backend} release={release}"
            );
        }
    }
}
