use hue::{
    Session, Settings,
    ir::{Function, InstrKind, Terminator},
    native,
};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = env::temp_dir().join(format!(
            "hue-native-cranelift-{}-{nonce}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        let fixture = Self(root);
        fixture.write("main.hue", source);
        fixture
    }

    fn write(&self, path: &str, text: &str) {
        let file = self.0.join(path);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }

    fn cli(&self, executable: &Path, args: &[&str]) -> (Output, Value) {
        let output = Command::new(executable)
            .current_dir(&self.0)
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        let payload = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "invalid JSON {error}\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output, payload)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn variant_specializations_share_only_layout_independent_bodies() {
    let fixture = Fixture::new(
        "
        enum Event<T> { Quit, Data(T), Point { x: i32 } }
        impl<T> Event<T>::Quit { fn done(&self) -> bool { true } }
        impl<T> Event<T>::Data { fn payload(self) -> T { self.0 } }
        impl<T> Event<T>::Point { fn coordinate(&self) -> i32 { self.x } }
        fn main() -> i32 {
            let quit32: Event<u32>::Quit = Event::Quit;
            let quit64: Event<u64>::Quit = Event::Quit;
            let data32: Event<u32>::Data = Event::Data(3);
            let data64: Event<u64>::Data = Event::Data(4294967296);
            let point32: Event<u32>::Point = Event::Point { x: 4 };
            let point64: Event<u64>::Point = Event::Point { x: 5 };
            if quit32.done() && quit64.done() && data32.payload() == 3 &&
               data64.payload() == 4294967296 && point32.coordinate() == 4 &&
               point64.coordinate() == 5 { 0 } else { 1 }
        }",
    );
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let direct = native::emit_cranelift(&check, true, false).unwrap();
    assert_eq!(direct.foreign.functions, 5);
    let c = native::emit_with_limit(&check, 1).unwrap();
    assert_eq!(c.functions, 5);
}

#[test]
fn backend_selection_cannot_skip_memory_verification() {
    let fixture = Fixture::new("fn main() -> i32 { let values = [1, 2, 3]; values[3] }");
    fixture.write("result.exe", "previous output");
    for backend in ["c", "cranelift"] {
        let (status, payload) = fixture.cli(
            Path::new(env!("CARGO_BIN_EXE_hue")),
            &[
                "build",
                "main.hue",
                "--out",
                "result.exe",
                "--backend",
                backend,
                "--timings",
                "--clean",
            ],
        );
        assert!(!status.status.success(), "{payload}");
        assert_eq!(payload["diagnostics"][0]["code"], "HUE-M001");
        assert!(payload["native"].is_null());
        assert_eq!(
            fs::read_to_string(fixture.0.join("result.exe")).unwrap(),
            "previous output"
        );
        assert!(!fixture.0.join(".hue-native").exists());
    }
}

#[test]
fn native_backends_reject_assumed_heap_allocation_and_cleanup() {
    let fixture =
        Fixture::new("@fn main() -> i32 { let owner = @7; let value = *owner; ~owner; value }");
    for backend in ["c", "cranelift"] {
        let (status, payload) = fixture.cli(
            Path::new(env!("CARGO_BIN_EXE_hue")),
            &[
                "build",
                "main.hue",
                "--out",
                "result.exe",
                "--backend",
                backend,
                "--assume-allocation-success",
            ],
        );
        assert!(!status.status.success(), "{payload:#}");
        assert_eq!(payload["diagnostics"][0]["code"], "HUE-N002");
        assert!(payload["native"].is_null());
        assert!(!fixture.0.join("result.exe").exists());
    }
}

const ARRAY_GUARD: &str = r#"
    fn get(values: &[u32], index: usize) -> u32
        req: [index < values.len()]
    {
        #assert index < values.len();
        if index < values.len() { return values[index]; }
        0
    }
    fn lookup(values: &[u32], index: usize) -> u32 {
        if index < values.len() { return get(values, index); }
        0
    }
    fn main() -> i32 {
        let values: [u32; 2] = [7, 9];
        if lookup(&values, 1) == 9 && lookup(&values, 2) == 0 { 0 } else { 1 }
    }
"#;

#[test]
fn shared_optimizer_erases_proofs_and_only_removes_established_guards() {
    let fixture = Fixture::new(ARRAY_GUARD);
    let check = Session::one_shot().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let branches = |function: &Function| {
        function
            .blocks
            .iter()
            .filter(|block| matches!(block.end, Terminator::Branch { .. }))
            .count()
    };
    let source_get = check
        .functions
        .iter()
        .find(|f| f.signature.name == "get")
        .unwrap();
    assert_eq!(branches(source_get), 1);
    assert_eq!(source_get.signature.requires.len(), 1);
    let optimized = native::optimized_ir(&check).unwrap();
    let get = optimized
        .iter()
        .find(|f| f.signature.name == "get")
        .unwrap();
    let lookup = optimized
        .iter()
        .find(|f| f.signature.name == "lookup")
        .unwrap();
    assert_eq!(branches(get), 0);
    assert_eq!(branches(lookup), 1);
    assert!(get.signature.requires.is_empty());
    assert!(
        get.blocks
            .iter()
            .flat_map(|block| &block.instructions)
            .all(|instruction| {
                !matches!(
                    instruction.kind,
                    InstrKind::Assert(_)
                        | InstrKind::AssertProof(_)
                        | InstrKind::ApplyContract { .. }
                )
            })
    );
    // Native preparation must leave the checked frontend and its evidence intact.
    assert_eq!(branches(source_get), 1);
    assert_eq!(source_get.signature.requires.len(), 1);
}

#[test]
fn trusted_c_guarantees_are_not_used_as_unconditional_optimization_evidence() {
    let fixture = Fixture::new(
        r#"
        fn read_byte(x: u8) -> u32 ens: [result <= 255] {
            trusted C(x) -> u32 ens: [result <= 255] effects: [] { return (uint32_t)x; }
        }

        fn guard(x: u8) -> i32 {
            if read_byte(x) <= 255 { return 0; }
            1
        }

        fn main() -> i32 { guard(42) }
    "#,
    );
    let check = Session::one_shot().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let original = check
        .functions
        .iter()
        .find(|f| f.signature.name == "guard")
        .unwrap();
    assert!(check.summaries[original.id].assumes_foreign_contracts);
    let optimized = native::optimized_ir(&check).unwrap();
    let guard = optimized.iter().find(|f| f.id == original.id).unwrap();
    assert!(
        guard
            .blocks
            .iter()
            .any(|block| matches!(&block.end, Terminator::Branch { .. }))
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn cranelift_ir_keeps_the_runtime_guard_and_removes_the_proven_one() {
    let fixture = Fixture::new(ARRAY_GUARD);
    let (status, payload) = fixture.cli(
        Path::new(env!("CARGO_BIN_EXE_hue")),
        &["ir", "main.hue", "--cranelift"],
    );
    assert!(status.status.success(), "{payload:#}");
    let dump = payload["ir"].as_str().unwrap();
    let body = |name: &str| {
        let start = dump.split_once(&format!("; {name} (hue_f")).unwrap().1;
        start.split("\n; ").next().unwrap()
    };
    assert!(body("get").contains("load.i32"), "{dump}");
    assert!(!body("get").contains("brif"), "{dump}");
    assert!(!body("get").contains("explicit_slot"), "{dump}");
    assert!(body("lookup").contains("brif"), "{dump}");
}

fn packaged_hue() -> PathBuf {
    env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .expect("set HUE_TEST_PORTABLE_CLI to an installed Hue CLI with its native tools")
}

fn compare_native(fixture: &Fixture, expected_exit: i32) {
    let hue = packaged_hue();
    for profile in ["dev", "release"] {
        for backend in ["c", "cranelift"] {
            let output = format!("{backend}-{profile}.exe");
            let mut args = vec![
                "build",
                "main.hue",
                "--out",
                &output,
                "--backend",
                backend,
                "--clean",
            ];
            if profile == "release" {
                args.push("--release");
            }
            let (status, payload) = fixture.cli(&hue, &args);
            assert!(status.status.success(), "{backend} {profile}: {payload:#}");
            assert_eq!(payload["native"]["backend"], backend);
            if backend == "cranelift" && payload["native"]["c_units"] == 0 {
                assert_eq!(payload["native"]["c_compile_invocations"], 0);
                assert_eq!(payload["native"]["source_bytes"], 0);
                if cfg!(windows) {
                    assert_eq!(payload["native"]["link_driver"], "direct");
                }
            }
            let status = Command::new(fixture.0.join(&output)).status().unwrap();
            assert_eq!(status.code(), Some(expected_exit), "{backend} {profile}");
        }
    }
}

const SOA_DIRECTIVE: &str = include_str!("../examples/soa/main.hue");
const SIMD_DIRECTIVE: &str = include_str!("../examples/simd/main.hue");

#[test]
fn soa_directive_expands_and_rejects_invalid_shape_and_access() {
    let compiler = Path::new(env!("CARGO_BIN_EXE_hue"));
    let fixture = Fixture::new(SOA_DIRECTIVE);
    let (output, payload) = fixture.cli(compiler, &["verify", "main.hue", "--clean"]);
    assert!(output.status.success(), "{payload:#}");
    for (before, after, code) in [
        ("#soa[Columns, 7]", "#soa[Columns, 0]", "HUE-X014"),
        ("tag: u32", "tag: @u32", "HUE-X014"),
        ("columns.get_row(0)", "columns.get_row(7)", "HUE-M009"),
    ] {
        let source = SOA_DIRECTIVE.replacen(before, after, 1);
        assert_ne!(source, SOA_DIRECTIVE);
        let fixture = Fixture::new(&source);
        let (output, payload) = fixture.cli(compiler, &["verify", "main.hue", "--clean"]);
        assert!(!output.status.success(), "{after}: {payload:#}");
        assert_eq!(payload["diagnostics"][0]["code"], code, "{payload:#}");
    }
}

#[test]
fn soa_directive_keeps_the_row_schema_exportable_across_modules() {
    let fixture =
        Fixture::new("use schema::Columns;\nfn main() { #assert offset_of::<Columns>(y) == 4; }");
    fixture.write(
        "schema.hue",
        "#soa[Columns, 3]\nexport struct Sample { export x: u8, export y: u32 }",
    );
    let (output, payload) = fixture.cli(
        Path::new(env!("CARGO_BIN_EXE_hue")),
        &["verify", "main.hue", "--clean"],
    );
    assert!(output.status.success(), "{payload:#}");
}

#[test]
fn soa_directive_capacity_edit_rechecks_dependent_layout() {
    let fixture =
        Fixture::new("use schema::Columns;\nfn main() { #assert offset_of::<Columns>(y) == 4; }");
    let schema = "#soa[Columns, 3]\nexport struct Sample { export x: u8, export y: u32 }";
    fixture.write("schema.hue", schema);
    let mut session = Session::default();
    let first = session.check(&fixture.0, Settings::default());
    assert!(first.diagnostics.is_empty(), "{:#?}", first.diagnostics);

    fixture.write("schema.hue", &schema.replace("Columns, 3", "Columns, 7"));
    let stale = session.check(&fixture.0, Settings::default());
    assert_eq!(
        stale.diagnostics[0].code, "HUE-M009",
        "{:#?}",
        stale.diagnostics
    );

    fixture.write(
        "main.hue",
        "use schema::Columns;\nfn main() { #assert offset_of::<Columns>(y) == 8; }",
    );
    let updated = session.check(&fixture.0, Settings::default());
    assert!(updated.diagnostics.is_empty(), "{:#?}", updated.diagnostics);
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn soa_directive_matches_the_reference_on_both_backends() {
    compare_native(&Fixture::new(SOA_DIRECTIVE), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn strict_simd_directive_checks_shape_then_emits_packed_ir_in_both_backends() {
    let fixture = Fixture::new(SIMD_DIRECTIVE);
    let check = Session::one_shot().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let c = native::emit(&check).unwrap().units.join("\n");
    assert!(
        c.contains("vector_size(16)") && c.contains("__builtin_memcpy"),
        "{c}"
    );
    let (status, payload) = fixture.cli(
        Path::new(env!("CARGO_BIN_EXE_hue")),
        &["ir", "main.hue", "--cranelift", "--clean"],
    );
    assert!(status.status.success(), "{payload:#}");
    let dump = payload["ir"].as_str().unwrap();
    let (_, add) = dump.split_once("; add (hue_f").unwrap();
    let body = add.split("\n; ").next().unwrap();
    assert!(
        body.contains("load.f32x4") && body.contains("fadd"),
        "{body}"
    );
    assert!(
        body.contains("load.f32 ") && !body.contains("aligned"),
        "{body}"
    );

    for (before, after) in [
        ("#simd[4]", "#simd[8]"),
        ("a[i] + b[i]", "a[i] - b[i]"),
        ("a[i] + b[i]", "a[i] + (*out)[i]"),
        ("0..5", "0..4"),
        ("#simd[4]", "[#target: { freestanding }]\n#simd[4]"),
    ] {
        let source = SIMD_DIRECTIVE.replacen(before, after, 1);
        let bad = Fixture::new(&source);
        let (output, payload) = bad.cli(
            Path::new(env!("CARGO_BIN_EXE_hue")),
            &["verify", "main.hue", "--clean"],
        );
        assert!(!output.status.success(), "{after}: {payload:#}");
        assert_eq!(payload["diagnostics"][0]["code"], "HUE-X014", "{payload:#}");
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn strict_simd_directive_runs_packed_body_and_scalar_tail_on_both_backends() {
    compare_native(&Fixture::new(SIMD_DIRECTIVE), 0);
}

#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
const SIMD_SLICES: &str = include_str!("../examples/simd_slices/main.hue");

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn slice_simd_verifies_scalar_body_then_lowers_without_array_copies() {
    let scalar = Fixture::new(&SIMD_SLICES.replacen("#simd[4]", "", 1));
    let check = Session::one_shot().check(&scalar.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    let fixture = Fixture::new(SIMD_SLICES);
    let check = Session::one_shot().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let c = native::emit(&check).unwrap().units.join("\n");
    assert!(c.contains("const uint64_t len = v2.len;"), "{c}");
    assert!(c.contains("__builtin_memcpy(&a, &v0.data[i], 16)"), "{c}");
    assert!(c.contains("__builtin_memcpy(&b, &v1.data[i], 16)"), "{c}");
    let (status, payload) = fixture.cli(
        Path::new(env!("CARGO_BIN_EXE_hue")),
        &["ir", "main.hue", "--cranelift", "--clean"],
    );
    assert!(status.status.success(), "{payload:#}");
    let body = payload["ir"]
        .as_str()
        .unwrap()
        .split_once("; add (hue_f")
        .unwrap()
        .1
        .split("\n; ")
        .next()
        .unwrap();
    assert!(
        body.contains("load.f32x4") && body.contains("load.f32 ") && body.contains("fadd"),
        "{body}"
    );
    assert!(
        !body.contains("aligned")
            && !body.contains("stack_slot")
            && !body
                .lines()
                .any(|line| line.trim_start().starts_with("call ")),
        "{body}"
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn slice_simd_rejects_unproved_lengths_permissions_and_shifted_alias() {
    for (before, after, code) in [
        ("b.values[2..11]", "b.values[2..3]", "HUE-M009"),
        ("shared[4..8]", "shared[1..5]", "HUE-M009"),
        (
            "shared[0..4], shared[0..4], shared[4..8]",
            "shared[4..8], shared[4..8], shared[4..8]",
            "HUE-M009",
        ),
        (", Disjoint(b, b.len(), out, out.len())", "", "HUE-M090"),
        (", out.len() <= b.len()", "", "HUE-M001"),
        (
            "out[i] = a[i] + b[i]",
            "out[i] = a[i + 1] + b[i]",
            "HUE-X014",
        ),
    ] {
        assert!(SIMD_SLICES.contains(before), "{before}");
        let fixture = Fixture::new(&SIMD_SLICES.replacen(before, after, 1));
        let (output, payload) = fixture.cli(
            Path::new(env!("CARGO_BIN_EXE_hue")),
            &["verify", "main.hue", "--clean"],
        );
        assert!(!output.status.success(), "{after}: {payload:#}");
        assert_eq!(
            payload["diagnostics"][0]["code"], code,
            "{after}: {payload:#}"
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn proving_output_separation_does_not_make_readers_disjoint() {
    let source = SIMD_SLICES.replacen("#simd[4]", "", 1).replacen(
        "let mut i: usize = 0;",
        "#assert[Disjoint(a, a.len(), b, b.len())]; let mut i: usize = 0;",
        1,
    );
    let fixture = Fixture::new(&source);
    let (output, payload) = fixture.cli(
        Path::new(env!("CARGO_BIN_EXE_hue")),
        &["verify", "main.hue", "--clean"],
    );
    assert!(!output.status.success(), "{payload:#}");
    assert!(
        payload["diagnostics"][0]["message"]
            .as_str()
            .unwrap()
            .contains("assert"),
        "{payload:#}"
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn slice_simd_runs_on_both_backends() {
    compare_native(&Fixture::new(SIMD_SLICES), 0);
    compare_native(&Fixture::new(&SIMD_SLICES.replacen("#simd[4]", "", 1)), 0);
}

#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
const SIMD_IN_PLACE: &str = include_str!("../examples/simd_in_place/main.hue");

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn in_place_simd_lowers_a_verified_same_lane_update() {
    let scalar = Fixture::new(&SIMD_IN_PLACE.replacen("#simd[4]", "", 1));
    let check = Session::one_shot().check(&scalar.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    let fixture = Fixture::new(SIMD_IN_PLACE);
    let check = Session::one_shot().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let c = native::emit(&check).unwrap().units.join("\n");
    assert!(c.contains("__builtin_memcpy(&a, &v1.data[i], 16)"), "{c}");
    assert!(c.contains("__builtin_memcpy(&v1.data[i], &sum, 16)"), "{c}");
    assert!(c.contains("v1.data[i] = v1.data[i] + v0.data[i]"), "{c}");
    let (status, payload) = fixture.cli(
        Path::new(env!("CARGO_BIN_EXE_hue")),
        &["ir", "main.hue", "--cranelift", "--clean"],
    );
    assert!(status.status.success(), "{payload:#}");
    let (_, add) = payload["ir"]
        .as_str()
        .unwrap()
        .split_once("; add_to (hue_f")
        .unwrap();
    let body = add.split("\n; ").next().unwrap();
    let packed = body
        .lines()
        .find(|line| line.contains("load.f32x4"))
        .unwrap();
    let address = packed.split("load.f32x4 ").nth(1).unwrap().trim();
    assert!(
        body.lines().any(|line| {
            line.trim_start().starts_with("store ")
                && line.trim_end().ends_with(&format!(", {address}"))
        }),
        "{body}"
    );
    assert!(
        body.contains("load.f32 ") && !body.contains("stack_slot") && !body.contains("aligned"),
        "{body}"
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn in_place_simd_rejects_shifted_overlap_and_unproved_access() {
    for (before, after, code) in [
        (
            "add_to(shared[1..6], shared[6..11]);",
            "add_to(shared[1..6], shared[2..7]);",
            "HUE-M009",
        ),
        (
            "add_to(shared[1..6], shared[6..11]);",
            "add_to(shared[6..11], shared[6..11]);",
            "HUE-M009",
        ),
        ("src.values[2..11]", "src.values[2..3]", "HUE-M009"),
        (
            "req: [Disjoint(src, src.len(), out, out.len())]",
            "",
            "HUE-M090",
        ),
        (
            "out[i] = out[i] + src[i]",
            "out[i] = out[i + 1] + src[i]",
            "HUE-X014",
        ),
        (
            "out[i] = out[i] + src[i]",
            "out[i] = out[i] + src[i + 1]",
            "HUE-X014",
        ),
    ] {
        assert!(SIMD_IN_PLACE.contains(before), "{before}");
        let fixture = Fixture::new(&SIMD_IN_PLACE.replacen(before, after, 1));
        let (output, payload) = fixture.cli(
            Path::new(env!("CARGO_BIN_EXE_hue")),
            &["verify", "main.hue", "--clean"],
        );
        assert!(!output.status.success(), "{after}: {payload:#}");
        assert_eq!(
            payload["diagnostics"][0]["code"], code,
            "{after}: {payload:#}"
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn in_place_simd_runs_on_both_backends() {
    compare_native(&Fixture::new(SIMD_IN_PLACE), 0);
    compare_native(&Fixture::new(&SIMD_IN_PLACE.replacen("#simd[4]", "", 1)), 0);
}

const STATIC_MAP: &str = include_str!("../examples/static_map/main.hue");

#[test]
fn static_map_rechecks_keys_and_values_across_modules() {
    let fixture = Fixture::new(
        "use words::Codes; fn main() { let map = Codes { marker: false }; let count = map.key_count(); #assert[count == 2]; }",
    );
    let before = r#"#static_map[u8, ("one", 7), ("two", 8)]
export struct Codes { export marker: bool }"#;
    fixture.write("words.hue", before);
    let entry = fixture.0.join("main.hue");
    let mut session = Session::default();
    let pass = session.check(&entry, Settings::default());
    assert!(pass.diagnostics.is_empty(), "{:#?}", pass.diagnostics);
    let changed = before.replace("two", "one");
    fixture.write("words.hue", &changed);
    let rejected = session.check(&entry, Settings::default());
    let cold = Session::one_shot().check(&entry, Settings::default());
    assert_eq!(rejected.diagnostics, cold.diagnostics);
    let duplicate = rejected
        .diagnostics
        .iter()
        .find(|d| d.message.contains("duplicate #static_map key"))
        .unwrap();
    assert!(
        duplicate
            .related
            .iter()
            .any(|r| r.message.contains("first declaration"))
    );
    fixture.write("words.hue", before);
    assert!(
        session
            .check(&entry, Settings::default())
            .diagnostics
            .is_empty()
    );
}

#[test]
fn static_map_rejects_nonliteral_keys_values_and_expansion_limits() {
    for (attribute, expected) in [
        (
            "#static_map[u8, (3, 1)]".to_owned(),
            "keys must be string literals",
        ),
        (
            r#"#static_map[u8, ("x", compute())]"#.to_owned(),
            "values must be scalar literals",
        ),
        (
            r#"#static_map[u8, ("x", Token::Other)]"#.to_owned(),
            "values must be scalar literals",
        ),
        (
            format!(r#"#static_map[u8, ("{}", 1)]"#, "q".repeat(33)),
            "keys may be at most",
        ),
        (
            format!(
                "#static_map[u8, {}]",
                (0..33)
                    .map(|i| format!(r#"("key{i}", 1)"#))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            "at most 32 entries",
        ),
        (
            r#"#static_map[Token, ("x", Other::Value)]"#.to_owned(),
            "values must be scalar literals",
        ),
    ] {
        let fixture = Fixture::new(&format!(
            "enum Token {{ Other }} enum Other {{ Value }} {attribute} struct Map {{ marker: bool }} fn main() {{}}"
        ));
        let got = Session::one_shot().check(&fixture.0, Settings::default());
        assert!(
            got.diagnostics
                .iter()
                .any(|d| d.code == "HUE-X014" && d.message.contains(expected)),
            "{attribute}: {:#?}",
            got.diagnostics
        );
    }
}

#[test]
fn static_map_checks_maximum_bounded_source_without_allocating() {
    let keys = (0..32)
        .map(|i| format!(r#"("{:032}", {i})"#, i))
        .collect::<Vec<_>>()
        .join(", ");
    let source = format!(
        "#target[freestanding]\n#static_map[u8, {keys}] struct Map {{ marker: bool }}\nfn find(map: &Map, key: &[u8]) -> Option<u8> {{ map.get_bytes(key) }}"
    );
    let fixture = Fixture::new(&source);
    let check = Session::one_shot().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn static_map_hits_and_misses_run_on_both_backends() {
    compare_native(&Fixture::new(STATIC_MAP), 0);
}

const INLINE_STRING: &str = include_str!("../examples/inline_string/main.hue");

#[test]
fn inline_string_checks_capacity_and_protects_storage() {
    let fixture = Fixture::new(INLINE_STRING);
    let check = Session::one_shot().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let leaked = INLINE_STRING.replace(
        "if text.byte_at(7) != None { return 4; }",
        "if text.bytes[7] != 0 { return 4; }",
    );
    let fixture = Fixture::new(&leaked);
    let check = Session::one_shot().check(&fixture.0, Settings::default());
    assert!(
        check
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-T016" && d.message.contains("private")),
        "{:#?}",
        check.diagnostics
    );

    let bytes = [255u8].into_iter().chain([0; 31]).collect::<Vec<_>>();
    let fixture = Fixture::new(&format!(
        "use std::string::inline::InlineString32; fn main() {{ let forged = InlineString32 {{ bytes: {bytes:?}, used: 1 }}; }}"
    ));
    let check = Session::one_shot().check(&fixture.0, Settings::default());
    assert!(
        check
            .diagnostics
            .iter()
            .any(|d| d.code == "HUE-T016" && d.message.contains("private")),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn inline_string_native_matches_utf8_reference_at_encoding_boundaries() {
    compare_native(&Fixture::new(INLINE_STRING), 0);
    let cases: Vec<Vec<u8>> = vec![
        vec![0],
        vec![0x7f],
        vec![0x80],
        vec![0xbf],
        vec![0xc0, 0x80],
        vec![0xc1, 0xbf],
        vec![0xc2, 0x80],
        vec![0xdf, 0xbf],
        vec![0xdf],
        vec![0xdf, 0xc0],
        vec![0xe0, 0x9f, 0xbf],
        vec![0xe0, 0xa0, 0x80],
        vec![0xed, 0x9f, 0xbf],
        vec![0xed, 0xa0, 0x80],
        vec![0xef, 0xbf, 0xbf],
        vec![0xe2, 0x82],
        vec![0xf0, 0x8f, 0xbf, 0xbf],
        vec![0xf0, 0x90, 0x80, 0x80],
        vec![0xf4, 0x8f, 0xbf, 0xbf],
        vec![0xf4, 0x90, 0x80, 0x80],
        vec![0xf5, 0x80, 0x80, 0x80],
        vec![0xff],
        vec![0xf0, 0x90, 0x80],
        vec![b'a'; 32],
        vec![b'a'; 33],
        [vec![b'a'; 28], vec![0xf0, 0x9f, 0x98, 0x80]].concat(),
        [vec![b'a'; 29], vec![0xf0, 0x9f, 0x98, 0x80]].concat(),
    ];
    let mut source = "use std::string::inline::inline_string_32; ".to_owned();
    source.push_str("fn main() -> i32 { ");
    for (index, bytes) in cases.iter().enumerate() {
        let valid = bytes.len() <= 32 && std::str::from_utf8(bytes).is_ok();
        let compare = if valid { "==" } else { "!=" };
        source.push_str(&format!(
            "let b{index}: [u8; {}] = {bytes:?}; if inline_string_32(&b{index}) {compare} None {{ return {}; }} ",
            bytes.len(), index + 1,
        ));
    }
    source.push_str("0 }");
    compare_native(&Fixture::new(&source), 0);
}

const STATIC_HASH: &str = include_str!("../examples/static_hash/main.hue");
const INLINE_CAPACITY: &str = include_str!("../examples/inline_capacity/main.hue");
const INLINE_GENERIC: &str = include_str!("../examples/inline_string/capacity.hue");
const TEXT_VIEWS: &str = include_str!("../examples/text_views/main.hue");

#[test]
fn text_and_static_lookup_emit_without_heap_or_foreign_units() {
    for source in [
        TEXT_VIEWS,
        INLINE_CAPACITY,
        INLINE_GENERIC,
        INLINE_STRING,
        STATIC_MAP,
        STATIC_HASH,
    ] {
        let fixture = Fixture::new(&format!("#target[freestanding]\n{source}"));
        let mut session = Session::one_shot();
        session.set_firmware_target(Some(hue::target::FirmwareTarget::X86_64Qemu));
        let check = session.check(&fixture.0, Settings::default());
        assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
        let native = native::emit_firmware_c(&check, native::Optimizations::default()).unwrap();
        assert!(
            native.foreign_units.is_empty()
                && native.c_sources.is_empty()
                && native.links.is_empty()
        );
        let generated = native.header + &native.units.join("\n");
        for forbidden in [
            "malloc(",
            "realloc(",
            "free(",
            "hue_hash_map_",
            "hue_string_extend",
        ] {
            assert!(!generated.contains(forbidden), "unexpected {forbidden}");
        }
    }
}

#[test]
fn inline_string_capacity_is_visible_in_symbols() {
    let fixture = Fixture::new(INLINE_GENERIC);
    let (status, doc) = fixture.cli(
        Path::new(env!("CARGO_BIN_EXE_hue")),
        &["symbols", "main.hue", "--clean"],
    );
    assert!(status.status.success(), "{doc:#}");
    let symbols = doc["symbols"].as_array().unwrap();
    let text = "std::string::inline::InlineString<7>";
    assert!(
        symbols
            .iter()
            .any(|item| item["kind"] == "record" && item["name"] == text)
    );
    assert!(symbols.iter().any(|item| item["fields"][0]["type"] == text));
}

#[test]
fn inline_capacity_is_checked_and_stack_views_cannot_escape() {
    for n in [1, 31, 65, 4096] {
        let fixture = Fixture::new(&format!(
            "#inline_string[make] struct Label {{ bytes: [u8; {n}], used: usize }} fn main() {{ let label = make_from(\"x\"); }}"
        ));
        let check = Session::one_shot().check(&fixture.0, Settings::default());
        assert!(
            check.diagnostics.is_empty(),
            "{n}: {:#?}",
            check.diagnostics
        );
    }
    for n in [1, 31, 65, 4096] {
        let fixture = Fixture::new(&format!(
            "use std::string::inline::InlineString as Text; fn main() {{ let label: Option<Text<{n}>> = Text::from(\"x\"); }}"
        ));
        let check = Session::one_shot().check(&fixture.0, Settings::default());
        assert!(
            check.diagnostics.is_empty(),
            "{n}: {:#?}",
            check.diagnostics
        );
    }
    for (source, code) in [
        (INLINE_CAPACITY.replace("[u8; 7]", "[u8; 0]"), "HUE-X014"),
        (INLINE_CAPACITY.replace("[u8; 7]", "[u8; 4097]"), "HUE-X014"),
        (
            INLINE_CAPACITY.replace("bytes: [u8; 7]", "export bytes: [u8; 7]"),
            "HUE-X014",
        ),
        (
            include_str!("../examples/inline_string/escaping_view_fail.hue").to_string(),
            "HUE-M004",
        ),
        (
            include_str!("../examples/inline_string/capacity_escape_fail.hue").to_string(),
            "HUE-M004",
        ),
        (INLINE_GENERIC.replace("InlineString<7>", "InlineString<0>"), "HUE-T016"),
        (INLINE_GENERIC.replace("InlineString<7>", "InlineString<4097>"), "HUE-T016"),
        (
            INLINE_GENERIC.replace("InlineString<7>> =", "InlineString<8>> ="),
            "HUE-T004",
        ),
        (
            INLINE_GENERIC.replace(
                "label.selected = true;",
                "let next = InlineString<7>::from(\"x\"); if next == None { return 11; } label.name = next.inner();",
            ),
            "HUE-M003",
        ),
    ] {
        let fixture = Fixture::new(&source);
        let check = Session::one_shot().check(&fixture.0, Settings::default());
        assert!(
            check.diagnostics.iter().any(|d| d.code == code),
            "{:#?}",
            check.diagnostics
        );
    }
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn text_and_maps_native_matrix() {
    for source in [
        r#"use std::string::String;
           use std::collections::HashMap;
           fn main() -> i32 {
               let empty: Option<@String> = None;
               let map: Option<HashMap<i32>> = None;
               if empty != None { return 1; }
               if map != None { return 2; }
               0
           }"#,
        r#"use std::string::len_bytes;
           fn main() -> i32 {
               let old: &str = "é\0!";
               if len_bytes(old) != 4 { return 1; }
               if len_bytes("") != 0 { return 2; }
               0
           }"#,
        TEXT_VIEWS,
        STATIC_HASH,
        INLINE_CAPACITY,
        INLINE_GENERIC,
        include_str!("../examples/owned_string/main.hue"),
        include_str!("../examples/owned_string/custom_allocator.hue"),
        include_str!("../examples/hash_map/main.hue"),
        include_str!("../examples/hash_map/custom_allocator.hue"),
        include_str!("../examples/hash_map/owners.hue"),
        include_str!("../examples/hash_map/inline_records.hue"),
        include_str!("../examples/owning_records/main.hue"),
    ] {
        compare_native(&Fixture::new(source), 0);
    }
}

const SOA_REFERENCE: &str = include_str!("../examples/dense_storage/main.hue");
const SIMD_REFERENCE: &str = include_str!("../examples/simd_reference/main.hue");

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn scalar_simd_reference_preserves_separate_operations_in_cranelift_ir() {
    let fixture = Fixture::new(SIMD_REFERENCE);
    let (output, payload) = fixture.cli(
        Path::new(env!("CARGO_BIN_EXE_hue")),
        &["ir", "main.hue", "--cranelift", "--clean"],
    );
    assert!(output.status.success(), "{payload:#}");
    let dump = payload["ir"].as_str().unwrap();
    let (_, evaluate) = dump.split_once("; evaluate (hue_f").unwrap();
    let body = evaluate.split("\n; ").next().unwrap();
    assert!(body.contains("fmul") && body.contains("fadd"), "{body}");
    assert!(!body.contains("fma"), "{body}");
}

#[test]
fn scalar_simd_reference_rejects_a_length_larger_than_storage() {
    let source = SIMD_REFERENCE.replacen("if evaluate(11)", "if evaluate(12)", 1);
    assert_ne!(source, SIMD_REFERENCE);
    let fixture = Fixture::new(&source);
    let (output, payload) = fixture.cli(
        Path::new(env!("CARGO_BIN_EXE_hue")),
        &["verify", "main.hue", "--clean"],
    );
    assert!(!output.status.success(), "{payload:#}");
    assert_eq!(payload["diagnostics"][0]["code"], "HUE-M009", "{payload:#}");
}

#[test]
fn soa_reference_rejects_out_of_bounds_rows_and_incorrect_layout() {
    for (original, replacement) in [
        (
            "set_row(&mut columns, 6, last)",
            "set_row(&mut columns, 7, last)",
        ),
        (
            "let unchanged = get_row(&columns, 0)",
            "let unchanged = get_row(&columns, 7)",
        ),
        (
            "offset_of::<Columns>(y) == 28",
            "offset_of::<Columns>(y) == 4",
        ),
    ] {
        assert!(SOA_REFERENCE.contains(original), "{original}");
        let fixture = Fixture::new(&SOA_REFERENCE.replacen(original, replacement, 1));
        let (output, payload) = fixture.cli(
            Path::new(env!("CARGO_BIN_EXE_hue")),
            &["verify", "main.hue", "--clean"],
        );
        assert!(!output.status.success(), "{replacement}: {payload:#}");
        assert_eq!(payload["diagnostics"][0]["code"], "HUE-M009", "{payload:#}");
    }
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn soa_reference_has_equal_row_values_and_isolated_columns_on_both_backends() {
    compare_native(&Fixture::new(SOA_REFERENCE), 0);
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn scalar_simd_reference_checks_length_boundaries_and_rounding_on_both_backends() {
    compare_native(&Fixture::new(SIMD_REFERENCE), 0);
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn scalar_ssa_and_nonexclusive_raw_access_match_the_c_backend() {
    let fixture = Fixture::new(include_str!("pass/native_cranelift_scalar.hue"));
    compare_native(&fixture, 0);
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn narrow_signed_scalars_stack_arguments_and_division_match() {
    let fixture = Fixture::new(
        r#"
        fn inspect(a: i8, b: u16, c: i32, d: bool, e: i64, f: char) -> bool {
            a < 0 && b == 65535 && c == 0 && !d && e == -9223372036854775808 && f == 'A'
        }

        fn quotient(n: i32, d: i32) -> i32 req: [n >= -100, d > 0] { n / d }
        fn remainder(n: i32, d: i32) -> i32 req: [n >= -100, d > 0] { n % d }

        fn main() -> i32 {
            if !inspect(-32, 65535, 0, false, -9223372036854775808, 'A') { return 1; }
            if inspect(32, 65535, 0, false, -9223372036854775808, 'A') { return 2; }
            if quotient(-7, 3) != -2 { return 3; }
            if remainder(-7, 3) != -1 { return 4; }
            0
        }
    "#,
    );
    compare_native(&fixture, 0);
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn proven_slice_access_and_dynamic_guard_match_the_c_backend() {
    let fixture = Fixture::new(ARRAY_GUARD);
    compare_native(&fixture, 0);
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn standard_library_views_and_effectful_operand_order_match_the_c_backend() {
    let fixture = Fixture::new(include_str!("pass/native_ordering.hue"));
    compare_native(&fixture, 2);
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn overlapping_and_nested_views_preserve_observable_storage() {
    let fixture = Fixture::new(include_str!("../examples/valid/slice_aliases.hue"));
    compare_native(&fixture, 0);
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn concrete_generic_instances_aggregate_arguments_and_option_payloads_match() {
    let fixture = Fixture::new(
        r#"
        struct Pair { first: i32, second: i32 }

        fn identity<T: Copy>(value: T) -> T { value }
        fn forward<T: Copy>(value: T) -> T { identity(value) }

        fn make_values(pair: Pair) -> [i32; 2] { [pair.first, pair.second] }
        fn pick(values: [i32; 2], present: bool) -> Option<i32> {
            if present { return values[0]; }
            None
        }

        fn main() -> i32 {
            let pair = Pair { first: forward(17), second: 3 };
            let values = make_values(pair);
            let present = pick(values, forward(true));
            let absent = pick(values, false);
            if (present ?? 0) == 17 && (absent ?? 11) == 11 && values[1] == 3 { 0 } else { 1 }
        }
    "#,
    );
    compare_native(&fixture, 0);
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn small_c_aggregate_uses_the_same_abi_from_both_native_backends() {
    let fixture = Fixture::new(
        r#"
        use C "vendor/pair.h";
        use C "vendor/pair.c";

        trusted ffi fn exchange(value: Pair) -> Pair effects: [];

        fn main() -> i32 {
            let pair = Pair { first: 4, second: 7 };
            let swapped = exchange(pair);
            if swapped.first == 7 && swapped.second == 4 { 0 } else { 1 }
        }
    "#,
    );
    fixture.write("vendor/pair.h", "#include <stdint.h>\nstruct Pair { int32_t first; int32_t second; };\nstruct Pair exchange(struct Pair value);\n");
    fixture.write("vendor/pair.c", "#include \"pair.h\"\nstruct Pair exchange(struct Pair value) { struct Pair result = {value.second, value.first}; return result; }\n");
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(windows, target_arch = "x86_64"))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn win64_large_c_aggregate_argument_and_hidden_return_match() {
    let fixture = Fixture::new(
        r#"
        use C "vendor/group.h";
        use C "vendor/group.c";

        trusted ffi fn shift(value: Group) -> Group effects: [];

        fn main() -> i32 {
            let group = Group { first: 4, second: 7, third: 11 };
            let rotated = shift(group);
            if rotated.first == 7 && rotated.second == 11 && rotated.third == 4 { 0 } else { 1 }
        }
    "#,
    );
    fixture.write("vendor/group.h", "#include <stdint.h>\nstruct Group { int32_t first; int32_t second; int32_t third; };\nstruct Group shift(struct Group value);\n");
    fixture.write("vendor/group.c", "#include \"group.h\"\nstruct Group shift(struct Group value) { struct Group result = {value.second, value.third, value.first}; return result; }\n");
    compare_native(&fixture, 0);
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn mixed_hue_c_clamp_links_and_has_matching_native_results() {
    let fixture = Fixture::new(include_str!("../examples/c_imports/main.hue"));
    fixture.write(
        "vendor/math_utils.h",
        include_str!("../examples/c_imports/vendor/math_utils.h"),
    );
    fixture.write(
        "vendor/math_utils.c",
        include_str!("../examples/c_imports/vendor/math_utils.c"),
    );
    compare_native(&fixture, 0);
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn mixed_c_pointer_mutation_and_f64_round_trip_match() {
    let fixture = Fixture::new(include_str!("../examples/inline_c/main.hue"));
    fixture.write(
        "vendor/image.h",
        include_str!("../examples/inline_c/vendor/image.h"),
    );
    fixture.write(
        "vendor/image.c",
        include_str!("../examples/inline_c/vendor/image.c"),
    );
    compare_native(&fixture, 0);
}
