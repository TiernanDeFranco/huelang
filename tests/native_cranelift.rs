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
        #[assert(index < values.len())];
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
            let cpu=env::var("HUE_TEST_TARGET_CPU").ok();
            if let Some(cpu)=cpu.as_deref(){args.extend(["--target-cpu",cpu]);}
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
        ("#[soa(Columns, 7)]", "#[soa(Columns, 0)]", "HUE-X014"),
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
        Fixture::new("use schema::Columns;\nfn main() { #[assert(offset_of::<Columns>(y) == 4)]; }");
    fixture.write(
        "schema.hue",
        "#[soa(Columns, 3)]\npub struct Sample { pub x: u8, pub y: u32 }",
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
        Fixture::new("use schema::Columns;\nfn main() { #[assert(offset_of::<Columns>(y) == 4)]; }");
    let schema = "#[soa(Columns, 3)]\npub struct Sample { pub x: u8, pub y: u32 }";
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
        "use schema::Columns;\nfn main() { #[assert(offset_of::<Columns>(y) == 8)]; }",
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
        ("#[simd(4)]", "#[simd(8)]"),
        ("a[i] + b[i]", "a[i] - b[i]"),
        ("a[i] + b[i]", "a[i] + (*out)[i]"),
        ("0..5", "0..4"),
        ("#[simd(4)]", "#[target(freestanding)]\n#[simd(4)]"),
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
    let scalar = Fixture::new(&SIMD_SLICES.replacen("#[simd(4)]", "", 1));
    let check = Session::one_shot().check(&scalar.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    let fixture = Fixture::new(SIMD_SLICES);
    let check = Session::one_shot().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let c = native::emit(&check).unwrap().units.join("\n");
    assert!(c.contains("const uint64_t len = v2.len;"), "{c}");
    assert!(c.contains("__builtin_memcpy(&a, &v0.data[i], 16)"), "{c}");
    assert!(c.contains("__builtin_memcpy(&b, &v1.data[i], 16)"), "{c}");
    assert!(c.contains("float *restrict hue_out = v2.data"), "{c}");
    assert!(c.contains("__builtin_memcpy(&hue_out[i], &sum, 16)"), "{c}");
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
    let source = SIMD_SLICES.replacen("#[simd(4)]", "", 1).replacen(
        "let mut i: usize = 0;",
        "#[assert(Disjoint(a, a.len(), b, b.len()))]; let mut i: usize = 0;",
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
    compare_native(&Fixture::new(&SIMD_SLICES.replacen("#[simd(4)]", "", 1)), 0);
}

#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
const SIMD_IN_PLACE: &str = include_str!("../examples/simd_in_place/main.hue");

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn in_place_simd_lowers_a_verified_same_lane_update() {
    let scalar = Fixture::new(&SIMD_IN_PLACE.replacen("#[simd(4)]", "", 1));
    let check = Session::one_shot().check(&scalar.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    let fixture = Fixture::new(SIMD_IN_PLACE);
    let check = Session::one_shot().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let c = native::emit(&check).unwrap().units.join("\n");
    assert!(c.contains("float *restrict hue_out = v1.data"), "{c}");
    assert!(c.contains("__builtin_memcpy(&a, &hue_out[i], 16)"), "{c}");
    assert!(c.contains("__builtin_memcpy(&hue_out[i], &sum, 16)"), "{c}");
    assert!(c.contains("hue_out[i] = hue_out[i] + v0.data[i]"), "{c}");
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
    compare_native(&Fixture::new(&SIMD_IN_PLACE.replacen("#[simd(4)]", "", 1)), 0);
}

const STATIC_MAP: &str = include_str!("../examples/static_map/main.hue");

#[test]
fn static_map_rechecks_keys_and_values_across_modules() {
    let fixture = Fixture::new(
        "use words::Codes; fn main() { let map = Codes { marker: false }; let count = map.key_count(); #[assert(count == 2)]; }",
    );
    let before = r#"#[static_map(u8, ("one", 7), ("two", 8))]
pub struct Codes { pub marker: bool }"#;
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
            "#[static_map(u8, (3, 1))]".to_owned(),
            "keys must be string literals",
        ),
        (
            r#"#[static_map(u8, ("x", compute()))]"#.to_owned(),
            "values must be scalar literals",
        ),
        (
            r#"#[static_map(u8, ("x", Token::Other))]"#.to_owned(),
            "values must be scalar literals",
        ),
        (
            format!(r#"#[static_map(u8, ("{}", 1))]"#, "q".repeat(33)),
            "keys may be at most",
        ),
        (
            format!(
                "#[static_map(u8, {})]",
                (0..33)
                    .map(|i| format!(r#"("key{i}", 1)"#))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            "at most 32 entries",
        ),
        (
            r#"#[static_map(Token, ("x", Other::Value))]"#.to_owned(),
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
        "#[target(freestanding)]\n#[static_map(u8, {keys})] struct Map {{ marker: bool }}\nfn find(map: &Map, key: &[u8]) -> Option<u8> {{ map.get_bytes(key) }}"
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
        let fixture = Fixture::new(&format!("#[target(freestanding)]\n{source}"));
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
            "#[inline_string(make)] struct Label {{ bytes: [u8; {n}], used: usize }} fn main() {{ let label = make_from(\"x\"); }}"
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
            INLINE_CAPACITY.replace("bytes: [u8; 7]", "pub bytes: [u8; 7]"),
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
               let old: &str = "ÃƒÆ’Ã‚Â©\0!";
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
    let check = Session::one_shot().check(&fixture.0, Settings::default());
    let c = native::emit(&check).unwrap().units.join("\n");
    assert!(!c.contains("float *restrict hue_out"), "{c}");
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

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn verified_bitwise_map_auto_vectorizes_exact_loops_only_in_release() {
    let fixture = Fixture::new(include_str!("pass/direct_bitwise_map.hue"));
    fixture.write(
        "direct_bitwise_map.c",
        include_str!("pass/direct_bitwise_map.c"),
    );
    let binary = Path::new(env!("CARGO_BIN_EXE_hue"));
    for (release, lanes) in [(false, false), (true, true)] {
        let mut args = vec!["ir", "main.hue", "--cranelift", "--clean"];
        if release {
            args.push("--release");
        }
        let (status, payload) = fixture.cli(binary, &args);
        assert!(status.status.success(), "{payload:#}");
        let ir = payload["ir"].as_str().unwrap();
        for (name, ty) in [
            ("and8", "i8x16"),
            ("or16", "i16x8"),
            ("xor32", "i32x4"),
            ("xor64", "i64x2"),
        ] {
            let body = ir
                .split_once(&format!("; {name} ("))
                .unwrap()
                .1
                .split("\n; ")
                .next()
                .unwrap();
            assert_eq!(body.contains(&format!("load.{ty}")), lanes, "{body}");
            if lanes {
                assert!(body.contains("splat.") && body.contains("+48"), "{body}");
            }
        }
    }
    // A different dataflow (two operations) must retain the generic scalar lowering.
    let modified = include_str!("pass/direct_bitwise_map.hue").replace(
        "values[i] = values[i].bit_xor(mask);",
        "values[i] = values[i].bit_xor(mask).bit_and(mask);",
    );
    let other = Fixture::new(&modified);
    other.write(
        "direct_bitwise_map.c",
        include_str!("pass/direct_bitwise_map.c"),
    );
    let (status, payload) = other.cli(
        binary,
        &["ir", "main.hue", "--cranelift", "--release", "--clean"],
    );
    assert!(status.status.success(), "{payload:#}");
    let ir = payload["ir"].as_str().unwrap();
    let body = ir
        .split_once("; xor32 (")
        .unwrap()
        .1
        .split("\n; ")
        .next()
        .unwrap();
    assert!(!body.contains("load.i32x4"), "{body}");
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn bitwise_vector_maps_match_c_at_all_lengths_and_offsets() {
    let fixture = Fixture::new(include_str!("pass/direct_bitwise_map.hue"));
    fixture.write(
        "direct_bitwise_map.c",
        include_str!("pass/direct_bitwise_map.c"),
    );
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn strict_scalar_float_maps_vectorize_only_matching_release_loops() {
    let fixture = Fixture::new(include_str!(
        "../benchmarks/systems/c_release/float_maps.hue"
    ));
    fixture.write(
        "float_maps.c",
        &format!(
            "#define HUE_TEST_QUICK\n{}",
            include_str!("../benchmarks/systems/c_release/float_maps.c")
        ),
    );
    for release in [false, true] {
        let mut args = vec!["ir", "main.hue", "--cranelift", "--clean"];
        if release {
            args.push("--release");
        }
        let (output, data) = fixture.cli(Path::new(env!("CARGO_BIN_EXE_hue")), &args);
        assert!(output.status.success(), "{data:#}");
        let ir = data["ir"].as_str().unwrap();
        for (name, ty, op) in [
            ("add32", "f32x4", "fadd"),
            ("sub32", "f32x4", "fsub"),
            ("mul32", "f32x4", "fmul"),
            ("add64", "f64x2", "fadd"),
            ("sub64", "f64x2", "fsub"),
            ("mul64", "f64x2", "fmul"),
        ] {
            let body = ir
                .split_once(&format!("; {name} ("))
                .unwrap()
                .1
                .split("\n; ")
                .next()
                .unwrap();
            assert_eq!(body.contains(&format!("load.{ty}")), release, "{body}");
            assert!(body.contains(op), "{body}");
            if release {
                assert!(body.contains("+48") && body.contains("splat."), "{body}");
            }
        }
        let body = ir
            .split_once("; reverse32 (")
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap();
        assert!(!body.contains("load.f32x4"), "{body}");
    }
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn float_maps_match_native_c_for_offsets_tails_and_ieee_edges() {
    let fixture = Fixture::new(include_str!(
        "../benchmarks/systems/c_release/float_maps.hue"
    ));
    fixture.write(
        "float_maps.c",
        &format!(
            "#define HUE_TEST_QUICK\n{}",
            include_str!("../benchmarks/systems/c_release/float_maps.c")
        ),
    );
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn verified_native_leaf_inlining_and_fresh_aggregate_destination() {
    let fixture = Fixture::new(include_str!("../benchmarks/systems/c_release/calls.hue"));
    fixture.write(
        "calls.c",
        include_str!("../benchmarks/systems/c_release/calls.c"),
    );
    let binary = Path::new(env!("CARGO_BIN_EXE_hue"));
    for release in [false, true] {
        let mut args = vec!["ir", "main.hue", "--cranelift", "--clean"];
        if release {
            args.push("--release");
        }
        let (status, payload) = fixture.cli(binary, &args);
        assert!(status.status.success(), "{payload:#}");
        let ir = payload["ir"].as_str().unwrap();
        let helper = ir
            .split_once("; hue_helper (")
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap();
        assert_eq!(
            helper.lines().any(|line| line.contains(" = call ")),
            !release,
            "{helper}"
        );
        let maker = ir
            .split_once("; build_packet (")
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap();
        assert!(
            !maker.contains("%Memmove") && !maker.contains("explicit_slot"),
            "{maker}"
        );
        let aggregate = ir
            .split_once("; hue_aggregate (")
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap();
        assert_eq!(aggregate.matches("explicit_slot").count(), 1, "{aggregate}");
        assert!(!aggregate.contains("%Memmove"), "{aggregate}");
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn verified_float_loop_vectorizes_without_a_directive_only_in_release() {
    let fixture = Fixture::new(include_str!(
        "../benchmarks/systems/c_release/particle_auto.hue"
    ));
    fixture.write(
        "particle_auto.c",
        include_str!("../benchmarks/systems/c_release/particle_auto.c"),
    );
    let binary = Path::new(env!("CARGO_BIN_EXE_hue"));
    for release in [false, true] {
        let mut args = vec!["ir", "main.hue", "--cranelift", "--clean"];
        if release {
            args.push("--release");
        }
        let (status, payload) = fixture.cli(binary, &args);
        assert!(status.status.success(), "{payload:#}");
        let ir = payload["ir"].as_str().unwrap();
        let body = ir
            .split_once("; advance (")
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap();
        assert_eq!(body.contains("load.f32x4"), release, "{body}");
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn fresh_aggregate_arguments_have_one_snapshot_each() {
    let fixture = Fixture::new(
        "struct Packet { words: [u32; 4] }
        fn make(seed: u32) -> Packet { Packet { words: [seed, seed.bit_xor(1), seed.bit_xor(2), seed.bit_xor(3)] } }
        fn consume(p: Packet, index: usize) -> u32 req: [index < 4] { p.words[index] }
        fn main() -> i32 {
            let a = consume(make(17), 1);
            let b = consume(Packet { words: [8, 9, 10, 11] }, 2);
            if a != 16 || b != 10 { return 1; }
            0
        }",
    );
    for release in [false, true] {
        let mut args = vec!["ir", "main.hue", "--cranelift", "--clean"];
        if release {
            args.push("--release");
        }
        let (output, data) = fixture.cli(Path::new(env!("CARGO_BIN_EXE_hue")), &args);
        assert!(output.status.success(), "{data:#}");
        let ir = data["ir"].as_str().unwrap();
        let caller = ir
            .split_once("; main (")
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap();
        assert_eq!(caller.matches("explicit_slot").count(), 2, "{caller}");
        assert!(!caller.contains("%Memmove"), "{caller}");
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn projected_leaves_snapshot_only_fixed_fields_in_release() {
    let fixture = Fixture::new(include_str!(
        "../benchmarks/systems/c_release/projected.hue"
    ));
    fixture.write(
        "projected.c",
        include_str!("../benchmarks/systems/c_release/projected.c"),
    );
    for release in [false, true] {
        let mut args = vec!["ir", "main.hue", "--cranelift", "--clean"];
        if release {
            args.push("--release");
        }
        let (output, data) = fixture.cli(Path::new(env!("CARGO_BIN_EXE_hue")), &args);
        assert!(output.status.success(), "{data:#}");
        let ir = data["ir"].as_str().unwrap();
        let caller = ir
            .split_once("; hue_aggregate (")
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap();
        assert_eq!(
            caller.matches("explicit_slot").count(),
            if release { 1 } else { 2 },
            "{caller}"
        );
        assert_eq!(
            caller.contains("%Memcpy") || caller.contains("%Memmove"),
            !release,
            "{caller}"
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn pure_constructor_fuses_with_projected_consumer_without_storage() {
    let fixture = Fixture::new(include_str!("../benchmarks/systems/c_release/fused.hue"));
    fixture.write(
        "fused.c",
        include_str!("../benchmarks/systems/c_release/fused.c"),
    );
    for release in [false, true] {
        let mut args = vec!["ir", "main.hue", "--cranelift", "--clean"];
        if release {
            args.push("--release");
        }
        let (output, data) = fixture.cli(Path::new(env!("CARGO_BIN_EXE_hue")), &args);
        assert!(output.status.success(), "{data:#}");
        let ir = data["ir"].as_str().unwrap();
        let caller = ir
            .split_once("; hue_aggregate (")
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap();
        assert_eq!(
            caller.matches("explicit_slot").count(),
            if release { 0 } else { 1 },
            "{caller}"
        );
        assert_eq!(caller.contains("call fn"), !release, "{caller}");
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn straight_line_scalar_locals_inline_only_in_release() {
    let fixture = Fixture::new(include_str!("../benchmarks/systems/c_release/straight.hue"));
    fixture.write(
        "straight.c",
        include_str!("../benchmarks/systems/c_release/straight.c"),
    );
    for release in [false, true] {
        let mut args = vec!["ir", "main.hue", "--cranelift", "--clean"];
        if release {
            args.push("--release");
        }
        let (output, data) = fixture.cli(Path::new(env!("CARGO_BIN_EXE_hue")), &args);
        assert!(output.status.success(), "{data:#}");
        let ir = data["ir"].as_str().unwrap();
        let caller = ir
            .split_once("; hue_helper (")
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap();
        assert_eq!(caller.contains("call fn"), !release, "{caller}");
    }
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn fresh_copy_construction_and_inline_calls_preserve_argument_snapshots() {
    compare_native(
        &Fixture::new(include_str!("pass/fresh_native_construction.hue")),
        0,
    );
}

const PORTABLE_SIMD: &str = include_str!("../examples/portable_simd/main.hue");

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn portable_simd_has_distinct_types_and_native_vector_instructions() {
    let fixture = Fixture::new(PORTABLE_SIMD);
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let object = native::emit_cranelift(&checked, true, true).unwrap();
    let dump = object.code.ir.unwrap();
    assert!(
        dump.contains("load.f32x4") && dump.contains("splat.f32x4"),
        "{dump}"
    );
    assert!(
        dump.contains("load.f64x2") && dump.contains("splat.f64x2"),
        "{dump}"
    );
    for op in ["fmul", "fadd", "fsub", "fdiv"] {
        assert!(dump.contains(op), "{dump}");
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_float_operations_and_side_effects_match_both_backends() {
    compare_native(&Fixture::new(PORTABLE_SIMD), 0);
}

#[test]
fn portable_simd_rejects_bad_shapes_abi_and_uninitialized_inputs() {
    for (source, code) in [
        ("fn wrong(a: Simd<f32; 0>) {}", "HUE-T015"),
        ("fn wrong(a: Simd<i32; 65>) {}", "HUE-T015"),
        ("fn wrong(a: Simd<i32; 4>) { a + a; }", "HUE-T006"),
        (
            "fn wrong(a: Simd<f32; 4>) { Simd::wrapping_add(a, a); }",
            "HUE-T015",
        ),
        (
            "fn wrong(a: Simd<f32; 4>, b: Simd<f64; 2>) { a + b; }",
            "HUE-T004",
        ),
        (
            "ffi export fn wrong(a: Simd<f32; 4>) -> i32 { 0 }",
            "HUE-F002",
        ),
        (
            "fn wrong() { let mut arr: [f32; 4]; Simd::from_array(arr); }",
            "HUE-M002",
        ),
        (
            "fn wrong() { let mut v: Simd<f32; 4>; Simd::to_array(v); }",
            "HUE-M002",
        ),
        (
            "fn wrong(a: &[f32]) -> Simd<f32; 4> req: [a.len() == 3] { Simd::from_array([a[0], a[1], a[2], a[3]]) }",
            "HUE-M001",
        ),
    ] {
        let fixture = Fixture::new(&format!("use std::simd::Simd;\n{source}"));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code.starts_with(code)),
            "{source}: {:#?}",
            checked.diagnostics
        );
    }
}

fn integer_simd_fixture(widths: &[usize], counts: &[usize]) -> String {
    use std::fmt::Write;
    let mut source = String::from("use std::simd::Simd; use std::simd::Mask;\n");
    let mut calls = String::from("fn main() -> i32 {\n");
    for (index, (bits, signed, n)) in (8..=64)
        .filter(|b| matches!(b, 8 | 16 | 32 | 64))
        .flat_map(|b| [(b, false), (b, true)])
        .flat_map(|(bits, signed)| {
            widths
                .iter()
                .map(move |&width| (bits, signed, width / bits))
                .chain(counts.iter().map(move |&count| (bits, signed, count)))
        })
        .enumerate()
    {
        let ty = format!("{}{bits}", if signed { "i" } else { "u" });
        let mask = (1u128 << bits) - 1;
        let top = 1u128 << (bits - 1);
        let a: Vec<u128> = (0..n)
            .map(|i| {
                ([mask, top, 1, 0, top - 1, 37, 0xA5, mask - 1][i % 8]
                    ^ if i >= 8 { i as u128 * 29 } else { 0 })
                    & mask
            })
            .collect();
        let b: Vec<u128> = (0..n)
            .map(|i| {
                ([2, mask, top, 1, top + 1, 193, mask - 2, 0x5A][i % 8]
                    ^ if i >= 8 { i as u128 * 17 } else { 0 })
                    & mask
            })
            .collect();
        let literal = |x: u128| {
            if signed && x >= top {
                (x as i128 - (1i128 << bits)).to_string()
            } else {
                x.to_string()
            }
        };
        let array = |lanes: &[u128]| {
            lanes
                .iter()
                .map(|&v| literal(v))
                .collect::<Vec<_>>()
                .join(", ")
        };
        writeln!(
            source,
            "fn check_{ty}_{n}(a: [{ty}; {n}], b: [{ty}; {n}]) -> i32 {{"
        )
        .unwrap();
        writeln!(source, "    let va: Simd<{ty}; {n}> = Simd::from_array(a);").unwrap();
        writeln!(source, "    let vb: Simd<{ty}; {n}> = Simd::from_array(b);").unwrap();
        for (operation, name) in [
            "wrapping_add",
            "wrapping_sub",
            "wrapping_mul",
            "bit_and",
            "bit_or",
            "bit_xor",
        ]
        .into_iter()
        .enumerate()
        {
            writeln!(
                source,
                "    let r{operation} = Simd::to_array(Simd::{name}(va, vb));"
            )
            .unwrap();
            for lane in 0..n {
                let (x, y) = (a[lane], b[lane]);
                let value = match operation {
                    0 => x.wrapping_add(y),
                    1 => x.wrapping_sub(y),
                    2 => x.wrapping_mul(y),
                    3 => x & y,
                    4 => x | y,
                    _ => x ^ y,
                } & mask;
                writeln!(
                    source,
                    "    if r{operation}[{lane}] != {} {{ return {}; }}",
                    literal(value),
                    operation + 1
                )
                .unwrap();
            }
        }
        writeln!(
            source,
            "    let splat: Simd<{ty}; {n}> = Simd::splat({});",
            literal(mask)
        )
        .unwrap();
        writeln!(source, "    let r = Simd::to_array(splat);").unwrap();
        writeln!(
            source,
            "    if r[0] != {} || r[{}] != {} {{ return 7; }}",
            literal(mask),
            n - 1,
            literal(mask)
        )
        .unwrap();
        writeln!(source, "    let one: Simd<{ty}; {n}> = Simd::splat(1);").unwrap();
        writeln!(source, "    let zero: Simd<{ty}; {n}> = Simd::splat(0);").unwrap();
        for name in ["eq", "ne", "lt", "le", "gt", "ge"] {
            writeln!(source, "    let mask_{name} = Simd::{name}(va, vb);").unwrap();
            writeln!(
                source,
                "    let chosen_{name} = Simd::to_array(Mask::select(mask_{name}, one, zero));"
            )
            .unwrap();
            let signed_value = |x: u128| {
                if signed && x >= top {
                    x as i128 - (1i128 << bits)
                } else {
                    x as i128
                }
            };
            let truth: Vec<_> = a
                .iter()
                .zip(&b)
                .map(|(&x, &y)| {
                    let (x, y) = (signed_value(x), signed_value(y));
                    match name {
                        "eq" => x == y,
                        "ne" => x != y,
                        "lt" => x < y,
                        "le" => x <= y,
                        "gt" => x > y,
                        _ => x >= y,
                    }
                })
                .collect();
            for (i, yes) in truth.iter().enumerate() {
                writeln!(
                    source,
                    "    if chosen_{name}[{i}] != {} {{ return 8; }}",
                    u8::from(*yes)
                )
                .unwrap();
            }
            writeln!(source, "    if Mask::any(mask_{name}) != {} || Mask::all(mask_{name}) != {} {{ return 9; }}",truth.iter().any(|v|*v),truth.iter().all(|v|*v)).unwrap();
        }
        writeln!(source, "    0\n}}").unwrap();
        writeln!(
            calls,
            "    if check_{ty}_{n}([{}], [{}]) != 0 {{ return {}; }}",
            array(&a),
            array(&b),
            index + 1
        )
        .unwrap();
    }
    calls.push_str("    0\n}\n");
    source.push_str(&calls);
    source
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_wrapping_and_bitwise_match_scalar_oracle_on_all_integer_lanes() {
    compare_native(&Fixture::new(&integer_simd_fixture(&[128], &[])), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_mask_logic_select_and_nan_match_both_backends() {
    compare_native(
        &Fixture::new(include_str!("../examples/portable_simd_masks/main.hue")),
        0,
    );
}

#[test]
fn portable_simd_masks_are_nominal_and_require_initialization() {
    for (source, code) in [
        (
            "fn bad(m: Mask<f32; 4>, a: Simd<i32; 4>) { Mask::select(m,a,a); }",
            "HUE-T004",
        ),
        (
            "fn bad(m: Mask<f32; 4>, n: Mask<u32; 4>) { Mask::bit_and(m,n); }",
            "HUE-T004",
        ),
        (
            "fn bad() { let mut m: Mask<f32; 4>; Mask::any(m); }",
            "HUE-M002",
        ),
        (
            "ffi export fn bad(m: Mask<f32; 4>) -> i32 { 0 }",
            "HUE-F002",
        ),
    ] {
        let fixture = Fixture::new(&format!(
            "use std::simd::Simd; use std::simd::Mask;\n{source}"
        ));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == code),
            "{source}: {:#?}",
            checked.diagnostics
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_wide_float_vectors_preserve_by_value_operand_snapshots() {
    compare_native(
        &Fixture::new(include_str!("../examples/portable_simd_wide/main.hue")),
        0,
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_wide_integer_chunks_match_scalar_oracle_at_each_lane() {
    compare_native(&Fixture::new(&integer_simd_fixture(&[256, 512], &[])), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_arbitrary_counts_handle_scalar_tails_and_mask_reductions() {
    compare_native(
        &Fixture::new(include_str!("../examples/portable_simd_counts/main.hue")),
        0,
    );
    compare_native(&Fixture::new(&integer_simd_fixture(&[], &[3, 17])), 0);
}

#[test]
fn portable_simd_all_numeric_lane_counts_have_consistent_layout() {
    use std::fmt::Write;
    let mut source = String::from("use std::simd::Simd; use std::simd::Mask;\nfn main() {\n");
    for (name, bytes) in [
        ("u8", 1usize),
        ("i8", 1),
        ("u16", 2),
        ("i16", 2),
        ("u32", 4),
        ("i32", 4),
        ("f32", 4),
        ("u64", 8),
        ("i64", 8),
        ("f64", 8),
    ] {
        for n in 1..=64 {
            let payload = n * bytes;
            let align = payload.next_power_of_two().min(16);
            let size = payload.div_ceil(align) * align;
            writeln!(source, "    #[assert(size_of::<Simd<{name}; {n}>>() == {size})]; #[assert(align_of::<Mask<{name}; {n}>>() == {align})];").unwrap();
        }
    }
    source.push_str("}\n");
    let fixture = Fixture::new(&source);
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_verified_slice_transfer_matches_both_backends() {
    compare_native(
        &Fixture::new(include_str!("../examples/portable_simd_memory/main.hue")),
        0,
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn portable_simd_full_range_proof_erases_runtime_bounds_checks() {
    let fixture = Fixture::new(include_str!("../examples/portable_simd_memory/main.hue"));
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let object = native::emit_cranelift(&checked, true, true).unwrap();
    let dump = object.code.ir.unwrap();
    for (name, instruction) in [
        ("load17", "load.i8x16"),
        ("store17", "load.i8x16"),
        ("load4", "load.f32x4"),
        ("store4", "store.f32x4"),
    ] {
        let section = dump
            .split("\n; ")
            .find(|part| part.starts_with(name))
            .unwrap();
        assert!(section.contains(instruction), "{section}");
        assert!(
            !section.contains("trap") && !section.contains("brif"),
            "{section}"
        );
        if name == "load17" {
            assert!(
                section.contains("load.i8") && section.contains("+16"),
                "{section}"
            );
            assert!(
                !section.contains("load.i8x16") || section.matches("load.i8x16").count() == 1,
                "{section}"
            );
        }
    }
}

#[test]
fn portable_simd_slice_transfer_rejects_short_unproved_immutable_and_stale_values() {
    for (source, code) in [
        (
            "fn bad(src: &[u8]) -> Simd<u8; 17> { Simd::from_slice(src) }",
            "HUE-M001",
        ),
        (
            "fn bad(dst: &mut [u8], value: Simd<u8; 17>) req: [dst.len() == 16] { Simd::copy_to_slice(value,dst); }",
            "HUE-M001",
        ),
        (
            "fn bad(dst: &[u8], value: Simd<u8; 17>) req: [dst.len() >= 17] { Simd::copy_to_slice(value,dst); }",
            "HUE-T004",
        ),
        (
            "fn bad() { let mut dst: [u8; 4] = [1,2,3,4]; let value: Simd<u8; 3> = Simd::splat(9); Simd::copy_to_slice(value,dst[0..3]); #[assert(dst[0] == 1)]; }",
            "HUE-M009",
        ),
        (
            "fn bad() { let src: [u8; 16] = [0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15]; let v: Simd<u8; 17> = Simd::from_slice(&src); }",
            "HUE-M001",
        ),
    ] {
        let fixture = Fixture::new(&format!("use std::simd::Simd;\n{source}"));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == code),
            "{source}: {:#?}",
            checked.diagnostics
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_guarded_memory_matches_both_backends() {
    compare_native(
        &Fixture::new(include_str!(
            "../examples/portable_simd_checked_memory/main.hue"
        )),
        0,
    );
}

#[test]
fn portable_simd_guarded_store_does_not_prove_stale_values() {
    let fixture = Fixture::new(
        r#"
use std::simd::Simd;
fn bad() {
    let mut dst: [i32; 3] = [1,2,3];
    let v: Simd<i32; 4> = Simd::splat(9);
    let mask = Simd::eq(v,v);
    Simd::store_select(v,&mut dst,mask);
    #[assert(dst[0] == 1)];
}
"#,
    );
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(
        checked.diagnostics.iter().any(|d| d.code == "HUE-M009"),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
fn portable_simd_guarded_memory_rejects_later_backing_mutation() {
    let fixture = Fixture::new(
        r#"
use std::simd::Simd;
fn fallback(src: &mut [i32]) -> Simd<i32; 4>
    req: [src.len() >= 1]
{
    src[0] = 9;
    Simd::splat(1)
}
fn bad() {
    let mut src: [i32; 2] = [1,2];
    let result: Simd<i32; 4> = Simd::load_or(&src, fallback(&mut src));
}
"#,
    );
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(
        checked.diagnostics.iter().any(|d| d.code == "HUE-M003"),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_indexed_memory_matches_both_backends() {
    compare_native(
        &Fixture::new(include_str!(
            "../examples/portable_simd_indexed_memory/main.hue"
        )),
        0,
    );
}

#[test]
fn portable_simd_proven_gather_rejects_unproven_and_bad_indices() {
    for fragment in [
        "fn bad(src: &[i32], index: Simd<usize; 5>) -> Simd<i32; 5> { Simd::gather_proven(src,index) }",
        "fn bad(src: &[i32]) -> Simd<i32; 5> req: [src.len() == 5] { let index: Simd<usize; 5> = Simd::from_array([0,4,5,2,3]); Simd::gather_proven(src,index) }",
        "fn bad(dst: &mut [i32], index: Simd<usize; 5>, value: Simd<i32; 5>) { Simd::scatter_proven(value,dst,index); }",
    ] {
        let fixture = Fixture::new(&format!("use std::simd::Simd;\n{fragment}"));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == "HUE-M001"),
            "{fragment}: {:#?}",
            checked.diagnostics
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn portable_simd_proven_gather_erases_runtime_lane_guards() {
    let fixture = Fixture::new(include_str!(
        "../examples/portable_simd_indexed_memory/main.hue"
    ));
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let object = native::emit_cranelift(&checked, true, true).unwrap();
    let dump = object.code.ir.unwrap();
    let section = dump
        .split("\n; ")
        .find(|part| part.starts_with("proved ("))
        .unwrap();
    assert!(
        !section.contains("brif") && !section.contains("trap"),
        "{section}"
    );
}

#[test]
fn portable_simd_scatter_effects_respect_declared_write_limits() {
    let valid = Fixture::new(
        r#"
use std::simd::Simd;
fn good(dst: &mut [i32])
    req: [dst.len() >= 3]
    ens: [WritesOnly(dst, 1)]
{
    let value: Simd<i32; 3> = Simd::splat(9);
    let index: Simd<usize; 3> = Simd::from_array([1,2,0]);
    let ones: Simd<i32; 3> = Simd::splat(1);
    let selected: Simd<i32; 3> = Simd::from_array([1,0,0]);
    Simd::scatter_select(value,dst,Simd::eq(selected,ones),index);
}
"#,
    );
    let check = Session::default().check(&valid.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let invalid = Fixture::new(
        r#"
use std::simd::Simd;
fn bad(dst: &mut [i32], idx: Simd<usize; 3>)
    req: [dst.len() >= 3]
    ens: [WritesOnly(dst, 1)]
{
    let value: Simd<i32; 3> = Simd::splat(9);
    Simd::scatter(value,dst,idx);
}
"#,
    );
    let check = Session::default().check(&invalid.0, Settings::default());
    assert!(
        check.diagnostics.iter().any(|d| d.code == "HUE-M009"),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_mask_conversions_match_both_backends() {
    compare_native(
        &Fixture::new(include_str!(
            "../examples/portable_simd_mask_conversions/main.hue"
        )),
        0,
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_mask_bitmask_oracle_every_lane_type() {
    let mut source = String::from("use std::simd::Mask;\nfn main() -> i32 {\n");
    let mut case = 0;
    for ty in [
        "u8", "i8", "u16", "i16", "u32", "i32", "u64", "i64", "f32", "f64",
    ] {
        for n in [1, 3, 4, 16, 17, 64] {
            case += 1;
            let bits: u64 = (0..n)
                .filter(|i| (i + case) % 3 != 1)
                .fold(0, |v, i| v | (1u64 << i));
            let bools = (0..n)
                .map(|i| {
                    if (bits >> i) & 1 == 1 {
                        "true"
                    } else {
                        "false"
                    }
                })
                .collect::<Vec<_>>()
                .join(",");
            source.push_str(&format!("let m{case}: Mask<{ty}; {n}> = Mask::from_array([{bools}]);\nlet b{case}: Mask<{ty}; {n}> = Mask::from_bitmask({bits});\nif Mask::to_bitmask(m{case}) != {bits} || Mask::to_bitmask(b{case}) != {bits} {{ return 1; }}\nlet v{case} = Mask::to_array(b{case});\n"));
            // Checking each lane independently detects reversed bit ordering and
            // canonical-mask width mistakes, not just a coincidental roundtrip.
            for i in 0..n {
                let expected = (bits >> i) & 1 == 1;
                source.push_str(&format!("if v{case}[{i}] != {expected} {{ return 2; }}\n"));
            }
        }
    }
    source.push_str("0\n}\n");
    compare_native(&Fixture::new(&source), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_lane_access_matches_both_backends() {
    compare_native(
        &Fixture::new(include_str!(
            "../examples/portable_simd_lane_access/main.hue"
        )),
        0,
    );
}

#[test]
fn portable_simd_lane_access_rejects_unproved_and_stale_lanes() {
    for (fragment, code) in [
        (
            "fn bad(v: Simd<u8; 3>, i: usize) -> u8 { Simd::extract(v,i) }",
            "HUE-M001",
        ),
        (
            "fn bad(v: Simd<u8; 3>) -> u8 { Simd::extract(v,3) }",
            "HUE-M001",
        ),
        ("fn bad(v: &Simd<u8; 3>) { Simd::set(v,0,7); }", "HUE-T015"),
        (
            "fn bad() { let mut v: Simd<u8; 3> = Simd::splat(0); Simd::set(&mut v,1,7); #[assert(Simd::extract(v,1)==0)]; }",
            "HUE-M009",
        ),
    ] {
        let fixture = Fixture::new(&format!("use std::simd::Simd;\n{fragment}"));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == code),
            "{fragment}: {:#?}",
            checked.diagnostics
        );
    }
}

#[test]
fn portable_simd_lane_requirements_can_prove_dynamic_gather_indices() {
    let valid = Fixture::new(
        r#"
use std::simd::Simd;
fn gather(src: &[i32], idx: Simd<usize; 2>) -> Simd<i32; 2>
    req: [Simd::extract(idx,0) < src.len(), Simd::extract(idx,1) < src.len()]
{
    Simd::gather_proven(src,idx)
}
fn main() {
    let src = [1,2,3];
    let idx: Simd<usize; 2> = Simd::from_array([2,1]);
    let res = gather(&src,idx);
}
"#,
    );
    let checked = Session::default().check(&valid.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn portable_simd_lane_contracts_reject_invalid_caller() {
    let fixture = Fixture::new(
        r#"
use std::simd::Simd;
fn gather(src: &[i32], idx: Simd<usize; 2>) -> Simd<i32; 2>
    req: [Simd::extract(idx,0) < src.len(), Simd::extract(idx,1) < src.len()]
{
    Simd::gather_proven(src,idx)
}
fn main() {
    let src = [1,2,3];
    let idx: Simd<usize; 2> = Simd::from_array([2,99]);
    let res = gather(&src,idx);
}
"#,
    );
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(
        checked.diagnostics.iter().any(|d| d.code == "HUE-M009"),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn portable_simd_proven_lane_access_has_no_guard() {
    let fixture = Fixture::new(include_str!(
        "../examples/portable_simd_lane_access/main.hue"
    ));
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let artifact = native::emit_cranelift(&checked, true, true).unwrap();
    let ir = artifact.code.ir.unwrap();
    for name in [
        "extract (",
        "replace (",
        "set (",
        "test_mask (",
        "gather_dynamic (",
    ] {
        let section = ir
            .split("\n; ")
            .find(|part| part.starts_with(name))
            .unwrap();
        assert!(
            !section.contains("brif") && !section.contains("trap"),
            "{section}"
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_permutation_matches_both_backends() {
    compare_native(
        &Fixture::new(include_str!("../examples/portable_simd_permute/main.hue")),
        0,
    );
}

#[test]
fn portable_simd_permutation_rejects_unproved_indices() {
    for fragment in [
        "fn bad(v: Simd<u8; 3>, i: Simd<usize; 2>) -> Simd<u8; 2> { Simd::swizzle(v,i) }",
        "fn bad(a: Simd<u8; 3>,b:Simd<u8;3>) -> Simd<u8;2> { let i:Simd<usize;2> = Simd::from_array([0,6]); Simd::shuffle(a,b,i) }",
    ] {
        let fixture = Fixture::new(&format!("use std::simd::Simd;\n{fragment}"));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == "HUE-M001"),
            "{fragment}: {:#?}",
            checked.diagnostics
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn portable_simd_literal_permutation_lowers_to_register_shuffle() {
    let fixture = Fixture::new(include_str!("../examples/portable_simd_permute/main.hue"));
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let object = native::emit_cranelift(&checked, true, true).unwrap();
    let ir = object.code.ir.unwrap();
    for name in ["reverse4 (", "mix4 ("] {
        let section = ir
            .split("\n; ")
            .find(|part| part.starts_with(name))
            .unwrap();
        assert!(
            section.contains("extractlane") && section.contains("insertlane"),
            "{section}"
        );
        assert!(
            !section.contains("brif") && !section.contains("trap"),
            "{section}"
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_rotations_and_shifts_match_both_backends() {
    compare_native(
        &Fixture::new(include_str!("../examples/portable_simd_rotation/main.hue")),
        0,
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_rotation_independent_scalar_oracle() {
    let mut source = String::from("use std::simd::Simd;\n");
    for n in [1, 3, 4, 17, 64] {
        source.push_str(&format!("fn left{n}(v:Simd<u8;{n}>,k:usize)->Simd<u8;{n}>{{Simd::rotate_lanes_left(v,k)}}\nfn right{n}(v:Simd<u8;{n}>,k:usize)->Simd<u8;{n}>{{Simd::rotate_lanes_right(v,k)}}\nfn shift{n}(v:Simd<u8;{n}>,k:usize)->Simd<u8;{n}>{{Simd::shift_lanes_left(v,k,255)}}\n"));
    }
    source.push_str("fn main()->i32{\n");
    let mut case = 0;
    for n in [1usize, 3, 4, 17, 64] {
        let values = (0..n).map(|i| i.to_string()).collect::<Vec<_>>().join(",");
        source.push_str(
            &format!("let v{n}:Simd<u8;{n}>=Simd::from_array([{values}]);\n").replace(">=", "> ="),
        );
        for k in [
            0u64,
            1,
            n.saturating_sub(1) as u64,
            n as u64,
            n as u64 + 1,
            u64::MAX,
        ] {
            case += 1;
            let rot = (k % n as u64) as usize;
            source.push_str(&format!("let a{case}=Simd::to_array(left{n}(v{n},{k}));\nlet b{case}=Simd::to_array(right{n}(v{n},{k}));\nlet c{case}=Simd::to_array(shift{n}(v{n},{k}));\n"));
            for i in 0..n {
                let a = (i + rot) % n;
                let b = (i + n - rot) % n;
                let c = if k < (n - i) as u64 {
                    i + k as usize
                } else {
                    255
                };
                source.push_str(&format!(
                    "if a{case}[{i}]!={a} || b{case}[{i}]!={b} || c{case}[{i}]!={c}{{return 1;}}\n"
                ));
            }
        }
    }
    source.push_str("0\n}\n");
    compare_native(&Fixture::new(&source), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_integer_numeric_matches_backends() {
    compare_native(
        &Fixture::new(include_str!(
            "../examples/portable_simd_integer_numeric/main.hue"
        )),
        0,
    );
}

#[test]
fn portable_simd_unknown_shift_never_becomes_zero_shift_proof() {
    let fixture = Fixture::new(
        r#"
use std::simd::Simd;
fn invalid(k: Simd<u8; 3>) {
    let v:Simd<u8; 3> = Simd::splat(1);
    let r=Simd::wrapping_shl(v,k);
    #[assert(Simd::extract(r,0)==1)];
}
"#,
    );
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(
        checked.diagnostics.iter().any(|d| d.code == "HUE-M009"),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_integer_numeric_independent_scalar_oracle() {
    let mut source = String::from("use std::simd::Simd;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    macro_rules! cases {
        ($ty:ty,$name:literal,$signed:expr) => {{
            let width=<$ty>::BITS as usize;
            for n in [3,128/width,17]{
                case+=1;
                let a=(0..n).map(|i| match i%6{0=><$ty>::MIN,1=><$ty>::MAX,2=>0,3=>1,4=>(<$ty>::MAX/2),_=>((!0 as $ty))}).collect::<Vec<_>>();
                let b=(0..n).map(|i|match i%6{0=>1,1=>1,2=><$ty>::MAX,3=><$ty>::MIN,4=><$ty>::MAX,_=>(width as $ty)}).collect::<Vec<_>>();
                let aa=a.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
                let bb=b.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
                let ty=$name;
                source.push_str(&format!("fn check{case}(a:Simd<{ty};{n}>,b:Simd<{ty};{n}>)->i32{{\n"));
                let ops=["bit_not","wrapping_neg","saturating_add","saturating_sub","min","max","wrapping_shl","wrapping_shr","rotate_bits_left","rotate_bits_right"];
                for (j,op) in ops.iter().enumerate(){
                    let args=if j<2{"a"}else{"a,b"};
                    source.push_str(&format!("let x{j}=Simd::to_array(Simd::{op}({args}));\n"));
                    for i in 0..n{
                        let (x,y)=(a[i],b[i]);
                        let k=y as u32;
                        let expected=match j{0=>!x,1=>x.wrapping_neg(),2=>x.saturating_add(y),3=>x.saturating_sub(y),4=>x.min(y),5=>x.max(y),6=>x.wrapping_shl(k),7=>x.wrapping_shr(k),8=>x.rotate_left(k),_=>x.rotate_right(k)};
                        source.push_str(&format!("if x{j}[{i}]!={expected}{{return 1;}}\n"));
                    }
                }
                source.push_str("0\n}\n");
                main.push_str(&format!("let a{case}:Simd<{ty};{n}> = Simd::from_array([{aa}]);let b{case}:Simd<{ty};{n}> = Simd::from_array([{bb}]);if check{case}(a{case},b{case})!=0{{return {case};}}\n"));
            }
        }};
    }
    cases!(u8, "u8", false);
    cases!(i8, "i8", true);
    cases!(u16, "u16", false);
    cases!(i16, "i16", true);
    cases!(u32, "u32", false);
    cases!(i32, "i32", true);
    cases!(u64, "u64", false);
    cases!(i64, "i64", true);
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_bit_counts_and_reductions_match_backends() {
    compare_native(
        &Fixture::new(include_str!(
            "../examples/portable_simd_bit_reduce/main.hue"
        )),
        0,
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_bit_reduce_rust_scalar_oracle() {
    let mut source = String::from("use std::simd::Simd;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    macro_rules! cases {
        ($ty:ty,$name:literal) => {{
            let width=<$ty>::BITS as usize;
            for n in [1,3,128/width,17]{
                case+=1;
                let a=(0..n).map(|i| match i%7{0=><$ty>::MIN,1=><$ty>::MAX,2=>0,3=>1,4=>(<$ty>::MAX/2),5=>!0 as $ty,_=>0xA5u64 as $ty}).collect::<Vec<_>>();
                let aa=a.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
                let ty=$name;
                source.push_str(&format!("fn check{case}(a:Simd<{ty};{n}>)->i32{{\n"));
                let ops=["count_ones","count_zeros","leading_zeros","trailing_zeros","leading_ones","trailing_ones","reverse_bits","swap_bytes"];
                for (j,op) in ops.iter().enumerate(){
                    source.push_str(&format!("let x{j}=Simd::to_array(Simd::{op}(a));\n"));
                    for i in 0..n{
                        let x=a[i];
                        let expected=match j{0=>x.count_ones().to_string(),1=>x.count_zeros().to_string(),2=>x.leading_zeros().to_string(),3=>x.trailing_zeros().to_string(),4=>x.leading_ones().to_string(),5=>x.trailing_ones().to_string(),6=>x.reverse_bits().to_string(),_=>x.swap_bytes().to_string()};
                        source.push_str(&format!("if x{j}[{i}]!={expected}{{return 1;}}\n"));
                    }
                }
                let expected=[
                    a.iter().copied().fold(0 as $ty,|x,y|x.wrapping_add(y)),
                    a.iter().copied().fold(1 as $ty,|x,y|x.wrapping_mul(y)),
                    *a.iter().min().unwrap(),*a.iter().max().unwrap(),
                    a.iter().copied().reduce(|x,y|x&y).unwrap(),
                    a.iter().copied().reduce(|x,y|x|y).unwrap(),
                    a.iter().copied().reduce(|x,y|x^y).unwrap(),
                ];
                for (op,expected) in ["reduce_sum","reduce_product","reduce_min","reduce_max","reduce_and","reduce_or","reduce_xor"].iter().zip(expected){
                    source.push_str(&format!("if Simd::{op}(a)!={expected}{{return 2;}}\n"));
                }
                source.push_str("0\n}\n");
                main.push_str(&format!("let a{case}:Simd<{ty};{n}> = Simd::from_array([{aa}]);if check{case}(a{case})!=0{{return {case};}}\n"));
            }
        }};
    }
    cases!(u8, "u8");
    cases!(i8, "i8");
    cases!(u16, "u16");
    cases!(i16, "i16");
    cases!(u32, "u32");
    cases!(i32, "i32");
    cases!(u64, "u64");
    cases!(i64, "i64");
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_proven_and_checked_arithmetic_matches_backends() {
    compare_native(
        &Fixture::new(include_str!(
            "../examples/portable_simd_proven_arithmetic/main.hue"
        )),
        0,
    );
}

#[test]
fn portable_simd_proven_arithmetic_rejects_unproved_overflow_zero_and_clamp() {
    for fragment in [
        "fn bad(a:Simd<i8;3>,b:Simd<i8;3>)->Simd<i8;3>{Simd::add(a,b)}",
        "fn bad()->Simd<u8;2>{let a:Simd<u8;2> = Simd::splat(255);let b:Simd<u8;2> = Simd::splat(1);Simd::add(a,b)}",
        "fn bad(a:Simd<i32;3>,b:Simd<i32;3>)->Simd<i32;3>{Simd::div(a,b)}",
        "fn bad()->Simd<i8;2>{let a:Simd<i8;2> = Simd::splat(-128);let b:Simd<i8;2> = Simd::splat(-1);Simd::rem(a,b)}",
        "fn bad(a:Simd<i8;2>)->Simd<i8;2>{let lo:Simd<i8;2> = Simd::splat(2);let hi:Simd<i8;2> = Simd::splat(1);Simd::clamp(a,lo,hi)}",
    ] {
        let fixture = Fixture::new(&format!("use std::simd::Simd;\n{fragment}"));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == "HUE-M007"),
            "{fragment}: {:#?}",
            checked.diagnostics
        );
    }
}
#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn portable_simd_proved_arithmetic_emits_no_explicit_runtime_guards() {
    let fixture = Fixture::new(include_str!(
        "../examples/portable_simd_proven_arithmetic/main.hue"
    ));
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let artifact = native::emit_cranelift(&checked, true, true).unwrap();
    let ir = artifact.code.ir.unwrap();
    for name in ["div_good (", "add_good ("] {
        let section = ir
            .split("\n; ")
            .find(|part| part.starts_with(name))
            .unwrap();
        assert!(
            !section.contains("brif") && !section.contains("trap"),
            "{section}"
        );
    }
}
#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_checked_arithmetic_independent_scalar_oracle() {
    let mut source = String::from("use std::simd::Simd;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    macro_rules! cases {($ty:ty,$name:literal)=>{{
        for n in [3usize,17]{
            case+=1;
            let a=(0..n).map(|i|match i%8{0=><$ty>::MIN,1=><$ty>::MAX,2=>0,3=>1,4=><$ty>::MAX/2,5=>!0 as $ty,6=>2,_=>3}).collect::<Vec<_>>();
            let b=(0..n).map(|i|match i%8{0=>!0 as $ty,1=>2,2=>0,3=>0,4=><$ty>::MAX,5=>!0 as $ty,6=><$ty>::MIN,_=>2}).collect::<Vec<_>>();
            let aa=a.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
            let bb=b.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
            let ty=$name;
            source.push_str(&format!("fn check{case}(a:Simd<{ty};{n}>,b:Simd<{ty};{n}>)->i32{{let f:Simd<{ty};{n}>=Simd::splat(17);\n").replace(">=","> ="));
            for (j,op) in ["add_or","sub_or","mul_or","div_or","rem_or"].iter().enumerate(){
                source.push_str(&format!("let o{j}=Simd::to_array(Simd::{op}(a,b,f));\n"));
                for i in 0..n{
                    let (a,b)=(a[i],b[i]);
                    let v=match j{0=>a.checked_add(b),1=>a.checked_sub(b),2=>a.checked_mul(b),3=>a.checked_div(b),_=>a.checked_rem(b)}.unwrap_or(17);
                    source.push_str(&format!("if o{j}[{i}]!={v}{{return 1;}}\n"));
                }
            }
            source.push_str("0\n}\n");main.push_str(&format!("let a{case}:Simd<{ty};{n}> = Simd::from_array([{aa}]);let b{case}:Simd<{ty};{n}> = Simd::from_array([{bb}]);if check{case}(a{case},b{case})!=0{{return {case};}}\n"));
        }
    }};}
    cases!(u8, "u8");
    cases!(i8, "i8");
    cases!(u16, "u16");
    cases!(i16, "i16");
    cases!(u32, "u32");
    cases!(i32, "i32");
    cases!(u64, "u64");
    cases!(i64, "i64");
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_casts_match_backends() {
    compare_native(
        &Fixture::new(include_str!("../examples/portable_simd_casts/main.hue")),
        0,
    );
}
#[test]
fn portable_simd_proven_cast_rejects_unknown_or_bad_range() {
    for (fragment, code) in [
        (
            "fn bad(a:Simd<u64;2>)->Simd<u8;2>{Simd::cast_proven(a)}",
            "HUE-M007",
        ),
        (
            "fn bad()->Simd<i8;2>{let a:Simd<u16;2> = Simd::splat(256);Simd::cast_proven(a)}",
            "HUE-M007",
        ),
        (
            "fn bad(a:Simd<u32;3>)->Simd<u16;2>{Simd::cast(a)}",
            "HUE-T015",
        ),
    ] {
        let fixture = Fixture::new(&format!("use std::simd::Simd;\n{fragment}"));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == code),
            "{fragment}: {:#?}",
            checked.diagnostics
        );
    }
}
#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_cast_independent_rust_scalar_oracle() {
    let mut source = String::from("use std::simd::Simd;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    macro_rules! integer_src {($src:ty,$name:literal)=>{{
        let values=[<$src>::MIN,<$src>::MAX,0,1,!0 as $src];
        let source_text=values.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
        macro_rules! target_int {($dst:ty,$dstname:literal)=>{{
            case+=1;let s=$name;let t=$dstname;
            source.push_str(&format!("fn c{case}(v:Simd<{s};5>)->Simd<{t};5>{{Simd::cast(v)}}\n"));
            main.push_str(&format!("let v{case}:Simd<{s};5> = Simd::from_array([{source_text}]);let out{case}=Simd::to_array(c{case}(v{case}));\n"));
            for (i,v) in values.iter().enumerate(){let expected=*v as $dst;main.push_str(&format!("if out{case}[{i}]!={expected}{{return {case};}}\n"));}
        }};}
        target_int!(u8,"u8");target_int!(i8,"i8");target_int!(u16,"u16");target_int!(i16,"i16");target_int!(u32,"u32");target_int!(i32,"i32");target_int!(u64,"u64");target_int!(i64,"i64");
        macro_rules! target_float {($dst:ty,$dstname:literal)=>{{
            case+=1;let s=$name;let t=$dstname;
            source.push_str(&format!("fn c{case}(v:Simd<{s};5>)->Simd<{t};5>{{Simd::cast(v)}}\n"));
            main.push_str(&format!("let v{case}:Simd<{s};5> = Simd::from_array([{source_text}]);let out{case}=Simd::to_array(Simd::to_bits(c{case}(v{case})));\n"));
            for (i,v) in values.iter().enumerate(){let expected=(*v as $dst).to_bits();main.push_str(&format!("if out{case}[{i}]!={expected}{{return {case};}}\n"));}
        }};}
        target_float!(f32,"f32");target_float!(f64,"f64");
    }};}
    integer_src!(u8, "u8");
    integer_src!(i8, "i8");
    integer_src!(u16, "u16");
    integer_src!(i16, "i16");
    integer_src!(u32, "u32");
    integer_src!(i32, "i32");
    integer_src!(u64, "u64");
    integer_src!(i64, "i64");
    macro_rules! float_src {($src:ty,$name:literal,$bits:literal)=>{{
        let values=[<$src>::NAN,<$src>::INFINITY,<$src>::NEG_INFINITY,-0.0,1.9,-1.9,127.99,-128.9,2.0f64.powi(63) as $src,2.0f64.powi(64) as $src,<$src>::MAX];
        let source_text=values.iter().map(|v|v.to_bits().to_string()).collect::<Vec<_>>().join(",");
        macro_rules! target_int {($dst:ty,$dstname:literal)=>{{
            case+=1;let s=$name;let t=$dstname;let b=$bits;
            source.push_str(&format!("fn c{case}(v:Simd<{s};11>)->Simd<{t};11>{{Simd::cast(v)}}\n"));
            main.push_str(&format!("let bits{case}:Simd<{b};11> = Simd::from_array([{source_text}]);let v{case}=Simd::from_bits(bits{case});let out{case}=Simd::to_array(c{case}(v{case}));\n"));
            for (i,v) in values.iter().enumerate(){let expected=*v as $dst;main.push_str(&format!("if out{case}[{i}]!={expected}{{return {case};}}\n"));}
        }};}
        target_int!(u8,"u8");target_int!(i8,"i8");target_int!(u16,"u16");target_int!(i16,"i16");target_int!(u32,"u32");target_int!(i32,"i32");target_int!(u64,"u64");target_int!(i64,"i64");
    }};}
    float_src!(f32, "f32", "u32");
    float_src!(f64, "f64", "u64");
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_float_core_matches_backends() {
    compare_native(
        &Fixture::new(include_str!(
            "../examples/portable_simd_float_core/main.hue"
        )),
        0,
    );
}
#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_float_core_independent_rust_oracle() {
    let mut source = String::from("use std::simd::Simd;use std::simd::Mask;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    macro_rules! floats {($ty:ty,$bits:ty,$name:literal,$bitname:literal)=>{{
        let width=<$bits>::BITS as usize;
        for n in [1,128/width,5,17]{
            case+=1;let t=$name;let b=$bitname;
            let vals=[0.0 as $ty,-0.0 as $ty,1.0 as $ty,-3.5 as $ty,<$ty>::INFINITY,<$ty>::NEG_INFINITY,<$ty>::NAN,-<$ty>::NAN,<$ty>::from_bits(1),-<$ty>::from_bits(1),<$ty>::MIN_POSITIVE,<$ty>::MAX];
            let a=(0..n).map(|i|vals[(i+case)%vals.len()]).collect::<Vec<_>>();
            let c=(0..n).map(|i|vals[(i*3+case+1)%vals.len()]).collect::<Vec<_>>();
            let aa=a.iter().map(|x|x.to_bits().to_string()).collect::<Vec<_>>().join(",");
            let bb=c.iter().map(|x|x.to_bits().to_string()).collect::<Vec<_>>().join(",");
            source.push_str(&format!("fn check{case}(a:Simd<{t};{n}>,b:Simd<{t};{n}>)->i32{{\n"));
            for (j,op) in ["abs","neg","recip","copysign","min","max"].iter().enumerate(){
                let args=if j<3{"a"}else{"a,b"};
                source.push_str(&format!("let r{j}=Simd::{op}({args});let bits{j}=Simd::to_array(Simd::to_bits(r{j}));\n"));
                for i in 0..n{
                    let x=a[i];let y=c[i];
                    let z=match j{
                        0=>x.abs(),1=>-x,2=>x.recip(),3=>x.copysign(y),
                        4|5=>if x.is_nan(){y}else if y.is_nan(){x}else if x==y{
                            <$ty>::from_bits(if j==4{x.to_bits()|y.to_bits()}else{x.to_bits()&y.to_bits()})
                        }else if (j==4&&x<y)||(j==5&&x>y){x}else{y},
                        _=>unreachable!()
                    };
                    if z.is_nan()&&j==2 {
                        source.push_str(&format!("let n{j}_{i}=Simd::extract(r{j},{i});if n{j}_{i}==n{j}_{i}{{return 1;}}\n"));
                    }else{
                        let expected=z.to_bits();source.push_str(&format!("if bits{j}[{i}]!={expected}{{return 2;}}\n"));
                    }
                }
            }
            for (j,op) in ["is_nan","is_finite","is_infinite","is_sign_positive","is_sign_negative","is_normal","is_subnormal","is_zero"].iter().enumerate(){
                let mask=a.iter().enumerate().fold(0u64,|m,(i,x)|{
                    let k=match j{0=>x.is_nan(),1=>x.is_finite(),2=>x.is_infinite(),3=>x.is_sign_positive(),4=>x.is_sign_negative(),5=>x.is_normal(),6=>x.is_subnormal(),_=>*x==0.0};
                    if k{m | 1u64<<i}else{m}
                });
                source.push_str(&format!("if Mask::to_bitmask(Simd::{op}(a))!={mask}{{return 3;}}\n"));
            }
            source.push_str("0\n}\n");
            main.push_str(&format!("let a{case}:Simd<{b};{n}> = Simd::from_array([{aa}]);let b{case}:Simd<{b};{n}> = Simd::from_array([{bb}]);if check{case}(Simd::from_bits(a{case}),Simd::from_bits(b{case}))!=0{{return {case};}}\n"));
        }
    }};}
    floats!(f32, u32, "f32", "u32");
    floats!(f64, u64, "f64", "u64");
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn portable_simd_float_core_has_packed_register_operations() {
    let fixture = Fixture::new(
        r#"
use std::simd::Simd;
fn abs4(v:Simd<f32;4>)->Simd<f32;4>{Simd::abs(v)}
fn recip4(v:Simd<f32;4>)->Simd<f32;4>{Simd::recip(v)}
fn sign4(a:Simd<f32;4>,b:Simd<f32;4>)->Simd<f32;4>{Simd::copysign(a,b)}
fn main()->i32{let v:Simd<f32;4> = Simd::splat(2.0);let a=abs4(v);let b=recip4(a);let c=sign4(a,b);if Simd::extract(c,0)==2.0{0}else{1}}
"#,
    );
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let ir = native::emit_cranelift(&checked, true, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    for (name, ins) in [
        ("abs4 (", "fabs.f32x4"),
        ("recip4 (", "fdiv"),
        ("sign4 (", "bitselect"),
    ] {
        let section = ir.split("\n; ").find(|p| p.starts_with(name)).unwrap();
        assert!(
            section.contains(ins) && section.contains("f32x4"),
            "{section}"
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_float_rounding_and_sqrt_independent_rust_oracle() {
    let mut source = String::from("use std::simd::Simd;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    macro_rules! floats {($ty:ty,$bits:ty,$name:literal,$bitname:literal)=>{{
        let width=<$bits>::BITS as usize;
        let mut vals=vec![0.0 as $ty,-0.0 as $ty,0.25 as $ty,-0.25 as $ty,0.5 as $ty,-0.5 as $ty,1.5 as $ty,-1.5 as $ty,2.5 as $ty,-2.5 as $ty,3.5 as $ty,-3.5 as $ty,4.0 as $ty,-4.0 as $ty,2.0 as $ty,<$ty>::INFINITY,<$ty>::NEG_INFINITY,<$ty>::NAN,<$ty>::from_bits(1),-<$ty>::from_bits(1),<$ty>::MAX,<$ty>::MIN_POSITIVE];
        let half=(0.5 as $ty).to_bits(); vals.push(<$ty>::from_bits(half-1));vals.push(<$ty>::from_bits(half+1));
        let limit=(2.0 as $ty).powi(<$ty>::MANTISSA_DIGITS as i32-1).to_bits(); vals.push(<$ty>::from_bits(limit-1));vals.push(<$ty>::from_bits(limit));vals.push(-<$ty>::from_bits(limit-1));
        let mut rng=0x123456789abcdef0u64;
        for _ in 0..37{rng^=rng<<13;rng^=rng>>7;rng^=rng<<17;vals.push(<$ty>::from_bits(rng as $bits));}
        for n in [1,128/width,5,17,64]{
            case+=1;let t=$name;let b=$bitname;
            let a=(0..n).map(|i|vals[(i+case)%vals.len()]).collect::<Vec<_>>();
            let aa=a.iter().map(|x|x.to_bits().to_string()).collect::<Vec<_>>().join(",");
            source.push_str(&format!("fn check{case}(a:Simd<{t};{n}>)->i32{{\n"));
            for (j,op) in ["sqrt","trunc","floor","ceil","round","round_ties_even","fract"].iter().enumerate(){
                source.push_str(&format!("let r{j}=Simd::{op}(a);let bits{j}=Simd::to_array(Simd::to_bits(r{j}));\n"));
                for i in 0..n {
                    let x=a[i];let z=match j{0=>x.sqrt(),1=>x.trunc(),2=>x.floor(),3=>x.ceil(),4=>x.round(),5=>x.round_ties_even(),6=>x.fract(),_=>unreachable!()};
                    if z.is_nan(){source.push_str(&format!("let n{j}_{i}=Simd::extract(r{j},{i});if n{j}_{i}==n{j}_{i}{{return 1;}}\n"));}
                    else{source.push_str(&format!("if bits{j}[{i}]!={}{{return 2;}}\n",z.to_bits()));}
                }
            }
            source.push_str("0\n}\n");
            main.push_str(&format!("let a{case}:Simd<{b};{n}> = Simd::from_array([{aa}]);if check{case}(Simd::from_bits(a{case}))!=0{{return {case};}}\n"));
        }
    }};}
    floats!(f32, u32, "f32", "u32");
    floats!(f64, u64, "f64", "u64");
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn portable_simd_sqrt_has_packed_register_lowering() {
    let fixture = Fixture::new(
        r#"
use std::simd::Simd;
fn roots(a:Simd<f32;4>)->Simd<f32;4>{Simd::sqrt(a)}
fn main()->i32{let a:Simd<f32;4> = Simd::splat(4.0);if Simd::extract(roots(a),0)==2.0{0}else{1}}
"#,
    );
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let ir = native::emit_cranelift(&checked, true, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    let section = ir.split("\n; ").find(|p| p.starts_with("roots (")).unwrap();
    assert!(section.contains("sqrt.f32x4"), "{section}");
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_hosted_math_matches_scalar_oracle() {
    let mut source = String::from("use std::simd::Simd;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    macro_rules! floats {($ty:ty,$bits:ty,$name:literal,$bitname:literal)=>{{
        let width=<$bits>::BITS as usize;
        for n in [1,128/width,5,17] {
            case+=1;let t=$name;let b=$bitname;
            let eps=<$ty>::EPSILON;
            let values=[1.0 as $ty+eps,0.5 as $ty,2.0 as $ty,-1.0 as $ty,0.0 as $ty,-0.0 as $ty,4.0 as $ty,-2.0 as $ty,<$ty>::NAN,<$ty>::INFINITY,<$ty>::NEG_INFINITY,0.125 as $ty,0.75 as $ty];
            let a=(0..n).map(|i|values[i%values.len()]).collect::<Vec<_>>();
            let c=(0..n).map(|i|if i==0{1.0 as $ty-eps}else{values[(i+3)%values.len()]}).collect::<Vec<_>>();
            let d=(0..n).map(|i|if i==0{-1.0 as $ty}else{values[(i+6)%values.len()]}).collect::<Vec<_>>();
            let strs=|v:&[$ty]|v.iter().map(|x|x.to_bits().to_string()).collect::<Vec<_>>().join(",");
            let aa=strs(&a);let cc=strs(&c);let dd=strs(&d);
            source.push_str(&format!("fn check{case}(a:Simd<{t};{n}>,b:Simd<{t};{n}>,c:Simd<{t};{n}>)->i32{{\n"));
            for (j,op) in ["mul_add","sin","cos","exp","exp2","ln","log","log2","log10"].iter().enumerate(){
                let args=match j{0=>"a,b,c",6=>"a,b",_=>"a"};
                source.push_str(&format!("let r{j}=Simd::{op}({args});let bits{j}=Simd::to_array(Simd::to_bits(r{j}));\n"));
                for i in 0..n{
                    let x=a[i];let y=c[i];let v=d[i];
                    let z=match j{0=>x.mul_add(y,v),1=>x.sin(),2=>x.cos(),3=>x.exp(),4=>x.exp2(),5=>x.ln(),6=>x.ln()/y.ln(),7=>x.log2(),8=>x.log10(),_=>unreachable!()};
                    if z.is_nan(){source.push_str(&format!("let n{j}_{i}=Simd::extract(r{j},{i});if n{j}_{i}==n{j}_{i}{{return 1;}}\n"));}
                    else if j==0 || !z.is_finite() || z==0.0 {
                        source.push_str(&format!("if bits{j}[{i}]!={}{{return 2;}}\n",z.to_bits()));
                    }else {
                        let raw=z.to_bits();let lo=raw.saturating_sub(4);let hi=raw.saturating_add(4);
                        source.push_str(&format!("if bits{j}[{i}]<{lo}||bits{j}[{i}]>{hi}{{return 3;}}\n"));
                    }
                }
            }
            source.push_str("0\n}\n");
            main.push_str(&format!("let a{case}:Simd<{b};{n}> = Simd::from_array([{aa}]);let b{case}:Simd<{b};{n}> = Simd::from_array([{cc}]);let c{case}:Simd<{b};{n}> = Simd::from_array([{dd}]);if check{case}(Simd::from_bits(a{case}),Simd::from_bits(b{case}),Simd::from_bits(c{case}))!=0{{return {case};}}\n"));
        }
    }};}
    floats!(f32, u32, "f32", "u32");
    floats!(f64, u64, "f64", "u64");
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}

#[test]
fn portable_simd_hosted_math_rejects_freestanding() {
    let fixture = Fixture::new(
        r#"
#[target(freestanding)]
use std::simd::Simd;
fn roots(a:Simd<f32;4>)->Simd<f32;4>{Simd::sin(a)}
fn main()->i32{0}
"#,
    );
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(
        checked.diagnostics.iter().any(|d| d.code == "HUE-T015"),
        "{:#?}",
        checked.diagnostics
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_float_signum_angles_and_clamp_or_match_oracle() {
    let mut source = String::from("use std::simd::Simd;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    macro_rules! floats{($ty:ty,$bits:ty,$t:literal,$b:literal)=>{{
        for n in [1,128/<$bits>::BITS as usize,5,17] {
            case+=1;let t=$t;let b=$b;
            let values=[0.0 as $ty,-0.0 as $ty,1.0 as $ty,-2.0 as $ty,<$ty>::NAN,<$ty>::INFINITY,<$ty>::NEG_INFINITY,<$ty>::from_bits(1),<$ty>::MAX,90.0 as $ty,-90.0 as $ty];
            let a=(0..n).map(|i|values[(i+case)%values.len()]).collect::<Vec<_>>();
            let lo=(0..n).map(|i|if i%3==0{1.0 as $ty}else{-2.0 as $ty}).collect::<Vec<_>>();
            let hi=(0..n).map(|i|if i%3==0{0.0 as $ty}else if i%3==1{<$ty>::NAN}else{2.0 as $ty}).collect::<Vec<_>>();
            let strs=|v:&[$ty]|v.iter().map(|x|x.to_bits().to_string()).collect::<Vec<_>>().join(",");
            let aa=strs(&a);let ll=strs(&lo);let hh=strs(&hi);
            source.push_str(&format!("fn check{case}(a:Simd<{t};{n}>,lo:Simd<{t};{n}>,hi:Simd<{t};{n}>)->i32{{let fallback:Simd<{t};{n}> = Simd::splat(99.0);\n"));
            for (j,op) in ["signum","to_degrees","to_radians","clamp_or","clamp"].iter().enumerate(){
                let args=match j{3=>"a,lo,hi,fallback".to_string(),4=>format!("a,Simd::splat(-2.0),Simd::splat(2.0)"),_=>"a".into()};
                // Explicit typed constants provide verifier facts; avoid contextual generic inference.
                if j==4 {source.push_str(&format!("let lower:Simd<{t};{n}> = Simd::splat(-2.0);let upper:Simd<{t};{n}> = Simd::splat(2.0);\n"));}
                let args=if j==4{"a,lower,upper".to_string()}else{args};
                source.push_str(&format!("let r{j}=Simd::{op}({args});let bits{j}=Simd::to_array(Simd::to_bits(r{j}));\n"));
                for i in 0..n{
                    let x=a[i];let z=match j{0=>x.signum(),1=>x.to_degrees(),2=>x.to_radians(),3=>if lo[i]<=hi[i]{x.clamp(lo[i],hi[i])}else{99.0},4=>x.clamp(-2.0,2.0),_=>unreachable!()};
                    if z.is_nan(){source.push_str(&format!("let n{j}_{i}=Simd::extract(r{j},{i});if n{j}_{i}==n{j}_{i}{{return 1;}}\n"));}
                    else{source.push_str(&format!("if bits{j}[{i}]!={}{{return 2;}}\n",z.to_bits()));}
                }
            }
            source.push_str("0\n}\n");
            main.push_str(&format!("let a{case}:Simd<{b};{n}> = Simd::from_array([{aa}]);let l{case}:Simd<{b};{n}> = Simd::from_array([{ll}]);let h{case}:Simd<{b};{n}> = Simd::from_array([{hh}]);if check{case}(Simd::from_bits(a{case}),Simd::from_bits(l{case}),Simd::from_bits(h{case}))!=0{{return {case};}}\n"));
        }
    }};}
    floats!(f32, u32, "f32", "u32");
    floats!(f64, u64, "f64", "u64");
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_float_to_int_proven_matches_native() {
    compare_native(
        &Fixture::new(
            r#"
use std::simd::Simd;
fn main()->i32 {
 let a:Simd<f32;5> = Simd::from_array([-128.5,127.75,-0.5,0.5,42.9]);
 let b:Simd<i8;5> = Simd::to_int_proven(a);
 let c=Simd::to_array(b); if c[0]!=-128 || c[1]!=127 || c[2]!=0 || c[3]!=0 || c[4]!=42{return 1;}
 let a:Simd<f64;3> = Simd::from_array([-0.75,255.9,17.0]);
 let b:Simd<u8;3> = Simd::to_int_proven(a);
 let c=Simd::to_array(b);if c[0]!=0 || c[1]!=255 || c[2]!=17{return 2;}
 let a:Simd<u32;2> = Simd::from_array([1065353216,3212836864]);
 let b=Simd::from_bits(a);let c:Simd<i32;2> = Simd::to_int_proven(b);
 let x=Simd::to_array(c);if x[0]!=1 || x[1]!=-1{return 3;}
 0
}
"#,
        ),
        0,
    );
}

#[test]
fn portable_simd_float_proofs_reject_unknown_nan_reversed_or_out_of_range() {
    for body in [
        "fn bad(a:Simd<f32;2>,lo:Simd<f32;2>,hi:Simd<f32;2>)->Simd<f32;2>{Simd::clamp(a,lo,hi)}",
        "fn bad(a:Simd<f32;2>)->Simd<f32;2>{let l:Simd<f32;2> = Simd::splat(2.0);let h:Simd<f32;2> = Simd::splat(1.0);Simd::clamp(a,l,h)}",
        "fn bad(a:Simd<f32;2>)->Simd<f32;2>{let l:Simd<f32;2> = Simd::splat(-1.0);let h:Simd<f32;2> = Simd::splat(-2.0);Simd::clamp(a,l,h)}",
        "fn bad(a:Simd<f32;2>)->Simd<f32;2>{let bits:Simd<u32;2> = Simd::splat(2143289344);let l=Simd::from_bits(bits);let h:Simd<f32;2> = Simd::splat(2.0);Simd::clamp(a,l,h)}",
        "fn bad(a:Simd<f32;2>)->Simd<i32;2>{Simd::to_int_proven(a)}",
        "fn bad()->Simd<i8;2>{let a:Simd<f32;2> = Simd::splat(128.0);Simd::to_int_proven(a)}",
        "fn bad()->Simd<u8;2>{let a:Simd<f32;2> = Simd::splat(-1.0);Simd::to_int_proven(a)}",
        "fn bad()->Simd<i32;2>{let bits:Simd<u32;2> = Simd::splat(2143289344);Simd::to_int_proven(Simd::from_bits(bits))}",
    ] {
        let fixture = Fixture::new(&format!(
            "use std::simd::Simd;\n{body}\nfn main()->i32{{0}}"
        ));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == "HUE-M007"),
            "{body}: {:#?}",
            checked.diagnostics
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_integer_sign_and_abs_diff_match_scalar_oracle() {
    let mut source = String::from("use std::simd::Simd;use std::simd::Mask;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    macro_rules! signed{($ty:ty,$unsigned:ty,$t:literal,$u:literal)=>{{
        for n in [1,128/<$ty>::BITS as usize,5,17] {
            case+=1; let t=$t;let u=$u;
            let inputs=[<$ty>::MIN,<$ty>::MAX,-1,0,1,-17,17];
            let a=(0..n).map(|i|inputs[i%inputs.len()]).collect::<Vec<_>>();
            let b=(0..n).map(|i|inputs[(i+1)%inputs.len()]).collect::<Vec<_>>();
            let aa=a.iter().map(|x|x.to_string()).collect::<Vec<_>>().join(",");
            let bb=b.iter().map(|x|x.to_string()).collect::<Vec<_>>().join(",");
            source.push_str(&format!("fn check{case}(a:Simd<{t};{n}>,b:Simd<{t};{n}>)->i32{{let d:Simd<{u};{n}> = Simd::abs_diff(a,b);let d=Simd::to_array(d);let s=Simd::to_array(Simd::signum(a));let absolute=Simd::to_array(Simd::abs(a));let neg=Simd::to_array(Simd::neg(a));\n"));
            for i in 0..n {
                source.push_str(&format!("if d[{i}]!={}||s[{i}]!={}||absolute[{i}]!={}||neg[{i}]!={}{{return 1;}}\n",a[i].abs_diff(b[i]),a[i].signum(),a[i].wrapping_abs(),a[i].wrapping_neg()));
            }
            let pos=a.iter().enumerate().fold(0u64,|m,(i,x)|m|((x.is_positive() as u64)<<i));
            let neg=a.iter().enumerate().fold(0u64,|m,(i,x)|m|((x.is_negative() as u64)<<i));
            source.push_str(&format!("if Mask::to_bitmask(Simd::is_positive(a))!={pos}||Mask::to_bitmask(Simd::is_negative(a))!={neg}{{return 2;}}0\n}}\n"));
            main.push_str(&format!("let a{case}:Simd<{t};{n}> = Simd::from_array([{aa}]);let b{case}:Simd<{t};{n}> = Simd::from_array([{bb}]);if check{case}(a{case},b{case})!=0{{return {case};}}\n"));
        }
    }};}
    macro_rules! unsigned{($ty:ty,$t:literal)=>{{
        for n in [1,128/<$ty>::BITS as usize,5,17] {
            case+=1;let t=$t;
            let inputs=[<$ty>::MIN,<$ty>::MAX,1,17,127];
            let a=(0..n).map(|i|inputs[i%inputs.len()]).collect::<Vec<_>>();
            let b=(0..n).map(|i|inputs[(i+1)%inputs.len()]).collect::<Vec<_>>();
            let aa=a.iter().map(|x|x.to_string()).collect::<Vec<_>>().join(",");
            let bb=b.iter().map(|x|x.to_string()).collect::<Vec<_>>().join(",");
            source.push_str(&format!("fn check{case}(a:Simd<{t};{n}>,b:Simd<{t};{n}>)->i32{{let d=Simd::to_array(Simd::abs_diff(a,b));\n"));
            for i in 0..n {source.push_str(&format!("if d[{i}]!={}{{return 1;}}\n",a[i].abs_diff(b[i])));}
            source.push_str("0\n}\n");
            main.push_str(&format!("let a{case}:Simd<{t};{n}> = Simd::from_array([{aa}]);let b{case}:Simd<{t};{n}> = Simd::from_array([{bb}]);if check{case}(a{case},b{case})!=0{{return {case};}}\n"));
        }
    }};}
    signed!(i8, u8, "i8", "u8");
    signed!(i16, u16, "i16", "u16");
    signed!(i32, u32, "i32", "u32");
    signed!(i64, u64, "i64", "u64");
    unsigned!(u8, "u8");
    unsigned!(u16, "u16");
    unsigned!(u32, "u32");
    unsigned!(u64, "u64");
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_mask_search_conversion_and_selection_match_oracle() {
    let mut source = String::from("use std::simd::Simd;use std::simd::Mask;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    for (lane, signed, width) in [
        ("i8", "i8", 8),
        ("u8", "i8", 8),
        ("i16", "i16", 16),
        ("u16", "i16", 16),
        ("i32", "i32", 32),
        ("u32", "i32", 32),
        ("f32", "i32", 32),
        ("i64", "i64", 64),
        ("u64", "i64", 64),
        ("f64", "i64", 64),
    ] {
        for n in [1, 3, 128 / width, 17, 64] {
            case += 1;
            let all = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
            let pattern = 0xa5a5a5a5a5a5a5a5u64 & all;
            source.push_str(&format!(r#"
fn check{case}(m:Mask<{lane};{n}>,first:usize,last:usize,expected:usize)->i32{{
 let a=Mask::first_set(m);let b=Mask::last_set(m);
 if expected==0{{if a!=None||b!=None{{return 1;}}}}else{{
   if a==None||b==None{{return 2;}}
   let i=a.inner();let j=b.inner(); #[assert(i<{n})]; #[assert(j<{n})];
   if i!=first||j!=last{{return 3;}}
 }}
 let raw:Simd<{signed};{n}> = Mask::to_simd(m);
 let copy:Mask<{lane};{n}> = Mask::from_simd(raw);
 let nonzero:Mask<{lane};{n}> = Mask::from_nonzero(raw);
 let yes:Mask<{lane};{n}> = Mask::splat(true);
 let no:Mask<{lane};{n}> = Mask::splat(false);
 let pick=Mask::select_mask(m,yes,no);
 if Mask::to_bitmask(copy)!=expected ||Mask::to_bitmask(nonzero)!=expected||Mask::to_bitmask(pick)!=expected{{return 4;}}
 0
}}
"#));
            for (k, bits) in [0u64, 1, 1u64 << (n - 1), all, pattern]
                .into_iter()
                .enumerate()
            {
                let first = if bits == 0 { 0 } else { bits.trailing_zeros() };
                let last = if bits == 0 {
                    0
                } else {
                    63 - bits.leading_zeros()
                };
                main.push_str(&format!("let m{case}_{k}:Mask<{lane};{n}> = Mask::from_bitmask({bits});if check{case}(m{case}_{k},{first},{last},{bits})!=0{{return {case};}}\n"));
            }
        }
    }
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}

#[test]
fn portable_simd_mask_canonical_proofs_reject_invalid_values() {
    for body in [
        "fn bad(a:Simd<i8;4>)->Mask<i8;4>{Mask::from_simd(a)}",
        "fn bad()->Mask<i8;4>{let a:Simd<i8;4> = Simd::from_array([0,-1,1,0]);Mask::from_simd(a)}",
    ] {
        let fixture = Fixture::new(&format!(
            "use std::simd::Simd;use std::simd::Mask;\n{body}\nfn main()->i32{{0}}"
        ));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == "HUE-M007"),
            "{body}: {:#?}",
            checked.diagnostics
        );
    }
}

#[test]
fn portable_simd_mask_search_proves_known_and_possible_indices() {
    let fixture = Fixture::new(
        r#"
use std::simd::Simd;
use std::simd::Mask;
fn check(m:Mask<i32;5>,v:Simd<i32;5>)->i32{
 let i=Mask::first_set(m);if i==None{return 0;}Simd::extract(v,i.inner())
}
fn main()->i32{
 let m:Mask<i32;5> = Mask::from_bitmask(18);
 let f=Mask::first_set(m);let l=Mask::last_set(m);
 #[assert(f.inner()==1)];#[assert(l.inner()==4)];
 let empty:Mask<i32;5> = Mask::splat(false);
 #[assert(Mask::first_set(empty)==None)];
 let chosen=Mask::select_mask(m,m,empty);
 #[assert(Mask::to_bitmask(chosen)==18)];
 0
}
"#,
    );
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn portable_simd_mask_packed_search_emits_movemask_ir() {
    let fixture = Fixture::new(
        r#"
use std::simd::Mask;
fn bits(m:Mask<i32;4>)->usize{Mask::to_bitmask(m)}
fn main()->i32{let m:Mask<i32;4> = Mask::from_bitmask(11);if bits(m)==11{0}else{1}}
"#,
    );
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let ir = native::emit_cranelift(&checked, true, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    let section = ir.split("\n; ").find(|p| p.starts_with("bits (")).unwrap();
    assert!(
        section.contains("vhigh_bits") && section.contains("i32x4"),
        "{section}"
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_masked_proofs_match_native() {
    compare_native(
        &Fixture::new(include_str!(
            "../examples/portable_simd_masked_proofs/main.hue"
        )),
        0,
    );
}
#[test]
fn portable_simd_masked_proofs_reject_potential_oob_lanes() {
    for body in [
        "fn bad(src:&[i32],m:Mask<i32;5>,f:Simd<i32;5>)->Simd<i32;5>{Simd::load_select_proven(src,m,f)}",
        "fn bad(src:&[i32],f:Simd<i32;5>)->Simd<i32;5> req:[src.len()>=2]{let m:Mask<i32;5> = Mask::from_bitmask(4);Simd::load_select_proven(src,m,f)}",
        "fn bad(dst:&mut [i32],f:Simd<i32;5>,m:Mask<i32;5>){Simd::store_select_proven(f,dst,m);}",
        "fn bad(src:&[i32],f:Simd<i32;5>,idx:Simd<usize;5>)->Simd<i32;5>{let m:Mask<i32;5> = Mask::from_bitmask(1);Simd::gather_select_proven(src,m,idx,f)}",
        "fn bad(dst:&mut [i32],f:Simd<i32;5>){let m:Mask<i32;5> = Mask::from_bitmask(2);let idx:Simd<usize;5> = Simd::from_array([0,999,0,0,0]);Simd::scatter_select_proven(f,dst,m,idx);}",
    ] {
        let fixture = Fixture::new(&format!(
            "use std::simd::Simd;use std::simd::Mask;\n{body}\nfn main()->i32{{0}}"
        ));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == "HUE-M001"),
            "{body}: {:#?}",
            checked.diagnostics
        );
    }
}
#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn portable_simd_masked_proofs_remove_length_checks_but_keep_mask() {
    let fixture = Fixture::new(include_str!(
        "../examples/portable_simd_masked_proofs/main.hue"
    ));
    let checked = Session::default().check(&fixture.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let ir = native::emit_cranelift(&checked, true, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    for f in ["load (", "gather ("] {
        let section = ir.split("\n; ").find(|p| p.starts_with(f)).unwrap();
        assert!(!section.contains("icmp ult"), "{section}");
        assert!(section.contains("brif"), "{section}");
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_masked_proofs_all_numeric_shapes() {
    let mut source = String::from("use std::simd::Simd;use std::simd::Mask;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    for (ty, width, float) in [
        ("i8", 8, false),
        ("u8", 8, false),
        ("i16", 16, false),
        ("u16", 16, false),
        ("i32", 32, false),
        ("u32", 32, false),
        ("i64", 64, false),
        ("u64", 64, false),
        ("f32", 32, true),
        ("f64", 64, true),
    ] {
        let lit = |i: usize| {
            if float {
                format!("{i}.0")
            } else {
                i.to_string()
            }
        };
        for n in [1, 128 / width, 5, 17] {
            case += 1;
            let len = (n / 2).max(1);
            let bits = (1u64 << len) - 1;
            let array = (0..len).map(|j| lit(j + 1)).collect::<Vec<_>>().join(",");
            let indices = (0..n)
                .map(|j| {
                    if j < len {
                        (len - 1 - j).to_string()
                    } else {
                        u64::MAX.to_string()
                    }
                })
                .collect::<Vec<_>>()
                .join(",");
            source.push_str(&format!("fn check{case}(src:&[{ty}],fallback:Simd<{ty};{n}>)->i32 req:[src.len()>={len}]{{let m:Mask<{ty};{n}> = Mask::from_bitmask({bits});let idx:Simd<usize;{n}> = Simd::from_array([{indices}]);let load:Simd<{ty};{n}> = Simd::load_select_proven(src,m,fallback);let gather:Simd<{ty};{n}> = Simd::gather_select_proven(src,m,idx,fallback);let a=Simd::to_array(load);let b=Simd::to_array(gather);\n"));
            for j in 0..n {
                let a = lit(if j < len { j + 1 } else { 99 });
                let b = lit(if j < len { len - j } else { 99 });
                source.push_str(&format!("if a[{j}]!={a}||b[{j}]!={b}{{return 1;}}\n"));
            }
            source.push_str("0\n}\n");
            main.push_str(&format!("let src{case}:[{ty};{len}] = [{array}];let f{case}:Simd<{ty};{n}> = Simd::splat({});if check{case}(&src{case},f{case})!=0{{return {case};}}\n",lit(99)));
        }
    }
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}
#[test]
fn portable_simd_masked_proofs_preserve_backing_and_write_bounds() {
    let valid = Fixture::new(
        r#"
use std::simd::Simd;use std::simd::Mask;
fn good(dst:&mut [i32]) req:[dst.len()>=2] ens:[WritesOnly(dst,1)]{
 let v:Simd<i32;3> = Simd::splat(9);let m:Mask<i32;3> = Mask::from_bitmask(1);
 let idx:Simd<usize;3> = Simd::from_array([1,999,999]);
 Simd::scatter_select_proven(v,dst,m,idx);
}
"#,
    );
    let check = Session::default().check(&valid.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let invalid = Fixture::new(
        r#"
use std::simd::Simd;use std::simd::Mask;
fn fallback(src:&mut [i32])->Simd<i32;4> req:[src.len()>=1]{src[0]=9;Simd::splat(1)}
fn bad(){let mut src:[i32;2]=[1,2];let m:Mask<i32;4> = Mask::from_bitmask(3);let v:Simd<i32;4> = Simd::load_select_proven(&src,m,fallback(&mut src));}
"#,
    );
    let check = Session::default().check(&invalid.0, Settings::default());
    assert!(
        check.diagnostics.iter().any(|d| d.code == "HUE-M003"),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_borrowed_slices_match_native() {
    compare_native(
        &Fixture::new(include_str!(
            "../examples/portable_simd_borrow_slice/main.hue"
        )),
        0,
    );
}
#[test]
fn portable_simd_borrowed_slices_reject_bounds_permissions_and_dead_storage() {
    for (body, code) in [
        (
            "fn bad(){let v:Simd<i32;3> = Simd::splat(1);let a=Simd::as_slice(&v);let x=a[3];}",
            "HUE-M001",
        ),
        (
            "fn bad(){let v:Simd<i32;3> = Simd::splat(1);let a=Simd::as_mut_slice(&v);}",
            "HUE-T015",
        ),
        (
            "fn bad(){let v:Simd<i32;3> = Simd::splat(1);let a=Simd::as_slice(v);}",
            "HUE-T015",
        ),
        (
            "fn bad()->&[i32]{let v:Simd<i32;3> = Simd::splat(1);Simd::as_slice(&v)}",
            "HUE-M004",
        ),
    ] {
        let fixture = Fixture::new(&format!(
            "use std::simd::Simd;\n{body}\nfn main()->i32{{0}}"
        ));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == code),
            "{body}: {:#?}",
            checked.diagnostics
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_borrowed_slices_and_arrays_all_shapes() {
    let mut source = String::from("use std::simd::Simd;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    for (ty, width, float) in [
        ("i8", 8, false),
        ("u8", 8, false),
        ("i16", 16, false),
        ("u16", 16, false),
        ("i32", 32, false),
        ("u32", 32, false),
        ("i64", 64, false),
        ("u64", 64, false),
        ("f32", 32, true),
        ("f64", 64, true),
    ] {
        let lit = |i: usize| {
            if float {
                format!("{i}.0")
            } else {
                i.to_string()
            }
        };
        for n in [1, 3, 128 / width, 17, 64] {
            case += 1;
            let i = n - 1;
            source.push_str(&format!("fn set{case}(a:&mut [{ty};{n}]){{a[{i}]={};}}\nfn get{case}(a:&[{ty};{n}])->{ty}{{a[{i}]}}\n",lit(42)));
            source.push_str(&format!("fn verify{case}(v:Simd<{ty};{n}>)->i32{{let mut v=v;let a=Simd::as_mut_array(&mut v);set{case}(a);if get{case}(Simd::as_array(&v))!={} || Simd::extract(v,{i})!={}{{return 1;}}let s=Simd::as_mut_slice(&mut v);s[0]={};let b=Simd::as_array(&v);if b[0]!={}||Simd::extract(v,0)!={}{{return 2;}}0}}\n",lit(42),lit(42),lit(13),lit(13),lit(13)));
            main.push_str(&format!("let v{case}:Simd<{ty};{n}> = Simd::splat({});if verify{case}(v{case})!=0{{return {case};}}\n",lit(7)));
        }
    }
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}
#[test]
fn portable_simd_borrowed_array_rejects_padded_lane_and_dead_storage() {
    for (body, code) in [
        (
            "fn bad(){let v:Simd<u8;3> = Simd::splat(1);let a=Simd::as_array(&v);let x=a[3];}",
            "HUE-M001",
        ),
        (
            "fn bad(){let v:Simd<u8;3> = Simd::splat(1);let a=Simd::as_mut_array(&v);}",
            "HUE-T015",
        ),
        (
            "fn bad()->&[u8;3]{let v:Simd<u8;3> = Simd::splat(1);Simd::as_array(&v)}",
            "HUE-M004",
        ),
    ] {
        let fixture = Fixture::new(&format!(
            "use std::simd::Simd;\n{body}\nfn main()->i32{{0}}"
        ));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == code),
            "{body}: {:#?}",
            checked.diagnostics
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_lane_count_and_byte_swizzle_dyn() {
    compare_native(
        &Fixture::new(
            r#"
use std::simd::Simd;
use std::simd::Mask;
fn make(x:&mut [i32])->Simd<u8;5> req:[x.len()>=1]{
 x[0]=1;Simd::from_array([1,2,3,4,5])
}
fn run(a:Simd<u8;5>,i:Simd<u8;5>)->Simd<u8;5>{Simd::swizzle_dyn(a,i)}
fn main()->i32{
 let mut x:[i32;1]=[0];
 let n=Simd::len(make(&mut x));#[assert(n==5)];
 if x[0]!=1||n!=5{return 1;}
 let v:Simd<u8;5> = Simd::from_array([9,8,7,6,5]);
 let i:Simd<u8;5> = Simd::from_array([4,200,0,5,2]);
 let r=Simd::to_array(run(v,i));
 if r[0]!=5||r[1]!=0||r[2]!=9||r[3]!=0||r[4]!=7{return 2;}
 let m:Mask<u8;5> = Mask::splat(true);let n=Mask::len(m);#[assert(n==5)];
 0
}
"#,
        ),
        0,
    );
}
#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_same_width_bit_counts_match_scalar_oracle() {
    let mut source = String::from("use std::simd::Simd;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    macro_rules! test {($ty:ty,$t:literal,$u:literal)=>{{
        for n in [1,128/<$ty>::BITS as usize,5,17] {
            case+=1;let t=$t;let u=$u;
            let values=[<$ty>::MIN,<$ty>::MAX,0,1,17];
            let a=(0..n).map(|i|values[i%values.len()]).collect::<Vec<_>>();
            let aa=a.iter().map(|x|x.to_string()).collect::<Vec<_>>().join(",");
            source.push_str(&format!("fn check{case}(a:Simd<{t};{n}>)->i32{{\n"));
            for (j,op) in ["count_ones","count_zeros","leading_zeros","trailing_zeros","leading_ones","trailing_ones"].iter().enumerate(){
                source.push_str(&format!("let r{j}:Simd<{u};{n}> = Simd::{op}(a);let bits{j}=Simd::to_array(r{j});let v{j}=Simd::{op}_lanes(a);let q{j}=Simd::to_array(v{j});\n"));
                for (i,x) in a.iter().enumerate(){
                    let expect=match j{0=>x.count_ones(),1=>x.count_zeros(),2=>x.leading_zeros(),3=>x.trailing_zeros(),4=>x.leading_ones(),_=>x.trailing_ones()};
                    source.push_str(&format!("if bits{j}[{i}]!={expect}||q{j}[{i}]!={expect}{{return 1;}}\n"));
                }
            }
            source.push_str("0\n}\n");
            main.push_str(&format!("let a{case}:Simd<{t};{n}> = Simd::from_array([{aa}]);if check{case}(a{case})!=0{{return {case};}}\n"));
        }
    }};}
    test!(i8, "i8", "u8");
    test!(u8, "u8", "u8");
    test!(i16, "i16", "u16");
    test!(u16, "u16", "u16");
    test!(i32, "i32", "u32");
    test!(u32, "u32", "u32");
    test!(i64, "i64", "u64");
    test!(u64, "u64", "u64");
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_extract_range_proved_dynamic_and_constant() {
    compare_native(
        &Fixture::new(
            r#"
use std::simd::Simd;
fn range(a:Simd<i32;7>,start:usize)->Simd<i32;2> req:[start<=5]{Simd::extract_range(a,start)}
fn constant_range(a:Simd<i32;7>)->Simd<i32;3>{Simd::extract_range(a,4)}
fn main()->i32{
 let a:Simd<i32;7> = Simd::from_array([1,2,3,4,5,6,7]);
 let b=Simd::to_array(range(a,5));if b[0]!=6||b[1]!=7{return 1;}
 let b=Simd::to_array(range(a,0));if b[0]!=1||b[1]!=2{return 2;}
 let c=Simd::to_array(constant_range(a));if c[0]!=5||c[1]!=6||c[2]!=7{return 3;}
 0
}
"#,
        ),
        0,
    );
}
#[test]
fn portable_simd_extract_range_rejects_unknown_and_invalid_start() {
    for body in [
        "fn bad(a:Simd<i32;7>,i:usize)->Simd<i32;2>{Simd::extract_range(a,i)}",
        "fn bad(a:Simd<i32;7>)->Simd<i32;2>{Simd::extract_range(a,6)}",
    ] {
        let fixture = Fixture::new(&format!(
            "use std::simd::Simd;\n{body}\nfn main()->i32{{0}}"
        ));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(
            checked.diagnostics.iter().any(|d| d.code == "HUE-M001"),
            "{body}: {:#?}",
            checked.diagnostics
        );
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_paired_permutation_all_shapes() {
    let mut source = String::from("use std::simd::Simd;use std::simd::Mask;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    for (ty, width, float) in [
        ("i8", 8, false),
        ("u8", 8, false),
        ("i16", 16, false),
        ("u16", 16, false),
        ("i32", 32, false),
        ("u32", 32, false),
        ("i64", 64, false),
        ("u64", 64, false),
        ("f32", 32, true),
        ("f64", 64, true),
    ] {
        let lit = |i: usize| {
            if float {
                format!("{i}.0")
            } else {
                i.to_string()
            }
        };
        for n in [1, 3, 128 / width, 17, 64] {
            case += 1;
            let a = (0..n).map(|i| lit(i + 1)).collect::<Vec<_>>().join(",");
            let b = (0..n).map(|i| lit(i + 40)).collect::<Vec<_>>().join(",");
            let all = if n == 64 { u64::MAX } else { (1u64 << n) - 1 };
            let am = 0x5555555555555555u64 & all;
            let bm = 0x3333333333333333u64 & all;
            let mut halves = [0u64; 2];
            for half in 0..2 {
                for i in 0..n {
                    let x = half * n + i;
                    let mask = if x % 2 == 0 { am } else { bm };
                    halves[half] |= ((mask >> (x / 2)) & 1) << i;
                }
            }
            source.push_str(&format!("fn check{case}(a:Simd<{ty};{n}>,b:Simd<{ty};{n}>,ma:Mask<{ty};{n}>,mb:Mask<{ty};{n}>)->i32{{let pair=Simd::interleave(a,b);let lo=Simd::to_array(pair[0]);let hi=Simd::to_array(pair[1]);let back=Simd::deinterleave(pair[0],pair[1]);let aa=Simd::to_array(back[0]);let bb=Simd::to_array(back[1]);let masks=Mask::interleave(ma,mb);let mback=Mask::deinterleave(masks[0],masks[1]);\n"));
            for i in 0..n {
                let expected = |j: usize| lit(j / 2 + if j % 2 == 0 { 1 } else { 40 });
                source.push_str(&format!(
                    "if lo[{i}]!={}||hi[{i}]!={}||aa[{i}]!={}||bb[{i}]!={}{{return 1;}}\n",
                    expected(i),
                    expected(n + i),
                    lit(i + 1),
                    lit(i + 40)
                ));
            }
            source.push_str(&format!("if Mask::to_bitmask(masks[0])!={}||Mask::to_bitmask(masks[1])!={}||Mask::to_bitmask(mback[0])!={am}||Mask::to_bitmask(mback[1])!={bm}{{return 2;}}0\n}}\n",halves[0],halves[1]));
            main.push_str(&format!("let a{case}:Simd<{ty};{n}> = Simd::from_array([{a}]);let b{case}:Simd<{ty};{n}> = Simd::from_array([{b}]);let ma{case}:Mask<{ty};{n}> = Mask::from_bitmask({am});let mb{case}:Mask<{ty};{n}> = Mask::from_bitmask({bm});if check{case}(a{case},b{case},ma{case},mb{case})!=0{{return {case};}}\n"));
        }
    }
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source), 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_paired_permutation_snapshots_effectful_operands() {
    compare_native(
        &Fixture::new(
            r#"
use std::simd::Simd;
fn make(c:&mut [i32])->Simd<i32;3> req:[c.len()>=1]{
 if c[0]==0{c[0]=1;return Simd::from_array([1,2,3]);}
 if c[0]==1{c[0]=2;return Simd::from_array([4,5,6]);}
 c[0]=99;Simd::splat(0)
}
fn main()->i32{
 let mut c:[i32;1]=[0];
 let pair=Simd::interleave(make(&mut c),make(&mut c));
 if c[0]!=2{return 1;}
 let a=Simd::to_array(pair[0]);let b=Simd::to_array(pair[1]);
 if a[0]!=1||a[1]!=4||a[2]!=2||b[0]!=5||b[1]!=3||b[2]!=6{return 2;}
 let back=Simd::deinterleave(pair[0],pair[1]);
 let a=Simd::to_array(back[0]);let b=Simd::to_array(back[1]);
 if a[0]!=1||a[2]!=3||b[0]!=4||b[2]!=6{return 3;}
 0
}
"#,
        ),
        0,
    );
}
#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_chunk_transfer_all_shapes() {
    let mut source = String::from("use std::simd::Simd;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    for (ty, width, float) in [
        ("i8",8,false),("u8",8,false),("i16",16,false),("u16",16,false),
        ("i32",32,false),("u32",32,false),("i64",64,false),("u64",64,false),
        ("f32",32,true),("f64",64,true),
    ] {
        let lit = |i:usize| if float { format!("{i}.0") } else { i.to_string() };
        for n in [1,3,128/width,17,64] {
            case += 1;
            let len = 2*n+3;
            let input = (0..len).map(|i|lit(i%100)).collect::<Vec<_>>().join(",");
            let zero = (0..len).map(|_|lit(0)).collect::<Vec<_>>().join(",");
            source.push_str(&format!("fn read{case}(src:&[{ty}],chunk:usize)->Simd<{ty};{n}> req:[chunk < src.len()/{n}]{{Simd::load_chunk_proven(src,chunk)}} fn write{case}(dst:&mut [{ty}],chunk:usize,v:Simd<{ty};{n}>) req:[chunk < dst.len()/{n}]{{Simd::store_chunk_proven(v,dst,chunk);}}\n"));
            source.push_str(&format!("fn run{case}()->i32{{let a{case}:[{ty};{len}]=[{input}];let mut b{case}:[{ty};{len}]=[{zero}];let v{case}=read{case}(a{case}[1..{}],1);write{case}(b{case}[1..{}],1,v{case});\n",len-1,len-1));
            for i in 0..len {
                let expected = if (n+1..2*n+1).contains(&i) {i%100} else {0};
                source.push_str(&format!("if b{case}[{i}]!={}{{return {case};}}\n",lit(expected)));
            }
            source.push_str("0\n}\n");
            main.push_str(&format!("if run{case}()!=0{{return {case};}}\n"));
        }
    }
    main.push_str("0\n}\n");
    source.push_str(&main);
    compare_native(&Fixture::new(&source),0);
}

#[test]
fn portable_simd_chunk_transfer_rejects_incomplete_or_unproved_chunks() {
    for body in [
        "fn bad(src:&[u8],chunk:usize)->Simd<u8;3>{Simd::load_chunk_proven(src,chunk)}",
        "fn bad(src:&[u8],chunk:usize)->Simd<u8;3> req:[chunk < src.len() / 2]{Simd::load_chunk_proven(src,chunk)}",
        "fn bad(src:&[u8],chunk:usize)->Simd<u8;3> req:[chunk <= src.len() / 3]{Simd::load_chunk_proven(src,chunk)}",
        "fn bad(){let src:[u8;5]=[1,2,3,4,5];let v:Simd<u8;3>=Simd::load_chunk_proven(&src,1);}",
        "fn bad(){let mut dst:[u8;3]=[1,2,3];let v:Simd<u8;3>=Simd::splat(0);Simd::store_chunk_proven(v,&mut dst,18446744073709551615);}",
    ] {
        let fixture = Fixture::new(&format!("use std::simd::Simd;\n{body}\nfn main()->i32{{0}}"));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(checked.diagnostics.iter().any(|d| d.code == "HUE-M001"),"{body}: {:#?}",checked.diagnostics);
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_chunk_transfer_contract_and_guard() {
    compare_native(&Fixture::new(include_str!("../examples/portable_simd_chunks/main.hue")),0);
    compare_native(&Fixture::new(r#"
use std::simd::Simd;
fn get(src:&[u8],chunk:usize)->Simd<u8;3>{
    if chunk>=src.len()/3{return Simd::splat(0);}
    Simd::load_chunk_proven(src,chunk)
}
fn main()->i32{
    let src:[u8;8]=[1,2,3,4,5,6,7,8];
    let a=Simd::to_array(get(&src,1));
    let b=Simd::to_array(get(&src,2));
    if a[0]!=4||a[2]!=6||b[0]!=0||b[2]!=0{return 1;}
    0
}
"#),0);
}
#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_checked_chunks_all_numeric_shapes() {
    let mut source = String::from("use std::simd::Simd;\n");
    let mut main = String::from("fn main()->i32{\n");
    let mut case = 0;
    for (ty,width,float) in [
        ("i8",8,false),("u8",8,false),("i16",16,false),("u16",16,false),
        ("i32",32,false),("u32",32,false),("i64",64,false),("u64",64,false),
        ("f32",32,true),("f64",64,true),
    ] {
        let lit = |i:usize| if float {format!("{i}.0")} else {i.to_string()};
        for n in [1,3,128/width,17,64] {
            case += 1;
            let len=2*n+3;
            let input=(0..len).map(|i|lit(i%100+1)).collect::<Vec<_>>().join(",");
            let zero=(0..len).map(|_|lit(0)).collect::<Vec<_>>().join(",");
            source.push_str(&format!("fn read{case}(s:&[{ty}],c:usize)->Simd<{ty};{n}>{{let f:Simd<{ty};{n}>=Simd::splat({});Simd::load_chunk_or(s,c,f)}} fn write{case}(s:&mut [{ty}],c:usize,v:Simd<{ty};{n}>){{Simd::store_chunk_if_present(v,s,c);}}\n",lit(111)));
            source.push_str(&format!("fn run{case}()->i32{{let a:[{ty};{len}]=[{input}];let mut b:[{ty};{len}]=[{zero}];let v=read{case}(a[1..{}],1);write{case}(b[1..{}],1,v);let partial=Simd::to_array(read{case}(a[1..{}],2));let huge=Simd::to_array(read{case}(&a,18446744073709551615));let empty=Simd::to_array(read{case}(a[0..0],0));write{case}(b[1..{}],2,v);write{case}(&mut b,18446744073709551615,v);write{case}(b[0..0],0,v);\n",len-1,len-1,len-1,len-1));
            // When N=1 the one trailing lane is itself a complete chunk.
            for i in 0..n {
                let p=if n==1 {lit(4)} else {lit(111)};
                source.push_str(&format!("if partial[{i}]!={p}||huge[{i}]!={}||empty[{i}]!={}{{return 1;}}\n",lit(111),lit(111)));
            }
            for i in 0..len {
                let expected=if (n+1..2*n+1).contains(&i) {i%100+1} else if n==1 && i==3 {3} else {0};
                source.push_str(&format!("if b[{i}]!={}{{return 2;}}\n",lit(expected)));
            }
            source.push_str("0\n}\n");
            main.push_str(&format!("if run{case}()!=0{{return {case};}}\n"));
        }
    }
    main.push_str("0\n}\n");source.push_str(&main);
    compare_native(&Fixture::new(&source),0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_checked_chunks_keep_fallback_side_effects() {
    compare_native(&Fixture::new(r#"
use std::simd::Simd;
fn index(c:&mut [usize])->usize req:[c.len()>=1]{
 if c[0]==0 {c[0]=1;return 1;}
 c[0]=99;18446744073709551615
}
fn fallback(c:&mut [usize])->Simd<u8;3> req:[c.len()>=1]{
 if c[0]==1{c[0]=2;return Simd::splat(9);}c[0]=98;Simd::splat(7)
}
fn main()->i32{
 let a:[u8;8]=[1,2,3,4,5,6,7,8];let mut count:[usize;1]=[0];
 let v:Simd<u8;3>=Simd::load_chunk_or(&a,index(&mut count),fallback(&mut count));
 let p=Simd::to_array(v);if count[0]!=2||p[0]!=4||p[2]!=6{return 1;}
 count[0]=1;
 let v:Simd<u8;3>=Simd::load_chunk_or(&a,index(&mut count),fallback(&mut count));
 let p=Simd::to_array(v);if count[0]!=98||p[0]!=7||p[2]!=7{return 2;}
 0
}
"#),0);
}
#[test]
fn portable_simd_checked_chunks_reject_changed_backing_and_stale_facts() {
    for (body,code) in [
        (r#"fn change(a:&mut [u8])->Simd<u8;3> req:[a.len()>=1]{a[0]=9;Simd::splat(3)}
fn bad(){let mut a:[u8;3]=[1,2,3];let v:Simd<u8;3>=Simd::load_chunk_or(&a,0,change(&mut a));}"#,"HUE-M003"),
        (r#"fn bad(c:usize){let mut a:[u8;3]=[1,2,3];let v:Simd<u8;3>=Simd::splat(9);Simd::store_chunk_if_present(v,&mut a,c);#[assert(a[0]==1)];}"#,"HUE-M009"),
    ] {
        let fixture = Fixture::new(&format!("use std::simd::Simd;\n{body}\nfn main()->i32{{0}}"));
        let checked = Session::default().check(&fixture.0, Settings::default());
        assert!(checked.diagnostics.iter().any(|d| d.code == code),"{body}: {:#?}",checked.diagnostics);
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_pointer_memory_all_shapes() {
    let mut source=String::from("use std::simd::Simd;use std::simd::Mask;\n");
    let mut main=String::from("fn main()->i32{\n");
    let mut case=0;
    for (ty,width,float) in [
        ("i8",8,false),("u8",8,false),("i16",16,false),("u16",16,false),
        ("i32",32,false),("u32",32,false),("i64",64,false),("u64",64,false),
        ("f32",32,true),("f64",64,true),
    ] {
        let lit=|i:usize|if float{format!("{i}.0")}else{i.to_string()};
        for n in [1,3,128/width,17,64] {
            case+=1;
            let len=n+2;
            let input=(0..len).map(|i|lit(i+1)).collect::<Vec<_>>().join(",");
            let zero=(0..len).map(|_|lit(99)).collect::<Vec<_>>().join(",");
            let refs=(0..n).map(|i|format!("&a[{}]",n-i)).collect::<Vec<_>>().join(",");
            let ptrs=(0..n).map(|i|format!("^a[{}]",n-i)).collect::<Vec<_>>().join(",");
            let dst=(0..n).map(|i|format!("&mut b[{}]",i/2+1)).collect::<Vec<_>>().join(",");
            let rawdst=(0..n).map(|i|format!("^mut b[{}]",i/2+1)).collect::<Vec<_>>().join(",");
            let mask=(0..n).map(|i|if i%2==0{"true"}else{"false"}).collect::<Vec<_>>().join(",");
            source.push_str(&format!("fn run{case}()->i32{{let a:[{ty};{len}]=[{input}];let mut b:[{ty};{len}]=[{zero}];let refs:[&{ty};{n}]=[{refs}];let raw:[^{ty};{n}]=[{ptrs}];let dest:[&mut {ty};{n}]=[{dst}];let rawdest:[^mut {ty};{n}]=[{rawdst}];let m:Mask<{ty};{n}>=Mask::from_array([{mask}]);let f:Simd<{ty};{n}>=Simd::splat({});let v:Simd<{ty};{n}>=Simd::gather_refs(refs);let w:Simd<{ty};{n}>=Simd::gather_ptrs_select_proven(raw,m,f);let av=Simd::to_array(v);let aw=Simd::to_array(w);\n",lit(88)));
            for i in 0..n {
                source.push_str(&format!("if av[{i}]!={}||aw[{i}]!={}{{return 1;}}\n",lit(n-i+1),lit(if i%2==0{n-i+1}else{88})));
            }
            source.push_str("Simd::scatter_refs(v,dest);\n");
            for i in 0..len {
                let value=if i>0 && i<=n.div_ceil(2){n-(2*i-1).min(n-1)+1}else{99};
                source.push_str(&format!("if b[{i}]!={}{{return 2;}}\n",lit(value)));
            }
            source.push_str("Simd::scatter_ptrs_select_proven(w,rawdest,m);\n");
            for i in 0..len {
                let value=if i>0 && i<=n.div_ceil(2){n-2*(i-1)+1}else{99};
                source.push_str(&format!("if b[{i}]!={}{{return 3;}}\n",lit(value)));
            }
            source.push_str("0\n}\n");
            main.push_str(&format!("if run{case}()!=0{{return {case};}}\n"));
        }
    }
    main.push_str("0\n}\n");source.push_str(&main);
    compare_native(&Fixture::new(&source),0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_pointer_mask_ignores_unproved_disabled_lanes() {
    compare_native(&Fixture::new(include_str!("../examples/portable_simd_pointer_memory/main.hue")),0);
    compare_native(&Fixture::new(r#"
use std::simd::Simd;use std::simd::Mask;
fn get(p:^i32)->Simd<i32;3>{
 let a:i32=8;let ptrs:[^i32;3]=[p,^a,p];
 let mask:Mask<i32;3>=Mask::from_array([false,true,false]);
 let fallback:Simd<i32;3>=Simd::splat(99);
 Simd::gather_ptrs_select_proven(ptrs,mask,fallback)
}
fn main()->i32 {
 let mut a:i32;let v=Simd::to_array(get(^a));
 if v[0]!=99||v[1]!=8||v[2]!=99{return 1;}
 let mut b:i32=7;let mut unused:i32;
 let p:[^mut i32;3]=[^mut unused,^mut b,^mut unused];let mask:Mask<i32;3>=Mask::from_array([false,true,false]);
 let v:Simd<i32;3>=Simd::from_array([1,2,3]);
 Simd::scatter_ptrs_select_proven(v,p,mask);
 if b!=2{return 2;}
 0
}
"#),0);
}

#[test]
fn portable_simd_pointer_memory_rejects_unproved_active_lanes() {
    for (body,code) in [
        (r#"fn bad(p:^i32)->Simd<i32;3>{let a:i32=1;Simd::gather_ptrs_proven([p,^a,^a])}"#,"HUE-M021"),
        (r#"fn bad(p:^i32, m:Mask<i32;3>)->Simd<i32;3>{let a:i32=1;let fallback:Simd<i32;3>=Simd::splat(0);Simd::gather_ptrs_select_proven([p,^a,^a],m,fallback)}"#,"HUE-M021"),
        (r#"fn bad(){let mut a:i32;let p:[^i32;1]=[^a];let v:Simd<i32;1>=Simd::gather_ptrs_proven(p);}"#,"HUE-M002"),
        (r#"fn bad(){let a:i32=1;let p:[&i32;1]=[&a];let v:Simd<i32;1>=Simd::splat(9);Simd::scatter_refs(v,p);}"#,"HUE-T004"),
    ] {
        let fixture=Fixture::new(&format!("use std::simd::Simd;use std::simd::Mask;\n{body}\nfn main()->i32{{0}}"));
        let checked=Session::default().check(&fixture.0,Settings::default());
        assert!(checked.diagnostics.iter().any(|d|d.code==code),"{body}: {:#?}",checked.diagnostics);
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_nominal_pointer_vectors_match_native() {
    compare_native(&Fixture::new(include_str!("../examples/portable_simd_pointer_vectors/main.hue")),0);
    let mut src=String::from("use std::simd::Simd;use std::simd::Mask;\n");
    let mut main=String::from("fn main()->i32{\n");
    for n in [1,2,3,17,64] {
        let vals=(1..=n).map(|i|i.to_string()).collect::<Vec<_>>().join(",");
        let refs=(0..n).map(|i|format!("^a[{i}]")).collect::<Vec<_>>().join(",");
        let dest=(0..n).map(|i|format!("^mut b[{i}]")).collect::<Vec<_>>().join(",");
        let zero=(0..n).map(|_|"0").collect::<Vec<_>>().join(",");
        src.push_str(&format!("fn run{n}()->i32{{let a:[i32;{n}]=[{vals}];let mut b:[i32;{n}]=[{zero}];let p:Simd<^i32;{n}>=Simd::from_array([{refs}]);let q=Simd::reverse(p);let w:Simd<i32;{n}>=Simd::gather_ptr_vector_proven(q);let r:Simd<^mut i32;{n}>=Simd::from_array([{dest}]);Simd::scatter_ptr_vector_proven(w,r);if Mask::any(Simd::ptr_is_null(q)){{return 1;}}if !Mask::all(Simd::ptr_eq(q,q)){{return 2;}}\n"));
        for i in 0..n {src.push_str(&format!("if b[{i}]!={}{{return 3;}}\n",n-i));}
        src.push_str("0\n}\n");main.push_str(&format!("if run{n}()!=0{{return {n};}}\n"));
    }
    main.push_str("0\n}\n");src.push_str(&main);
    compare_native(&Fixture::new(&src),0);
}

#[test]
fn portable_simd_nominal_pointer_vectors_reject_invalid_operations() {
    for (body,code) in [
        ("fn bad(v:Simd<^i32;3>)->Simd<u64;3>{Simd::cast(v)}","HUE-T015"),
        ("fn bad(v:Simd<u64;3>)->Simd<^i32;3>{Simd::cast(v)}","HUE-T015"),
        ("fn bad(v:Simd<^i32;3>){Simd::lt(v,v);}","HUE-T015"),
        ("fn bad(m:Mask<^i32;3>){}","HUE-T015"),
        ("fn bad(v:Simd<^i32;3>)->Simd<i32;3>{Simd::gather_ptr_vector_proven(v)}","HUE-M021"),
    ] {
        let fixture=Fixture::new(&format!("use std::simd::Simd;use std::simd::Mask;\n{body}\nfn main()->i32{{0}}"));
        let checked=Session::default().check(&fixture.0,Settings::default());
        assert!(checked.diagnostics.iter().any(|d|d.code==code),"{body}: {:#?}",checked.diagnostics);
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_indexed_pointer_construction_matches_backends() {
    compare_native(&Fixture::new(include_str!("../examples/portable_simd_pointer_index/main.hue")),0);
    let mut src=String::from("use std::simd::Simd;use std::simd::Mask;\n");
    let mut main=String::from("fn main()->i32{\n");
    let mut case=0;
    for (ty,width,float) in [("i8",8,false),("u8",8,false),("i16",16,false),("u16",16,false),("i32",32,false),("u32",32,false),("i64",64,false),("u64",64,false),("f32",32,true),("f64",64,true)]{
        let lit=|v:usize|if float{format!("{v}.0")}else{v.to_string()};
        for n in [1,3,128/width,17,64]{
            case+=1;
            let len=n+2;
            let values=(0..len).map(|i|lit(i+1)).collect::<Vec<_>>().join(",");
            let zeros=(0..len).map(|_|lit(0)).collect::<Vec<_>>().join(",");
            let idx=(0..n).map(|i|(n-1-i).to_string()).collect::<Vec<_>>().join(",");
            src.push_str(&format!("fn run{case}()->i32{{let a:[{ty};{len}]=[{values}];let mut b:[{ty};{len}]=[{zeros}];let idx:Simd<usize;{n}>=Simd::from_array([{idx}]);let p:Simd<^{ty};{n}>=Simd::ptrs_from_slice_proven(a[1..{}],idx);let v:Simd<{ty};{n}>=Simd::gather_ptr_vector_proven(p);let q:Simd<^mut {ty};{n}>=Simd::ptrs_from_mut_slice_proven(b[1..{}],idx);Simd::scatter_ptr_vector_proven(v,q);let addresses=Simd::ptr_addr(p);let opaque:Simd<^{ty};{n}>=Simd::ptr_from_addr_unproven(addresses);if !Mask::all(Simd::ptr_eq(p,opaque)){{return 1;}}\n",len-1,len-1));
            for i in 0..len{let expect=if i>0&&i<len-1{i+1}else{0};src.push_str(&format!("if b[{i}]!={}{{return 2;}}\n",lit(expect)));}
            src.push_str("0\n}\n");main.push_str(&format!("if run{case}()!=0{{return {case};}}\n"));
        }
    }
    main.push_str("0\n}\n");src.push_str(&main);
    compare_native(&Fixture::new(&src),0);
}

#[test]
fn portable_simd_indexed_pointer_construction_requires_independent_bounds_and_provenance() {
    for (body,code) in [
        ("fn bad(src:&[i32],idx:Simd<usize;3>)->Simd<^i32;3>{Simd::ptrs_from_slice_proven(src,idx)}","HUE-M001"),
        ("fn bad(){let a:[i32;2]=[1,2];let idx:Simd<usize;1>=Simd::splat(2);let p:Simd<^i32;1>=Simd::ptrs_from_slice_proven(&a,idx);}","HUE-M001"),
        ("fn bad(){let a:i32=9;let p:Simd<^i32;1>=Simd::splat(^a);let addr=Simd::ptr_addr(p);let q:Simd<^i32;1>=Simd::ptr_from_addr_unproven(addr);let v:Simd<i32;1>=Simd::gather_ptr_vector_proven(q);}","HUE-M021"),
    ]{
        let fixture=Fixture::new(&format!("use std::simd::Simd;use std::simd::Mask;\n{body}\nfn main()->i32{{0}}"));
        let checked=Session::default().check(&fixture.0,Settings::default());
        assert!(checked.diagnostics.iter().any(|d|d.code==code),"{body}: {:#?}",checked.diagnostics);
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_indexed_pointer_construction_dynamic_contract() {
    compare_native(&Fixture::new(r#"
use std::simd::Simd;
fn gather(src:&[i32],i:usize,j:usize,k:usize)->Simd<i32;3>
 req:[i<src.len()&&j<src.len()&&k<src.len()]{
 let idx:Simd<usize;3>=Simd::from_array([i,j,k]);
 let p:Simd<^i32;3>=Simd::ptrs_from_slice_proven(src,idx);
 Simd::gather_ptr_vector_proven(p)
}
fn main()->i32{
 let a:[i32;4]=[11,22,33,44];
 let v=Simd::to_array(gather(&a,3,1,0));
 if v[0]!=44||v[1]!=22||v[2]!=11{return 1;}
 0
}
"#),0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_pointer_wrapping_offsets_scalar_oracle() {
    compare_native(&Fixture::new(include_str!("../examples/portable_simd_pointer_offsets/main.hue")),0);
    let mut src=String::from("use std::simd::Simd;\n");
    let mut main=String::from("fn main()->i32{\n");
    let mut case=0;
    for (ty,stride) in [("i8",1u64),("u8",1),("i16",2),("u16",2),("i32",4),("u32",4),("i64",8),("u64",8),("f32",4),("f64",8)]{
        for n in [1,2,3,17,64]{
            case+=1;
            let addr=(0..n).map(|i|[0,u64::MAX-1,100,0x7fff_ffff_ffff_ffff,0x8000_0000_0000_0000][i%5]).collect::<Vec<_>>();
            let off=(0..n).map(|i|[0u64,1,u64::MAX,0x8000_0000_0000_0000,12][i%5]).collect::<Vec<_>>();
            let a=addr.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
            let b=off.iter().map(u64::to_string).collect::<Vec<_>>().join(",");
            let s=off.iter().map(|v|(*v as i64).to_string()).collect::<Vec<_>>().join(",");
            src.push_str(&format!("fn run{case}()->i32{{let a:Simd<usize;{n}>=Simd::from_array([{a}]);let p:Simd<^{ty};{n}>=Simd::ptr_from_addr_unproven(a);let u:Simd<usize;{n}>=Simd::from_array([{b}]);let s:Simd<i64;{n}>=Simd::from_array([{s}]);let add=Simd::to_array(Simd::ptr_addr(Simd::ptr_wrapping_add(p,u)));let sub=Simd::to_array(Simd::ptr_addr(Simd::ptr_wrapping_sub(p,u)));let offset=Simd::to_array(Simd::ptr_addr(Simd::ptr_wrapping_offset(p,s)));let badd=Simd::to_array(Simd::ptr_addr(Simd::ptr_wrapping_byte_add(p,u)));let bsub=Simd::to_array(Simd::ptr_addr(Simd::ptr_wrapping_byte_sub(p,u)));let boff=Simd::to_array(Simd::ptr_addr(Simd::ptr_wrapping_byte_offset(p,s)));\n"));
            for i in 0..n{
                let delta=off[i].wrapping_mul(stride);
                src.push_str(&format!("if add[{i}]!={}||sub[{i}]!={}||offset[{i}]!={}||badd[{i}]!={}||bsub[{i}]!={}||boff[{i}]!={}{{return 1;}}\n",addr[i].wrapping_add(delta),addr[i].wrapping_sub(delta),addr[i].wrapping_add(delta),addr[i].wrapping_add(off[i]),addr[i].wrapping_sub(off[i]),addr[i].wrapping_add(off[i])));
            }
            src.push_str("0\n}\n");main.push_str(&format!("if run{case}()!=0{{return {case};}}\n"));
        }
    }
    main.push_str("0\n}\n");src.push_str(&main);
    compare_native(&Fixture::new(&src),0);
}

#[test]
fn portable_simd_pointer_offset_and_cast_do_not_manufacture_permission() {
    for (body,code) in [
        ("fn bad(){let a:[i32;2]=[1,2];let p:Simd<^i32;1>=Simd::splat(^a[0]);let offset:Simd<usize;1>=Simd::splat(1);let q=Simd::ptr_wrapping_add(p,offset);let v:Simd<i32;1>=Simd::gather_ptr_vector_proven(q);}","HUE-M021"),
        ("fn bad(){let a:i32=1;let p:Simd<^i32;1>=Simd::splat(^a);let q=Simd::ptr_cast_mut(p);let v:Simd<i32;1>=Simd::splat(9);Simd::scatter_ptr_vector_proven(v,q);}","HUE-M005"),
        ("fn bad(){let a:i32=1;let p:Simd<^i32;1>=Simd::splat(^a);let q:Simd<^u8;1>=Simd::ptr_cast(p);let v:Simd<u8;1>=Simd::gather_ptr_vector_proven(q);}","HUE-M021"),
        ("fn bad(){let a:i32=1;let p:Simd<^i32;1>=Simd::splat(^a);let addr=Simd::ptr_addr(p);let q=Simd::ptr_with_addr_unproven(p,addr);let v:Simd<i32;1>=Simd::gather_ptr_vector_proven(q);}","HUE-M021"),
    ]{
        let fixture=Fixture::new(&format!("use std::simd::Simd;\n{body}\nfn main()->i32{{0}}"));
        let checked=Session::default().check(&fixture.0,Settings::default());
        assert!(checked.diagnostics.iter().any(|d|d.code==code),"{body}: {:#?}",checked.diagnostics);
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn target_cpu_native_and_baseline_keep_independent_object_caches() {
    let hue=packaged_hue();
    let fixture=Fixture::new(include_str!("../examples/portable_simd_counts/main.hue"));
    for backend in ["cranelift","c"] {
        for (cpu,warm) in [("baseline",false),("native",false),("baseline",true),("native",true)]{
            let output=format!("{backend}-{cpu}.exe");
            let (status,payload)=fixture.cli(&hue,&["build","main.hue","--out",&output,"--backend",backend,"--target-cpu",cpu,"--release","--shared-cache","cpu-cache"]);
            assert!(status.status.success(),"{backend} {cpu}: {payload:#}");
            assert_eq!(payload["native"]["target_cpu"],cpu);
            let features=payload["native"]["cpu_features"].as_array().unwrap();
            if cpu=="baseline" {assert!(features.is_empty());}
            if backend=="cranelift"{assert_eq!(payload["native"]["cranelift_cache_hit"],warm);}
            if backend=="c" && cfg!(windows){
                assert_eq!(payload["native"]["c_cache_hits"].as_u64().unwrap()>0,warm);
            }
            assert_eq!(Command::new(fixture.0.join(&output)).status().unwrap().code(),Some(0));
        }
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn native_cpu_fma_uses_packed_and_scalar_instructions_only_when_available() {
    let hue=packaged_hue();
    let fixture=Fixture::new(r#"
use std::simd::Simd;
fn fused(a:Simd<f32;5>,b:Simd<f32;5>,c:Simd<f32;5>)->Simd<f32;5>{Simd::mul_add(a,b,c)}
fn main()->i32{
 let a:Simd<f32;5>=Simd::splat(1.00000011920928955078125);
 let b:Simd<f32;5>=Simd::splat(0.99999988079071044921875);
 let c:Simd<f32;5>=Simd::splat(-1.0);
 let f=Simd::to_array(fused(a,b,c));
 let separate=Simd::to_array(a*b+c);
 if f[0]==0.0||f[4]==0.0||separate[0]!=0.0||separate[4]!=0.0{return 1;}
 0
}
"#);
    for cpu in ["baseline","native"]{
        let (status,payload)=fixture.cli(&hue,&["ir","main.hue","--cranelift","--target-cpu",cpu,"--release"]);
        assert!(status.status.success(),"{payload:#}");
        let dump=payload["ir"].as_str().unwrap();
        let body=dump.split_once("; fused (hue_f").unwrap().1.split("\n; ").next().unwrap();
        let fma=body.lines().filter(|line|line.contains(" = fma")).count();
        if cpu=="native" && std::arch::is_x86_feature_detected!("fma"){
            assert_eq!(fma,2,"{body}");
            assert!(body.contains("f32x4"),"{body}");
            assert!(!body.contains(" = call ") && !body.contains("    call "),"{body}");
        }else{
            assert_eq!(fma,0,"{body}");
            assert!(body.contains(" = call ") || body.contains("    call "),"{body}");
        }
        for backend in ["c","cranelift"]{
            let out=format!("{backend}-{cpu}.exe");
            let (status,payload)=fixture.cli(&hue,&["build","main.hue","--out",&out,"--backend",backend,"--target-cpu",cpu,"--release","--clean"]);
            assert!(status.status.success(),"{payload:#}");
            assert_eq!(Command::new(fixture.0.join(out)).status().unwrap().code(),Some(0));
        }
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn native_cpu_fma_fresh_storage_preserves_effectful_snapshots() {
    let fixture=Fixture::new(r#"
use std::simd::Simd;
fn alter(v:&mut [f32])->Simd<f32;5> req:[v.len()>=1]{v[0]=99.0;Simd::splat(2.0)}
fn shift(v:&mut [f32])->usize req:[v.len()>=1] ens:[result==1]{v[0]=100.0;1}
fn main()->i32{
 let mut a:Simd<f32;5>=Simd::splat(3.0);
 let c:Simd<f32;5>=Simd::splat(5.0);
 let v=Simd::mul_add(a,alter(Simd::as_mut_slice(&mut a)),c);
 let arr=Simd::to_array(v);let old=Simd::to_array(a);
 if arr[0]!=11.0||arr[4]!=11.0||old[0]!=99.0{return 1;}
 let mut out:[f32;7]=[98.0,0.0,0.0,0.0,0.0,0.0,97.0];
 Simd::copy_to_slice(a,out[shift(Simd::as_mut_slice(&mut a))..6]);
 if out[0]!=98.0||out[1]!=99.0||out[5]!=3.0||out[6]!=97.0{return 2;}
 let arr=Simd::to_array(a);
 if arr[0]!=100.0{return 3;}
 0
}
"#);
    let hue=packaged_hue();
    for backend in ["c","cranelift"]{
        for cpu in ["baseline","native"]{
            let out=format!("{backend}-{cpu}.exe");
            let (status,payload)=fixture.cli(&hue,&["build","main.hue","--out",&out,"--backend",backend,"--target-cpu",cpu,"--release","--clean"]);
            assert!(status.status.success(),"{payload:#}");
            assert_eq!(Command::new(fixture.0.join(out)).status().unwrap().code(),Some(0),"{backend} {cpu}");
        }
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn native_cpu_fma_fuses_only_single_use_same_slice_pipelines() {
    let fixture=Fixture::new(r#"
use std::simd::Simd;
fn update(a:&mut [f32],m:f32,b:f32) req:[a.len()>=5]{
 let x:Simd<f32;5>=Simd::from_slice(a);
 let mul:Simd<f32;5>=Simd::splat(m);
 let add:Simd<f32;5>=Simd::splat(b);
 let y=Simd::mul_add(x,mul,add);
 Simd::copy_to_slice(y,a);
}
fn shifted(a:&mut [f32],m:f32,b:f32) req:[a.len()>=6]{
 let x:Simd<f32;5>=Simd::from_slice(a[0..5]);
 let mul:Simd<f32;5>=Simd::splat(m);
 let add:Simd<f32;5>=Simd::splat(b);
 let y=Simd::mul_add(x,mul,add);
 Simd::copy_to_slice(y,a[1..6]);
}
fn retained(a:&mut [f32],m:f32,b:f32)->f32 req:[a.len()>=5]{
 let x:Simd<f32;5>=Simd::from_slice(a);
 let mul:Simd<f32;5>=Simd::splat(m);
 let add:Simd<f32;5>=Simd::splat(b);
 let y=Simd::mul_add(x,mul,add);
 Simd::copy_to_slice(y,a);
 let old=Simd::to_array(x);old[0]
}
fn main()->i32{
 let mut a:[f32;6]=[1.0,2.0,3.0,4.0,5.0,6.0];
 update(&mut a,2.0,1.0);
 if a[0]!=3.0||a[4]!=11.0||a[5]!=6.0{return 1;}
 let mut b:[f32;6]=[1.0,2.0,3.0,4.0,5.0,6.0];
 shifted(&mut b,2.0,1.0);
 if b[0]!=1.0||b[1]!=3.0||b[2]!=5.0||b[5]!=11.0{return 2;}
 let mut c:[f32;6]=[1.0,2.0,3.0,4.0,5.0,6.0];
 if retained(&mut c,2.0,1.0)!=1.0||c[0]!=3.0||c[4]!=11.0{return 3;}
 0
}
"#);
    let hue=packaged_hue();
    let (status,payload)=fixture.cli(&hue,&["ir","main.hue","--cranelift","--target-cpu","native","--release"]);
    assert!(status.status.success(),"{payload:#}");
    let dump=payload["ir"].as_str().unwrap();
    let body=|name:&str|dump.split_once(&format!("; {name} (hue_f")).unwrap().1.split("\n; ").next().unwrap();
    if std::arch::is_x86_feature_detected!("fma"){
        let update=body("update");
        assert!(!update.contains("explicit_slot")&&!update.contains(" = call "),"{update}");
        assert_eq!(update.matches(" = fma").count(),2,"{update}");
        assert!(body("shifted").contains("explicit_slot"));
        assert!(body("retained").contains("explicit_slot"));
        let (status,payload)=fixture.cli(&hue,&["ir","main.hue","--cranelift","--target-cpu","native","--release","--no-storage-elision"]);
        assert!(status.status.success(),"{payload:#}");
        let dump=payload["ir"].as_str().unwrap();
        let unfused=dump.split_once("; update (hue_f").unwrap().1.split("\n; ").next().unwrap();
        assert!(unfused.contains("explicit_slot"),"{unfused}");
    }
    for backend in ["cranelift","c"]{
        let out=format!("{backend}-fusion.exe");
        let (status,payload)=fixture.cli(&hue,&["build","main.hue","--out",&out,"--backend",backend,"--target-cpu","native","--release","--clean"]);
        assert!(status.status.success(),"{payload:#}");
        assert_eq!(Command::new(fixture.0.join(out)).status().unwrap().code(),Some(0));
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn native_cpu_byte_swizzle_matches_unsigned_scalar_oracle_all_shapes() {
    let mut src=String::from("use std::simd::Simd;use std::simd::Mask;\n");
    let mut main=String::from("fn main()->i32{\n");
    for n in 1usize..=64{
        let data=(0..n).map(|i|(i+1).to_string()).collect::<Vec<_>>().join(",");
        src.push_str(&format!("fn run{n}()->i32{{let v:Simd<u8;{n}>=Simd::from_array([{data}]);\n"));
        let groups=if [16,32,64].contains(&n){256/n}else{4};
        for k in 0..groups{
            let indices=(0..n).map(|i|if [16,32,64].contains(&n){k*n+i}else{[0,1,15,16,17,31,32,63,64,127,128,255][(i+k*3)%12]}).collect::<Vec<_>>();
            let idx=indices.iter().map(usize::to_string).collect::<Vec<_>>().join(",");
            let expected=indices.iter().map(|i|if *i<n{i+1}else{0}.to_string()).collect::<Vec<_>>().join(",");
            src.push_str(&format!("let idx{k}:Simd<u8;{n}>=Simd::from_array([{idx}]);let want{k}:Simd<u8;{n}>=Simd::from_array([{expected}]);if !Mask::all(Simd::eq(Simd::swizzle_dyn(v,idx{k}),want{k})){{return 1;}}\n"));
        }
        src.push_str("0\n}\n");main.push_str(&format!("if run{n}()!=0{{return {n};}}\n"));
    }
    main.push_str("0\n}\n");src.push_str(&main);
    let fixture=Fixture::new(&src);let hue=packaged_hue();
    for cpu in ["baseline","native"]{
        let output=format!("swizzle-{cpu}.exe");
        let(status,payload)=fixture.cli(&hue,&["build","main.hue","--out",&output,"--backend","cranelift","--target-cpu",cpu,"--release","--clean"]);
        assert!(status.status.success(),"{payload:#}");
        assert_eq!(Command::new(fixture.0.join(output)).status().unwrap().code(),Some(0));
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn conditional_boolean_tree_has_no_intermediate_boolean_join() {
    let fixture=Fixture::new(r#"
        fn compare(a:f32,b:f32,c:f32,d:f32)->i32 {
            if a>=0.0 && b<1.0 && (c>2.0 || !(d<=3.0)) { return 1; }
            0
        }
        fn main()->i32 { compare(0.5,0.5,4.0,0.0)-1 }
    "#);
    let check=Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let code=native::emit_cranelift(&check,false,true).unwrap().code.ir.unwrap();
    let compare=code.split_once("; compare (").unwrap().1.split("\n; ").next().unwrap();
    assert_eq!(compare.matches("fcmp").count(),4,"{compare}");
    assert!(!compare.lines().any(|line| line.starts_with("block") && line.contains(": i8)")),"{compare}");
}

#[test]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn direct_short_circuit_terminators_preserve_skipped_loads_and_side_effects() {
    let fixture=Fixture::new(r#"
        fn mark(out:&mut u32)->bool { *out=7; true }
        fn choose(flag:bool,out:&mut u32)->i32 {
            if mark(out) && flag { return 1; }
            0
        }
        fn choose_or(flag:bool,out:&mut u32)->i32 {
            if mark(out) || flag { return 1; }
            0
        }
        fn guarded(xs:&[u32],index:usize)->i32 {
            if index<xs.len() && xs[index]>10 { return 1; }
            0
        }
        fn main()->i32 {
            let mut out:u32=2;
            if choose(false,&mut out)!=0 || out!=7 {return 1;}
            if choose_or(true,&mut out)!=1 || out!=7 {return 2;}
            if choose(true,&mut out)!=1 || out!=7 {return 3;}
            let xs:[u32;2]=[15,4];
            if guarded(&xs,18446744073709551615)!=0 || guarded(&xs,0)!=1 || guarded(&xs,1)!=0 {return 4;}
            0
        }
    "#);
    compare_native(&fixture,0);
}

const PACKED_FILTER: &str = r#"
use C "driver.c";
#[abi(C)]
struct Frame { x:[f32;1027], y:[f32;1027], hits:[u32;1027] }
trusted ffi export fn query(p:^mut Frame, origin:usize)->usize
 req:[Writable(p,1),Initialized(p,1), origin<1027]
{
 let f=p.as_mut(); let ox=(*f).x[origin];let oy=(*f).y[origin];
 let mut i:usize=0;let mut n:usize=0;
 while i<1027 inv:[i<=1027,n<=i] {
  let dx=(*f).x[i]-ox;let dy=(*f).y[i]-oy;
  if dx>=-5.0 && dx<=5.0 && dy>=-9.0 && dy<=9.0 {
   (*f).hits[n]=u32(i);n+=1;
  }
  i+=1;
 }
 n
}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32 {exercise()}
"#;

const PACKED_FILTER_DRIVER:&str=r#"
#include <stdint.h>
#include <stddef.h>
#include <math.h>
typedef struct {float x[1027],y[1027];uint32_t hits[1027];} Frame;
extern size_t query(Frame*,size_t);
static Frame f;
int32_t exercise(void){
 for(unsigned pattern=0;pattern<16;pattern++) {
  for(unsigned i=0;i<1027;i++) {f.x[i]=(pattern&(1u<<(i%4)))?5.f:6.f;f.y[i]=0.f;f.hits[i]=0xa5a5a5a5u;}
  f.x[0]=0.f;f.y[0]=0.f;
  f.y[5]=NAN;f.x[6]=INFINITY;f.y[7]=-INFINITY;
  f.x[8]=-5.f;f.y[8]=-9.f;f.x[9]=-5.25f;f.y[10]=-9.25f;f.x[11]=-0.f;
  size_t expected=0;uint32_t gold[1027];
  for(unsigned i=0;i<1027;i++){float dx=f.x[i],dy=f.y[i];if(dx>=-5.f&&dx<=5.f&&dy>=-9.f&&dy<=9.f)gold[expected++]=i;}
  size_t got=query(&f,0);if(got!=expected)return 1;
  for(size_t i=0;i<got;i++)if(f.hits[i]!=gold[i])return 2;
  for(size_t i=got;i<1027;i++)if(f.hits[i]!=0xa5a5a5a5u)return 3;
 }
 return 0;
}
"#;
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn verified_record_filter_vectorizes_only_exact_compaction(){
 let fixture=Fixture::new(PACKED_FILTER);fixture.write("driver.c",PACKED_FILTER_DRIVER);
 let check=Session::default().check(&fixture.0,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
 let release=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
 let query=release.split_once("; query (").unwrap().1.split("\n; ").next().unwrap();
 assert!(query.contains("load.f32x4")&&query.contains("vhigh_bits")&&query.contains("ctz"),"{query}");
 let dev=native::emit_cranelift(&check,false,true).unwrap().code.ir.unwrap();assert!(!dev.contains("load.f32x4"));
 // An asymmetric condition still vectorizes with its original comparisons.
 fixture.write("main.hue",&PACKED_FILTER.replace("dx>=-5.0","dx>=-4.0").replace("dy>=-9.0","dy>=-8.0"));
 let check=Session::default().check(&fixture.0,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
 let asym=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();assert!(asym.contains("load.f32x4"));
 // Changing which value is collected must not accidentally select the new lowering.
 let other=PACKED_FILTER.replace("u32(i);n+=1;","u32(n);n+=1;");fixture.write("main.hue",&other);
 let check=Session::default().check(&fixture.0,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
 let code=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();assert!(!code.contains("load.f32x4"));
}
#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn verified_record_filter_all_masks_and_exact_tail_match_oracle(){
 // Cover each vector remainder at small branchy sizes, plus a large body.
 for extent in [17,18,19,20,1027] {
     let source=PACKED_FILTER.replace("1027",&extent.to_string());
     let driver=PACKED_FILTER_DRIVER.replace("1027",&extent.to_string());
     let fixture=Fixture::new(&source);fixture.write("driver.c",&driver);compare_native(&fixture,0);
 }
}

fn packed_record_scan_source(fields:usize, subtract:bool)->String {
    let names:Vec<_>=["x","y","z","w"][..fields].to_vec();
    let declaration=names.iter().map(|n|format!("{n}:f32")).collect::<Vec<_>>().join(",");
    let update=names.iter().enumerate().map(|(i,n)|format!("{n}:sum.{n}{}v.{n}",if subtract&&i==0{"-"}else{"+"})).collect::<Vec<_>>().join(",");
    let record=|x:&str,other:&str|format!("V{{{}}}",names.iter().enumerate().map(|(i,n)|format!("{n}:{}",if i==0{x}else{other})).collect::<Vec<_>>().join(","));
    let src=[record("16777216.0","0.5"),record("1.0","0.5"),record("-16777216.0","0.5"),record("1.0","0.5")].join(",");
    let sentinel=record("99.0","99.0");let dst=std::iter::repeat_n(sentinel,5).collect::<Vec<_>>().join(",");
    let tests=names.iter().enumerate().map(|(i,n)|format!("dst[3].{n}!={}",if i==0{"1.0"}else{"2.0"})).chain(names.iter().map(|n|format!("dst[4].{n}!=99.0"))).collect::<Vec<_>>().join(" || ");
    format!(r#"
        struct V{{{declaration}}}
        fn scan(src:&[V],dst:&mut [V]) req:[src.len()>0,dst.len()>0,dst.len()<=src.len(),Disjoint(src,src.len(),dst,dst.len())] {{
            let mut sum=src[0];dst[0]=sum;
            for i in 1..dst.len() {{let v=src[i];sum=V{{{update}}};dst[i]=sum;}}
        }}
        fn main()->i32 {{let src=[{src}];let mut dst=[{dst}];scan(&src,dst[0..4]);if {tests} {{return 1;}}0}}
    "#)
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn packed_record_prefix_scan_elides_materialization_and_exact_payload(){
 for fields in 2..=4 {
    let fixture=Fixture::new(&packed_record_scan_source(fields,false));let check=Session::default().check(&fixture.0,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let code=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();let scan=code.split_once("; scan (").unwrap().1.split("\n; ").next().unwrap();
    assert!(scan.contains("fadd")&&scan.contains("f32x4")&&!scan.contains("stack_addr"),"{fields}: {scan}");
    if fields<4{assert!(!scan.contains("load.f32x4")&&scan.contains("load.f64"),"{scan}");}
    if fields==3{assert!(scan.contains("load.f32")&&scan.contains("insertlane"),"{scan}");}
    fixture.write("main.hue",&packed_record_scan_source(fields,true));let check=Session::default().check(&fixture.0,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let code=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();let scan=code.split_once("; scan (").unwrap().1.split("\n; ").next().unwrap();assert!(!scan.contains("f32x4"),"{scan}");
 }
}
#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn packed_record_prefix_scan_preserves_order_and_untouched_tail(){
 for fields in 2..=4{let fixture=Fixture::new(&packed_record_scan_source(fields,false));compare_native(&fixture,0);}
}

const RECORD_SNAPSHOT:&str=r#"
struct Pair {a:u32,b:u32}
fn capture(p:&mut Pair, which:bool)->u32 {
 let snapshot=*p;
 (*p).a=99;(*p).b=88;
 if which {return snapshot.a;}
 snapshot.b
}
fn borrow_snapshot(p:&Pair)->u32 {
 let snapshot=*p;
 let field=&snapshot.a;
 *field
}
fn main()->i32 {
 let mut p=Pair{a:7,b:11};
 if capture(&mut p,true)!=7 || p.a!=99 || p.b!=88 {return 1;}
 p=Pair{a:13,b:17};
 if capture(&mut p,false)!=17 || p.a!=99 || p.b!=88 {return 2;}
 if borrow_snapshot(&p)!=99 {return 3;}
 0
}
"#;
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn scalarized_immutable_record_keeps_snapshot_before_alias_write(){
 let fixture=Fixture::new(RECORD_SNAPSHOT);let check=Session::default().check(&fixture.0,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
 let code=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
 let capture=code.split_once("; capture (").unwrap().1.split("\n; ").next().unwrap();assert!(!capture.contains("stack_addr")&&!capture.contains("explicit_slot"),"{capture}");
 let borrow=code.split_once("; borrow_snapshot (").unwrap().1.split("\n; ").next().unwrap();assert!(borrow.contains("stack_addr"),"{borrow}");
 let dev=native::emit_cranelift(&check,false,true).unwrap().code.ir.unwrap();let before=dev.split_once("; capture (").unwrap().1.split("\n; ").next().unwrap();assert!(before.contains("stack_addr"));
}
#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn immutable_record_scalarization_matches_snapshot_on_both_backends(){let fixture=Fixture::new(RECORD_SNAPSHOT);compare_native(&fixture,0);}

fn mutable_record_fixture() -> Fixture {
    let fields = (0..32).map(|i|format!("f{i}:u32")).collect::<Vec<_>>().join(",");
    let init = (0..32).map(|i|format!("f{i}:{}",i+1)).collect::<Vec<_>>().join(",");
    Fixture::new(&format!(r#"
struct Wide {{{fields}}}
fn mutate(p:&mut Wide, which:bool)->u32 {{
    let mut snapshot=*p;
    snapshot.f0=snapshot.f0.bit_xor(7);
    (*p).f0=99; (*p).f31=88;
    if which {{snapshot.f31=21;}}
    snapshot.f0.bit_xor(snapshot.f31)
}}
fn address(p:&Wide)->u32 {{let mut s=*p;s.f0=77;let r=&s.f0;*r}}
fn whole(p:&Wide,q:&Wide)->u32 {{let mut s=*p;s=*q;s.f0}}
fn main()->i32 {{
    let mut p=Wide{{{init}}};
    if mutate(&mut p,true)!=19 || p.f0!=99 || p.f31!=88 {{return 1;}}
    p=Wide{{{init}}};
    if mutate(&mut p,false)!=38 || p.f0!=99 || p.f31!=88 {{return 2;}}
    if address(&p)!=77 {{return 3;}}
    let q=Wide{{{init}}};if whole(&p,&q)!=1 {{return 4;}}
    0
}}
"#))
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn mutable_sparse_record_scalarization_preserves_independent_updates() {
    let fixture=mutable_record_fixture();let check=Session::default().check(&fixture.0,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let code=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let body=code.split_once("; mutate (").unwrap().1.split("\n; ").next().unwrap();assert!(!body.contains("stack_addr")&&!body.contains("explicit_slot"),"{body}");
    for name in ["address","whole"] {let body=code.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();assert!(body.contains("stack_addr"),"{name}: {body}");}
    let baseline=native::emit_cranelift_with_options(&check,true,true,native::Optimizations{storage_elision:false,..Default::default()}).unwrap().code.ir.unwrap();let body=baseline.split_once("; mutate (").unwrap().1.split("\n; ").next().unwrap();assert!(body.contains("stack_addr"),"{body}");
}
#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn mutable_sparse_record_scalarization_matches_both_backends(){compare_native(&mutable_record_fixture(),0);}

fn packed_snapshot_fixture() -> Fixture {
    let fixture=Fixture::new(include_str!("fixtures/packed_snapshot/main.hue"));
    fixture.write("driver.c",include_str!("fixtures/packed_snapshot/driver.c"));
    fixture
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn packed_record_snapshot_uses_exact_words_without_address_exposure() {
    let fixture=packed_snapshot_fixture();
    let check=Session::default().check(&fixture.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let code=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let capture=code.split_once("; capture (").unwrap().1.split("\n; ").next().unwrap();
    assert!(!capture.contains("stack_addr")&&!capture.contains("explicit_slot"),"{capture}");
    let borrow=code.split_once("; borrow_capture (").unwrap().1.split("\n; ").next().unwrap();
    assert!(borrow.contains("stack_addr"),"{borrow}");
    for options in [native::Optimizations{storage_elision:false,..Default::default()},native::Optimizations{instrument_trust:true,..Default::default()}] {
        let fallback=native::emit_cranelift_with_options(&check,true,true,options).unwrap().code.ir.unwrap();
        let capture=fallback.split_once("; capture (").unwrap().1.split("\n; ").next().unwrap();
        assert!(capture.contains("stack_addr"),"{capture}");
    }
}
#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn packed_record_snapshot_preserves_padding_fields_and_source_mutation() {
    let fixture=packed_snapshot_fixture();
    compare_native(&fixture,0);
}

#[test]
fn portable_simd_endian_bytes_reject_invalid_shapes_and_prove_bits(){
 let fixture=Fixture::new(include_str!("../examples/portable_simd_bytes/main.hue"));let result=Session::default().check(&fixture.0,Settings::default());assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
 for fragment in [
   "fn bad(v:Simd<u32;17>){let a=Simd::to_le_bytes(v);}",
   "fn bad(v:Simd<u8;5>)->Simd<u16;3>{Simd::from_be_bytes(v)}",
   "fn bad(v:Simd<i8;4>)->Simd<u32;1>{Simd::from_le_bytes(v)}",
   "fn bad(v:Simd<^u32;2>){let a=Simd::to_ne_bytes(v);}",
   "fn bad(v:Simd<u8;8>)->Simd<^u32;1>{Simd::from_ne_bytes(v)}",
 ]{let fixture=Fixture::new(&format!("use std::simd::Simd;\n{fragment}\nfn main(){{}}"));let check=Session::default().check(&fixture.0,Settings::default());assert!(!check.diagnostics.is_empty(),"accepted {fragment}");}
}

fn simd_byte_oracle_source(arrays:bool)->String{
 let mut source=String::from("use std::simd::{Simd,Mask};\n");let mut main=String::from("fn main()->i32{\n");let mut case=0;
 for (ty,width) in [("u8",1usize),("i8",1),("u16",2),("i16",2),("u32",4),("i32",4),("f32",4),("u64",8),("i64",8),("f64",8)]{
    let float=ty.starts_with('f');let signed=ty.starts_with('i');let raw_ty=format!("u{}",width*8);
    for n in 1..=if arrays{64}else{64/width} {
        if arrays && n*width<=64 && ![1,3,64/width].contains(&n){continue;}
        case+=1;let m=n*width;
        let mask=if width==8{u64::MAX}else{(1u64<<(width*8))-1};
        let raw=(0..n).map(|i|match (float,width,i%8){(true,4,0)=>0x7fc00001,(true,4,1)=>0x80000000,(true,4,2)=>0x7f800000,(true,8,0)=>0x7ff8000000000001,(true,8,1)=>0x8000000000000000,(true,8,2)=>0x7ff0000000000000,(_,_,0)=>0,(_,_,1)=>mask,(_,_,2)=>1u64<<(width*8-1),_=>0x0102030405060708u64.wrapping_mul((i+1) as u64)&mask}).collect::<Vec<_>>();
        let input=raw.iter().map(|&v|if signed&&v&(1u64<<(width*8-1))!=0{(v as i128-(1i128<<(width*8))).to_string()}else{v.to_string()}).collect::<Vec<_>>().join(",");
        source.push_str(&format!("fn bytes{case}(a:Simd<{ty};{n}>)->i32{{\n"));
        for (j,order) in ["le","be","ne"].into_iter().enumerate(){
            let oracle=raw.iter().flat_map(|v|{let bytes=v.to_le_bytes();let mut slice=bytes[..width].to_vec();if order=="be" || order=="ne"&&cfg!(target_endian="big"){slice.reverse();}slice}).map(|v|v.to_string()).collect::<Vec<_>>();
            if arrays {
                source.push_str(&format!("let b{j}=Simd::to_{order}_byte_array(a);\n"));
                for (chunk,expected) in oracle.chunks(64).enumerate(){let begin=chunk*64;let end=begin+expected.len();let count=expected.len();let oracle=expected.join(",");source.push_str(&format!("let got{j}_{chunk}:Simd<u8;{count}> = Simd::from_slice(b{j}[{begin}..{end}]);let expect{j}_{chunk}:Simd<u8;{count}> = Simd::from_array([{oracle}]);if !Mask::all(Simd::eq(got{j}_{chunk},expect{j}_{chunk})){{return 1;}}\n"));}
                source.push_str(&format!("let r{j}:Simd<{ty};{n}> = Simd::from_{order}_byte_array(b{j});\n"));
            }else{let oracle=oracle.join(",");source.push_str(&format!("let b{j}=Simd::to_{order}_bytes(a);let expect{j}:Simd<u8;{m}> = Simd::from_array([{oracle}]);if !Mask::all(Simd::eq(b{j},expect{j})){{return 1;}}let r{j}:Simd<{ty};{n}> = Simd::from_{order}_bytes(b{j});\n"));}
            if float{source.push_str(&format!("if !Mask::all(Simd::eq(Simd::to_bits(r{j}),Simd::to_bits(a))){{return 2;}}\n"));}else{source.push_str(&format!("if !Mask::all(Simd::eq(r{j},a)){{return 2;}}\n"));}
        }
        source.push_str("0\n}\n");
        if float{main.push_str(&format!("let a{case}:Simd<{raw_ty};{n}> = Simd::from_array([{input}]);if bytes{case}(Simd::from_bits(a{case}))!=0{{return 1;}}\n"));}else{main.push_str(&format!("let a{case}:Simd<{ty};{n}> = Simd::from_array([{input}]);if bytes{case}(a{case})!=0{{return 1;}}\n"));}
    }
 }
 assert_eq!(case,if arrays{406}else{264});main.push_str("0\n}\n");source.push_str(&main);source
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_endian_bytes_match_scalar_oracle_all_fitting_shapes(){compare_native(&Fixture::new(&simd_byte_oracle_source(false)),0);}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_byte_arrays_match_scalar_oracle_all_wide_shapes(){compare_native(&Fixture::new(&simd_byte_oracle_source(true)),0);}
#[test]
fn portable_simd_mask_clamp_requires_proof(){
 for fragment in [
  "fn bad(a:Mask<i32;3>,b:Mask<i32;3>,c:Mask<i32;3>)->Mask<i32;3>{Mask::clamp(a,b,c)}",
  "fn bad(a:Mask<i32;3>)->Mask<i32;3>{let b:Mask<i32;3> = Mask::splat(true);let c:Mask<i32;3> = Mask::splat(false);Mask::clamp(a,b,c)}",
  "fn bad(a:Mask<i32;3>,b:Mask<i32;3>,c:Mask<i32;3>){#[assert(Mask::to_bitmask(Mask::clamp(a,b,c))==0)];}",
 ]{let f=Fixture::new(&format!("use std::simd::Mask;\n{fragment}\nfn main(){{}}"));let r=Session::default().check(&f.0,Settings::default());assert!(r.diagnostics.iter().any(|d|d.code=="HUE-M007" && d.message.contains("ordered")),"missing clamp diagnostic for {fragment}: {:#?}",r.diagnostics);}
 let f=Fixture::new(r#"use std::simd::Mask;
 fn main(){let a:Mask<i32;3> = Mask::from_bitmask(5);let b:Mask<i32;3> = Mask::from_bitmask(2);
 #[assert(Mask::to_bitmask(Mask::simd_eq(a,b))==0)];
 #[assert(Mask::to_bitmask(Mask::simd_lt(a,b))==2)];
 #[assert(Mask::to_bitmask(Mask::simd_ge(a,b))==5)];
 #[assert(Mask::to_bitmask(Mask::clamp_or(a,a,b,b))==0)];
 let lo:Mask<i32;3> = Mask::splat(false);
 let valid=Mask::clamp(a,lo,a); #[assert(Mask::to_bitmask(valid)==5)];
 #[assert(Mask::to_bitmask(Mask::clamp(a,lo,a))==5)];
 }"#);
 let r=Session::default().check(&f.0,Settings::default());assert!(r.diagnostics.is_empty(),"{:#?}",r.diagnostics);
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_mask_comparisons_clamp_scalar_oracle(){
 let mut src=String::from(r#"use std::simd::{Mask,Simd};
fn step(counter:&mut i32)->Mask<i32;3>{
 if *counter==0 {*counter=1;Mask::from_bitmask(0)}
 else if *counter==1 {*counter=2;Mask::from_bitmask(7)}
 else if *counter==2 {*counter=3;Mask::from_bitmask(0)}
 else {*counter=4;Mask::from_bitmask(5)}
}
"#);
 let mut main=String::from(r#"fn main()->i32{
 let mut counter=0;
 let cmp=Mask::simd_lt(step(&mut counter),step(&mut counter));
 if counter!=2||Mask::to_bitmask(cmp)!=7{return 100;}
 counter=0;
 let c=Mask::clamp_or(step(&mut counter),step(&mut counter),step(&mut counter),step(&mut counter));
 if counter!=4||Mask::to_bitmask(c)!=5{return 101;}
"#);
 let mut case=0;
 for lane in ["u8","i8","u16","i16","u32","i32","f32","u64","i64","f64"]{
  for n in [1,3,4,16,17,64]{
   case+=1;
   src.push_str(&format!(r#"
fn test{case}(a:Mask<{lane};{n}>,b:Mask<{lane};{n}>,lo:Mask<{lane};{n}>,hi:Mask<{lane};{n}>,fallback:Mask<{lane};{n}>,expected:[usize;9])->i32{{
 let zero:Mask<{lane};{n}> = Mask::splat(false);
 let f=Mask::clamp_or(a,lo,hi,fallback);
 if Mask::to_bitmask(Mask::simd_eq(a,b))!=expected[0]||Mask::to_bitmask(Mask::simd_ne(a,b))!=expected[1]||
 Mask::to_bitmask(Mask::simd_lt(a,b))!=expected[2]||Mask::to_bitmask(Mask::simd_le(a,b))!=expected[3]||
 Mask::to_bitmask(Mask::simd_gt(a,b))!=expected[4]||Mask::to_bitmask(Mask::simd_ge(a,b))!=expected[5]||
 Mask::to_bitmask(Mask::simd_min(a,b))!=expected[6]||Mask::to_bitmask(Mask::simd_max(a,b))!=expected[7]||
 Mask::to_bitmask(f)!=expected[8]||Mask::to_bitmask(Mask::clamp(a,b,b))!=Mask::to_bitmask(b)||Mask::to_bitmask(Mask::simd_clamp(a,zero,b))!=expected[6]{{return 1;}}
 0
}}
"#));
   let all=if n==64{u64::MAX}else{(1u64<<n)-1};
   for (k,(a,b,lo,hi,f)) in [(0,all,all,0,0),(all,0,all,0,all),(all,all,0,all,0),(0,0,0,0,all),(0xa5a5a5a5a5a5a5a5&all,0x6666666666666666&all,0xcccccccccccccccc&all,0x8888888888888888&all,0x5555555555555555&all)].into_iter().enumerate(){
    let mut bits=[0u64;9];
    for i in 0..n{let x=(a>>i)&1!=0;let y=(b>>i)&1!=0;let l=(lo>>i)&1!=0;let h=(hi>>i)&1!=0;let fallback=(f>>i)&1!=0;for(j,v)in [x==y,x!=y,x<y,x<=y,x>y,x>=y,x.min(y),x.max(y),if l>h{fallback}else{x.clamp(l,h)}].into_iter().enumerate(){if v{bits[j]|=1u64<<i;}}}
    let expected=bits.iter().map(|v|v.to_string()).collect::<Vec<_>>().join(",");
    main.push_str(&format!("let a{case}_{k}:Mask<{lane};{n}> = Mask::from_bitmask({a});let b{case}_{k}:Mask<{lane};{n}> = Mask::from_bitmask({b});let l{case}_{k}:Mask<{lane};{n}> = Mask::from_bitmask({lo});let h{case}_{k}:Mask<{lane};{n}> = Mask::from_bitmask({hi});let f{case}_{k}:Mask<{lane};{n}> = Mask::from_bitmask({f});if test{case}(a{case}_{k},b{case}_{k},l{case}_{k},h{case}_{k},f{case}_{k},[{expected}])!=0{{return {case};}}\n"));
   }
  }
 }
 main.push_str("let x:Simd<i32;3> = Simd::from_array([1,2,3]);let y:Simd<i32;3> = Simd::from_array([3,2,1]);let v=Simd::simd_min(x,y);if Mask::to_bitmask(Simd::simd_eq(x,y))!=2||Simd::extract(v,0)!=1||Simd::extract(v,2)!=1{return 99;}0\n}\n");
 src.push_str(&main);compare_native(&Fixture::new(&src),0);
}
fn parallel_codegen_fixture() -> Fixture {
    let mut source=String::from("use std::simd::Simd;\nstatic bias:i32 = -7;\n");
    for i in 0..160{
        source.push_str(&format!("fn sample_{i}(n:i32)->i32 req:[n>=0,n<=100]{{let p=n+bias; p+{i}}}\n"));
    }
    source.push_str("fn wave(x:f64)->f64{let a:Simd<f64;2> = Simd::splat(x);let b=Simd::sin(a);Simd::extract(b,0)}\nfn main()->i32{\n");
    for i in 0..160{
        source.push_str(&format!("if sample_{i}(10)!={}{{return 1;}}\n",i+3));
    }
    source.push_str("if wave(0.0)!=0.0{return 2;}0\n}\n");
    Fixture::new(&source)
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn parallel_codegen_preserves_text_and_relocations(){
    use object::{Object,ObjectSection,ObjectSymbol,SectionKind,RelocationTarget};
    let f=parallel_codegen_fixture();
    let check=Session::default().check(&f.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let serial=native::emit_cranelift_build(&check,true,native::Optimizations::default(),false,None,1).unwrap();
    let parallel=native::emit_cranelift_build(&check,true,native::Optimizations::default(),false,None,8).unwrap();
    assert!(serial.foreign.functions>=128);
    assert_eq!(serial.code.codegen_workers,1);
    if std::thread::available_parallelism().map_or(1,usize::from)>1{
        assert!(parallel.code.codegen_workers>1);
    }
    assert_eq!(serial.foreign.functions,parallel.foreign.functions);
    let snapshot=|bytes:&[u8]|{
        let file=object::File::parse(bytes).unwrap();
        file.sections().filter(|s|s.kind()==SectionKind::Text).map(|s|{
            let relocs=s.relocations().map(|(at,r)|{
                let name=match r.target(){
                    RelocationTarget::Symbol(id)=>file.symbol_by_index(id).unwrap().name().unwrap_or("").to_owned(),
                    RelocationTarget::Section(id)=>file.section_by_index(id).unwrap().name().unwrap_or("").to_owned(),
                    other=>format!("{other:?}"),
                };
                (at,name,format!("{:?}/{:?}",r.kind(),r.encoding()),r.size(),r.addend())
            }).collect::<Vec<_>>();
            (s.name().unwrap().to_owned(),s.data().unwrap().to_vec(),relocs)
        }).collect::<Vec<_>>()
    };
    assert_eq!(snapshot(&serial.code.bytes),snapshot(&parallel.code.bytes),"machine code or relocations changed");
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn parallel_codegen_native_jobs_and_cache_are_equivalent(){
    let f=parallel_codegen_fixture();let hue=packaged_hue();
    for profile in [false,true]{
        let mut outputs=Vec::new();
        for jobs in ["1","8"]{
            let name=format!("jobs-{profile}-{jobs}.exe");
            let mut args=vec!["build","main.hue","--backend","cranelift","--out",&name,"--jobs",jobs,"--clean"];
            if profile{args.push("--release");}
            let (output,r)=f.cli(&hue,&args);assert!(output.status.success(),"{r:#}");
            assert_eq!(Command::new(f.0.join(&name)).status().unwrap().code(),Some(0));
            outputs.push(r["native"]["output_bytes"].clone());
        }
        assert_eq!(outputs[0],outputs[1]);
    }
    let (a,cold)=f.cli(&hue,&["build","main.hue","--backend","cranelift","--out","first.exe","--release","--jobs","1","--shared-cache","isolated-cache"]);
    assert!(a.status.success(),"{cold:#}");assert_eq!(cold["native"]["cranelift_cache_hit"],false);
    let (b,warm)=f.cli(&hue,&["build","main.hue","--backend","cranelift","--out","second.exe","--release","--jobs","8","--shared-cache","isolated-cache"]);
    assert!(b.status.success(),"{warm:#}");assert_eq!(warm["native"]["cranelift_cache_hit"],true);
    assert_eq!(warm["native"]["cranelift_codegen_workers"],0);assert_eq!(Command::new(f.0.join("second.exe")).status().unwrap().code(),Some(0));
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn incremental_stencils_reuse_unchanged_functions_after_edit(){
    let f=parallel_codegen_fixture();let hue=packaged_hue();
    let build=|name:&str,extra:&[&str]|{
        let mut args=vec!["build","main.hue","--backend","cranelift","--out",name,"--release","--jobs","8","--shared-cache","isolated-cache"];
        args.extend_from_slice(extra);
        let (o,r)=f.cli(&hue,&args);assert!(o.status.success(),"{r:#}");
        assert_eq!(Command::new(f.0.join(name)).status().unwrap().code(),Some(0));r
    };
    let first=build("first.exe",&[]);
    assert_eq!(first["native"]["cranelift_cache_hit"],false);
    let emitted=first["native"]["cranelift_function_cache_hits"].as_u64().unwrap()+first["native"]["cranelift_function_cache_misses"].as_u64().unwrap();
    assert!(emitted>=128,"retain a large real native-code cache stress case: {first:#}");
    assert!(first["native"]["cranelift_function_cache_misses"].as_u64().unwrap()>0);
    let source=fs::read_to_string(f.0.join("main.hue")).unwrap();
    let edited=source.replace("p+7}","p+8}").replace("sample_7(10)!=10","sample_7(10)!=11");
    assert_ne!(source,edited);f.write("main.hue",&edited);
    let changed=build("edited.exe",&[]);
    assert_eq!(changed["native"]["cranelift_cache_hit"],false);
    let hits=changed["native"]["cranelift_function_cache_hits"].as_u64().unwrap();
    let misses=changed["native"]["cranelift_function_cache_misses"].as_u64().unwrap();
    // Inlined dead helpers no longer have machine stencils. Reuse every
    // unchanged *emitted* body (at most helper and caller are edited).
    assert_eq!(hits+misses,emitted,"{changed:#}");
    assert!(hits>=emitted.saturating_sub(2),"{changed:#}");
    assert!(changed["native"]["cranelift_function_cache_misses"].as_u64().unwrap()>0,"{changed:#}");
    f.write("main.hue",&source);
    let old=build("undo.exe",&[]);assert_eq!(old["native"]["cranelift_cache_hit"],true);
    assert_eq!(old["native"]["cranelift_function_cache_hits"],0);
    let pack=f.0.join("isolated-cache/cranelift-stencils-v1/stencils.pack");
    let before=fs::read(&pack).unwrap();
    let clean=build("clean.exe",&["--clean"]);
    assert_eq!(clean["native"]["cranelift_function_cache_hits"],0);
    assert_eq!(clean["native"]["cranelift_function_cache_misses"],0);
    assert_eq!(fs::read(&pack).unwrap(),before);
    let mut damaged=before.clone();*damaged.last_mut().unwrap()^=0xff;
    fs::write(&pack,&damaged).unwrap();
    let another=source.replace("p+7}","p+9}").replace("sample_7(10)!=10","sample_7(10)!=12");
    f.write("main.hue",&another);
    let recovered=build("recovered.exe",&[]);
    assert_eq!(recovered["native"]["cranelift_cache_hit"],false);
    assert!(recovered["native"]["cranelift_function_cache_misses"].as_u64().unwrap()>=emitted.saturating_sub(2),"{recovered:#}");
    assert_ne!(fs::read(&pack).unwrap(),damaged);
    let (status,dev)=f.cli(&hue,&["build","main.hue","--backend","cranelift","--out","dev.exe","--jobs","8","--shared-cache","isolated-cache"]);
    assert!(status.status.success(),"{dev:#}");
    assert_eq!(Command::new(f.0.join("dev.exe")).status().unwrap().code(),Some(0));
    assert!(dev["native"]["cranelift_function_cache_misses"].as_u64().unwrap()>100,"{dev:#}");
    let native=build("native.exe",&["--target-cpu","native"]);
    assert_eq!(native["native"]["cranelift_cache_hit"],false);
    // CPU feature specialization is part of upstream cache identity. On a
    // baseline-only host the feature set may be identical, so just validate
    // the native result and any advertised native feature change.
    if native["native"]["cpu_features"].as_array().is_some_and(|v|!v.is_empty()){
        assert!(native["native"]["cranelift_function_cache_misses"].as_u64().unwrap()>=emitted.saturating_sub(2),"{native:#}");
    }
    // Cached machine code cannot authorize a changed, false call contract.
    let before=fs::read(&pack).unwrap();
    f.write("main.hue",&another.replacen("req:[n>=0,n<=100]","req:[n>=0,n<=0]",1));
    let (status,bad)=f.cli(&hue,&["build","main.hue","--backend","cranelift","--out","invalid.exe","--release","--shared-cache","isolated-cache"]);
    assert!(!status.status.success(),"{bad:#}");
    assert!(!f.0.join("invalid.exe").exists());assert_eq!(fs::read(pack).unwrap(),before);
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn incremental_stencil_rebinds_foreign_call_targets(){
    let source=r#"use C "bridge.c";
trusted ffi fn left()->i32 effects:[];
trusted ffi fn right()->i32 effects:[];
fn main()->i32{left()}"#;
    let f=Fixture::new(source);
    f.write("bridge.c","int left(void){return 7;} int right(void){return 9;}");
    let hue=packaged_hue();
    let build=|name:&str,expect:i32|{
        let (o,r)=f.cli(&hue,&["build","main.hue","--backend","cranelift","--out",name,"--release","--shared-cache","isolated-cache"]);
        assert!(o.status.success(),"{r:#}");
        assert_eq!(Command::new(f.0.join(name)).status().unwrap().code(),Some(expect));r
    };
    let first=build("left.exe",7);assert_eq!(first["native"]["cranelift_cache_hit"],false);
    f.write("main.hue",&source.replace("{left()}","{right()}"));
    let next=build("right.exe",9);assert_eq!(next["native"]["cranelift_cache_hit"],false);
    assert!(next["native"]["cranelift_function_cache_hits"].as_u64().unwrap()>0,"{next:#}");
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_contiguous_raw_transfers_match_native() {
    compare_native(&Fixture::new(include_str!("../examples/portable_simd_contiguous_raw/main.hue")),0);
    compare_native(&Fixture::new(r#"
use std::simd::Simd; use std::simd::Mask;
fn idx(c:&mut [usize])->usize req:[c.len()>=1]{
 if c[0]==0 {c[0]=1;return 1;} c[0]=91;1
}
fn mask(c:&mut [usize])->Mask<u8;3> req:[c.len()>=1]{
 if c[0]==1 {c[0]=2;return Mask::from_array([true,false,true]);}
 c[0]=92;Mask::splat(false)
}
fn fallback(c:&mut [usize])->Simd<u8;3> req:[c.len()>=1]{
 if c[0]==2 {c[0]=3;return Simd::splat(99);} c[0]=93;Simd::splat(88)
}
fn ignored(p:^mut [u8;3]){
 let v:Simd<u8;3>=Simd::splat(6);
 let m:Mask<u8;3>=Mask::splat(false);
 Simd::store_select_ptr_proven(v,p,m);
}
fn main()->i32{
 let a:[[u8;3];2]=[[1,2,3],[4,5,6]];
 let mut c:[usize;1]=[0];
 let v=Simd::load_select_ptr_proven(^a[idx(&mut c)],mask(&mut c),fallback(&mut c));
 let arr=Simd::to_array(v);
 if c[0]!=3||arr[0]!=4||arr[1]!=99||arr[2]!=6{return 1;}
 let mut b:[[u8;3];2]=[[7,7,7],[8,8,8]];c[0]=0;
 Simd::store_select_ptr_proven(v,^mut b[idx(&mut c)],mask(&mut c));
 if c[0]!=2||b[0][0]!=7||b[1][0]!=4||b[1][1]!=8||b[1][2]!=6{return 2;}
 let mut uninit:[u8;3];ignored(^mut uninit);
 0
}
"#),0);
}

#[test]
fn portable_simd_contiguous_raw_rejects_unproved_active_lanes() {
    for (body,code) in [
        (r#"fn bad(p:^[i32;3])->Simd<i32;3>{Simd::load_ptr_proven(p)}"#,"HUE-M021"),
        (r#"fn bad(p:^[i32;3],m:Mask<i32;3>)->Simd<i32;3>{let f:Simd<i32;3>=Simd::splat(0);Simd::load_select_ptr_proven(p,m,f)}"#,"HUE-M021"),
        (r#"fn bad(){let mut a:[i32;3];let v=Simd::load_ptr_proven(^a);}"#,"HUE-M002"),
        (r#"fn bad(){let a:[i32;3]=[1,2,3];let v:Simd<i32;3>=Simd::splat(9);Simd::store_ptr_proven(v,^a);}"#,"HUE-T004"),
        (r#"fn bad(){let a:[i32;2]=[1,2];let v:Simd<i32;3>=Simd::load_ptr_proven(^a);}"#,"HUE-T004"),
    ]{
        let fixture=Fixture::new(&format!("use std::simd::Simd;use std::simd::Mask;\n{body}\nfn main()->i32{{0}}"));
        let checked=Session::default().check(&fixture.0,Settings::default());
        assert!(checked.diagnostics.iter().any(|d|d.code==code),"{body}: {:#?}",checked.diagnostics);
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_simd_contiguous_raw_all_numeric_shapes() {
    for (ty,float) in [("i8",false),("u8",false),("i16",false),("u16",false),("i32",false),("u32",false),("i64",false),("u64",false),("f32",true),("f64",true)] {
        let lit=|i:usize|if float{format!("{i}.0")}else{i.to_string()};
        let mut src=String::from("use std::simd::Simd; use std::simd::Mask;\n");
        let mut main=String::from("fn main()->i32{\n");
        for n in 1..=64 {
            let input=(1..=n).map(lit).collect::<Vec<_>>().join(",");
            let fill=(0..n).map(|_|lit(99)).collect::<Vec<_>>().join(",");
            let mask=(0..n).map(|i|if i%2==0{"true"}else{"false"}).collect::<Vec<_>>().join(",");
            src.push_str(&format!("struct Guard{n}{{before:u8,payload:[{ty};{n}],after:u8}}\nfn run{n}()->i32{{let a:[{ty};{n}]=[{input}];let mut b=Guard{n}{{before:41,payload:[{fill}],after:42}};let v=Simd::load_ptr_proven(^a);Simd::store_ptr_proven(v,^mut b.payload);\n"));
            for i in 0..n{src.push_str(&format!("if b.payload[{i}]!={}{{return 1;}}\n",lit(i+1)));}
            src.push_str(&format!("let m:Mask<{ty};{n}>=Mask::from_array([{mask}]);let f:Simd<{ty};{n}>=Simd::splat({});let selected=Simd::load_select_ptr_proven(^a,m,f);let lanes=Simd::to_array(selected);let mut c=Guard{n}{{before:43,payload:[{fill}],after:44}};Simd::store_select_ptr_proven(selected,^mut c.payload,m);\n",lit(88)));
            for i in 0..n{
                src.push_str(&format!("if lanes[{i}]!={}||c.payload[{i}]!={}{{return 2;}}\n",lit(if i%2==0{i+1}else{88}),lit(if i%2==0{i+1}else{99})));
            }
            src.push_str("if b.before!=41||b.after!=42||c.before!=43||c.after!=44{return 3;}0\n}\n");
            main.push_str(&format!("if run{n}()!=0{{return {n};}}\n"));
        }
        main.push_str("0\n}\n");src.push_str(&main);
        compare_native(&Fixture::new(&src),0);
    }
}

#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn verified_record_filter_combined_masks_and_all_remainders_match_oracle(){
    const EXHAUSTIVE:&str=r#"
#include <stdint.h>
#include <stddef.h>
typedef struct {float x[EXTENT],y[EXTENT];uint32_t hits[EXTENT];} Frame;
extern size_t query(Frame*,size_t);
static Frame f;
int32_t exercise(void){
 for(unsigned pattern=0;pattern<PATTERNS;pattern++) {
  for(unsigned i=0;i<EXTENT;i++){
   unsigned group=i/16,bit=i%16;
   unsigned p=group==0?pattern:group==1?(pattern^0xffffu):group==2?((pattern>>1)|(pattern<<15)):pattern;
   f.x[i]=(p&(1u<<bit))?5.f:6.f;f.y[i]=0.f;f.hits[i]=0xa5a5a5a5u;
  }
  f.x[EXTENT-1]=0.f;f.y[EXTENT-1]=0.f;
  size_t expected=0;uint32_t gold[EXTENT];
  for(unsigned i=0;i<EXTENT;i++)if(f.x[i]>=-5.f&&f.x[i]<=5.f&&f.y[i]>=-9.f&&f.y[i]<=9.f)gold[expected++]=i;
  size_t got=query(&f,EXTENT-1);if(got!=expected)return 1;
  for(size_t i=0;i<got;i++)if(f.hits[i]!=gold[i])return 2;
  for(size_t i=got;i<EXTENT;i++)if(f.hits[i]!=0xa5a5a5a5u)return 3;
 }
 return 0;
}
"#;
    for extent in 64..80 {
        let source=PACKED_FILTER.replace("1027",&extent.to_string());
        let driver=EXHAUSTIVE.replace("EXTENT",&extent.to_string()).replace("PATTERNS",if extent==67{"65536"}else{"256"});
        let fixture=Fixture::new(&source);fixture.write("driver.c",&driver);compare_native(&fixture,0);
    }
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn packed_record_map_requires_independent_disjoint_pure_loop(){
    let source=include_str!("../benchmarks/systems/perro_rotate/main.hue");
    let driver=include_str!("../benchmarks/systems/perro_rotate/rotate_bench.c");
    let f=Fixture::new(source);f.write("rotate_bench.c",driver);
    let inspect=|f:&Fixture,expected:bool|{
        let check=Session::default().check(&f.0,Settings::default());
        assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
        let body=ir.split_once("; propagate (").unwrap().1.split("\n; ").next().unwrap();
        assert_eq!(body.contains("load.f32x4"),expected,"{body}");
        if expected{assert!(body.contains("shuffle")&&body.contains("fmul.f32x4"),"{body}");}
    };
    inspect(&f,true);
    f.write("main.hue",&source.replace(",Disjoint(src,src.len(),dst,dst.len())",""));
    let missing=Session::default().check(&f.0,Settings::default());
    assert!(missing.diagnostics.iter().any(|d|d.code=="HUE-M090"),"{:#?}",missing.diagnostics);
    // A loop-carried write must retain original per-iteration semantics.
    f.write("main.hue",&source.replace("for i in 0..dst.len(){","let mut accum:f32=0.0;\n for i in 0..dst.len(){accum=accum+1.0;").replace("parent.position.x+rx","parent.position.x+rx+accum"));
    inspect(&f,false);
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn packed_record_map_exact_oracle_and_tail_on_both_backends(){
    let f=Fixture::new(include_str!("../benchmarks/systems/perro_rotate/main.hue"));
    let driver=include_str!("../benchmarks/systems/perro_rotate/rotate_bench.c");
    // Test every boundary and special value without timing it.
    let driver=driver.replace(" puts(\"size,variant,candidate_ns,c_ns\");"," return 0;\n puts(\"size,variant,candidate_ns,c_ns\");");
    f.write("rotate_bench.c",&driver);
    compare_native(&f,0);
}
fn generalized_record_map_source()->String{
    let names=["x","y","z","w"];
    let mut source=String::new();
    for n in 2..=4{
        let decl=names[..n].iter().map(|n|format!("{n}:f32")).collect::<Vec<_>>().join(",");
        source.push_str(&format!("struct V{n}{{{decl}}}\n"));
    }
    let mut main=String::from("fn main()->i32{\n");
    let mut case=0;
    for n in 2..=4{for m in 2..=4{for scalar in [false,true]{
        case+=1;
        let name=format!("map_{case}");
        let fields=(0..m).map(|j|format!("{}:v.{}*{}+v.{}",names[j],names[j%n],if scalar{"k"}else{"2.0"},names[(j+1)%n])).collect::<Vec<_>>().join(",");
        source.push_str(&format!("fn {name}({}src:&[V{n}],dst:&mut [V{m}]) req:[dst.len()<=src.len(),Disjoint(src,src.len(),dst,dst.len())]{{for i in 0..dst.len(){{let v=src[i];dst[i]=V{m}{{{fields}}};}}}}\n",if scalar{"k:f32,"}else{""}));
        let src=(0..9).map(|i|format!("V{n}{{{}}}",(0..n).map(|j|format!("{}:{}.0",names[j],i*4+j+1)).collect::<Vec<_>>().join(","))).collect::<Vec<_>>().join(",");
        let guard=format!("V{m}{{{}}}",names[..m].iter().map(|j|format!("{j}:99.0")).collect::<Vec<_>>().join(","));
        let dst=std::iter::repeat_n(guard,9).collect::<Vec<_>>().join(",");
        // Cover zero, all scalar tails, vector boundaries, and two vector groups.
        let mut run=format!("fn run_{case}()->i32{{let s{case}=[{src}];\n");
        main.push_str(&format!("if run_{case}()!=0{{return {case};}}\n"));
        for count in [0,1,2,3,4,5,6,7,8,9] {
            run.push_str(&format!("let mut d{case}_{count}=[{dst}];{name}({}&s{case},d{case}_{count}[0..{count}]);\n",if scalar{"3.0,"}else{""}));
            for i in 0..9{for j in 0..m{
                let expected=if i<count{(i*4+j%n+1)*(if scalar{3}else{2})+i*4+(j+1)%n+1}else{99};
                run.push_str(&format!("if d{case}_{count}[{i}].{}!={expected}.0{{return {case};}}\n",names[j]));
            }}
        }
        run.push_str("0\n}\n");source.push_str(&run);
    }}}
    main.push_str("0\n}\n");source.push_str(&main);source
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn generalized_record_maps_admit_all_numeric_field_counts(){
    let f=Fixture::new(&generalized_record_map_source());
    let check=Session::default().check(&f.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    for case in 1..=18{
        let body=ir.split_once(&format!("; map_{case} (")).unwrap().1.split("\n; ").next().unwrap();
        assert!(body.contains("load.f32x4")&&body.contains("shuffle"),"{body}");
    }
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn generalized_record_maps_match_oracle_both_backends(){
    compare_native(&Fixture::new(&generalized_record_map_source()),0);
}
fn three_f32_record_views_source(body:&str)->String {
    format!(r#"
struct V{{x:f32,y:f32,z:f32}}
fn blend(t:f32,a:&[V],b:&[V],dst:&mut [V])
 req:[dst.len()<=a.len(),dst.len()<=b.len(),Disjoint(a,a.len(),dst,dst.len()),Disjoint(b,b.len(),dst,dst.len())]{{
 for i in 0..dst.len(){{let x=a[i];let y=b[i];dst[i]=V{{x:x.x+(y.x-x.x)*t,y:x.y+(y.y-x.y)*t,z:x.z+(y.z-x.z)*t}};}}
}}
{body}
"#)
}
#[test]
fn verified_three_f32_record_views_require_each_output_separation(){
    let values="V{x:1.0,y:2.0,z:3.0},V{x:4.0,y:5.0,z:6.0},V{x:7.0,y:8.0,z:9.0},V{x:9.0,y:9.0,z:9.0}";
    let run=|call:&str|three_f32_record_views_source(&format!("fn main()->i32{{let mut v=[{values}];{call};0}}"));
    // Read views may overlap, but the writer must be independent of both.
    let valid=Fixture::new(&run("blend(0.5,v[0..2],v[1..3],v[3..4])"));
    let checked=Session::default().check(&valid.0,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    for invalid in ["blend(0.5,v[0..2],v[1..3],v[1..2])","blend(0.5,v[0..2],v[2..4],v[3..4])","blend(0.5,v[2..3],v[0..2],v[2..4])"]{
        let f=Fixture::new(&run(invalid));
        let checked=Session::default().check(&f.0,Settings::default());
        assert!(checked.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{invalid}: {:#?}",checked.diagnostics);
    }
    let missing=run("blend(0.5,v[0..2],v[1..3],v[3..4])").replace(",Disjoint(b,b.len(),dst,dst.len())","");
    let f=Fixture::new(&missing);
    let checked=Session::default().check(&f.0,Settings::default());
    assert!(checked.diagnostics.iter().any(|d|d.code=="HUE-M090"),"{:#?}",checked.diagnostics);
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn three_f32_record_read_views_can_overlap_with_exact_native_results(){
    let f=Fixture::new(&three_f32_record_views_source(r#"
fn main()->i32{
 let mut v=[V{x:1.0,y:2.0,z:3.0},V{x:4.0,y:5.0,z:6.0},V{x:7.0,y:8.0,z:9.0},V{x:99.0,y:99.0,z:99.0},V{x:98.0,y:98.0,z:98.0}];
 blend(0.5,v[0..2],v[1..3],v[3..5]);
 if v[3].x!=2.5||v[3].y!=3.5||v[3].z!=4.5||v[4].x!=5.5||v[4].y!=6.5||v[4].z!=7.5{return 1;}
 if v[0].x!=1.0||v[1].x!=4.0||v[2].x!=7.0{return 2;}0
}
"#));
    compare_native(&f,0);
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn flattened_record_zip_requires_identical_component_expression_shapes(){
    let source=include_str!("../benchmarks/systems/perro_blend/main.hue");
    let f=Fixture::new(source);
    f.write("blend_bench.c",include_str!("../benchmarks/systems/perro_blend/blend_bench.c"));
    for (candidate,flat) in [
        (source.to_string(),true),
        (source.replace("z:x.z+(y.z-x.z)*t","z:x.z+(y.x-x.z)*t"),false),
        (source.replace("z:x.z+(y.z-x.z)*t","z:y.z+(x.z-y.z)*t"),false),
        (source.replace("z:x.z+(y.z-x.z)*t","z:x.z-(y.z-x.z)*t"),false),
    ]{
        f.write("main.hue",&candidate);
        let check=Session::default().check(&f.0,Settings::default());
        assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
        let body=ir.split_once("; blend (").unwrap().1.split("\n; ").next().unwrap();
        assert!(body.contains("load.f32x4")&&body.contains("fmul"),"{body}");
        assert_eq!(!body.contains("shuffle"),flat,"{body}");
    }
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn flattened_record_zip_exact_native_oracle(){
    let f=Fixture::new(include_str!("../benchmarks/systems/perro_blend/main.hue"));
    let d=include_str!("../benchmarks/systems/perro_blend/blend_bench.c")
        .replace(" puts(\"size,variant,candidate_ns,c_ns\");"," return 0;\n puts(\"size,variant,candidate_ns,c_ns\");");
    f.write("blend_bench.c",&d);compare_native(&f,0);
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn verified_record_zip_mixed_widths_and_overlapping_readers(){
    let f=Fixture::new(r#"
struct A{x:f32,y:f32}
struct B{x:f32,y:f32,z:f32}
struct O{x:f32,y:f32,z:f32,w:f32}
fn zip(a:&[A],b:&[B],dst:&mut[O])
 req:[dst.len()<=a.len(),dst.len()<=b.len(),Disjoint(a,a.len(),dst,dst.len()),Disjoint(b,b.len(),dst,dst.len())]{
 for i in 0..dst.len(){let x=a[i];let y=b[i];dst[i]=O{x:x.x+y.z,y:x.y-y.x,z:x.x*y.y,w:x.y+y.y};}
}
fn same(a:&[A],b:&[A],dst:&mut[A])
 req:[dst.len()<=a.len(),dst.len()<=b.len(),Disjoint(a,a.len(),dst,dst.len()),Disjoint(b,b.len(),dst,dst.len())]{
 for i in 0..dst.len(){let x=a[i];let y=b[i];dst[i]=A{x:x.x+y.x,y:x.y+y.y};}
}
fn main()->i32{
 let a=[A{x:1.0,y:2.0},A{x:1.0,y:2.0},A{x:1.0,y:2.0},A{x:1.0,y:2.0},A{x:1.0,y:2.0},A{x:1.0,y:2.0},A{x:1.0,y:2.0}];let b=[B{x:3.0,y:4.0,z:5.0},B{x:3.0,y:4.0,z:5.0},B{x:3.0,y:4.0,z:5.0},B{x:3.0,y:4.0,z:5.0},B{x:3.0,y:4.0,z:5.0},B{x:3.0,y:4.0,z:5.0},B{x:3.0,y:4.0,z:5.0}];
 let mut d=[O{x:99.0,y:99.0,z:99.0,w:99.0},O{x:99.0,y:99.0,z:99.0,w:99.0},O{x:99.0,y:99.0,z:99.0,w:99.0},O{x:99.0,y:99.0,z:99.0,w:99.0},O{x:99.0,y:99.0,z:99.0,w:99.0},O{x:99.0,y:99.0,z:99.0,w:99.0},O{x:99.0,y:99.0,z:99.0,w:99.0},O{x:99.0,y:99.0,z:99.0,w:99.0}];
 zip(&a,&b,d[0..7]);
 for i in 0..7{if d[i].x!=6.0||d[i].y != -1.0||d[i].z!=4.0||d[i].w!=6.0{return 1;}}
 if d[7].x!=99.0||d[7].w!=99.0{return 2;}
 let mut v=[A{x:1.0,y:2.0},A{x:3.0,y:4.0},A{x:5.0,y:6.0},A{x:7.0,y:8.0},A{x:9.0,y:10.0},A{x:11.0,y:12.0},A{x:13.0,y:14.0},A{x:15.0,y:16.0},A{x:99.0,y:99.0},A{x:99.0,y:99.0},A{x:99.0,y:99.0},A{x:99.0,y:99.0},A{x:99.0,y:99.0},A{x:99.0,y:99.0},A{x:99.0,y:99.0},A{x:77.0,y:77.0}];
 same(v[0..7],v[1..8],v[8..15]);
 if v[8].x!=4.0||v[8].y!=6.0||v[11].x!=16.0||v[11].y!=18.0||v[14].x!=28.0||v[14].y!=30.0||v[15].x!=77.0||v[0].x!=1.0||v[7].x!=15.0{return 3;}0
}
"#);
    let check=Session::default().check(&f.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    for (name,flat) in [("zip",false),("same",true)]{
        let body=ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert!(body.contains("load.f32x4"),"{body}");
        assert_eq!(!body.contains("shuffle"),flat,"{body}");
    }
    compare_native(&f,0);
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn flat_record_map_all_widths_and_group_remainders() {
    let names=["x","y","z","w"];
    for width in 2..=4 {
        for two in [false,true] {
            let fields=names[..width].iter().map(|n|format!("{n}:f32")).collect::<Vec<_>>().join(",");
            let output=names[..width].iter().map(|n|if two{format!("{n}:x.{n}+(y.{n}-x.{n})*t")}else{format!("{n}:x.{n}*t+1.0")}).collect::<Vec<_>>().join(",");
            let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct V{{{fields}}}
#[abi(C)]
struct Frame{{t:f32,a:[V;67],b:[V;67],out:[V;67]}}
fn map(t:f32,a:&[V],{b_param}dst:&mut[V])
 req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len()){b_contract}] {{
 for i in 0..dst.len(){{let x=a[i];{b_load} dst[i]=V{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();let t=(*f).t;map(t,(*f).a[0..n],{b_arg}(*f).out[0..n]);
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#,b_param=if two{"b:&[V],"}else{""},b_contract=if two{",dst.len()<=b.len(),Disjoint(b,b.len(),dst,dst.len())"}else{""},b_load=if two{"let y=b[i];"}else{""},b_arg=if two{"(*f).b[0..n],"}else{""});
            let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <math.h>
#pragma clang fp contract(off)
typedef struct{{float v[{width}];}} V;
typedef struct{{float t;V a[67],b[67],out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f;
static int eq(float a,float b){{return (isnan(a)&&isnan(b))||!memcmp(&a,&b,4);}}
int32_t exercise(void){{
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<3;q++){{
  f.t=q==0?0.5f:q==1?-1.f:0.f;
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<{width};j++){{
   f.a[i].v[j]=(float)((int)i*3+(int)j-36)*0.25f;
   f.b[i].v[j]=(float)((int)i*5-(int)j-45)*0.125f;
   f.out[i].v[j]=99.f;
  }}
  f.a[0].v[0]=-0.f;f.b[1].v[1]=NAN;f.a[2].v[0]=INFINITY;
  run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<{width};j++){{
   float a=f.a[i].v[j],b=f.b[i].v[j],t=f.t;
   volatile float temp={temp};volatile float r={r};
   if(!eq(f.out[i].v[j],i<n?r:99.f))return 1;
  }}
 }}return 0;
}}
"#,temp=if two{"b-a"}else{"a*t"},r=if two{"a+temp*t"}else{"temp+1.f"});
            let f=Fixture::new(&source);f.write("driver.c",&c);
            let check=Session::default().check(&f.0,Settings::default());
            assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
            let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
            assert!(body.contains("load.f32x4")&&!body.contains("shuffle"),"{body}");
            compare_native(&f,0);
        }
    }
}
fn parallel_body_fixture()->Fixture{
    let mut source=String::from("static bias:i32 = -7;\nstruct Pair{x:i32,y:i32}\n");
    for i in 0..320{
        source.push_str(&format!("fn body_{i}(n:i32)->i32 req:[n>=0,n<=100]{{let p=Pair{{x:n+bias,y:{i}}};p.x+p.y}}\n"));
    }
    source.push_str("fn main()->i32{\n");
    for i in 0..320{source.push_str(&format!("if body_{i}(10)!={}{{return 1;}}\n",i+3));}
    source.push_str("0\n}\n");Fixture::new(&source)
}
#[test]
fn parallel_body_lowering_preserves_ir_proofs_and_diagnostics(){
    let f=parallel_body_fixture();
    let check=|jobs|{
        let mut s=Session::one_shot();s.set_verification_jobs(jobs);
        s.check(&f.0,Settings::default())
    };
    let serial=check(1);let parallel=check(8);
    assert!(serial.diagnostics.is_empty(),"{:#?}",serial.diagnostics);
    assert_eq!(serial.body_lowering_workers,1);
    let multicore=std::thread::available_parallelism().map_or(1,usize::from)>1;
    assert_eq!(parallel.body_lowering_workers>1,multicore);
    assert_eq!(serial.functions,parallel.functions);
    assert_eq!(serial.summaries,parallel.summaries);
    assert_eq!(serial.diagnostics,parallel.diagnostics);
    let src=fs::read_to_string(f.0.join("main.hue")).unwrap();
    let bad=src.replace("y:17};p.x+p.y","y:17};nonexistent")
        .replace("y:290};p.x+p.y","y:290};true");
    assert_ne!(bad,src);f.write("main.hue",&bad);
    let a=check(1);let b=check(8);
    assert!(!a.diagnostics.is_empty());
    assert_eq!(b.body_lowering_workers>1,multicore);
    assert_eq!(a.functions,b.functions);
    assert_eq!(a.diagnostics,b.diagnostics);
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn parallel_body_lowering_native_cache_across_worker_counts(){
    let f=parallel_body_fixture();let hue=packaged_hue();
    for backend in ["c","cranelift"]{
        for jobs in ["1","8"]{
            let name=format!("{backend}-{jobs}.exe");
            let (out,r)=f.cli(&hue,&["build","main.hue","--backend",backend,"--release","--clean","--out",&name,"--jobs",jobs,"--timings"]);
            assert!(out.status.success(),"{r:#}");
            assert_eq!(Command::new(f.0.join(&name)).status().unwrap().code(),Some(0));
            let workers=r["timings"][0]["body_lowering_workers"].as_u64().unwrap();
            assert_eq!(workers>1,jobs=="8"&&std::thread::available_parallelism().map_or(1,usize::from)>1);
        }
    }
    // Mutable/static projects deliberately do not persist proof snapshots.
    // Exercise the cross-worker proof cache with the equivalent non-static body.
    let source=fs::read_to_string(f.0.join("main.hue")).unwrap();
    f.write("main.hue",&source.replace("static bias:i32 = -7;\n","").replace("n+bias","n-7"));
    let (a,cold)=f.cli(&hue,&["build","main.hue","--backend","cranelift","--out","first.exe","--release","--jobs","1","--shared-cache","isolated-cache"]);
    assert!(a.status.success(),"{cold:#}");
    let (b,warm)=f.cli(&hue,&["build","main.hue","--backend","cranelift","--out","second.exe","--release","--jobs","8","--shared-cache","isolated-cache","--timings"]);
    assert!(b.status.success(),"{warm:#}");
    assert_eq!(warm["native"]["cranelift_cache_hit"],true);
    assert_eq!(warm["timings"][0]["persistent_cache"]["misses"],0);
    assert_eq!(Command::new(f.0.join("second.exe")).status().unwrap().code(),Some(0));
}
#[test]
fn parallel_body_lowering_keeps_staged_worklist_serial(){
    let mut source=String::from(r#"
fn select<T: Copy>(a:T,b:T)->T {
 #if size_of::<T>() == 4 {a} #else {b}
}
fn main()->i32{
 let a:i32=17;let b:i32=19;
 if select(a,b)!=17{return 1;}
 if select(false,true)!=true{return 2;}0
}
"#);
    for i in 0..300{source.push_str(&format!("fn padding_{i}()->i32{{{i}}}\n"));}
    let f=Fixture::new(&source);
    let check=|jobs|{let mut s=Session::one_shot();s.set_verification_jobs(jobs);s.check(&f.0,Settings::default())};
    let a=check(1);let b=check(8);
    assert!(a.diagnostics.is_empty(),"{:#?}",a.diagnostics);
    assert_eq!(b.body_lowering_workers,1);
    assert_eq!(a.functions,b.functions);
    assert_eq!(a.summaries,b.summaries);
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn parallel_native_body_copy_keeps_dense_and_sparse_codegen_equal(){
    use object::{Object,ObjectSection,ObjectSymbol,SectionKind,RelocationTarget};
    let mut source=String::from("struct Pair{x:i32,y:i32}\n");
    for i in 0..640{source.push_str(&format!("fn body_{i}(n:i32)->i32 req:[n>=0,n<=100]{{let p=Pair{{x:n,y:{i}}};p.x+p.y}}\n"));}
    let dense=source.clone() + &format!("fn main()->i32{{{}0}}",(0..640).map(|i|format!("if body_{i}(10)!={}{{return 1;}}",i+10)).collect::<String>());
    let mixed = source.clone()
        + &include_str!("../examples/inline_trait_api/main.hue").replace("fn main()", "fn trait_probe()")
        + r#"
        fn extract<T: Copy>(value: Option<T>) -> T req:[value != None] { value.inner() }
        fn guarded(value: i32) -> i32 { if value < 5 { return 0; } 1 }
        fn trusted_read(a: &[i32; 4], slot: usize) -> i32 {
            #[trust(slot < 4, reason = "The fixture only supplies valid slots")];
            (*a)[slot]
        }
        fn main() -> i32 {
            let some: Option<i32> = 7;
            let truth: Option<bool> = true;
            let a: [i32;4] = [9,8,7,6];
            if extract(some) != 7 || !extract(truth) { return 5; }
            if guarded(8) != 1 || guarded(2) != 0 { return 6; }
            if trusted_read(&a,2) != 7 || trait_probe() != 0 { return 7; }
        "#
        + &(0..640).map(|i|format!("if body_{i}(10)!={}{{return 1;}}",i+10)).collect::<String>()
        + "0}";
    let sparse=source + "fn main()->i32{if body_1(10)==11{0}else{1}}";
    let snapshot=|bytes:&[u8]|{
        let file=object::File::parse(bytes).unwrap();
        file.sections().filter(|s|s.kind()==SectionKind::Text).map(|s|{
            let relocs=s.relocations().map(|(at,r)|{
                let name=match r.target(){
                    RelocationTarget::Symbol(id)=>file.symbol_by_index(id).unwrap().name().unwrap_or("").to_owned(),
                    RelocationTarget::Section(id)=>file.section_by_index(id).unwrap().name().unwrap_or("").to_owned(),
                    other=>format!("{other:?}"),
                };
                (at,name,format!("{:?}/{:?}",r.kind(),r.encoding()),r.size(),r.addend())
            }).collect::<Vec<_>>();
            (s.name().unwrap().to_owned(),s.data().unwrap().to_vec(),relocs)
        }).collect::<Vec<_>>()
    };
    for (text,min,max,mixed) in [(dense,640,641,false),(sparse,1,3,false),(mixed,640,680,true)] {
        let f=Fixture::new(&text);
        if mixed {
            f.write("api.hue",include_str!("../examples/inline_trait_api/api.hue"));
            f.write("input.hue",include_str!("../examples/inline_trait_api/input.hue"));
        }
        let check=Session::one_shot().check(&f.0,Settings::default());
        assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        for instrument_trust in [false,true] {
            if instrument_trust && !mixed { continue; }
            let options=native::Optimizations{instrument_trust,..Default::default()};
            let a=native::emit_cranelift_build(&check,true,options,false,None,1).unwrap();
            let b=native::emit_cranelift_build(&check,true,options,false,None,8).unwrap();
            assert!((min..=max).contains(&a.foreign.functions));
            assert_eq!(a.foreign.functions,b.foreign.functions);
            assert_eq!(a.body_copy_workers,1);
            assert_eq!(b.body_copy_workers>1,min==640&&std::thread::available_parallelism().map_or(1,usize::from)>1);
            assert_eq!(snapshot(&a.code.bytes),snapshot(&b.code.bytes));
            if mixed {
                let c1=native::emit_c(&check,1,options).unwrap();
                let c8=native::emit_c(&check,8,options).unwrap();
                assert_eq!(c1.header,c8.header);
                assert_eq!(c1.units,c8.units);
                assert_eq!(c1.instrumented_local_trust.len(),c8.instrumented_local_trust.len());
            }
        }
    }
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn inplace_record_map_preserves_old_lanes_and_exact_tail() {
    let names=["x","y","z","w"];
    for width in 2..=4 {
        for two in [false,true] {
            for (cross, reverse_loads) in [(false,false),(true,false),(false,true),(true,true)] {
                if !two && reverse_loads {continue;}
                let fields=names[..width].iter().map(|n|format!("{n}:f32")).collect::<Vec<_>>().join(",");
                let output=names[..width].iter().enumerate().map(|(j,n)|{
                    let prior=names[if cross{(j+1)%width}else{j}];
                    if two{format!("{n}:p.{prior}+v.{n}*t")}else{format!("{n}:p.{prior}*t+1.0")}
                }).collect::<Vec<_>>().join(",");
                let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct V{{{fields}}}
#[abi(C)]
struct Frame{{t:f32,a:[V;67],out:[V;67]}}
fn map(t:f32,{a_param}dst:&mut[V]) {contract} {{
 for i in 0..dst.len(){{{loads}dst[i]=V{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();let t=(*f).t;map(t,{a_arg}(*f).out[0..n]);
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#,a_param=if two{"a:&[V],"}else{""},contract=if two{"req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]"}else{""},loads=if two && reverse_loads{"let p=dst[i];let v=a[i];"}else if two{"let v=a[i];let p=dst[i];"}else{"let p=dst[i];"},a_arg=if two{"(*f).a[0..n],"}else{""});
                let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <math.h>
#pragma clang fp contract(off)
typedef struct{{float v[{width}];}} V;
typedef struct{{float t;V a[67],out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f,old;
static int eq(float a,float b){{return (isnan(a)&&isnan(b))||!memcmp(&a,&b,4);}}
int32_t exercise(void){{
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<3;q++){{
  f.t=q==0?0.5f:q==1?-1.f:0.f;
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<{width};j++){{
   f.a[i].v[j]=(float)((int)i*3+(int)j-36)*0.25f;
   f.out[i].v[j]=(float)((int)i*5-(int)j-45)*0.125f;
  }}
  f.out[0].v[0]=-0.f;f.a[1].v[1]=NAN;f.out[2].v[0]=INFINITY;old=f;
  run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<{width};j++){{
   float p=old.out[i].v[{prior}],v=old.a[i].v[j],t=old.t;
   volatile float temp={temp};volatile float r={result};
   if(!eq(f.out[i].v[j],i<n?r:old.out[i].v[j]))return 1;
  }}
  if(memcmp(f.a,old.a,sizeof f.a))return 2;
 }}return 0;
}}
"#,prior=if cross{format!("(j+1)%{width}")}else{"j".into()},temp=if two{"v*t"}else{"p*t"},result=if two{"p+temp"}else{"temp+1.f"});
                let f=Fixture::new(&source);f.write("driver.c",&c);
                let check=Session::default().check(&f.0,Settings::default());
                assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
                let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
                let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
                assert!(body.contains("load.f32x4"),"{body}");
                assert_eq!(body.contains("shuffle"),cross,"{body}");
                compare_native(&f,0);
            }
        }
    }
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn inplace_record_map_rejects_loop_carried_dependence_and_aliases() {
    let f=Fixture::new(r#"
struct V{x:f32,y:f32}
fn scan(dst:&mut[V]) req:[dst.len()>=1]{
 for i in 1..dst.len(){
  let previous=dst[i-1];let current=dst[i];
  dst[i]=V{x:previous.x+current.x,y:previous.y+current.y};
 }
}
fn main()->i32{
 let mut a=[V{x:1.0,y:2.0},V{x:2.0,y:4.0},V{x:3.0,y:6.0},V{x:4.0,y:8.0},V{x:5.0,y:10.0},V{x:6.0,y:12.0},V{x:7.0,y:14.0}];
 scan(&mut a);
 if a[3].x!=10.0||a[6].x!=28.0||a[6].y!=56.0{return 1;}0
}
"#);
    let check=Session::default().check(&f.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let body=ir.split_once("; scan (").unwrap().1.split("\n; ").next().unwrap();
    assert!(!body.contains("load.f32x4"),"{body}");
    compare_native(&f,0);
    let alias=r#"
struct V{x:f32,y:f32}
fn change(a:&[V],dst:&mut[V]) req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]{
 for i in 0..dst.len(){let x=a[i];let p=dst[i];dst[i]=V{x:p.x+x.x,y:p.y+x.y};}
}
fn main(){let mut a=[V{x:1.0,y:2.0},V{x:1.0,y:2.0},V{x:1.0,y:2.0},V{x:1.0,y:2.0},V{x:1.0,y:2.0},V{x:1.0,y:2.0},V{x:1.0,y:2.0},V{x:1.0,y:2.0}];change(a[0..4],a[2..6]);}
"#;
    f.write("main.hue",alias);
    let check=Session::default().check(&f.0,Settings::default());
    assert!(!check.diagnostics.is_empty());
    assert!(check.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{:#?}",check.diagnostics);
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn packed_record_map_division_preserves_ieee_order_and_tails() {
    let names=["x","y","z","w"];
    for width in 2..=4 {
        for mode in 0..3 {
            let fields=names[..width].iter().map(|n|format!("{n}:f32")).collect::<Vec<_>>().join(",");
            let output=names[..width].iter().enumerate().map(|(j,n)|{
                let next=names[(j+1)%width];
                match mode {0=>format!("{n}:x.{n}/y.{n}"),1=>format!("{n}:x.{n}/x.{next}"),_=>format!("{n}:x.{n}/x.{next}")}
            }).collect::<Vec<_>>().join(",");
            let (params,contract,loads,call)=match mode{
                0=>("a:&[V],b:&[V],dst:&mut[V]","req:[dst.len()<=a.len(),dst.len()<=b.len(),Disjoint(a,a.len(),dst,dst.len()),Disjoint(b,b.len(),dst,dst.len())]","let x=a[i];let y=b[i];","(*f).a[0..n],(*f).b[0..n],(*f).out[0..n]"),
                1=>("a:&[V],dst:&mut[V]","req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]","let x=a[i];","(*f).a[0..n],(*f).out[0..n]"),
                _=>("dst:&mut[V]","","let x=dst[i];","(*f).out[0..n]"),
            };
            let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct V{{{fields}}}
#[abi(C)]
struct Frame{{a:[V;67],b:[V;67],out:[V;67]}}
fn map({params}) {contract} {{
 for i in 0..dst.len(){{{loads}dst[i]=V{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();map({call});
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#);
            let (num,den)=match mode{
                0=>("old.a[i].v[j]","old.b[i].v[j]"),
                1=>("old.a[i].v[j]","old.a[i].v[(j+1)%WIDTH]"),
                _=>("old.out[i].v[j]","old.out[i].v[(j+1)%WIDTH]"),
            };
            let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <math.h>
#define WIDTH {width}
typedef struct{{float v[WIDTH];}} V;
typedef struct{{V a[67],b[67],out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f,old;
static int eq(float a,float b){{return (isnan(a)&&isnan(b))||!memcmp(&a,&b,4);}}
int32_t exercise(void){{
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<5;q++){{
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{
   f.a[i].v[j]=(float)((int)i*3+(int)j-36)*0.25f;
   f.b[i].v[j]=(float)((int)i*5-(int)j-45)*0.125f;
   f.out[i].v[j]=(float)((int)i*7+(int)j-20)*0.5f;
  }}
  float special[5]={{0.f,-0.f,INFINITY,-INFINITY,NAN}};
  f.a[0].v[0]=special[q];f.b[0].v[0]=special[(q+1)%5];f.out[0].v[0]=special[q];
  f.a[1].v[1]=-0.f;f.b[1].v[1]=0.f;f.out[1].v[1]=-0.f;
  f.a[2].v[0]=INFINITY;f.b[2].v[0]=NAN;f.out[2].v[0]=INFINITY;
  old=f;run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{
   volatile float divisor={den};volatile float result={num}/divisor;
   if(!eq(f.out[i].v[j],i<n?result:old.out[i].v[j]))return 1;
  }}
  if(memcmp(f.a,old.a,sizeof f.a)||memcmp(f.b,old.b,sizeof f.b))return 2;
 }}return 0;
}}
"#);
            let f=Fixture::new(&source);f.write("driver.c",&c);
            let check=Session::default().check(&f.0,Settings::default());
            assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
            let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
            assert!(body.contains("load.f32x4")&&body.contains("fdiv"),"{body}");
            assert_eq!(body.contains("shuffle"),mode!=0,"{body}");
            compare_native(&f,0);
        }
    }
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn mixed_record_width_perspective_division_exact_native_oracle() {
    let f=Fixture::new(include_str!("../benchmarks/systems/perspective_divide/main.hue"));
    // Retain the full independent scalar oracle but remove Windows timing
    // and the benchmark loop so the correctness test is portable.
    let driver=include_str!("../benchmarks/systems/perspective_divide/projection_bench.c")
        .replace("#include <windows.h>","");
    let start=driver.find("static double ns(").unwrap();
    let end=driver.find("int32_t run_projection_benchmark(void)").unwrap();
    let finish=driver.find(" puts(\"size,variant,candidate_ns,c_ns\");").unwrap();
    let portable=format!("{}{}\nreturn 0;\n}}\n",&driver[..start],&driver[end..finish]);
    f.write("projection_bench.c",&portable);
    let check=Session::default().check(&f.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let body=ir.split_once("; project (").unwrap().1.split("\n; ").next().unwrap();
    assert!(body.contains("load.f32x4")&&body.contains("fdiv")&&body.contains("shuffle"),"{body}");
    compare_native(&f,0);
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn double_record_map_preserves_old_lanes_and_exact_tail() {
    let names=["x","y","z","w"];
    for width in 2..=4 {
        for two in [false,true] {
            for (cross, reverse_loads) in [(false,false),(true,false),(false,true),(true,true)] {
                if !two && reverse_loads {continue;}
                let fields=names[..width].iter().map(|n|format!("{n}:f64")).collect::<Vec<_>>().join(",");
                let output=names[..width].iter().enumerate().map(|(j,n)|{
                    let prior=names[if cross{(j+1)%width}else{j}];
                    if two{format!("{n}:p.{prior}+v.{n}*t")}else{format!("{n}:p.{prior}*t+1.0")}
                }).collect::<Vec<_>>().join(",");
                let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct V{{{fields}}}
#[abi(C)]
struct Frame{{t:f64,a:[V;67],out:[V;67]}}
fn map(t:f64,{a_param}dst:&mut[V]) {contract} {{
 for i in 0..dst.len(){{{loads}dst[i]=V{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();let t=(*f).t;map(t,{a_arg}(*f).out[0..n]);
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#,a_param=if two{"a:&[V],"}else{""},contract=if two{"req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]"}else{""},loads=if two && reverse_loads{"let p=dst[i];let v=a[i];"}else if two{"let v=a[i];let p=dst[i];"}else{"let p=dst[i];"},a_arg=if two{"(*f).a[0..n],"}else{""});
                let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <math.h>
#pragma clang fp contract(off)
typedef struct{{double v[{width}];}} V;
typedef struct{{double t;V a[67],out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f,old;
static int eq(double a,double b){{return (isnan(a)&&isnan(b))||!memcmp(&a,&b,8);}}
int32_t exercise(void){{
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<3;q++){{
  f.t=q==0?0.5:q==1?-1.0:0.0;
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<{width};j++){{
   f.a[i].v[j]=(double)((int)i*3+(int)j-36)*0.25;
   f.out[i].v[j]=(double)((int)i*5-(int)j-45)*0.125;
  }}
  f.out[0].v[0]=-0.0;f.a[1].v[1]=NAN;f.out[2].v[0]=INFINITY;old=f;
  run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<{width};j++){{
   double p=old.out[i].v[{prior}],v=old.a[i].v[j],t=old.t;
   volatile double temp={temp};volatile double r={result};
   if(!eq(f.out[i].v[j],i<n?r:old.out[i].v[j]))return 1;
  }}
  if(memcmp(f.a,old.a,sizeof f.a))return 2;
 }}return 0;
}}
"#,prior=if cross{format!("(j+1)%{width}")}else{"j".into()},temp=if two{"v*t"}else{"p*t"},result=if two{"p+temp"}else{"temp+1.0"});
                let f=Fixture::new(&source);f.write("driver.c",&c);
                let check=Session::default().check(&f.0,Settings::default());
                assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
                let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
                let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
                assert!(body.contains("load.f64x2"),"{body}");
                assert_eq!(body.contains("shuffle"),cross,"{body}");
                compare_native(&f,0);
            }
        }
    }
}


#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn double_record_map_mixed_widths_and_uniform_records() {
    let names=["x","y","z","w"];
    for src in 2..=4 {
        for dst in 2..=4 {
            let af=names[..src].iter().map(|n|format!("{n}:f64")).collect::<Vec<_>>().join(",");
            let of=names[..dst].iter().map(|n|format!("{n}:f64")).collect::<Vec<_>>().join(",");
            let output=names[..dst].iter().enumerate().map(|(j,n)|{
                let prior=names[(j+1)%src];
                format!("{n}:-x.{prior}*p.t+p.bias")
            }).collect::<Vec<_>>().join(",");
            let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct A{{{af}}}
#[abi(C)]
struct O{{{of}}}
struct Settings{{t:f64,bias:f64,unused:f64}}
#[abi(C)]
struct Frame{{t:f64,bias:f64,a:[A;67],out:[O;67]}}
fn map(p:Settings,a:&[A],dst:&mut[O]) req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]{{
 for i in 0..dst.len(){{let x=a[i];dst[i]=O{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();let p=Settings{{t:(*f).t,bias:(*f).bias,unused:0.0}};
 map(p,(*f).a[0..n],(*f).out[0..n]);
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#);
            let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <math.h>
#pragma clang fp contract(off)
typedef struct{{double v[{src}];}} A;
typedef struct{{double v[{dst}];}} O;
typedef struct{{double t,bias;A a[67];O out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f,old;
static int eq(double a,double b){{return (isnan(a)&&isnan(b))||!memcmp(&a,&b,8);}}
int32_t exercise(void){{
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<3;q++){{
  f.t=q==0?0.5:q==1?-1.0:0.0;f.bias=q==0?0.25:0.0;
  for(unsigned i=0;i<67;i++){{
   for(unsigned j=0;j<{src};j++)f.a[i].v[j]=(double)((int)i*3+(int)j-36)*0.25;
   for(unsigned j=0;j<{dst};j++)f.out[i].v[j]=99.0;
  }}
  f.a[0].v[0]=-0.0;f.a[1].v[1]=NAN;f.a[2].v[0]=INFINITY;old=f;
  run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<{dst};j++){{
   volatile double neg=-old.a[i].v[(j+1)%{src}];volatile double temp=neg*old.t;
   volatile double r=temp+old.bias;
   if(!eq(f.out[i].v[j],i<n?r:99.0))return 1;
  }}
  if(memcmp(f.a,old.a,sizeof f.a))return 2;
 }}return 0;
}}
"#);
            let f=Fixture::new(&source);f.write("driver.c",&c);
            let check=Session::default().check(&f.0,Settings::default());
            assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
            let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
            assert!(body.contains("load.f64x2")&&body.contains("shuffle"),"{body}");
            compare_native(&f,0);
        }
    }
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn double_record_map_division_preserves_ieee_order_and_tails() {
    let names=["x","y","z","w"];
    for width in 2..=4 {
        for mode in 1..3 {
            let fields=names[..width].iter().map(|n|format!("{n}:f64")).collect::<Vec<_>>().join(",");
            let output=names[..width].iter().enumerate().map(|(j,n)|{
                let next=names[(j+1)%width];
                match mode {0=>format!("{n}:x.{n}/y.{n}"),1=>format!("{n}:x.{n}/x.{next}"),_=>format!("{n}:x.{n}/x.{next}")}
            }).collect::<Vec<_>>().join(",");
            let (params,contract,loads,call)=match mode{
                0=>("a:&[V],b:&[V],dst:&mut[V]","req:[dst.len()<=a.len(),dst.len()<=b.len(),Disjoint(a,a.len(),dst,dst.len()),Disjoint(b,b.len(),dst,dst.len())]","let x=a[i];let y=b[i];","(*f).a[0..n],(*f).b[0..n],(*f).out[0..n]"),
                1=>("a:&[V],dst:&mut[V]","req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]","let x=a[i];","(*f).a[0..n],(*f).out[0..n]"),
                _=>("dst:&mut[V]","","let x=dst[i];","(*f).out[0..n]"),
            };
            let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct V{{{fields}}}
#[abi(C)]
struct Frame{{a:[V;67],b:[V;67],out:[V;67]}}
fn map({params}) {contract} {{
 for i in 0..dst.len(){{{loads}dst[i]=V{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();map({call});
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#);
            let (num,den)=match mode{
                0=>("old.a[i].v[j]","old.b[i].v[j]"),
                1=>("old.a[i].v[j]","old.a[i].v[(j+1)%WIDTH]"),
                _=>("old.out[i].v[j]","old.out[i].v[(j+1)%WIDTH]"),
            };
            let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#include <math.h>
#define WIDTH {width}
typedef struct{{double v[WIDTH];}} V;
typedef struct{{V a[67],b[67],out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f,old;
static int eq(double a,double b){{return (isnan(a)&&isnan(b))||!memcmp(&a,&b,8);}}
int32_t exercise(void){{
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<5;q++){{
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{
   f.a[i].v[j]=(double)((int)i*3+(int)j-36)*0.25;
   f.b[i].v[j]=(double)((int)i*5-(int)j-45)*0.125;
   f.out[i].v[j]=(double)((int)i*7+(int)j-20)*0.5;
  }}
  double special[5]={{0.0,-0.0,INFINITY,-INFINITY,NAN}};
  f.a[0].v[0]=special[q];f.b[0].v[0]=special[(q+1)%5];f.out[0].v[0]=special[q];
  f.a[1].v[1]=-0.0;f.b[1].v[1]=0.0;f.out[1].v[1]=-0.0;
  f.a[2].v[0]=INFINITY;f.b[2].v[0]=NAN;f.out[2].v[0]=INFINITY;
  old=f;run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{
   volatile double divisor={den};volatile double result={num}/divisor;
   if(!eq(f.out[i].v[j],i<n?result:old.out[i].v[j]))return 1;
  }}
  if(memcmp(f.a,old.a,sizeof f.a)||memcmp(f.b,old.b,sizeof f.b))return 2;
 }}return 0;
}}
"#);
            let f=Fixture::new(&source);f.write("driver.c",&c);
            let check=Session::default().check(&f.0,Settings::default());
            assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
            let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
            assert!(body.contains("load.f64x2")&&body.contains("fdiv"),"{body}");
            assert_eq!(body.contains("shuffle"),mode!=0,"{body}");
            compare_native(&f,0);
        }
    }
}


#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn double_record_map_rejects_mixed_scalar_field_sizes() {
    let f=Fixture::new(r#"
struct V{x:f32,y:f64}
fn map(dst:&mut[V]){
 for i in 0..dst.len(){let p=dst[i];dst[i]=V{x:p.x*2.0,y:p.y+1.0};}
}
fn main()->i32{
 let mut a=[V{x:1.0,y:2.0},V{x:2.0,y:3.0},V{x:3.0,y:4.0},V{x:4.0,y:5.0},V{x:5.0,y:6.0}];
 map(a[0..4]);
 if a[0].x!=2.0||a[3].x!=8.0||a[3].y!=6.0||a[4].x!=5.0||a[4].y!=6.0{return 1;}0
}
"#);
    let check=Session::default().check(&f.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
    assert!(!body.contains("load.f64x2")&&!body.contains("load.f32x4"),"{body}");
    compare_native(&f,0);
}
fn three_f64_record_views_source(body:&str)->String {
    format!(r#"
struct V{{x:f64,y:f64,z:f64}}
fn blend(t:f64,a:&[V],b:&[V],dst:&mut[V])
 req:[dst.len()<=a.len(),dst.len()<=b.len(),Disjoint(a,a.len(),dst,dst.len()),Disjoint(b,b.len(),dst,dst.len())]{{
 for i in 0..dst.len(){{let x=a[i];let y=b[i];dst[i]=V{{x:x.x+(y.x-x.x)*t,y:x.y+(y.y-x.y)*t,z:x.z+(y.z-x.z)*t}};}}
}}
{body}
"#)
}
#[test]
fn verified_three_f64_record_views_require_each_output_separation(){
    let values="V{x:1.0,y:2.0,z:3.0},V{x:4.0,y:5.0,z:6.0},V{x:7.0,y:8.0,z:9.0},V{x:9.0,y:9.0,z:9.0}";
    let run=|call:&str|three_f64_record_views_source(&format!("fn main()->i32{{let mut v=[{values}];{call};0}}"));
    let valid=Fixture::new(&run("blend(0.5,v[0..2],v[1..3],v[3..4])"));
    let checked=Session::default().check(&valid.0,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    for invalid in ["blend(0.5,v[0..2],v[1..3],v[1..2])","blend(0.5,v[0..2],v[2..4],v[3..4])","blend(0.5,v[2..3],v[0..2],v[2..4])"]{
        let f=Fixture::new(&run(invalid));
        let checked=Session::default().check(&f.0,Settings::default());
        assert!(checked.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{invalid}: {:#?}",checked.diagnostics);
    }
    for missing in [",Disjoint(a,a.len(),dst,dst.len())",",Disjoint(b,b.len(),dst,dst.len())"] {
        let f=Fixture::new(&run("blend(0.5,v[0..2],v[1..3],v[3..4])").replace(missing,""));
        let checked=Session::default().check(&f.0,Settings::default());
        assert!(checked.diagnostics.iter().any(|d|d.code=="HUE-M090"),"{:#?}",checked.diagnostics);
    }
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn three_f64_record_read_views_can_overlap_with_exact_native_results(){
    let f=Fixture::new(&three_f64_record_views_source(r#"
fn main()->i32{
 let mut v=[V{x:1.0,y:2.0,z:3.0},V{x:4.0,y:5.0,z:6.0},V{x:7.0,y:8.0,z:9.0},V{x:10.0,y:11.0,z:12.0},V{x:13.0,y:14.0,z:15.0},V{x:16.0,y:17.0,z:18.0},V{x:99.0,y:99.0,z:99.0},V{x:99.0,y:99.0,z:99.0},V{x:99.0,y:99.0,z:99.0},V{x:99.0,y:99.0,z:99.0},V{x:99.0,y:99.0,z:99.0},V{x:77.0,y:77.0,z:77.0}];
 blend(0.5,v[0..5],v[1..6],v[6..11]);
 if v[6].x!=2.5||v[6].y!=3.5||v[6].z!=4.5||v[10].x!=14.5||v[10].y!=15.5||v[10].z!=16.5 {return 1;}
 if v[0].x!=1.0||v[5].x!=16.0||v[11].z!=77.0{return 2;}0
}
"#));
    let check=Session::default().check(&f.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let body=ir.split_once("; blend (").unwrap().1.split("\n; ").next().unwrap();
    assert!(body.contains("load.f64x2")&&!body.contains("shuffle"),"{body}");
    compare_native(&f,0);
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn three_f64_scalar_views_and_record_maps_without_uniform_parameter(){
    let f=Fixture::new(r#"
fn mix(a:&[f64],b:&[f64],dst:&mut[f64])
 req:[dst.len()<=a.len(),dst.len()<=b.len(),Disjoint(a,a.len(),dst,dst.len()),Disjoint(b,b.len(),dst,dst.len())]{
 for i in 0..dst.len(){dst[i]=a[i]+b[i];}
}
struct A{x:f64,y:f64}
fn pair(a:&[A],b:&[A],dst:&mut[A])
 req:[dst.len()<=a.len(),dst.len()<=b.len(),Disjoint(a,a.len(),dst,dst.len()),Disjoint(b,b.len(),dst,dst.len())]{
 for i in 0..dst.len(){let x=a[i];let y=b[i];dst[i]=A{x:x.x+y.x,y:x.y+y.y};}
}
fn main()->i32{
 let mut a=[1.0,2.0,3.0,4.0,5.0,99.0,99.0,99.0,99.0,77.0];
 mix(a[0..4],a[1..5],a[5..9]);
 if a[5]!=3.0||a[8]!=9.0||a[9]!=77.0{return 1;}
 let mut v=[A{x:1.0,y:2.0},A{x:3.0,y:4.0},A{x:5.0,y:6.0},A{x:7.0,y:8.0},A{x:9.0,y:10.0},A{x:99.0,y:99.0},A{x:99.0,y:99.0},A{x:99.0,y:99.0},A{x:99.0,y:99.0},A{x:77.0,y:77.0}];
 pair(v[0..4],v[1..5],v[5..9]);
 if v[5].x!=4.0||v[5].y!=6.0||v[8].x!=16.0||v[8].y!=18.0||v[9].x!=77.0{return 2;}0
}
"#);
    let check=Session::default().check(&f.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let body=ir.split_once("; pair (").unwrap().1.split("\n; ").next().unwrap();
    assert!(body.contains("load.f64x2")&&!body.contains("shuffle"),"{body}");
    compare_native(&f,0);
}
#[test]
fn symbolic_plain_integer_records_check_all_back_edge_operations() {
    let source= r#"
struct Words{a:u32,b:u32,c:u32,d:u32}
struct Rule{keep:u32,set:u32,toggle:u32}
fn mask(p:Rule,dst:&mut[Words]){
 for i in 0..dst.len(){
  let w=dst[i];
  dst[i]=Words{a:w.a.bit_and(p.keep).bit_or(p.set).bit_xor(p.toggle),b:w.b.bit_and(p.keep).bit_or(p.set).bit_xor(p.toggle),c:w.c.bit_and(p.keep).bit_or(p.set).bit_xor(p.toggle),d:w.d.bit_and(p.keep).bit_or(p.set).bit_xor(p.toggle)};
 }
}
fn main()->i32{0}
"#;
    let fixture=Fixture::new(source);
    let check=Session::default().check(&fixture.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let i=check.functions.iter().position(|f|f.signature.name=="mask").unwrap();
    assert!(check.summaries[i].independently_verified());
    assert!(check.reports[i].states<100,"{:?}",check.reports[i]);
    for (bad,code) in [
        (source.replace("w.a.bit_and(p.keep).bit_or(p.set).bit_xor(p.toggle)","w.a+1"),"HUE-M007"),
        (source.replace("w.a.bit_and(p.keep).bit_or(p.set).bit_xor(p.toggle)","w.a.shl(32)"),"HUE-M007"),
        (source.replace("let w=dst[i]","let w=dst[i+1]"),"HUE-M001"),
    ] {
        fixture.write("main.hue",&bad);
        let check=Session::default().check(&fixture.0,Settings::default());
        assert!(check.diagnostics.iter().any(|d|d.code==code),"{code}: {:#?}",check.diagnostics);
    }
    let stale=r#"
struct Words{a:u32,b:u32}
fn update(dst:&mut[Words]) req:[dst.len()>0] {
 let old=dst[0];
 for i in 0..dst.len(){let w=dst[i];dst[i]=Words{a:w.a.bit_xor(1),b:w.b};}
 #[assert(dst[0].a==old.a)];
}
fn main()->i32{0}
"#;
    fixture.write("main.hue",stale);
    let check=Session::default().check(&fixture.0,Settings::default());
    assert!(!check.diagnostics.is_empty(),"stale facts must not be preserved");
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn bitwise_record_maps_preserve_integer_bits_and_exact_tails(){
    let names=["x","y","z","w"];
    for width in 2..=4 {
        for mode in 0..3 {
            let fields=names[..width].iter().map(|n|format!("{n}:u32")).collect::<Vec<_>>().join(",");
            let output=names[..width].iter().enumerate().map(|(j,n)|{
                let cross=names[(j+1)%width];
                match mode{
                    0=>format!("{n}:old.{n}.bit_and(rule.keep).bit_or(rule.set).bit_xor(rule.toggle)"),
                    1=>format!("{n}:old.{n}.bit_and(rule.keep).bit_or(x.{n}).bit_xor(rule.toggle)"),
                    _=>format!("{n}:x.{cross}.bit_and(rule.keep).bit_or(rule.set).bit_xor(rule.toggle)"),
                }
            }).collect::<Vec<_>>().join(",");
            let (params,contract,loads,call)=match mode{
                0=>("rule:Rule,dst:&mut[V]","","let old=dst[i];","rule,(*f).out[0..n]"),
                1=>("rule:Rule,a:&[V],dst:&mut[V]","req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]","let old=dst[i];let x=a[i];","rule,(*f).a[0..n],(*f).out[0..n]"),
                _=>("rule:Rule,a:&[V],dst:&mut[V]","req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]","let x=a[i];","rule,(*f).a[0..n],(*f).out[0..n]"),
            };
            let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct V{{{fields}}}
struct Rule{{keep:u32,set:u32,toggle:u32}}
#[abi(C)]
struct Frame{{keep:u32,set:u32,toggle:u32,a:[V;67],out:[V;67]}}
fn map({params}) {contract} {{
 for i in 0..dst.len(){{{loads}dst[i]=V{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();let rule=Rule{{keep:(*f).keep,set:(*f).set,toggle:(*f).toggle}};
 map({call});
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#);
            let (a,b)=match mode{0=>("old.out[i].v[j]","old.set"),1=>("old.out[i].v[j]","old.a[i].v[j]"),_=>("old.a[i].v[(j+1)%WIDTH]","old.set")};
            let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#define WIDTH {width}
typedef struct{{uint32_t v[WIDTH];}} V;
typedef struct{{uint32_t keep,set,toggle;V a[67],out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f,old;
int32_t exercise(void){{
 const uint32_t bits[5]={{0,0xffffffffu,0x55555555u,0xaaaaaaaau,0x80000000u}};
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<5;q++){{
  f.keep=bits[q];f.set=bits[(q+1)%5];f.toggle=bits[(q+2)%5];
  uint32_t key=0xabcdef01u;
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{
   key=key*1664525u+1013904223u;f.a[i].v[j]=key;f.out[i].v[j]=key^0x80000000u;
  }}
  f.a[0].v[0]=0;f.out[0].v[0]=0xffffffffu;old=f;run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{
   volatile uint32_t masked={a}&old.keep;
   volatile uint32_t selected=masked|{b};uint32_t result=selected^old.toggle;
   if(f.out[i].v[j]!=(i<n?result:old.out[i].v[j]))return 1;
  }}
  if(memcmp(f.a,old.a,sizeof f.a))return 2;
 }}return 0;
}}
"#);
            let f=Fixture::new(&source);f.write("driver.c",&c);
            let check=Session::default().check(&f.0,Settings::default());
            assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
            let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
            assert!(body.contains("load.i32x4")&&body.contains("band")&&body.contains("bxor"),"{body}");
            assert_eq!(body.contains("shuffle"),mode==2,"{body}");
            compare_native(&f,0);
        }
    }
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn bitwise_record_maps_mixed_widths_preserve_high_bit_literals() {
    let names=["x","y","z","w"];
    for src in 2..=4 {
        for dst in 2..=4 {
            let af=names[..src].iter().map(|n|format!("{n}:u32")).collect::<Vec<_>>().join(",");
            let of=names[..dst].iter().map(|n|format!("{n}:u32")).collect::<Vec<_>>().join(",");
            let output=names[..dst].iter().enumerate().map(|(j,n)|{
                let prior=names[(j+1)%src];
                format!("{n}:x.{prior}.bit_and(2147483649).bit_or(key).bit_xor(4294967295)")
            }).collect::<Vec<_>>().join(",");
            let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct A{{{af}}}
#[abi(C)]
struct O{{{of}}}
#[abi(C)]
struct Frame{{key:u32,a:[A;67],out:[O;67]}}
fn map(key:u32,a:&[A],dst:&mut[O]) req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]{{
 for i in 0..dst.len(){{let x=a[i];dst[i]=O{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();let key=(*f).key;map(key,(*f).a[0..n],(*f).out[0..n]);
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#);
            let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
typedef struct{{uint32_t v[{src}];}} A;
typedef struct{{uint32_t v[{dst}];}} O;
typedef struct{{uint32_t key;A a[67];O out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f,old;
int32_t exercise(void){{
 const uint32_t keys[]={{0,0xffffffffu,0x55555555u,0xaaaaaaaau,0x80000000u}};
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<5;q++){{
  f.key=keys[q];
  uint32_t bits=0xabcdef01u;
  for(unsigned i=0;i<67;i++){{
   for(unsigned j=0;j<{src};j++){{bits=bits*1664525u+1013904223u;f.a[i].v[j]=bits;}}
   for(unsigned j=0;j<{dst};j++)f.out[i].v[j]=0x77777777u;
  }}
  f.a[0].v[0]=0;f.a[0].v[1]=0xffffffffu;old=f;
  run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<{dst};j++){{
   volatile uint32_t masked=old.a[i].v[(j+1)%{src}]&0x80000001u;
   volatile uint32_t selected=masked|old.key;uint32_t r=selected^0xffffffffu;
   if(f.out[i].v[j]!=(i<n?r:0x77777777u))return 1;
  }}
  if(memcmp(f.a,old.a,sizeof f.a))return 2;
 }}return 0;
}}
"#);
            let f=Fixture::new(&source);f.write("driver.c",&c);
            let check=Session::default().check(&f.0,Settings::default());
            assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
            let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
            assert!(body.contains("load.i32x4")&&body.contains("shuffle")&&body.contains("band"),"{body}");
            compare_native(&f,0);
        }
    }
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn bitwise_record_maps_preserve_checked_arithmetic_and_dynamic_shift_fallback(){
    let f=Fixture::new(r#"
struct V{x:u32,y:u32}
fn dynamic(dst:&mut[V], k:u64) req:[k<32]{
 for i in 0..dst.len(){let p=dst[i];dst[i]=V{x:p.x,y:p.y.shr(k)};}
}
fn transform(dst:&mut[V]){
 for i in 0..dst.len(){
  let p=dst[i];
  dst[i]=V{x:p.x.bit_and(2147483647)+1,y:p.y.shr(1)};
 }
}
fn main()->i32 {
 let mut a=[V{x:4294967295,y:4294967295},V{x:0,y:0},V{x:2147483648,y:7},V{x:1,y:8},V{x:10,y:20}];
 transform(a[0..4]);
 dynamic(a[4..5],2);
 if a[4].y!=5||a[0].x!=2147483648||a[0].y!=2147483647||a[1].x!=1||a[2].x!=1||a[2].y!=3||a[3].x!=2||a[3].y!=4||a[4].x!=10{return 1;}0
}
"#);
    let check=Session::default().check(&f.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let body=ir.split_once("; transform (").unwrap().1.split("\n; ").next().unwrap();
    assert!(body.contains("load.i32x4"),"{body}");
    let dynamic=ir.split_once("; dynamic (").unwrap().1.split("\n; ").next().unwrap();
    assert!(!dynamic.contains("load.i32x4"),"{dynamic}");
    compare_native(&f,0);
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn checked_u32_record_maps_preserve_shift_and_arithmetic_bits() {
    let names=["x","y","z","w"];
    for width in 2..=4 {
        for cross in [false,true] {
            let fields=names[..width].iter().map(|n|format!("{n}:u32")).collect::<Vec<_>>().join(",");
            let output=names[..width].iter().enumerate().map(|(j,n)|{
                let prior=names[if cross{(j+1)%width}else{j}];
                format!("{n}:old.{prior}.bit_and(1).shl(31).bit_or(65535-old.{prior}.shr(16).bit_and(255)*257)")
            }).collect::<Vec<_>>().join(",");
            let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct V{{{fields}}}
#[abi(C)]
struct Frame{{out:[V;67]}}
fn map(dst:&mut[V]){{
 for i in 0..dst.len(){{let old=dst[i];dst[i]=V{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();map((*f).out[0..n]);
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#);
            let prior=if cross{"(j+1)%WIDTH"}else{"j"};
            let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#define WIDTH {width}
typedef struct{{uint32_t v[WIDTH];}} V;
typedef struct{{V out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f,old;
int32_t exercise(void){{
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<5;q++){{
  uint32_t key=0xabcdef01u+q;
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{key=key*1664525u+1013904223u;f.out[i].v[j]=key;}}
  f.out[0].v[0]=0;f.out[0].v[1]=0xffffffffu;old=f;run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{
   uint32_t x=old.out[i].v[{prior}];
   volatile uint32_t high=(x&1u)<<31,chan=(x>>16)&255u,scaled=chan*257u;
   uint32_t result=high|(65535u-scaled);
   if(f.out[i].v[j]!=(i<n?result:old.out[i].v[j]))return 1;
  }}
 }}return 0;
}}
"#);
            let f=Fixture::new(&source);f.write("driver.c",&c);
            let check=Session::default().check(&f.0,Settings::default());
            assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
            let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
            assert!(body.contains("load.i32x4")&&body.contains("ushr")&&body.contains("ishl")&&body.contains("imul"),"{body}");
            assert_eq!(body.contains("shuffle"),cross,"{body}");
            compare_native(&f,0);
        }
    }
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn u64_bitwise_record_maps_preserve_integer_bits_and_exact_tails(){
    let names=["x","y","z","w"];
    for width in 2..=4 {
        for mode in 0..3 {
            let fields=names[..width].iter().map(|n|format!("{n}:u64")).collect::<Vec<_>>().join(",");
            let output=names[..width].iter().enumerate().map(|(j,n)|{
                let cross=names[(j+1)%width];
                match mode{
                    0=>format!("{n}:old.{n}.bit_and(rule.keep).bit_or(rule.set).bit_xor(rule.toggle)"),
                    1=>format!("{n}:old.{n}.bit_and(rule.keep).bit_or(x.{n}).bit_xor(rule.toggle)"),
                    _=>format!("{n}:x.{cross}.bit_and(rule.keep).bit_or(rule.set).bit_xor(rule.toggle)"),
                }
            }).collect::<Vec<_>>().join(",");
            let (params,contract,loads,call)=match mode{
                0=>("rule:Rule,dst:&mut[V]","","let old=dst[i];","rule,(*f).out[0..n]"),
                1=>("rule:Rule,a:&[V],dst:&mut[V]","req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]","let old=dst[i];let x=a[i];","rule,(*f).a[0..n],(*f).out[0..n]"),
                _=>("rule:Rule,a:&[V],dst:&mut[V]","req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]","let x=a[i];","rule,(*f).a[0..n],(*f).out[0..n]"),
            };
            let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct V{{{fields}}}
struct Rule{{keep:u64,set:u64,toggle:u64}}
#[abi(C)]
struct Frame{{keep:u64,set:u64,toggle:u64,a:[V;67],out:[V;67]}}
fn map({params}) {contract} {{
 for i in 0..dst.len(){{{loads}dst[i]=V{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();let rule=Rule{{keep:(*f).keep,set:(*f).set,toggle:(*f).toggle}};
 map({call});
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#);
            let (a,b)=match mode{0=>("old.out[i].v[j]","old.set"),1=>("old.out[i].v[j]","old.a[i].v[j]"),_=>("old.a[i].v[(j+1)%WIDTH]","old.set")};
            let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#define WIDTH {width}
typedef struct{{uint64_t v[WIDTH];}} V;
typedef struct{{uint64_t keep,set,toggle;V a[67],out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f,old;
int32_t exercise(void){{
 const uint64_t bits[5]={{0,0xffffffffffffffffull,0x5555555555555555ull,0xaaaaaaaaaaaaaaaaull,0x8000000000000000ull}};
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<5;q++){{
  f.keep=bits[q];f.set=bits[(q+1)%5];f.toggle=bits[(q+2)%5];
  uint64_t key=0xabcdef01u;
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{
   key=key*6364136223846793005ull+1442695040888963407ull;f.a[i].v[j]=key;f.out[i].v[j]=key^0x8000000000000000ull;
  }}
  f.a[0].v[0]=0;f.out[0].v[0]=0xffffffffffffffffull;old=f;run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{
   volatile uint64_t masked={a}&old.keep;
   volatile uint64_t selected=masked|{b};uint64_t result=selected^old.toggle;
   if(f.out[i].v[j]!=(i<n?result:old.out[i].v[j]))return 1;
  }}
  if(memcmp(f.a,old.a,sizeof f.a))return 2;
 }}return 0;
}}
"#);
            let f=Fixture::new(&source);f.write("driver.c",&c);
            let check=Session::default().check(&f.0,Settings::default());
            assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
            let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
            assert!(body.contains("load.i64x2")&&body.contains("band")&&body.contains("bxor"),"{body}");
            assert_eq!(body.contains("shuffle"),mode==2,"{body}");
            compare_native(&f,0);
        }
    }
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn u64_bitwise_record_maps_mixed_widths_preserve_high_bit_literals() {
    let names=["x","y","z","w"];
    for src in 2..=4 {
        for dst in 2..=4 {
            let af=names[..src].iter().map(|n|format!("{n}:u64")).collect::<Vec<_>>().join(",");
            let of=names[..dst].iter().map(|n|format!("{n}:u64")).collect::<Vec<_>>().join(",");
            let output=names[..dst].iter().enumerate().map(|(j,n)|{
                let prior=names[(j+1)%src];
                format!("{n}:x.{prior}.bit_and(9223372036854775809).bit_or(key).bit_xor(18446744073709551615)")
            }).collect::<Vec<_>>().join(",");
            let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct A{{{af}}}
#[abi(C)]
struct O{{{of}}}
#[abi(C)]
struct Frame{{key:u64,a:[A;67],out:[O;67]}}
fn map(key:u64,a:&[A],dst:&mut[O]) req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]{{
 for i in 0..dst.len(){{let x=a[i];dst[i]=O{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();let key=(*f).key;map(key,(*f).a[0..n],(*f).out[0..n]);
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#);
            let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
typedef struct{{uint64_t v[{src}];}} A;
typedef struct{{uint64_t v[{dst}];}} O;
typedef struct{{uint64_t key;A a[67];O out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f,old;
int32_t exercise(void){{
 const uint64_t keys[]={{0,0xffffffffffffffffull,0x5555555555555555ull,0xaaaaaaaaaaaaaaaaull,0x8000000000000000ull}};
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<5;q++){{
  f.key=keys[q];
  uint64_t bits=0xabcdef01u;
  for(unsigned i=0;i<67;i++){{
   for(unsigned j=0;j<{src};j++){{bits=bits*6364136223846793005ull+1442695040888963407ull;f.a[i].v[j]=bits;}}
   for(unsigned j=0;j<{dst};j++)f.out[i].v[j]=0x7777777777777777ull;
  }}
  f.a[0].v[0]=0;f.a[0].v[1]=0xffffffffffffffffull;old=f;
  run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<{dst};j++){{
   volatile uint64_t masked=old.a[i].v[(j+1)%{src}]&0x8000000000000001ull;
   volatile uint64_t selected=masked|old.key;uint64_t r=selected^0xffffffffffffffffull;
   if(f.out[i].v[j]!=(i<n?r:0x7777777777777777ull))return 1;
  }}
  if(memcmp(f.a,old.a,sizeof f.a))return 2;
 }}return 0;
}}
"#);
            let f=Fixture::new(&source);f.write("driver.c",&c);
            let check=Session::default().check(&f.0,Settings::default());
            assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
            let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
            assert!(body.contains("load.i64x2")&&body.contains("shuffle")&&body.contains("band"),"{body}");
            compare_native(&f,0);
        }
    }
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn checked_u64_record_maps_preserve_shift_and_arithmetic_bits() {
    let names=["x","y","z","w"];
    for width in 2..=4 {
        for cross in [false,true] {
            let fields=names[..width].iter().map(|n|format!("{n}:u64")).collect::<Vec<_>>().join(",");
            let output=names[..width].iter().enumerate().map(|(j,n)|{
                let prior=names[if cross{(j+1)%width}else{j}];
                format!("{n}:old.{prior}.bit_and(1).shl(63).bit_or(65535-old.{prior}.shr(35).bit_and(255)+1)")
            }).collect::<Vec<_>>().join(",");
            let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct V{{{fields}}}
#[abi(C)]
struct Frame{{out:[V;67]}}
fn map(dst:&mut[V]){{
 for i in 0..dst.len(){{let old=dst[i];dst[i]=V{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();map((*f).out[0..n]);
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#);
            let prior=if cross{"(j+1)%WIDTH"}else{"j"};
            let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#define WIDTH {width}
typedef struct{{uint64_t v[WIDTH];}} V;
typedef struct{{V out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f,old;
int32_t exercise(void){{
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<5;q++){{
  uint64_t key=0xabcdef01u+q;
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{key=key*6364136223846793005ull+1442695040888963407ull;f.out[i].v[j]=key;}}
  f.out[0].v[0]=0;f.out[0].v[1]=0xffffffffffffffffull;old=f;run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{
   uint64_t x=old.out[i].v[{prior}];
   volatile uint64_t high=(x&1ull)<<63,chan=(x>>35)&255ull,scaled=chan;
   uint64_t result=high|(65535ull-scaled+1ull);
   if(f.out[i].v[j]!=(i<n?result:old.out[i].v[j]))return 1;
  }}
 }}return 0;
}}
"#);
            let f=Fixture::new(&source);f.write("driver.c",&c);
            let check=Session::default().check(&f.0,Settings::default());
            assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
            let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
            assert!(body.contains("load.i64x2")&&body.contains("ushr")&&body.contains("ishl")&&body.contains("iadd")&&body.contains("isub"),"{body}");
            assert_eq!(body.contains("shuffle"),cross,"{body}");
            compare_native(&f,0);
        }
    }
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn checked_u64_record_maps_leave_mul_and_dynamic_shifts_scalar(){
    let f=Fixture::new(r#"
struct V{x:u64,y:u64}
fn transform(dst:&mut[V]){
 for i in 0..dst.len(){let p=dst[i];dst[i]=V{x:p.x.bit_and(65535)*257,y:p.y};}
}
fn dyn_shift(dst:&mut[V],k:u64) req:[k<64]{
 for i in 0..dst.len(){let p=dst[i];dst[i]=V{x:p.x,y:p.y.shr(k)};}
}
fn main()->i32 {
 let mut a=[V{x:18446744073709551615,y:18446744073709551615},V{x:0,y:0},V{x:65536,y:7},V{x:1,y:8},V{x:10,y:20}];
 transform(a[0..4]);dyn_shift(a[0..4],1);
 if a[0].x!=16842495||a[0].y!=9223372036854775807||a[1].x!=0||a[2].x!=0||a[2].y!=3||a[3].x!=257||a[3].y!=4||a[4].x!=10{return 1;}0
}
"#);
    let check=Session::default().check(&f.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let body=ir.split_once("; transform (").unwrap().1.split("\n; ").next().unwrap();
    assert!(!body.contains("load.i64x2"),"{body}");
    let dynamic=ir.split_once("; dyn_shift (").unwrap().1.split("\n; ").next().unwrap();
    assert!(!dynamic.contains("load.i64x2"),"{dynamic}");
    compare_native(&f,0);
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn small_unsigned_record_maps_preserve_bits_and_nonflat_fallback(){
 for (ty,cty,packed,max,high) in [("u8","uint8_t","load.i8x16","0xffu","0x80u"),("u16","uint16_t","load.i16x8","0xffffu","0x8000u")] {
    let names=["x","y","z","w"];
    for width in 2..=4 {
        for mode in 0..3 {
            let fields=names[..width].iter().map(|n|format!("{n}:{ty}")).collect::<Vec<_>>().join(",");
            let output=names[..width].iter().enumerate().map(|(j,n)|{
                let cross=names[(j+1)%width];
                match mode{
                    0=>format!("{n}:old.{n}.bit_and(rule.keep).bit_or(rule.set).bit_xor(rule.toggle)"),
                    1=>format!("{n}:old.{n}.bit_and(rule.keep).bit_or(x.{n}).bit_xor(rule.toggle)"),
                    _=>format!("{n}:x.{cross}.bit_and(rule.keep).bit_or(rule.set).bit_xor(rule.toggle)"),
                }
            }).collect::<Vec<_>>().join(",");
            let (params,contract,loads,call)=match mode{
                0=>("rule:Rule,dst:&mut[V]","","let old=dst[i];","rule,(*f).out[0..n]"),
                1=>("rule:Rule,a:&[V],dst:&mut[V]","req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]","let old=dst[i];let x=a[i];","rule,(*f).a[0..n],(*f).out[0..n]"),
                _=>("rule:Rule,a:&[V],dst:&mut[V]","req:[dst.len()<=a.len(),Disjoint(a,a.len(),dst,dst.len())]","let x=a[i];","rule,(*f).a[0..n],(*f).out[0..n]"),
            };
            let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct V{{{fields}}}
struct Rule{{keep:{ty},set:{ty},toggle:{ty}}}
#[abi(C)]
struct Frame{{keep:{ty},set:{ty},toggle:{ty},a:[V;67],out:[V;67]}}
fn map({params}) {contract} {{
 for i in 0..dst.len(){{{loads}dst[i]=V{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();let rule=Rule{{keep:(*f).keep,set:(*f).set,toggle:(*f).toggle}};
 map({call});
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#);
            let (a,b)=match mode{0=>("old.out[i].v[j]","old.set"),1=>("old.out[i].v[j]","old.a[i].v[j]"),_=>("old.a[i].v[(j+1)%WIDTH]","old.set")};
            let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#define WIDTH {width}
typedef struct{{{cty} v[WIDTH];}} V;
typedef struct{{{cty} keep,set,toggle;V a[67],out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f,old;
int32_t exercise(void){{
 const {cty} bits[5]={{0,{max},({cty})0x5555u,({cty})0xaaaau,{high}}};
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<5;q++){{
  f.keep=bits[q];f.set=bits[(q+1)%5];f.toggle=bits[(q+2)%5];
  uint32_t key=0xabcdef01u;
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{
   key=key*1664525u+1013904223u;f.a[i].v[j]=key;f.out[i].v[j]=key^{high};
  }}
  f.a[0].v[0]=0;f.out[0].v[0]={max};old=f;run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{
   volatile {cty} masked={a}&old.keep;
   volatile {cty} selected=masked|{b};{cty} result=selected^old.toggle;
   if(f.out[i].v[j]!=(i<n?result:old.out[i].v[j]))return 1;
  }}
  if(memcmp(f.a,old.a,sizeof f.a))return 2;
 }}return 0;
}}
"#);
            let f=Fixture::new(&source);f.write("driver.c",&c);
            let check=Session::default().check(&f.0,Settings::default());
            assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
            let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
            assert_eq!(body.contains(packed),mode!=2,"{body}");
            if mode!=2 {assert!(!body.contains("shuffle")&&body.contains("band")&&body.contains("bxor"),"{body}");}
            compare_native(&f,0);
        }
    }
}
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn small_unsigned_record_maps_preserve_checked_arithmetic() {
    let names=["x","y","z","w"];
    for (ty,cty,packed,expr,oracle) in [("u8","uint8_t","load.i8x16","127-old.X.bit_and(63)+1","127u-(x&63u)+1u"),("u16","uint16_t","load.i16x8","old.X.bit_and(1).shl(15).bit_or(32767-old.X.shr(8).bit_and(127)*257)","((x&1u)<<15)|(32767u-((x>>8)&127u)*257u)")] {
    for width in 2..=4 {
        for cross in [false] {
            let fields=names[..width].iter().map(|n|format!("{n}:{ty}")).collect::<Vec<_>>().join(",");
            let output=names[..width].iter().enumerate().map(|(j,n)|{
                let prior=names[if cross{(j+1)%width}else{j}];
                format!("{n}:{}",expr.replace("X",prior))
            }).collect::<Vec<_>>().join(",");
            let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct V{{{fields}}}
#[abi(C)]
struct Frame{{out:[V;67]}}
fn map(dst:&mut[V]){{
 for i in 0..dst.len(){{let old=dst[i];dst[i]=V{{{output}}};}}
}}
trusted ffi export fn run(p:^mut Frame,n:usize) req:[Writable(p,1),Initialized(p,1),n<=67]{{
 let f=p.as_mut();map((*f).out[0..n]);
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#);
            let prior=if cross{"(j+1)%WIDTH"}else{"j"};
            let c=format!(r#"
#include <stdint.h>
#include <stddef.h>
#include <string.h>
#define WIDTH {width}
typedef struct{{{cty} v[WIDTH];}} V;
typedef struct{{V out[67];}} Frame;
extern void run(Frame*,size_t);
static Frame f,old;
int32_t exercise(void){{
 for(unsigned n=0;n<=67;n++)for(unsigned q=0;q<5;q++){{
  uint32_t key=0xabcdef01u+q;
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{key=key*1664525u+1013904223u;f.out[i].v[j]=key;}}
  f.out[0].v[0]=0;f.out[0].v[1]=({cty})~0u;old=f;run(&f,n);
  for(unsigned i=0;i<67;i++)for(unsigned j=0;j<WIDTH;j++){{
   {cty} x=old.out[i].v[{prior}];
   volatile {cty} result={oracle};
   if(f.out[i].v[j]!=(i<n?result:old.out[i].v[j]))return 1;
  }}
 }}return 0;
}}
"#);
            let f=Fixture::new(&source);f.write("driver.c",&c);
            let check=Session::default().check(&f.0,Settings::default());
            assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
            let body=ir.split_once("; map (").unwrap().1.split("\n; ").next().unwrap();
            assert!(body.contains(packed)&&body.contains("isub"),"{body}");
            if ty=="u16" {assert!(body.contains("ushr")&&body.contains("ishl")&&body.contains("imul"),"{body}");}
            assert_eq!(body.contains("shuffle"),cross,"{body}");
            compare_native(&f,0);
        }
    }
}
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn small_unsigned_record_maps_unsupported_byte_multiply_and_shift_fallback(){
 let f=Fixture::new(r#"
struct V{x:u8,y:u8}
fn mul(dst:&mut[V]){for i in 0..dst.len(){let p=dst[i];dst[i]=V{x:p.x.bit_and(7)*3,y:p.y.bit_and(7)*3};}}
fn shift(dst:&mut[V]){for i in 0..dst.len(){let p=dst[i];dst[i]=V{x:p.x.shr(1),y:p.y.shr(1)};}}
fn main()->i32{let mut a=[V{x:255,y:0},V{x:8,y:7},V{x:1,y:12},V{x:10,y:20}];mul(a[0..3]);shift(a[0..3]);if a[0].x!=10||a[0].y!=0||a[1].x!=0||a[1].y!=10||a[2].x!=1||a[2].y!=6||a[3].x!=10{return 1;}0}
"#);
 let check=Session::default().check(&f.0,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
 let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
 for name in ["mul","shift"] {let body=ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();assert!(!body.contains("load.i8x16"),"{body}");}
 compare_native(&f,0);
}

fn packed_tail_fixture() -> Fixture {
    let fixture = Fixture::new(include_str!("fixtures/packed_tail/main.hue"));
    fixture.write("guard.c", include_str!("fixtures/packed_tail/guard.c"));
    fixture
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn packed_tail_snapshot_uses_exact_widths() {
    let fixture = packed_tail_fixture();
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let ir = native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    for (name,tail) in [("tail8",false),("tail12",true)] {
        let body = ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert!(!body.contains("stack_addr")&&!body.contains("explicit_slot"),"{body}");
        assert_eq!(body.matches("load.i64").count(),1,"{body}");
        assert_eq!(body.matches("load.i32").count(),usize::from(tail),"{body}");
    }
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn packed_tail_snapshot_never_overreads_guard_page() {
    let fixture = packed_tail_fixture();
    compare_native(&fixture,0);
}

fn direct_record_store_fixture() -> Fixture {
    let fixture = Fixture::new(include_str!("fixtures/direct_record_store/main.hue"));
    fixture.write("guard.c",include_str!("fixtures/direct_record_store/guard.c"));
    fixture
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn direct_record_store_elides_only_complete_unpadded_temporaries() {
    let fixture=direct_record_store_fixture();
    let check=Session::default().check(&fixture.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    for (name,padded) in [("swap",false),("ordered",false),("padded",true)] {
        let body=ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert_eq!(body.contains("explicit_slot"),padded,"{body}");
    }
    for options in [native::Optimizations{storage_elision:false,..Default::default()},native::Optimizations{instrument_trust:true,..Default::default()}] {
        let fallback=native::emit_cranelift_with_options(&check,true,true,options).unwrap().code.ir.unwrap();
        let body=fallback.split_once("; swap (").unwrap().1.split("\n; ").next().unwrap();
        assert!(body.contains("explicit_slot"),"{body}");
    }
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn direct_record_store_preserves_rhs_aliases_effect_order_and_padding_fallback() {
    compare_native(&direct_record_store_fixture(),0);
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn independently_verified_history_maps_preserve_all_guarded_float_bits_and_tails() {
    let names=["x","y","z","w"];
    for width in 2..=4 {
        for (all,alternate,subtract) in [(false,false,false),(true,false,false),(false,true,false),(false,false,true),(true,false,true)] {
            let op=if subtract {"-"}else{"+"};
            let active=(0..width).map(|k|all||alternate&&k%2==1||!alternate&&k==0).collect::<Vec<_>>();
            let fields=names[..width].iter().map(|n|format!("{n}:f32")).collect::<Vec<_>>().join(",");
            let construct=names[..width].iter().enumerate().map(|(k,n)|format!("{n}:old.{n}{}",if active[k]{format!("{op}0.125")}else{String::new()})).collect::<Vec<_>>().join(",");
            let source=format!(r#"
use C "driver.c";
#[abi(C)]
struct V{{{fields}}}
#[abi(C)]
struct Frame{{position:[V;67],previous:[V;67]}}
fn update(position:&mut[V],previous:&mut[V]) req:[position.len()==previous.len(),Disjoint(position,position.len(),previous,previous.len())] {{
 for i in 0..position.len(){{
  let old=position[i];
  position[i]=V{{{construct}}};
  previous[i]=old;
 }}
}}
trusted ffi export fn run(p:^mut Frame,count:usize) req:[Writable(p,1),Initialized(p,1),count<=67] {{
 let f=p.as_mut();update((*f).position[0..count],(*f).previous[0..count]);
}}
trusted ffi fn exercise()->i32 effects:[];
fn main()->i32{{exercise()}}
"#);
            let driver=include_str!("fixtures/history_vector/driver.c")
                .replace("@WIDTH@",&width.to_string())
                .replace("@ACTIVE@",&active.iter().map(|&x|usize::from(x).to_string()).collect::<Vec<_>>().join(","))
                .replace("@OP@",op);
            let f=Fixture::new(&source);f.write("driver.c",&driver);
            let check=Session::default().check(&f.0,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
            let body=ir.split_once("; update (").unwrap().1.split("\n; ").next().unwrap();
            assert!(body.contains("load.i32x4")&&body.contains(if subtract{"fsub"}else{"fadd"}),"{body}");
            assert_eq!(body.contains("bnot.i32x4"),!all,"{body}");
            assert!(!body.contains("explicit_slot"),"{body}");
            compare_native(&f,0);
        }
    }
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn history_vector_keeps_other_shapes_on_ordinary_lowering() {
    let f=Fixture::new(include_str!("fixtures/history_vector/fallback.hue"));
    let check=Session::default().check(&f.0,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    for name in ["swap_fields","other_order","different_lengths","multiple_operations"] {
        let body=ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert!(!body.contains("load.i32x4"),"{body}");
    }
    compare_native(&f,0);
}

#[test]
#[cfg(all(windows,target_arch="x86_64"))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn generated_c_direct_link_preserves_pe_runtime_and_foreign_driver_fallback(){
    use object::Object;
    let hue=packaged_hue();
    let fixture=Fixture::new("fn main()->i32 {let a=[7,11];if a[0]+a[1]==18{0}else{1}}");
    let inspect=|path:&Path|{
        let bytes=fs::read(path).unwrap();
        let u16_at=|at|u16::from_le_bytes(bytes[at..at+2].try_into().unwrap());
        let coff=u32::from_le_bytes(bytes[0x3c..0x40].try_into().unwrap())as usize;
        let opt=coff+24;
        let file=object::File::parse(bytes.as_slice()).unwrap();
        let mut imports=file.imports().unwrap().into_iter().map(|i|{let i=i.unwrap();(i.library().to_vec(),format!("{:?}",i.name()))}).collect::<Vec<_>>();
        imports.sort();
        (u16_at(coff+4),u16_at(coff+22),u16_at(opt+68),u16_at(opt+70),imports)
    };
    for release in [false,true]{
        let mut common=vec!["build","main.hue","--backend","c","--clean"];
        if release{common.push("--release");}
        let cpu=env::var("HUE_TEST_TARGET_CPU").ok();
        if let Some(cpu)=cpu.as_deref(){common.extend(["--target-cpu",cpu]);}
        let mut direct=common.clone();direct.extend(["--out","direct.exe"]);
        let mut driver=common.clone();driver.extend(["--out","driver.exe","--c-define","HUE_TEST_LINK_CONTROL=1"]);
        for (args,expected,path) in [(direct,"direct","direct.exe"),(driver,"c-driver","driver.exe")]{
            let (result,json)=fixture.cli(&hue,&args);
            assert!(result.status.success(),"{json:#}");
            assert_eq!(json["native"]["link_driver"],expected);
            assert_eq!(Command::new(fixture.0.join(path)).status().unwrap().code(),Some(0));
        }
        assert_eq!(inspect(&fixture.0.join("direct.exe")),inspect(&fixture.0.join("driver.exe")));
    }
    let foreign=Fixture::new("use C \"answer.c\"; trusted ffi fn answer()->i32 effects:[];fn main()->i32{if answer()==42{0}else{1}}");
    foreign.write("answer.c","int answer(void){return 42;}");
    let (result,json)=foreign.cli(&hue,&["build","main.hue","--backend","c","--release","--clean","--out","foreign.exe"]);
    assert!(result.status.success(),"{json:#}");
    assert_eq!(json["native"]["link_driver"],"c-driver");
    assert_eq!(Command::new(foreign.0.join("foreign.exe")).status().unwrap().code(),Some(0));
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn scalar_map_dag_packs_exact_maps_and_leaves_other_loops_ordinary() {
    let fixture = Fixture::new(include_str!("fixtures/scalar_map_dag/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/scalar_map_dag/driver.c"));
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let ir = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    for (name, packed) in [("map_u8", "i8x16"), ("map_u16", "i16x8"), ("map_u32", "i32x4"), ("map_u64", "i64x2")] {
        let body = ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert!(body.contains(&format!("load.{packed}")), "{name}: {body}");
    }
    let fixture = Fixture::new(include_str!("fixtures/scalar_map_dag/negative.hue"));
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let ir = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    for name in ["neighboring", "multistore", "conditional", "effectful"] {
        let body=ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert!(!body.contains("load.i32x4"), "{name}: {body}");
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn scalar_map_dag_exact_widths_tails_and_guard_pages() {
    let fixture = Fixture::new(include_str!("fixtures/scalar_map_dag/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/scalar_map_dag/driver.c"));
    compare_native(&fixture, 0);
    let fallback = Fixture::new(include_str!("fixtures/scalar_map_dag/negative.hue"));
    compare_native(&fallback, 0);
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn scalar_map_dag_shifted_lanes_match_guard_page_oracle() {
    let source = include_str!("fixtures/scalar_map_dag/main.hue")
        .replace("values[i].bit_and(gain.bit_or(5)).bit_xor(90)", "values[i].shr(1).bit_and(gain.bit_or(5)).bit_xor(90)")
        .replace("(values[i]%32)", "(values[i].shr(2)%32)")
        .replace("(values[i]%256)", "(values[i].shr(4)%256)")
        .replace("(values[i]%1024)", "(values[i].shr(5)%1024).shl(2)");
    let driver = include_str!("fixtures/scalar_map_dag/driver.c")
        .replace("(v & (g|5u))", "((v>>1) & (g|5u))")
        .replace("(v%32u)", "((v>>2)%32u)")
        .replace("(v%256u)", "((v>>4)%256u)")
        .replace("(v%1024u)", "(((v>>5)%1024u)<<2)");
    let fixture = Fixture::new(&source);
    fixture.write("driver.c", &driver);
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn verified_acyclic_memory_helpers_inline_without_skipping_effects() {
    let fixture=Fixture::new(include_str!("fixtures/memory_inline/main.hue"));
    let check=Session::default().check(&fixture.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let body=|name:&str|ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
    // Both effectful argument evaluations remain, while the verified helper is
    // inlined. Branch and loop callers do not lose their SSA joins.
    assert_eq!(body("ordered").matches(" = call ").count(),2,"{}",body("ordered"));
    assert!(body("ordered").contains("load.i32"));
    for name in ["branch","repeat"]{let b=body(name);assert!(!b.contains(" = call ")&&!b.contains("\n    call ")&&b.contains("store "),"{name}: {b}");}
    // Acyclic helper with a runtime trust premise remains independently visible.
    let b=body("fallback");assert_eq!(b.matches(" = call ").count(),3,"{b}");
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn inlined_memory_helpers_match_native_argument_order_and_cache_edits() {
    let fixture=Fixture::new(include_str!("fixtures/memory_inline/main.hue"));
    compare_native(&fixture,0);
    let executable=packaged_hue();
    // Keep the instrumented path independently executable too.
    for backend in ["c","cranelift"] {
        let (status,payload)=fixture.cli(&executable,&["build","main.hue","--backend",backend,"--release","--instrument-trust","--out","instrumented.exe","--clean"]);
        assert!(status.status.success(),"{payload:#}");
        assert_eq!(Command::new(fixture.0.join("instrumented.exe")).status().unwrap().code(),Some(0));
    }
    let source="struct Cell {value:u32} fn read(p:&Cell)->u32 {p.value.bit_xor(1)} fn main()->i32 {let p=Cell{value:8};let v=read(&p);if v<2147483648{i32(v)}else{0}}";
    let edit=Fixture::new(source);
    for (text,expected) in [(source.to_owned(),9),(source.replace("bit_xor(1)","bit_xor(2)"),10)] {
        edit.write("main.hue",&text);
        let (status,payload)=edit.cli(&executable,&["build","main.hue","--backend","cranelift","--release","--out","edited.exe"]);
        assert!(status.status.success(),"{payload:#}");
        assert_eq!(Command::new(edit.0.join("edited.exe")).status().unwrap().code(),Some(expected));
    }
}

fn leaf_dce_fixture() -> Fixture {
    let mut source=String::new();
    for i in 0..64 {
        source.push_str(&format!("fn leaf_{i}(x:u32)->u32 {{ ((x%1024)+{i})%{} }}\n",257+i));
    }
    for g in 0..8 {
        let body=(g*8..g*8+8).map(|i|format!("leaf_{i}(x)")).collect::<Vec<_>>().join("+");
        source.push_str(&format!("fn group_{g}(x:u32)->u32 {{ {body} }}\n"));
    }
    let body=(0..8).map(|g|format!("group_{g}(x)")).collect::<Vec<_>>().join("+");
    source.push_str(&format!("fn total(x:u32)->u32 {{ {body} }}\n"));
    let expected=(0..64).map(|i|(123+i)%(257+i)).sum::<u32>();
    source.push_str(&format!("fn main()->i32 {{ if total(123)=={expected} {{0}}else{{1}} }}\n"));
    Fixture::new(&source)
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn release_dead_inline_leaves_do_not_emit_machine_bodies() {
    let fixture=leaf_dce_fixture();
    let check=Session::default().check(&fixture.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let complete=native::emit_cranelift(&check,true,true).unwrap();
    let compact=native::emit_cranelift(&check,true,false).unwrap();
    assert!(compact.code.bytes.len()+512<complete.code.bytes.len(),"{} vs {}",compact.code.bytes.len(),complete.code.bytes.len());
    assert!(complete.code.ir.as_ref().unwrap().contains("; leaf_63 ("));
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn dead_inline_leaves_preserve_linked_outputs_and_debug_twin() {
    let fixture=leaf_dce_fixture();
    compare_native(&fixture,0);
    let executable=packaged_hue();
    let (status,payload)=fixture.cli(&executable,&["build","main.hue","--backend","cranelift","--release","--clean","--out","compact.exe","--debug-artifact","unstripped.exe","--link-map","compact.map"]);
    assert!(status.status.success(),"{payload:#}");
    for name in ["compact.exe","unstripped.exe"] {
        assert_eq!(Command::new(fixture.0.join(name)).status().unwrap().code(),Some(0));
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn scalar_map_dag_packs_signed_and_float_operations() {
    for (source,driver,lanes) in [
        (include_str!("fixtures/scalar_map_signed/main.hue"),include_str!("fixtures/scalar_map_signed/driver.c"),&[("map_i8","i8x16"),("map_i16","i16x8"),("map_i32","i32x4"),("map_i64","i64x2")][..]),
        (include_str!("fixtures/scalar_map_floats/main.hue"),include_str!("fixtures/scalar_map_floats/driver.c"),&[("map_f32","f32x4"),("map_f64","f64x2")][..]),
    ] {
        let f=Fixture::new(source);f.write("driver.c",driver);
        let check=Session::default().check(&f.0,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
        for (name,lane) in lanes {
            let body=ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
            assert!(body.contains(&format!("load.{lane}")),"{body}");
            if name.starts_with("map_i") {
                assert!(body.contains("sshr")&&!body.contains("sdiv")&&!body.contains("srem"),"{body}");
            } else {
                assert!(body.contains("fmul")&&body.contains("fadd")&&body.contains("fdiv")&&!body.contains("fma"),"{body}");
            }
        }
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn scalar_map_dag_signed_and_ieee_floats_match_guard_pages() {
    for (source,driver) in [
        (include_str!("fixtures/scalar_map_signed/main.hue"),include_str!("fixtures/scalar_map_signed/driver.c")),
        (include_str!("fixtures/scalar_map_floats/main.hue"),include_str!("fixtures/scalar_map_floats/driver.c")),
    ] {
        let f=Fixture::new(source);f.write("driver.c",driver);compare_native(&f,0);
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn verifier_operand_ranges_narrow_field_arithmetic_but_not_joined_signed_values() {
    let source = include_str!("fixtures/verified_arithmetic_ranges/main.hue");
    let fixture = Fixture::new(source);
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let function = |name: &str| check.functions.iter().find(|f| f.signature.name == name).unwrap();
    for name in ["quotient", "remainder"] {
        let f = function(name);
        assert!(check.summaries[f.id].independently_verified());
        let ranges = check.reports[f.id].arithmetic_ranges();
        assert_eq!(ranges.len(), 1, "{name}: {ranges:?}");
        assert_eq!((ranges[0].left_min, ranges[0].left_max), (0, 4294967295));
        assert_eq!((ranges[0].right_min, ranges[0].right_max), (1, 4294967295));
    }
    for name in ["joined", "plain"] {
        assert!(check.reports[function(name).id].arithmetic_ranges().is_empty(), "{name}");
    }
    let ir = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    let body = |name: &str| ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
    for (name, op) in [("quotient", "udiv"), ("remainder", "urem")] {
        let b = body(name);
        assert!(b.contains(op) && b.matches("ireduce.i32").count() == 2 && b.contains("uextend.i64"), "{name}: {b}");
    }
    for name in ["joined", "plain"] {
        let b = body(name);
        assert!(b.contains("sdiv") && !b.contains("udiv") && !b.contains("ireduce.i32"), "{name}: {b}");
    }
    // Weaken the record invariant without changing the division expressions.
    // A stale cache must not authorize truncation.
    fixture.write("main.hue", &source.replace("x<=4294967295", "x<=9223372036854775807").replace("x:4294967295,d:3", "x:4294967298,d:3").replace("1431655765", "1431655766"));
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let ir = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    let b = ir.split_once("; quotient (").unwrap().1.split("\n; ").next().unwrap();
    assert!(b.contains("sdiv") && !b.contains("ireduce.i32"), "{b}");
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn verifier_operand_ranges_match_native_and_survive_cache_replay() {
    let source = include_str!("fixtures/verified_arithmetic_ranges/main.hue");
    let fixture = Fixture::new(source);
    compare_native(&fixture, 0);
    let hue = packaged_hue();
    let ir = |clean: bool| {
        let mut args = vec!["ir", "main.hue", "--cranelift", "--release", "--proof-cache", "proofs.json"];
        if clean { args.push("--clean"); }
        let output = Command::new(&hue).current_dir(&fixture.0).args(args).output().unwrap();
        assert!(output.status.success(), "{}", String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().lines().filter(|l| !l.starts_with("pass ")).collect::<Vec<_>>().join("\n")
    };
    let cold = ir(false);
    let warm = ir(false);
    assert_eq!(cold, warm);
    assert!(warm.contains("udiv") && warm.contains("urem") && warm.contains("ireduce.i32"));
    let (status, audit) = fixture.cli(&hue, &["verify", "main.hue", "--audit", "--proof-cache", "proofs.json"]);
    assert!(status.status.success(), "{audit:#}");
    let json = audit.to_string();
    assert!(json.contains("optimizer_ranges"), "{audit:#}");
    let widened = source.replace("x<=4294967295", "x<=9223372036854775807").replace("x:4294967295,d:3", "x:4294967298,d:3").replace("1431655765", "1431655766");
    fixture.write("main.hue", &widened);
    let edited = ir(false);
    assert_eq!(edited, ir(true));
    let b = edited.split_once("; quotient (").unwrap().1.split("\n; ").next().unwrap();
    assert!(b.contains("sdiv") && !b.contains("ireduce.i32"), "{b}");
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn verifier_signed_range_division_uses_i32_except_min_overflow_pair() {
    let fixture=Fixture::new(include_str!("fixtures/verified_arithmetic_ranges/signed.hue"));
    let check=Session::default().check(&fixture.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let body=|name:&str|ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
    for (name,op) in [("q","sdiv"),("r","srem"),("nq","sdiv"),("nr","srem")] {
        let b=body(name);
        assert!(b.contains(op)&&b.matches("ireduce.i32").count()==2&&b.contains("sextend.i64"),"{name}: {b}");
    }
    for (name,op) in [("hq","sdiv"),("hr","srem")] {
        let b=body(name);
        assert!(b.contains(op)&&!b.contains("ireduce.i32"),"{name}: {b}");
    }
}
#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn verifier_signed_range_min_overflow_pair_and_edges_match_native() {
    let fixture=Fixture::new(include_str!("fixtures/verified_arithmetic_ranges/signed.hue"));
    compare_native(&fixture,0);
}


#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn loop_verifier_operand_ranges_cover_symbolic_body_and_later_wider_iteration() {
    let fixture=Fixture::new(include_str!("fixtures/verified_arithmetic_ranges/signed.hue"));
    let check=Session::default().check(&fixture.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let f=|name:&str|check.functions.iter().find(|f|f.signature.name==name).unwrap();
    let map=f("map");
    assert!(check.summaries[map.id].independently_verified());
    assert!(check.reports[map.id].states<10, "symbolic loop should be summarized");
    let ranges=check.reports[map.id].arithmetic_ranges();
    assert_eq!(ranges.len(),1,"{ranges:?}");
    assert!(ranges[0].narrow_type().is_some_and(|i|i.signed&&i.bits==32),"{ranges:?}");
    let join=f("loop_join");
    assert!(check.reports[join.id].arithmetic_ranges().is_empty(),"later iteration's wide divisor must block narrowing");
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let body=|name:&str|ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
    let b=body("map");
    assert!(b.contains("sdiv")&&b.matches("ireduce.i32").count()>=2&&b.contains("sextend.i64"),"{b}");
    let b=body("loop_join");
    assert!(b.contains("sdiv")&&!b.contains("ireduce.i32"),"{b}");
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn loop_range_evidence_zero_tails_and_wide_invariant_edit_match_native() {
    let source=include_str!("fixtures/verified_arithmetic_ranges/loop_map/main.hue");
    let fixture=Fixture::new(source);
    fixture.write("driver.c",include_str!("fixtures/verified_arithmetic_ranges/loop_map/driver.c"));
    compare_native(&fixture,0);
    let hue=packaged_hue();
    let ir=||{
        let output=Command::new(&hue).current_dir(&fixture.0)
            .args(["ir","main.hue","--cranelift","--release","--proof-cache","loop-proofs.json"])
            .output().unwrap();
        assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().lines().filter(|s|!s.starts_with("pass ")).collect::<Vec<_>>().join("\n")
    };
    let first=ir();
    assert_eq!(first,ir());
    let body=first.split_once("; process (").unwrap().1.split("\n; ").next().unwrap();
    assert!(body.contains("ireduce.i32")&&body.contains("sdiv")&&body.contains("sextend.i64"),"{body}");
    let widened=source.replace("d<=2147483520","d<=2147483647");
    fixture.write("main.hue",&widened);
    let edited=ir();
    let body=edited.split_once("; process (").unwrap().1.split("\n; ").next().unwrap();
    assert!(body.contains("sdiv")&&!body.contains("ireduce.i32"),"{body}");
    compare_native(&fixture,0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn exact_verified_memory_divisors_use_bit_operations_and_keep_effects() {
    let fixture=Fixture::new(include_str!("fixtures/verified_arithmetic_ranges/constant.hue"));
    let check=Session::default().check(&fixture.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let f=|name:&str|check.functions.iter().find(|f|f.signature.name==name).unwrap();
    for name in ["quotient","remainder","local","effect_div"]{
        let function=f(name);
        assert!(check.summaries[function.id].independently_verified());
        assert!(check.reports[function.id].arithmetic_ranges().iter().any(|f|f.exact_positive_divisor()==Some(16)),"{name}");
    }
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let body=|name:&str|ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
    for (name,operation) in [("quotient","ushr"),("remainder","band"),("local","ushr"),("effect_div","ushr")]{
        let b=body(name);
        assert!(b.contains(operation)&&!b.contains("sdiv")&&!b.contains("srem")&&!b.contains("udiv")&&!b.contains("urem"),"{name}: {b}");
    }
    let b=body("joined");
    assert!(b.contains("sdiv")&&!b.contains("ushr"),"{b}");
}
#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn exact_verified_memory_divisors_preserve_calls_and_signed_edges_native() {
    let fixture=Fixture::new(include_str!("fixtures/verified_arithmetic_ranges/constant.hue"));
    compare_native(&fixture,0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn exact_loop_invariant_divisors_enable_scalar_map_vectorization() {
    let fixture=Fixture::new(include_str!("fixtures/verified_arithmetic_ranges/constant_map/main.hue"));
    fixture.write("driver.c",include_str!("fixtures/verified_arithmetic_ranges/constant_map/driver.c"));
    let check=Session::default().check(&fixture.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let ir=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let body=|name:&str|ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
    for (name,operation) in [("divide","ushr"),("divide_direct","ushr"),("remainder","band"),("mixed","bxor")]{
        let b=body(name);
        assert!(b.contains("load.i64x2")&&b.contains(operation)&&!b.contains("udiv")&&!b.contains("urem"),"{name}: {b}");
    }
}
#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn exact_loop_invariant_divisors_match_zero_odd_tails_and_full_u64_domain() {
    let fixture=Fixture::new(include_str!("fixtures/verified_arithmetic_ranges/constant_map/main.hue"));
    fixture.write("driver.c",include_str!("fixtures/verified_arithmetic_ranges/constant_map/driver.c"));
    compare_native(&fixture,0);
}


#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn exact_divisor_cache_edit_restores_dynamic_division() {
    let source=include_str!("fixtures/verified_arithmetic_ranges/constant_map/main.hue");
    let driver=include_str!("fixtures/verified_arithmetic_ranges/constant_map/driver.c");
    let fixture=Fixture::new(source);
    fixture.write("driver.c",driver);
    let hue=packaged_hue();
    let ir=|clean:bool|{
        let mut args=vec!["ir","main.hue","--cranelift","--release","--proof-cache","constant-proofs.json"];
        if clean{args.push("--clean");}
        let output=Command::new(&hue).current_dir(&fixture.0).args(args).output().unwrap();
        assert!(output.status.success(),"{}",String::from_utf8_lossy(&output.stderr));
        String::from_utf8(output.stdout).unwrap().lines().filter(|s|!s.starts_with("pass ")).collect::<Vec<_>>().join("\n")
    };
    let first=ir(false);assert_eq!(first,ir(false));
    for name in ["divide","divide_direct","remainder"] {
        let b=first.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert!(b.contains("load.i64x2")&&!b.contains("udiv")&&!b.contains("urem"),"{name}: {b}");
    }
    fixture.write("main.hue",&source.replace("d==16","d>=16 && d<=17").replace("if d!=16{return;}","if d<16||d>17{return;}"));
    fixture.write("driver.c",&driver.replace("if(d!=16)return;","if(d<16||d>17)return;"));
    let edited=ir(false);assert_eq!(edited,ir(true));
    for (name,op) in [("divide","udiv"),("divide_direct","udiv"),("remainder","urem")] {
        let b=edited.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert!(b.contains(op)&&!b.contains("load.i64x2"),"{name}: {b}");
    }
    compare_native(&fixture,0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn uniform_scalar_fills_vectorize_without_destination_loads() {
    let fixture = Fixture::new(include_str!("fixtures/proof_uniform_fill/main.hue"));
    fixture.write(
        "driver.c",
        include_str!("fixtures/proof_uniform_fill/driver.c"),
    );
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let ir = native::emit_cranelift(&check, true, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    let body = |name: &str| {
        ir.split_once(&format!("; {name} ("))
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap()
    };
    for (name, packed) in [
        ("fill_u8", "i8x16"),
        ("fill_u16", "i16x8"),
        ("fill_u32", "i32x4"),
        ("fill_u64", "i64x2"),
        ("fill_i8", "i8x16"),
        ("fill_i16", "i16x8"),
        ("fill_i32", "i32x4"),
        ("fill_i64", "i64x2"),
        ("fill_f32", "f32x4"),
        ("fill_f64", "f64x2"),
    ] {
        let b = body(name);
        assert!(
            b.contains(&format!("splat.{packed}")) && !b.contains("load."),
            "{name}: {b}"
        );
        let bulk = matches!(name, "fill_u8" | "fill_i8");
        assert_eq!(b.contains("%Memset"), bulk, "{name}: {b}");
        if bulk {
            assert!(b.contains("512"), "missing bulk length threshold: {b}");
        }
    }
    for (name, op) in [("quotient", "sdiv"), ("urem", "urem")] {
        let b = body(name);
        assert!(
            b.contains("splat.i64x2") && b.matches(op).count() == 1 && !b.contains("load.i64x2"),
            "{name}: {b}"
        );
    }
}
#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn uniform_scalar_fills_match_guard_pages_all_widths_and_dynamic_divisors() {
    let fixture = Fixture::new(include_str!("fixtures/proof_uniform_fill/main.hue"));
    fixture.write(
        "driver.c",
        include_str!("fixtures/proof_uniform_fill/driver.c"),
    );
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn repeated_integer_byte_patterns_select_memset_without_guessing() {
    let fixture = Fixture::new(include_str!("fixtures/proof_repeated_byte_fill/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/proof_repeated_byte_fill/driver.c"));
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let ir = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    for (name, eligible) in [
        ("fill_u16", true), ("fill_u32", true), ("fill_u64", true),
        ("fill_i16", true), ("fill_i32", true), ("fill_i64", true),
        ("fill_u64zero", true), ("fill_u64mixed", false), ("fill_u16mixed", false),
    ] {
        let body = ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert_eq!(body.contains("%Memset"), eligible, "{name}: {body}");
        assert!(body.contains("splat.") && !body.contains("load."), "{name}: {body}");
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn repeated_integer_byte_patterns_match_guard_pages() {
    let fixture = Fixture::new(include_str!("fixtures/proof_repeated_byte_fill/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/proof_repeated_byte_fill/driver.c"));
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn native_record_byte_repeat_replaces_only_exact_unsigned_patterns() {
    let fixture = Fixture::new(include_str!("fixtures/record_byte_repeat/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/record_byte_repeat/driver.c"));
    let hue = packaged_hue();
    for cpu in ["baseline", "native"] {
        let (status, payload) = fixture.cli(&hue, &["ir", "main.hue", "--cranelift", "--target-cpu", cpu, "--release"]);
        assert!(status.status.success(), "{payload:#}");
        let dump = payload["ir"].as_str().unwrap();
        for (name, eligible) in [
            ("low16", true), ("high16", true), ("low32", true),
            ("middle32", true), ("high32", true), ("odd_shift32", false),
            ("narrow_mask32", false), ("other_factor32", false),
        ] {
            let body = dump.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
            let expected = cpu == "native" && std::arch::is_x86_feature_detected!("ssse3") && eligible;
            assert_eq!(body.contains(" = x86_pshufb "), expected, "{name}: {body}");
        }
        for backend in ["cranelift", "c"] {
            let output = format!("repeat-{backend}-{cpu}.exe");
            let (status, payload) = fixture.cli(&hue, &["build", "main.hue", "--out", &output, "--backend", backend, "--target-cpu", cpu, "--release", "--clean"]);
            assert!(status.status.success(), "{payload:#}");
            assert_eq!(Command::new(fixture.0.join(output)).status().unwrap().code(), Some(0));
        }
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn record_uniform_bit_chains_only_fold_eligible_packed_dags() {
    let fixture = Fixture::new(include_str!("fixtures/record_bit_affine/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/record_bit_affine/driver.c"));
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let dump = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    for bits in [8, 16, 32, 64] {
        for (case, expected) in [("normal", 2), ("longer", 2), ("refusal", 4)] {
            let name = format!("{case}{bits}");
            let body = dump.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
            let load = format!("load.i{bits}x{}", 128 / bits);
            let packed = body.split_once(&load).unwrap().1.split("\n    store ").next().unwrap();
            let ops = packed.lines().filter(|line| [" = band ", " = bor ", " = bxor "].iter().any(|op| line.contains(op))).count();
            assert_eq!(ops, expected, "{name}: {packed}");
        }
    }
}
#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn record_uniform_bit_chains_match_independent_bit_oracle() {
    let fixture = Fixture::new(include_str!("fixtures/record_bit_affine/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/record_bit_affine/driver.c"));
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn scalar_uniform_bit_chains_only_fold_eligible_packed_dags() {
    let fixture = Fixture::new(include_str!("fixtures/scalar_bit_affine/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/scalar_bit_affine/driver.c"));
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let dump = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    for bits in [8,16,32,64] {
        for (case, expected) in [("normal",2),("longer",2),("refusal",4),("short",2)] {
            let name = format!("{case}_u{bits}");
            let body = dump.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
            let load = format!("load.i{bits}x{}",128/bits);
            let load_at = body.find(&load).unwrap();
            let start = body[..load_at].rfind('\n').unwrap_or(0);
            let mut definitions = std::collections::HashMap::new();
            let mut root = None;
            for line in body[start..].lines() {
                let tokens: Vec<_> = line.split_whitespace().collect();
                if tokens.first() == Some(&"store") {
                    root = Some(tokens[1].trim_end_matches(','));
                    break;
                }
                if tokens.get(1) == Some(&"=") { definitions.insert(tokens[0], tokens[2..].to_vec()); }
            }
            let mut pending = vec![root.expect("packed store")];
            let mut visited = std::collections::HashSet::new();
            let mut ops = 0;
            let mut saw_load = false;
            while let Some(value) = pending.pop() {
                if !visited.insert(value) { continue; }
                let Some(def) = definitions.get(value) else { continue; };
                let opcode = def[0].split('.').next().unwrap();
                if matches!(opcode,"band" | "bor" | "bxor") {
                    ops += 1;
                    pending.extend(def[1..].iter().map(|token| token.trim_end_matches(',')));
                } else if def[0] == load { saw_load = true; }
            }
            assert!(saw_load, "{name}: packed store must depend on its input");
            assert_eq!(ops, expected, "{name}: {definitions:?}");
            let emitted = definitions.values().filter(|def| {
                matches!(def[0].split('.').next().unwrap(), "band" | "bor" | "bxor")
            }).count();
            assert_eq!(emitted, expected, "{name}: dead packed bit operations remain");
        }
    }
}
#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn scalar_uniform_bit_chains_match_independent_bit_oracle() {
    let fixture = Fixture::new(include_str!("fixtures/scalar_bit_affine/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/scalar_bit_affine/driver.c"));
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn packed_narrow_products_require_two_nonnegative_signed_word_bounds() {
    let fixture = Fixture::new(include_str!("fixtures/packed_narrow_mul/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/packed_narrow_mul/driver.c"));
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let dump = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    for (name, expected) in [("narrow_byte", true), ("narrow_two_masks", true), ("wide_refusal", false), ("carry_refusal", false)] {
        let body = dump.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert_eq!(body.contains("iadd_pairwise"), expected, "{name}: {body}");
        assert_eq!(body.contains("swiden_low"), expected, "{name}: {body}");
        assert_eq!(body.contains("swiden_high"), expected, "{name}: {body}");
    }
}
#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn packed_narrow_products_match_independent_unsigned_boundary_oracles() {
    let fixture = Fixture::new(include_str!("fixtures/packed_narrow_mul/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/packed_narrow_mul/driver.c"));
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn packed_byte_and_word_products_vectorize_ordinary_verified_maps() {
    let fixture = Fixture::new(include_str!("fixtures/packed_byte_word_products/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/packed_byte_word_products/driver.c"));
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let dump = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    for (name, ty) in [("byte_product", "i8x16"), ("word_product", "i64x2"), ("signed_byte", "i8x16"), ("signed_word", "i64x2")] {
        let body = dump.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert!(body.contains(&format!("load.{ty}")), "{name}: {body}");
        if name == "byte_product" || name == "signed_byte" {
            assert!(body.contains("bitcast.i16x8"), "{body}");
            // Unsigned bounded coefficients now use one word multiply;
            // signed byte products still use separate low/high products.
            assert_eq!(body.contains("ushr"), name == "signed_byte", "{body}");
        }
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn packed_byte_and_word_products_match_independent_boundary_oracle() {
    let fixture = Fixture::new(include_str!("fixtures/packed_byte_word_products/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/packed_byte_word_products/driver.c"));
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn packed_narrow_dword_products_require_two_proved_u32_bounds() {
    let fixture = Fixture::new(include_str!("fixtures/packed_narrow_dword/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/packed_narrow_dword/driver.c"));
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let dump = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    for (name, expected) in [("narrow_first", true), ("narrow_both", true), ("wide_refusal", false), ("carry_refusal", false), ("affine_narrow", true), ("dead_narrow", false)] {
        let body = dump.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        // The dead local leaves a noncanonical loop in the existing scalar
        // fallback. It must still compile and must not select narrow lowering.
        if name == "dead_narrow" {
            assert!(body.contains("load.i64 ") && body.contains("store "), "{name}: {body}");
        } else {
            assert!(body.contains("load.i64x2"), "{name}: {body}");
        }
        assert_eq!(body.contains("uwiden_low"), expected, "{name}: {body}");
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn packed_narrow_dword_products_match_independent_boundary_oracle() {
    let fixture = Fixture::new(include_str!("fixtures/packed_narrow_dword/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/packed_narrow_dword/driver.c"));
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn packed_byte_products_require_uniform_coefficient_and_no_carry() {
    let fixture = Fixture::new(include_str!("fixtures/packed_byte_no_carry/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/packed_byte_no_carry/driver.c"));
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let dump = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    for (name, fast) in [("exact_limit", true), ("exact_variable", true), ("exact_reversed", true), ("nonuniform_refusal", false), ("contract_refusal", false)] {
        let body = dump.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert!(body.contains("load.i8x16") && body.contains("bitcast.i16x8"), "{name}: {body}");
        assert_eq!(!body.contains("ushr"), fast, "{name}: {body}");
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn packed_byte_products_match_no_carry_boundary_oracle() {
    let fixture = Fixture::new(include_str!("fixtures/packed_byte_no_carry/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/packed_byte_no_carry/driver.c"));
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn flat_record_byte_and_word_products_vectorize_without_cross_field_carry() {
    let fixture = Fixture::new(include_str!("fixtures/packed_record_products/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/packed_record_products/driver.c"));
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let dump = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    for (name, packed, ty, split) in [
        ("color_product", true, "i8x16", false),
        ("color_limit", true, "i8x16", false),
        ("color_nonuniform", true, "i8x16", true),
        ("color_nonflat", false, "i8x16", false),
        ("word_product", true, "i64x2", false),
        ("word_nonflat", false, "i64x2", false),
    ] {
        let body = dump.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert_eq!(body.contains(&format!("load.{ty}")), packed, "{name}: {body}");
        if packed && ty == "i8x16" {
            assert!(body.contains("bitcast.i16x8"), "{name}: {body}");
            assert_eq!(body.contains("ushr"), split, "{name}: {body}");
        }
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn flat_record_byte_and_word_products_match_independent_boundary_oracle() {
    let fixture = Fixture::new(include_str!("fixtures/packed_record_products/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/packed_record_products/driver.c"));
    compare_native(&fixture, 0);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn flat_record_narrow_products_use_only_exact_operand_bounds() {
    let fixture = Fixture::new(include_str!("fixtures/packed_record_narrow/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/packed_record_narrow/driver.c"));
    let check = Session::default().check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let dump = native::emit_cranelift(&check, true, true).unwrap().code.ir.unwrap();
    for (name, lane, marker, expected) in [
        ("d_narrow", "i32x4", "iadd_pairwise", true),
        ("d_wide", "i32x4", "iadd_pairwise", false),
        ("d_nonflat", "i32x4", "iadd_pairwise", false),
        ("q_narrow", "i64x2", "uwiden_low", true),
        ("q_split", "i64x2", "uwiden_low", true),
        ("q_wide", "i64x2", "uwiden_low", false),
    ] {
        let body = dump.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert!(body.contains(&format!("load.{lane}")), "{name}: {body}");
        assert_eq!(body.contains(marker), expected, "{name}: {body}");
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn flat_record_narrow_products_match_independent_boundary_oracle() {
    let fixture = Fixture::new(include_str!("fixtures/packed_record_narrow/main.hue"));
    fixture.write("driver.c", include_str!("fixtures/packed_record_narrow/driver.c"));
    compare_native(&fixture, 0);
}

const ARRAY_SNAPSHOT:&str=r"
fn capture_array(p:&mut [u32;64],which:bool)->u32{
    let snapshot=*p;(*p)[0]=99;(*p)[63]=88;
    if which{return snapshot[0];}snapshot[63]
}
fn mutate_array_snapshot(p:&mut [u32;64],which:bool)->u32{
    let mut snapshot=*p;
    snapshot[0]=21;
    (*p)[63]=101;
    if which{snapshot[63]=17;}else{snapshot[63]=19;}
    snapshot[0].bit_xor(snapshot[63])
}
fn dynamic_array(p:&[u32;64],at:usize)->u32 req:[at<64]{let snapshot=*p;snapshot[at]}
fn borrowed_array(p:&[u32;64])->u32{let snapshot=*p;let ptr=&snapshot[0];*ptr}
fn dynamic_write_array(p:&[u32;64],at:usize)->u32 req:[at<64]{let mut snapshot=*p;snapshot[at]=17;snapshot[1]}
fn nested_dynamic_index(a:&[u8;256],b:&[u8;16])->u8{let x=*a;let y=*b;let v=x[usize(y[0])];v.bit_xor(y[1])}
fn main()->i32{
    let mut p:[u32;64]=[7,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,11];
    if capture_array(&mut p,true)!=7 || p[0]!=99 || p[63]!=88{return 1;}
    p[0]=13;p[63]=17;
    if capture_array(&mut p,false)!=17 || p[0]!=99 || p[63]!=88{return 2;}
    if dynamic_array(&p,63)!=88 || borrowed_array(&p)!=99{return 3;}
    if mutate_array_snapshot(&mut p,true)!=4 || p[0]!=99 || p[63]!=101{return 4;}
    if mutate_array_snapshot(&mut p,false)!=6 || p[0]!=99 || p[63]!=101{return 5;}
    if dynamic_write_array(&p,0)!=0 || dynamic_write_array(&p,1)!=17{return 6;}
    let a:[u8;256]=[0,5,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0];let b:[u8;16]=[1,2,0,0,0,0,0,0,0,0,0,0,0,0,0,0];
    if nested_dynamic_index(&a,&b)!=7{return 7;}0
}
";
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn immutable_array_snapshot_loads_only_constant_elements_before_mutation(){
    let fixture=Fixture::new(ARRAY_SNAPSHOT);let check=Session::default().check(&fixture.0,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let code=native::emit_cranelift(&check,true,true).unwrap().code.ir.unwrap();
    let capture=code.split_once("; capture_array (").unwrap().1.split("\n; ").next().unwrap();assert!(!capture.contains("stack_addr")&&!capture.contains("explicit_slot"),"{capture}");
    let mutable=code.split_once("; mutate_array_snapshot (").unwrap().1.split("\n; ").next().unwrap();assert!(!mutable.contains("stack_addr")&&!mutable.contains("explicit_slot"),"{mutable}");
    for name in ["dynamic_array","borrowed_array","dynamic_write_array"]{let body=code.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();assert!(body.contains("stack_addr"),"{name}: {body}");}
    let dev=native::emit_cranelift(&check,false,true).unwrap().code.ir.unwrap();let before=dev.split_once("; capture_array (").unwrap().1.split("\n; ").next().unwrap();assert!(before.contains("stack_addr"));
}
#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn immutable_array_snapshot_preserves_values_on_both_backends(){let fixture=Fixture::new(ARRAY_SNAPSHOT);compare_native(&fixture,0);}

const TYPE_PROPERTIES:&str=r#"
use schema::Payload;
fn select<T: Copy>(value:T)->i32 {
    #if is_copy::<T>() && !needs_drop::<T>() && has_native_layout::<T>() { 1 } #else { 2 }
}
fn owned_kind<T: Copy>(value:T)->i32 {
    #if needs_drop::<@T>() && !is_copy::<@T>() && !has_native_layout::<@T>() { 3 } #else { 4 }
}
fn ordinary<T: Copy>(value:T)->i32 {
    if is_copy::<T>() && has_native_layout::<T>() { 5 } else { 6 }
}
fn main()->i32 {
    #[assert(is_copy::<Payload>())];
    #[assert(!needs_drop::<Payload>())];
    #[assert(has_native_layout::<Payload>())];
    #[assert(is_copy::<Option<[u32;4]>>())];
    #[assert(needs_drop::<Option<@u8>>())];
    #[assert(!is_copy::<Option<@u8>>())];
    #[assert(!has_native_layout::<@u8>())];
    #[assert(has_native_layout::<&u8>())];
    let yes:bool=is_copy::<u32>();
    let no=needs_drop::<u32>();
    if !yes || no {return 1;}
    if select(9)!=1 || select(true)!=1 || owned_kind(1)!=3 || ordinary(7)!=5{return 2;}
    0
}
"#;
fn type_properties_fixture()->Fixture {let f=Fixture::new(TYPE_PROPERTIES);f.write("schema.hue","pub struct Payload{pub data:u32}");f}
#[test]
fn compile_time_type_properties_are_concrete_and_refresh_on_type_edits(){
    let f=type_properties_fixture();let mut session=Session::default();let checked=session.check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let staged=checked.functions.iter().filter(|function|function.signature.name.starts_with("select::<")||function.signature.name.starts_with("owned_kind::<"));
    assert_eq!(staged.clone().count(),3);
    assert!(staged.into_iter().all(|f|f.blocks.iter().all(|b|!matches!(b.end,hue::ir::Terminator::Branch{..}))));
    assert!(native::emit(&checked).is_ok());
    f.write("schema.hue","pub struct Payload{pub data:@u32}");
    let warm=session.check(&f.0,Settings::default());let cold=Session::one_shot().check(&f.0,Settings::default());assert_eq!(warm.diagnostics,cold.diagnostics);assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{:#?}",warm.diagnostics);
    f.write("schema.hue","pub struct Payload{pub data:u32}");assert!(session.check(&f.0,Settings::default()).diagnostics.is_empty());
    for invalid in ["fn main(){let flag=is_copy::<Missing>();}","fn main(){let flag=has_native_layout::<str>();}"] {f.write("main.hue",invalid);assert!(!session.check(&f.0,Settings::default()).diagnostics.is_empty());}
}
#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn type_property_queries_match_native_backends(){compare_native(&type_properties_fixture(),0);}

const STRUCTURAL_PROPERTIES:&str=r#"
use schema::{Payload,make};
struct Local { secret:i32 }
struct Wrap<T> { value:T }
enum Choice { A,B }
fn pick<T: Copy>(item:T)->i32 {
    #if has_field::<T>(value) {item.value} #else {19}
}
fn main()->i32 {
    #[assert(has_field::<Payload>(value))];
    #[assert(!has_field::<Payload>(hidden))];
    #[assert(!has_field::<Payload>(not_present))];
    #[assert(has_field::<Local>(secret))];
    #[assert(has_field::<Wrap<i32>>(value))];
    #[assert(!has_field::<i32>(value))];
    #[assert(!has_field::<Choice>(A))];
    #[assert(!has_field::<&Payload>(value))];
    let visible:bool=has_field::<Payload>(value);
    let wrap:Wrap<i32> = Wrap{value:11};
    if !visible || pick(make())!=7 || pick(wrap)!=11 || pick(3)!=19{return 1;}
    0
}
"#;
const STRUCTURAL_SCHEMA:&str="pub struct Payload{pub value:i32,hidden:i32} pub fn make()->Payload{Payload{value:7,hidden:4}}";
fn structural_properties_fixture()->Fixture {let f=Fixture::new(STRUCTURAL_PROPERTIES);f.write("schema.hue",STRUCTURAL_SCHEMA);f}
#[test]
fn structural_type_field_queries_respect_visibility_and_refresh(){
    let f=structural_properties_fixture();let mut session=Session::default();let checked=session.check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let pick=checked.functions.iter().filter(|function|function.signature.name.starts_with("pick::<"));assert_eq!(pick.clone().count(),3);assert!(pick.into_iter().all(|f|f.blocks.iter().all(|b|!matches!(b.end,hue::ir::Terminator::Branch{..}))));
    assert!(native::emit(&checked).is_ok());
    for changed in [STRUCTURAL_SCHEMA.replace("hidden:i32","pub hidden:i32"),STRUCTURAL_SCHEMA.replace("pub value:i32","pub other:i32").replace("value:7","other:7")] {
        f.write("schema.hue",&changed);let warm=session.check(&f.0,Settings::default());let cold=Session::one_shot().check(&f.0,Settings::default());assert_eq!(warm.diagnostics,cold.diagnostics);assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{:#?}",warm.diagnostics);
    }
    f.write("schema.hue",STRUCTURAL_SCHEMA);assert!(session.check(&f.0,Settings::default()).diagnostics.is_empty());
    f.write("main.hue","use schema::Payload; fn fail(p:Payload)->i32{ #if has_field::<Payload>(hidden){p.hidden} #else {0} } fn main()->i32{0}");assert!(session.check(&f.0,Settings::default()).diagnostics.is_empty());
    f.write("main.hue","use schema::Payload; fn fail(p:Payload)->i32{ if has_field::<Payload>(hidden){p.hidden} else {0} } fn main()->i32{0}");assert!(!session.check(&f.0,Settings::default()).diagnostics.is_empty());
}
#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn structural_type_field_queries_match_native_backends(){compare_native(&structural_properties_fixture(),0);}

const EXACT_TYPE_PROPERTIES:&str=r#"
use schema::{Payload,Target,make};
struct Wrap<T> { value:T }
struct First { value:i32 }
struct Second { value:i32 }
fn pick_exact<T: Copy>(item:T)->i32 {
    #if field_is::<T,i32>(value) {item.value} #else {19}
}
fn generic_field<T: Copy,U: Copy>(item:T,example:U)->bool { field_is::<T,U>(value) }
fn generic_same<T: Copy,U: Copy>(item:T,example:U)->bool { same_type::<T,U>() }
fn main()->i32 {
    #[assert(same_type::<Target,i32>())];
    #[assert(!same_type::<i32,u32>())];
    #[assert(!same_type::<First,Second>())];
    #[assert(!same_type::<[i32;2],[i32;3]>())];
    #[assert(!same_type::<&i32,&mut i32>())];
    #[assert(field_is::<Payload,Target>(value))];
    #[assert(!field_is::<Payload,u32>(value))];
    #[assert(!field_is::<Payload,i32>(hidden))];
    #[assert(!field_is::<Payload,i32>(missing))];
    #[assert(field_is::<Wrap<i32>,i32>(value))];
    #[assert(field_is::<Wrap<u32>,u32>(value))];
    #[assert(!field_is::<i32,i32>(value))];
    let signed:Wrap<i32>=Wrap{value:7};let unsigned:Wrap<u32>=Wrap{value:8};
    let flag:bool=field_is::<Wrap<i32>,Target>(value);
    if !flag || pick_exact(signed)!=7 || pick_exact(unsigned)!=19 || pick_exact(make())!=11 || pick_exact(3)!=19{return 1;}
    if !generic_field(signed,1) || generic_field(unsigned,1) || !generic_same(1,2) || generic_same(1,true){return 2;}
    0
}
"#;
const EXACT_TYPE_SCHEMA:&str="pub type Target=i32; pub struct Payload{pub value:i32,hidden:i32} pub fn make()->Payload{Payload{value:11,hidden:4}}";
fn exact_type_properties_fixture()->Fixture {let f=Fixture::new(EXACT_TYPE_PROPERTIES);f.write("schema.hue",EXACT_TYPE_SCHEMA);f}
#[test]
fn exact_type_queries_specialize_and_recheck_both_operands(){
    let f=exact_type_properties_fixture();let mut session=Session::default();let checked=session.check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let specialized=checked.functions.iter().filter(|f|f.signature.name.starts_with("pick_exact::<"));assert_eq!(specialized.clone().count(),4);assert!(specialized.into_iter().all(|f|f.blocks.iter().all(|b|!matches!(b.end,hue::ir::Terminator::Branch{..}))));
    assert!(native::emit(&checked).is_ok());
    for changed in [EXACT_TYPE_SCHEMA.replace("Target=i32","Target=u32"),EXACT_TYPE_SCHEMA.replace("pub value:i32","pub value:u32")] {
        f.write("schema.hue",&changed);let warm=session.check(&f.0,Settings::default());let cold=Session::one_shot().check(&f.0,Settings::default());assert_eq!(warm.diagnostics,cold.diagnostics);assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{:#?}",warm.diagnostics);
    }
    f.write("schema.hue",EXACT_TYPE_SCHEMA);assert!(session.check(&f.0,Settings::default()).diagnostics.is_empty());
    for invalid in ["fn main(){let a=same_type::<i32>();}","fn main(){let a=field_is::<i32,Missing>(none);}"]{f.write("main.hue",invalid);assert!(!session.check(&f.0,Settings::default()).diagnostics.is_empty());}
}
#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn exact_type_queries_match_native_backends(){compare_native(&exact_type_properties_fixture(),0);}

fn utf8_scalar_fixture()->Fixture {
    let mut source=String::from(r#"
use std::string::utf8::{decode,next,encode,DecodeKind};
use std::string::compact::compact_string;
fn valid(data:[u8;4],n:usize,code:u32)->bool req:[n>=1,n<=4]{
    let step=decode(data[0..n],0);
    if step.kind!=DecodeKind::Scalar||step.scalar!=code||step.next!=n{return false;}
    let coded=encode(code);if coded==None{return false;}
    let result=coded.inner();
    result.used==n&&result.bytes[0]==data[0]&&result.bytes[1]==data[1]&&result.bytes[2]==data[2]&&result.bytes[3]==data[3]
}
fn bad(data:[u8;4],n:usize,offset:usize)->bool req:[n<=4]{
    let step=decode(data[0..n],offset);step.kind==DecodeKind::Invalid
}
@fn main()->i32{
    let text="aé𝄞";let step=next(text,1);if step.kind!=DecodeKind::Scalar||step.scalar!=233||step.next!=3{return 1;}
    let step=next(text,3);if step.kind!=DecodeKind::Scalar||step.scalar!=119070||step.next!=7{return 2;}
    let middle=next(text,2);let end=next(text,7);let beyond=next(text,8);
    if middle.kind!=DecodeKind::Invalid||end.kind!=DecodeKind::End||beyond.kind!=DecodeKind::Invalid{return 3;}
    let v=compact_string@("é");if v==None{return 4;}let c=v.inner();let step=c.next_scalar(0);if step.scalar!=233{return 5;}
    let v=compact_string@("123456789012345678901234é");if v==None{return 6;}let c=v.inner();let step=c.next_scalar(24);if step.scalar!=233{return 7;}
"#);
    let mut codes=vec![0,1,127,128,255,2047,2048,55295,57344,65535,65536,1114111];let mut random=41u32;
    for _ in 0..160 {random=random.wrapping_mul(1664525).wrapping_add(1013904223);codes.push(random%0x110000);}
    for code in codes {if let Some(c)=char::from_u32(code){let mut raw=[0u8;4];let n=c.encode_utf8(&mut raw).len();source.push_str(&format!("if !valid([{}, {}, {}, {}],{n},{code}){{return 8;}}\n",raw[0],raw[1],raw[2],raw[3]));}else{source.push_str(&format!("if encode({code})!=None{{return 9;}}\n"));}}
    for code in [0xd800,0xdfff,0x110000,u32::MAX]{source.push_str(&format!("if encode({code})!=None{{return 9;}}\n"));}
    let mut invalid=vec![vec![0xc0,0x80],vec![0xe0,0x80,0x80],vec![0xed,0xa0,0x80],vec![0xf4,0x90,0x80,0x80],vec![0xf0,0x80,0x80,0x80],vec![0xe2,0x82],vec![0xf0,0x9f,0x92],vec![0xc2,0x20],vec![0xf0,0x90,0x90,0x20]];
    for b in 0x80..=0xff{invalid.push(vec![b]);}
    for v in invalid {assert!(std::str::from_utf8(&v).is_err());let mut r=[0u8;4];r[..v.len()].copy_from_slice(&v);source.push_str(&format!("if !bad([{}, {}, {}, {}],{},0){{return 10;}}\n",r[0],r[1],r[2],r[3],v.len()));}
    source.push_str("0 }\n");Fixture::new(&source)
}
#[test]
fn utf8_scalar_operations_are_verified_without_trust(){let f=utf8_scalar_fixture();let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);assert!(native::emit(&checked).is_ok());}
#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn utf8_scalar_operations_match_rust_unicode_oracle(){compare_native(&utf8_scalar_fixture(),0);}

fn scalar_range_move_fixture()->Fixture{
    let mut source=String::from("use std::clone::copy_within; use std::simd::Simd;\n");
    let names=["u8","i8","u16","i16","u32","i32","u64","i64","f32","f64"];
    for name in names{
        let lit=|n:usize|if name.starts_with('f'){format!("{n}.0")}else{n.to_string()};
        let [one,two,three,four,five,six,seven,eight]=[1,2,3,4,5,6,7,8].map(lit);
        source.push_str(&format!(r#"fn test_{name}()->bool{{
            let mut data:[{name};8]=[{one},{two},{three},{four},{five},{six},{seven},{eight}];
            if !copy_within(&mut data,0,2,6){{return false;}}
            if data[0]!={one}||data[1]!={two}||data[2]!={one}||data[3]!={two}||data[4]!={three}||data[5]!={four}||data[6]!={five}||data[7]!={six}{{return false;}}
            if !copy_within(&mut data,2,0,6){{return false;}}
            if copy_within(&mut data,0,4,5){{return false;}}
            if copy_within(&mut data,9,0,0){{return false;}}
            if !copy_within(&mut data,8,8,0){{return false;}}
            data[0]=={one}&&data[1]=={two}&&data[2]=={three}&&data[3]=={four}&&data[4]=={five}&&data[5]=={six}&&data[6]=={five}&&data[7]=={six}
        }}
"#));
    }
    for (name,word,patterns) in [
        ("f32","u32",[0u64,0x80000000,0x7fc01234,0x7f801234,1,0x7f800000,0xff800000,0x3f800000]),
        ("f64","u64",[0u64,0x8000000000000000,0x7ff8000000001234,0x7ff0000000001234,1,0x7ff0000000000000,0xfff0000000000000,0x3ff0000000000000]),
    ]{
        let input=patterns.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
        source.push_str(&format!("fn bits_{name}()->bool{{let raw:Simd<{word};8>=Simd::from_array([{input}]);let floats:Simd<{name};8>=Simd::from_bits(raw);let mut data=Simd::to_array(floats);if !copy_within(&mut data,0,2,6){{return false;}}let v:Simd<{name};8>=Simd::from_array(data);let actual=Simd::to_array(Simd::to_bits(v));\n"));
        let mut expected=patterns;expected.copy_within(0..6,2);
        for (i,value) in expected.into_iter().enumerate(){source.push_str(&format!("if actual[{i}]!={value}{{return false;}}\n"));}
        source.push_str("true}\n");
    }
    source.push_str("fn main()->i32{\n");for name in names{source.push_str(&format!("if !test_{name}(){{return 1;}}\n"));}source.push_str("if !bits_f32(){return 2;} if !bits_f64(){return 3;} 0}");Fixture::new(&source)
}
#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn stock_primitive_range_copies_lower_to_width_scaled_memmove(){
    let f=scalar_range_move_fixture();let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let bodies=|release|native::emit_cranelift(&checked,release,true).unwrap().code.ir.unwrap().split("; copy_within (").skip(1).map(|body|body.split_once("\n}").unwrap().0.to_owned()).collect::<Vec<_>>();
    let release=bodies(true);let dev=bodies(false);assert_eq!(release.len(),10);assert!(release.iter().all(|b|b.contains("%Memmove")));assert!(!dev.iter().any(|b|b.contains("%Memmove")));
}
#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn primitive_range_copies_preserve_overlap_on_both_backends(){compare_native(&scalar_range_move_fixture(),0);}

fn ordered_dense_vec_fixture()->Fixture{
    let mut src=String::from("use std::collections::fixed_vec::FixedVec; use std::collections::inline_vec::InlineVec;\n");
    for cap in [1usize,8,33]{
        src.push_str(&format!(r#"fn check_element_{cap}(a:&FixedVec<i32;{cap}>,b:&InlineVec<i32;{cap}>,expected:i32,length:usize,i:usize)->bool{{
            let aa=a.get(i);let bb=b.get(i);if i<length{{if aa==None||bb==None{{return false;}}return aa.inner()==expected&&bb.inner()==expected;}}
            aa==None&&bb==None
        }}
        fn check_{cap}(a:&FixedVec<i32;{cap}>,b:&InlineVec<i32;{cap}>,expected:[i32;{cap}],length:usize)->bool{{
            if a.len()!=length||b.len()!=length{{return false;}}
            for i in 0..{cap}{{if !check_element_{cap}(a,b,expected[i],length,i){{return false;}}}}
            true
        }}
        fn case_{cap}()->bool{{let mut a=FixedVec::<i32;{cap}>::new(0);let mut b:InlineVec<i32;{cap}>;b.len=0;
"#));
        let mut expected=Vec::<i32>::new();let mut rng=1234u32+cap as u32;
        for op in 0..(2*cap+130){
            rng=rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let insert=if op<=cap{true}else if op<=2*cap+1{false}else{rng&3!=0};
            let index=if op<=cap{0}else if op<=2*cap+1{if op%2==0{0}else{expected.len().saturating_sub(1)}}else{(rng>>12)as usize%(expected.len()+3)};
            if insert {
                let value=(rng%100000) as i32;
                let ok=expected.len()<cap&&index<=expected.len();if ok{expected.insert(index,value);}
                src.push_str(&format!("let ra=a.try_insert({index},{value});let rb=b.try_insert({index},{value});if ra!={ok}||rb!={ok}{{return false;}}\n"));
            }else{
                let removed=if index<expected.len(){Some(expected.remove(index))}else{None};
                src.push_str(&format!("let ra=a.remove({index});let rb=b.remove({index});"));
                if let Some(value)=removed{src.push_str(&format!("if ra==None||rb==None{{return false;}}if ra.inner()!={value}||rb.inner()!={value}{{return false;}}\n"));}else{src.push_str("if ra!=None||rb!=None{return false;}\n");}
            }
            let mut padded=expected.clone();padded.resize(cap,0);let values=padded.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");
            src.push_str(&format!("if !check_{cap}(&a,&b,[{values}],{}){{return false;}}\n",expected.len()));
        }
        src.push_str("true}\n");
    }
    src.push_str("fn main()->i32{if !case_1(){return 1;}if !case_8(){return 2;}if !case_33(){return 3;}0}");Fixture::new(&src)
}
#[test]
fn ordered_dense_vectors_keep_bounds_and_initialized_prefix(){let f=ordered_dense_vec_fixture();let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);assert!(native::emit(&checked).is_ok());}
#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn ordered_dense_vectors_match_rust_vec_oracle(){compare_native(&ordered_dense_vec_fixture(),0);}

fn lexical_path_join_fixture()->Fixture{
    let mut src=String::from(r#"
use std::path::{join_relative,Style,JoinKind};
fn expected_at(data:&[u8],i:usize)->u8{if i<data.len(){return data[i];}204}
fn check_join(base:&[u8],child:&[u8],expected:&[u8],style:Style,kind:JoinKind,cap:usize,required:usize)->bool req:[cap<=32]{
    let mut out:[u8;32]=[204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204,204];
    let r=join_relative(base,child,out[0..cap],style);
    if r.kind!=kind||r.bytes!=expected.len()||r.required!=required{return false;}
    for i in 0..32{if out[i]!=expected_at(expected,i){return false;}}
    true
}
fn main()->i32{
"#);
    let mut case=0;
    let mut add=|base:&[u8],child:&[u8],expected:&[u8],style:&str,kind:&str,cap:usize,required:usize|{
        let mut args=Vec::new();for (name,data) in [("a",base),("b",child),("e",expected)]{if data.is_empty(){args.push("\"\".bytes()".to_string());}else{let local=format!("{name}{case}");let list=data.iter().map(ToString::to_string).collect::<Vec<_>>().join(",");src.push_str(&format!("let {local}:[u8;{}]=[{list}];\n",data.len()));args.push(format!("&{local}"));}}
        src.push_str(&format!("if !check_join({},{},{},Style::{style},JoinKind::{kind},{cap},{required}){{return 1;}}\n",args[0],args[1],args[2]));case+=1;
    };
    for &(base,child,expected,style) in &[
        (&b""[..],&b""[..],&b""[..],"Posix"), (b"",b"a",b"a","Posix"), (b"a",b"",b"a","Posix"),
        (b"a",b"b",b"a/b","Posix"),(b"a/",b"b",b"a/b","Posix"),(b"//",b"x",b"//x","Posix"),
        (b"a",b"../b",b"a/../b","Posix"),(b"a\\",b"b",b"a\\/b","Posix"),(b"a",b"C:x",b"a/C:x","Posix"),
        (b"",b"x",b"x","Windows"),(b"C:",b"x",b"C:x","Windows"),(b"C:abc",b"x",b"C:abc\\x","Windows"),
        (b"C:\\",b"x",b"C:\\x","Windows"),(b"C:/",b"x",b"C:/x","Windows"),(b"\\\\host\\share",b"x",b"\\\\host\\share\\x","Windows"),
        (b"\\",b"x",b"\\x","Windows"),(b"a",b"b/c",b"a\\b/c","Windows"),(b"x",b"..",b"x\\..","Windows"),
        (b"\xff",b"\xfe",b"\xff/\xfe","Posix"),
    ]{
        add(base,child,expected,style,"Ok",32,expected.len());add(base,child,expected,style,"Ok",expected.len(),expected.len());
        if !expected.is_empty(){add(base,child,b"",style,"CapacityExceeded",expected.len()-1,expected.len());}
    }
    for &(base,child,style,kind) in &[
        (&b"a"[..],&b"/b"[..],"Posix","RootedChild"),(b"a",b"/b","Windows","RootedChild"),(b"a",b"\\b","Windows","RootedChild"),
        (b"a",b"C:b","Windows","RootedChild"),(b"a",b"D:/b","Windows","RootedChild"),(b"a",b"\\\\host/share","Windows","RootedChild"),
        (b"a\0",b"b","Posix","Invalid"),(b"a",b"b\0","Windows","Invalid"),(b"\\\\host",b"x","Windows","Invalid"),
        (b"a",b"\\\\?\\C:\\x","Windows","Invalid"),(b"a",b"\\\\.\\X","Windows","Invalid"),
    ]{add(base,child,b"",style,kind,32,0);}
    src.push_str("let same:[u8;1]=[97];if !check_join(&same,&same,\"a/a\".bytes(),Style::Posix,JoinKind::Ok,3,3){return 2;}\n");
    src.push_str("let fill:u8=97;let big:[u8;4095]=[fill;4095];let zero:u8=0;let mut out:[u8;4096]=[zero;4096];let r=join_relative(&big,\"x\".bytes(),&mut out,Style::Posix);if r.kind!=JoinKind::TooLong||out[0]!=0{return 3;}let r=join_relative(&big,\"\".bytes(),&mut out,Style::Posix);if r.kind!=JoinKind::Ok||r.bytes!=4095||out[0]!=97||out[4094]!=97||out[4095]!=0{return 4;}0}\n");Fixture::new(&src)
}
#[test]
fn lexical_path_join_and_scalar_disjoint_pairs_verify(){
    let f=lexical_path_join_fixture();let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);assert!(native::emit(&checked).is_ok());
    let negative=Fixture::new("use std::path::{join_relative,Style};fn main(){let mut a:[u8;4]=[97,98,0,0];let r=join_relative(a[0..1],a[1..2],a[0..4],Style::Posix);}");let check=Session::one_shot().check(&negative.0,Settings::default());assert!(check.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{:#?}",check.diagnostics);
    let good="fn merge(a:&[u8],b:&[u8],out:&mut [u8]) req:[Disjoint(a,a.len(),out,out.len()),Disjoint(b,b.len(),out,out.len())]{if a.len()>0&&b.len()>0&&out.len()>0 {out[0]=a[0].bit_xor(b[0]);}} fn main(){let a:[u8;1]=[5];let mut out:[u8;1]=[0];merge(&a,&a,&mut out);}";
    let f=Fixture::new(good);let mut session=Session::default();assert!(session.check(&f.0,Settings::default()).diagnostics.is_empty());
    for bad in [good.replace(",Disjoint(b,b.len(),out,out.len())",""),good.replace("Disjoint(b,b.len(),out,out.len())","Disjoint(b,0,out,out.len())")]{f.write("main.hue",&bad);let warm=session.check(&f.0,Settings::default());let cold=Session::one_shot().check(&f.0,Settings::default());assert_eq!(warm.diagnostics,cold.diagnostics);assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-M090"));}
}
#[test]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn portable_path_join_matches_native_backends(){compare_native(&lexical_path_join_fixture(),0);}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with native tools"]
fn scalar_rounding_matches_rust_bit_oracle(){
    let mut source=String::from("use std::simd::Simd;\n");
    let mut main=String::from("fn main()->i32{\n");
    let mut case=0;
    macro_rules! floats {($ty:ty,$bits:ty,$name:literal,$bitname:literal)=>{{
        let t=$name;let b=$bitname;
        source.push_str(&format!("fn check_{t}(x:{t},expected:[{b};6])->i32{{\n"));
        for (j,op) in ["trunc","floor","ceil","round","round_ties_even","fract"].iter().enumerate(){
            source.push_str(&format!("let r{j}=x.{op}();let v{j}:Simd<{t};1>=Simd::from_array([r{j}]);let y{j}=Simd::to_array(Simd::to_bits(v{j}));if y{j}[0]!=expected[{j}]{{return 1;}}\n"));
        }
        source.push_str("0}\n");
        let mut vals=vec![0.0 as $ty,-0.0 as $ty,0.25 as $ty,-0.25 as $ty,0.5 as $ty,-0.5 as $ty,1.5 as $ty,-1.5 as $ty,2.5 as $ty,-2.5 as $ty,3.5 as $ty,-3.5 as $ty,<$ty>::from_bits(1),-<$ty>::from_bits(1),<$ty>::MAX,<$ty>::MIN_POSITIVE];
        let half=(0.5 as $ty).to_bits();vals.extend([<$ty>::from_bits(half-1),<$ty>::from_bits(half+1)]);
        let edge=(2.0 as $ty).powi(<$ty>::MANTISSA_DIGITS as i32-1).to_bits();vals.extend([<$ty>::from_bits(edge-1),<$ty>::from_bits(edge),-<$ty>::from_bits(edge-1)]);
        let mut rng=0x123456789abcdef0u64;
        for _ in 0..80{rng^=rng<<13;rng^=rng>>7;rng^=rng<<17;let x=<$ty>::from_bits(rng as $bits);if x.is_finite(){vals.push(x);}}
        for x in vals{
            case+=1;
            let expected=[x.trunc(),x.floor(),x.ceil(),x.round(),x.round_ties_even(),x.fract()].iter().map(|z|z.to_bits().to_string()).collect::<Vec<_>>().join(",");
            let raw=x.to_bits();
            main.push_str(&format!("let raw{case}:Simd<{b};1>=Simd::from_array([{raw}]);let v{case}:Simd<{t};1>=Simd::from_bits(raw{case});if check_{t}(Simd::extract(v{case},0),[{expected}])!=0{{return 1;}}\n"));
        }
    }};}
    floats!(f32,u32,"f32","u32");floats!(f64,u64,"f64","u64");
    main.push_str("0}");source.push_str(&main);
    compare_native(&Fixture::new(&source),0);
}

const SHAPE_QUERIES:&str=r#"
use schema::{Shape,Lane};
use std::simd::{Simd,Mask};
fn length<T:Copy>(value:T)->usize{
    #if is_array::<T>(){array_len::<T>()} #else {0}
}
fn lane_count<T:Copy>(value:T)->usize{
    #if is_simd::<T>()||is_simd_mask::<T>(){simd_lanes::<T>()} #else {0}
}
fn exact_element<T:Copy,U:Copy>(a:T,b:U)->bool{array_element_is::<T,U>()}
fn exact_lane<T:Copy,U:Copy>(a:T,b:U)->bool{simd_lane_is::<T,U>()}
fn identity<T:Copy>(value:T)->T{value}
fn first<T:Copy>(value:T)->i32{
    #if array_element_is::<T,i32>(){value[0]} #else {99}
}
fn main()->i32{
    #[assert(is_array::<Shape>())];
    #[assert(array_len::<Shape>()==3)];
    #[assert(array_len::<[i32;0]>()==0)];
    #[assert(array_element_is::<Shape,Lane>())];
    #[assert(array_element_is::<[[i32;2];3],[i32;2]>())];
    #[assert(!array_element_is::<[[i32;2];3],i32>())];
    #[assert(!is_array::<&[i32;3]>())];
    #[assert(!is_array::<i32>())];
    #[assert(is_simd::<Simd<f32;4>>())];
    #[assert(!is_array::<Simd<f32;4>>())];
    #[assert(is_simd_mask::<Mask<Lane;4>>())];
    #[assert(!is_simd::<Mask<Lane;4>>())];
    #[assert(simd_lanes::<Mask<Lane;4>>()==4)];
    #[assert(simd_lane_is::<Simd<Lane;4>,i32>())];
    #[assert(!simd_lane_is::<Simd<Lane;4>,u32>())];
    #[assert(is_integer::<u64>())];
    #[assert(is_signed_integer::<i64>())];
    #[assert(!is_signed_integer::<u64>())];
    #[assert(!is_integer::<bool>())];
    #[assert(is_float::<f32>())];
    #[assert(!is_float::<i32>())];
    let a:[i32;3]=[11,2,3];let v:Simd<i32;4>=Simd::splat(7);
    if length(a)!=3||length(5)!=0||lane_count(v)!=4||lane_count(a)!=0||first(a)!=11||first(2)!=99{return 1;}
    if !exact_element(a,1)||exact_element(a,true)||!exact_lane(v,1)||exact_lane(v,true){return 2;}
    let m=Simd::eq(v,v);let restored=identity(v);
    let restored_mask=identity(m);
    if lane_count(m)!=4||Simd::extract(restored,3)!=7||!Mask::all(restored_mask){return 3;}
    let wide:Simd<i32;17>=Simd::splat(81);let copied=identity(wide);
    if lane_count(wide)!=17||Simd::extract(copied,16)!=81{return 4;}
    0
}
"#;
const SHAPE_SCHEMA:&str="pub type Shape=[i32;3]; pub type Lane=i32;";
fn shape_fixture()->Fixture{let f=Fixture::new(SHAPE_QUERIES);f.write("schema.hue",SHAPE_SCHEMA);f}
#[test]
fn shape_queries_are_compile_time_and_recheck_type_edits(){
    let f=shape_fixture();let mut session=Session::default();let check=session.check(&f.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    for prefix in ["length::<","lane_count::<","first::<"]{
        let funcs=check.functions.iter().filter(|fun|fun.signature.name.starts_with(prefix));
        assert!(funcs.clone().count()>=2);
        assert!(funcs.into_iter().all(|fun|fun.blocks.iter().all(|b|!matches!(b.end,hue::ir::Terminator::Branch{..}))));
    }
    assert!(native::emit(&check).is_ok());
    for changed in ["pub type Shape=[i32;4]; pub type Lane=i32;","pub type Shape=[i32;3]; pub type Lane=u32;"]{
        f.write("schema.hue",changed);let warm=session.check(&f.0,Settings::default());let cold=Session::one_shot().check(&f.0,Settings::default());
        assert_eq!(warm.diagnostics,cold.diagnostics);assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{:#?}",warm.diagnostics);
    }
    for invalid in ["fn main(){let a=array_len::<i32>();}","fn main(){let a=simd_lanes::<[i32;4]>();}","fn main(){let a=array_element_is::<[i32;2],Missing>();}"]{
        f.write("main.hue",invalid);assert!(!session.check(&f.0,Settings::default()).diagnostics.is_empty());
    }
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn shape_queries_match_native_backends(){compare_native(&shape_fixture(),0);}
#[test]
#[ignore="requires packaged Hue native tools"]
fn target_property_intrinsics_match_host_backends(){
    let os=if cfg!(windows){"windows"}else if cfg!(target_os="linux"){"linux"}else{"macos"};
    let abi=if cfg!(windows){"win64"}else{"sysv64"};
    let source=format!(r#"
fn choose<T:Copy>(value:T)->i32 {{
    #if target_arch("x86_64") && target_hosted() {{7}} #else {{9}}
}}
fn main()->i32 {{
    #[assert(target_os("{os}"))];
    #[assert(target_abi("{abi}"))];
    #[assert(!target_feature("never_enabled"))];
    let actual=target_os("{os}");
    if actual && choose(123)==7{{0}}else{{1}}
}}
"#);
    let f=Fixture::new(&source);
    let check=Session::default().check(&f.0,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let generic=check.functions.iter().find(|func|func.signature.name.starts_with("choose::<")).unwrap();
    assert!(generic.blocks.iter().all(|b|!matches!(b.end,hue::ir::Terminator::Branch{..})));
    compare_native(&f,0);
}

const TRAIT_QUERY_SOURCE:&str=r#"
use schema::{Marker,Payload};
fn select<T:Copy>(value:T)->i32{
    #if implements::<T>(Marker<i32>){13}#else{29}
}
fn generic_trait<T:Copy,U:Copy>(value:T,example:U)->bool{
    implements::<T>(Marker<U>)
}
fn main()->i32{
    #[assert(implements::<Payload>(Marker<i32>))];
    #[assert(!implements::<Payload>(Marker<bool>))];
    #[assert(!implements::<i32>(Marker<i32>))];
    let p=Payload{value:1};
    if select(p)!=13||select(3)!=29||!generic_trait(p,1)||generic_trait(p,true){return 1;}
    0
}
"#;
const TRAIT_QUERY_SCHEMA:&str="pub trait Marker<T>{} pub struct Payload{pub value:i32} impl Marker<i32> for Payload {}";
fn trait_query_fixture()->Fixture{let f=Fixture::new(TRAIT_QUERY_SOURCE);f.write("schema.hue",TRAIT_QUERY_SCHEMA);f}
#[test]
fn trait_implementation_queries_are_static_and_cache_sensitive(){
    let f=trait_query_fixture();let mut session=Session::default();
    let checked=session.check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    for altered in [TRAIT_QUERY_SCHEMA.replace("impl Marker<i32> for Payload {}",""),TRAIT_QUERY_SCHEMA.replace("impl Marker<i32>","impl Marker<bool>")]{
        f.write("schema.hue",&altered);let warm=session.check(&f.0,Settings::default());let cold=Session::one_shot().check(&f.0,Settings::default());
        assert_eq!(warm.diagnostics,cold.diagnostics);assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{:#?}",warm.diagnostics);
    }
    f.write("schema.hue",TRAIT_QUERY_SCHEMA);
    assert!(session.check(&f.0,Settings::default()).diagnostics.is_empty());
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn trait_implementation_queries_match_native_backends(){compare_native(&trait_query_fixture(),0);}

const STAGED_FIXED_ARRAY:&str=r#"
fn make()->[i32;4]{
    let mut values:[i32;4]=[0,0,0,0];
    let mut i:usize=0;
    while i<values.len(){values[i]=7; i+=1;}
    values[2]=23;
    values
}
fn inspect(values:[i32;4])->i32 { values[2] }
fn main()->i32{
    let a=#make();
    let b=#inspect([1,2,3,4]);
    let nested=#{let mut rows:[[i32;2];2]=[[1,2],[3,4]];rows[1][0]=19;rows};
    #[assert(a[0]==7 && a[2]==23 && b==3 && nested[1][0]==19)];
    if a[3]!=7 || nested[0][1]!=2 || nested[1][1]!=4 {return 1;}
    0
}
"#;
#[test]
fn fixed_array_ctfe_folds_and_rechecks_on_warm_edit(){
    let f=Fixture::new(STAGED_FIXED_ARRAY);let mut session=Session::default();
    let good=session.check(&f.0,Settings::default());assert!(good.diagnostics.is_empty(),"{:#?}",good.diagnostics);
    f.write("main.hue",&STAGED_FIXED_ARRAY.replace("values[2]=23","values[2]=24"));
    let warm=session.check(&f.0,Settings::default());let cold=Session::one_shot().check(&f.0,Settings::default());
    assert_eq!(warm.diagnostics,cold.diagnostics);assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{:#?}",warm.diagnostics);
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn fixed_array_ctfe_matches_backends(){compare_native(&Fixture::new(STAGED_FIXED_ARRAY),0);}

#[test]
fn fixed_array_ctfe_rejects_bounds_runtime_state_and_excessive_shape(){
    for (source,code) in [
        ("fn main(){#{let a=[1,2];let i:usize=2;a[i]};}","HUE-M001"),
        ("fn main(a:[i32;2]){#(a[0]);}","HUE-C001"),
        ("fn main(){#{let mut a:[i32;1024];1};}","HUE-C001"),
    ] {
        let f=Fixture::new(source);let checked=Session::one_shot().check(&f.0,Settings::default());
        assert!(checked.diagnostics.iter().any(|d|d.code.starts_with(code)),"{source}: {:#?}",checked.diagnostics);
    }
}

const STAGED_RECORD:&str=r#"
#[invariant(lo<=hi)]
struct Bounds{lo:i32,hi:i32}
struct Config{window:Bounds,values:[i32;2]}
fn copy_value<T:Copy>(v:T)->T{v}
fn make()->Config{
    let mut cfg=Config{window:Bounds{lo:1,hi:9},values:[3,5]};
    cfg.window.lo=4;
    cfg.values[1]=17;
    cfg
}
fn main()->i32{
    let cfg=#make();
    let copied=#copy_value(Bounds{lo:2,hi:8});
    let repaired=#{let mut b=Bounds{lo:0,hi:1};b.lo=7;b.hi=9;b};
    #[assert(cfg.window.lo==4 && cfg.window.hi==9 && cfg.values[1]==17 && copied.lo==2 && repaired.lo==7 && repaired.hi==9)];
    if cfg.values[0]!=3||copied.hi!=8{return 1;}
    0
}
"#;
#[test]
fn record_ctfe_preserves_metadata_and_warm_dependencies(){
    let f=Fixture::new(STAGED_RECORD);let mut session=Session::default();
    let good=session.check(&f.0,Settings::default());assert!(good.diagnostics.is_empty(),"{:#?}",good.diagnostics);
    f.write("main.hue",&STAGED_RECORD.replace("cfg.window.lo=4","cfg.window.lo=5"));
    let warm=session.check(&f.0,Settings::default());let cold=Session::one_shot().check(&f.0,Settings::default());
    assert_eq!(warm.diagnostics,cold.diagnostics);assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{:#?}",warm.diagnostics);
}
#[test]
fn record_ctfe_rejects_invalid_invariant_and_runtime_capture(){
    for (source,code) in [
        ("#[invariant(lo<=hi)] struct Bounds{lo:i32,hi:i32} fn main(){#(Bounds{lo:8,hi:7});}","HUE-M024"),
        ("#[invariant(lo<=hi)] struct Bounds{lo:i32,hi:i32} fn main(){#{let mut b=Bounds{lo:1,hi:2};b.lo=8;b};}","HUE-M024"),
        ("struct Bounds{lo:i32,hi:i32} fn main(b:Bounds){#(b.lo);}","HUE-C001"),
    ]{
        let f=Fixture::new(source);let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.iter().any(|d|d.code==code),"{source}: {:#?}",checked.diagnostics);
    }
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn record_ctfe_matches_backends(){compare_native(&Fixture::new(STAGED_RECORD),0);}

fn compressed_ipv6_oracle_fixture()->Fixture{
    use std::net::Ipv6Addr;
    let mut source=String::from(r#"
use std::net::address::{Ipv6Address,Ipv6Text,format_ipv6,parse_ipv6};
fn equal_text(text:Ipv6Text,expected:&[u8])->bool{
    if text.len!=expected.len(){return false;}
    let mut i:usize=0;
    while i<text.len inv:[i<=39]{if text.bytes[i]!=expected[i]{return false;}i+=1;}
    true
}
fn same_address(bytes:[u8;16],text:Ipv6Text)->bool{
    let q=parse_ipv6(text.bytes[0..text.len]);if q==None{return false;}let q=q.inner();
    let mut i:usize=0;while i<16{if q.bytes[i]!=bytes[i]{return false;}i+=1;}
    true
}
fn check(bytes:[u8;16],expected:&[u8])->bool{
    let text=format_ipv6(Ipv6Address{bytes:bytes});
    equal_text(text,expected)&&same_address(bytes,text)
}
fn main()->i32{
"#);
    let mut cases=Vec::new();
    for zero_mask in 0u16..256{
        let values=std::array::from_fn::<u16,8,_>(|i|if zero_mask&(1<<i)!=0{0}else{[1,0x10,0x100,0xabcd,0x0f,0xf0,0x123,0xffff][i]});
        let addr=Ipv6Addr::from(values);cases.push((addr.octets(),addr.to_string()));
    }
    cases.push((Ipv6Addr::new(0,0,0,0,0,0xffff,0xc000,0x201).octets(),"::ffff:c000:201".into()));
    for (i,(bytes,text)) in cases.into_iter().enumerate(){
        let text=text.bytes().collect::<Vec<_>>();
        source.push_str(&format!("{{let expected:[u8;{}]={text:?};if !check({bytes:?},&expected){{return {};}}}}\n",text.len(),i%254+1));
    }
    source.push_str("0}");Fixture::new(&source)
}
#[test]
fn compressed_ipv6_formatting_is_independently_verified(){
    let f=compressed_ipv6_oracle_fixture();let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn compressed_ipv6_matches_rust_oracle(){compare_native(&compressed_ipv6_oracle_fixture(),0);}

fn constant_table_fixture()->Fixture{
    let values=(0u32..32).map(|i|i.wrapping_mul(0x9e3779b1)^0x19283746).collect::<Vec<_>>();
    let init=values.iter().map(u32::to_string).collect::<Vec<_>>().join(",");
    let a=values[5];let b=values[31];
    Fixture::new(&format!(r#"
fn lookup(i:usize)->u32 req:[i<32]{{let table:[u32;32]=[{init}];table[i]}}
fn lookup2(i:usize)->u32 req:[i<32]{{let table:[u32;32]=[{init}];table[i]}}
fn modified(i:usize)->u32 req:[i<32]{{let mut table:[u32;32]=[{init}];table[i]=6;table[i]}}
fn borrowed(data:&[u32],i:usize)->u32 req:[i<data.len()]{{data[i]}}
fn exposed(i:usize)->u32 req:[i<32]{{let table:[u32;32]=[{init}];borrowed(&table,i)}}
fn main()->i32{{if lookup(5)!={a}||lookup2(31)!={b}||modified(5)!=6||exposed(5)!={a}{{return 1;}}0}}
"#))
}
#[test]
fn immutable_lookup_tables_use_pooled_readonly_data_selectively(){
    let f=constant_table_fixture();let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let native=native::emit_cranelift(&checked,true,true).unwrap();let ir=native.code.ir.as_ref().unwrap();
    for name in ["lookup","lookup2"]{let body=ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();assert!(body.contains("symbol_value")&&!body.contains("stack_addr")&&!body.contains("explicit_slot"),"{body}");}
    for name in ["modified","exposed"]{let body=ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();assert!(body.contains("stack_addr"),"{body}");}
    let baseline=native::emit_cranelift_with_options(&checked,true,true,native::Optimizations{storage_elision:false,..Default::default()}).unwrap().code.ir.unwrap();
    let body=baseline.split_once("; lookup (").unwrap().1.split("\n; ").next().unwrap();assert!(body.contains("stack_addr"),"{body}");
    use cranelift_object::object::{File,Object,ObjectSection,SectionKind};let object=File::parse(native.code.bytes.as_slice()).unwrap();
    let expected=(0u32..32).flat_map(|i|(i.wrapping_mul(0x9e3779b1)^0x19283746).to_le_bytes()).collect::<Vec<_>>();
    let occurrences=object.sections().filter(|s|s.kind()==SectionKind::ReadOnlyData).map(|s|s.data().unwrap().windows(expected.len()).filter(|w|*w==expected).count()).sum::<usize>();assert_eq!(occurrences,1,"equal tables must share one data region");
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn immutable_lookup_tables_match_both_backends(){compare_native(&constant_table_fixture(),0);}

fn immutable_record_table_fixture()->Fixture{
    let fields=(0u32..16).map(|i|format!("Row{{kind:{i},gain:{},limits:[-5,-7],weight:1.25}}",i*71+100)).collect::<Vec<_>>().join(",");
    Fixture::new(&format!(r#"
struct Row{{kind:u8,gain:u32,limits:[i16;2],weight:f32}}
fn get(i:usize,j:usize)->u32 req:[i<16,j<2]{{let table:[Row;16]=[{fields}];if table[i].limits[j]==-5 && table[i].weight==1.25{{table[i].gain.bit_xor(u32(table[i].kind))}}else{{0}}}}
fn get2(i:usize,j:usize)->u32 req:[i<16,j<2]{{let table:[Row;16]=[{fields}];if table[i].limits[j]==-5 && table[i].weight==1.25{{table[i].gain.bit_xor(u32(table[i].kind))}}else{{0}}}}
fn mutable_table(i:usize)->u32 req:[i<16]{{let mut table:[Row;16]=[{fields}];table[0].gain=777;table[i].gain}}
fn read_row(r:&Row)->u32{{r.gain}}
fn exposed_row(i:usize)->u32 req:[i<16]{{let table:[Row;16]=[{fields}];read_row(&table[i])}}
fn main()->i32{{
    if get(5,0)!={}||get2(15,0)!={}||get(5,1)!=0||mutable_table(0)!=777||mutable_table(2)!=242||exposed_row(5)!=455{{return 1;}}0
}}
"#,455u32^5,1165u32^15))
}
#[test]
fn immutable_record_tables_pool_exact_nested_payload_and_retain_mutable_storage(){
    let f=immutable_record_table_fixture();let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let native=native::emit_cranelift(&checked,true,true).unwrap();let ir=native.code.ir.as_ref().unwrap();
    for name in ["get","get2"]{let body=ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();assert!(body.contains("symbol_value")&&!body.contains("stack_addr"),"{body}");}
    for name in ["mutable_table","exposed_row"]{let body=ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();assert!(body.contains("stack_addr"),"{body}");}
    use cranelift_object::object::{File,Object,ObjectSection,SectionKind};let object=File::parse(native.code.bytes.as_slice()).unwrap();
    let mut expected=Vec::new();for i in 0u32..16{expected.extend_from_slice(&[i as u8,0,0,0]);expected.extend_from_slice(&(i*71+100).to_le_bytes());expected.extend_from_slice(&(-5i16).to_le_bytes());expected.extend_from_slice(&(-7i16).to_le_bytes());expected.extend_from_slice(&1.25f32.to_le_bytes());}
    let occurrences=object.sections().filter(|s|s.kind()==SectionKind::ReadOnlyData).map(|s|s.data().unwrap().windows(expected.len()).filter(|w|*w==expected).count()).sum::<usize>();assert_eq!(occurrences,1);
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn immutable_record_tables_match_both_backends(){compare_native(&immutable_record_table_fixture(),0);}

#[test]
fn c_emits_static_const_tables_and_keeps_fallbacks(){
    for fixture in [constant_table_fixture(),immutable_record_table_fixture()]{
        let checked=Session::one_shot().check(&fixture.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
        let optimized=native::emit_c(&checked,1,native::Optimizations::default()).unwrap().units.join("\n");
        assert_eq!(optimized.matches("static const ").count(),2,"{optimized}");
        let baseline=native::emit_c(&checked,1,native::Optimizations{storage_elision:false,..Default::default()}).unwrap().units.join("\n");
        assert_eq!(baseline.matches("static const ").count(),0,"{baseline}");
    }
}

const FLOAT_CTFE:&str=r#"
fn gain()->f32{1.25}
fn identity<T:Copy>(value:T)->T{value}
fn make()->[f32;4]{
    let mut data:[f32;4]=[0.0,0.0,0.0,0.0];let mut i:usize=0;let mut x=gain();
    while i<4{data[i]=x;x=x+0.5;i+=1;}data
}
fn wide()->[f32;32]{
    let zero:f32=0.0;let mut data:[f32;32]=[zero;32];let mut i:usize=0;let mut x:f32=1.25;
    while i<32{data[i]=x;x=x+0.5;i+=1;}data
}
fn lookup_float(i:usize)->f32 req:[i<32]{let table=#wide();table[i]}
fn main()->i32{
    let a=#make();let b=#identity(2.5);
    let rounded=#{let v:f32=16777216.0;v+1.0};
    let rounded64=#{let v:f64=9007199254740992.0;v+1.0};
    let signed_zero=#{let v:f32=-0.0;v.is_sign_negative()};
    let tiny=#{let v:f32=1.401298464324817e-45;v+v};
    let square=#{let v:f32=9.0;v.sqrt()};
    let fraction=#{let v:f64=-3.25;v.fract()};
    let ties=#{let v:f32=2.5;v.round_ties_even()};
    let infinite=#{let a:f32=1.0;let z:f32=0.0;(a/z).is_infinite()};
    let good=#{gain()==1.25 && 2.0>1.0 && 1.0<=2.0};
    #[assert(good && signed_zero && infinite)];
    if a[0]!=1.25||a[3]!=2.75||lookup_float(31)!=16.75||b!=2.5||rounded!=16777216.0||rounded64!=9007199254740992.0||square!=3.0||fraction!=-0.25||ties!=2.0||tiny!=2.802596928649634e-45{return 1;}
    0
}
"#;
#[test]
fn floating_ctfe_is_precision_specific_and_warm_cache_sensitive(){
    let f=Fixture::new(FLOAT_CTFE);let mut session=Session::default();let checked=session.check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let ir=native::emit_cranelift(&checked,true,true).unwrap().code.ir.unwrap();let lookup=ir.split_once("; lookup_float (").unwrap().1.split("\n; ").next().unwrap();assert!(lookup.contains("symbol_value")&&!lookup.contains("stack_addr"),"{lookup}");
    let c=native::emit_c(&checked,1,native::Optimizations::default()).unwrap().units.join("\n");assert!(c.contains("static const "),"{c}");
    f.write("main.hue",&FLOAT_CTFE.replace("{1.25}","{1.5}"));let warm=session.check(&f.0,Settings::default());let cold=Session::one_shot().check(&f.0,Settings::default());assert_eq!(warm.diagnostics,cold.diagnostics);assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{:#?}",warm.diagnostics);
}
#[test]
fn floating_ctfe_rejects_nan_arithmetic_and_runtime_capture(){
    for (source,code) in [
        ("fn main(){#{let a:f32=0.0;a/a};}","HUE-C003"),
        ("fn main(){#{let a:f64=-1.0;a.sqrt()};}","HUE-C003"),
        ("fn bad(a:f32)->f32{#(a+1.0)}","HUE-C001"),
    ]{let f=Fixture::new(source);let check=Session::one_shot().check(&f.0,Settings::default());assert!(check.diagnostics.iter().any(|d|d.code==code),"{source}: {:#?}",check.diagnostics);}
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn floating_ctfe_matches_both_native_backends(){compare_native(&Fixture::new(FLOAT_CTFE),0);}

const ENUM_CTFE:&str=r#"
enum State { Ready, Waiting }
enum Event<T> { Quit, Data(T), Point{x:i32,y:i32} }
fn make(n:i32)->Event<i32>{if n<0{Event::Quit}else{Event::Data(n)}}
fn score(e:Event<i32>)->i32{
    match e{Event::Quit=>0,Event::Data(n)=>n,Event::Point{x,y}=>if x==y{1}else{9}}
}
fn identity<T:Copy>(v:T)->T{v}
fn main()->i32{
    let unit=#match State::Ready{State::Ready=>4,_=>9};
    let a=#make(7);let b=#make(-1);
    let c=#{let mut e:Event<i32> = Event::Data(2);e=Event::Point{x:1,y:2};e};
    let d=#identity(State::Waiting);
    let e:Event<i32>::Data=#{let v=make(11);let narrowed:Event<i32>::Data=v;narrowed};
    let value=#score(make(7));let copied=#{let mut data:[Event<i32>;2]=[Event::Quit,Event::Data(3)];data[0]=Event::Point{x:2,y:2};data};
    #[assert(unit==4 && value==7 && d==State::Waiting && a is Event::Data && b is Event::Quit && e.0==11)];
    if score(a)!=7||score(b)!=0||score(c)!=9||score(copied[0])!=1||score(copied[1])!=3{return 1;}
    0
}
"#;
#[test]
fn enum_ctfe_uses_active_payloads_and_warm_dependencies(){
    let f=Fixture::new(ENUM_CTFE);let mut session=Session::default();let checked=session.check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    f.write("main.hue",&ENUM_CTFE.replace("Event::Data(n)}}","Event::Data(6)}}"));
    let warm=session.check(&f.0,Settings::default());let cold=Session::one_shot().check(&f.0,Settings::default());assert_eq!(warm.diagnostics,cold.diagnostics);assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{:#?}",warm.diagnostics);
}
#[test]
fn enum_ctfe_rejects_owning_sums_wrong_active_payload_and_runtime_capture(){
    for (source,code) in [
        ("enum Event{Quit,Data(@i32)} fn main(){#(Event::Quit);}","HUE-C001"),
        ("enum Event{Quit,Data(i32)} fn main(){#{let e:Event=Event::Quit;let d:Event::Data=e;d};}","HUE-M099"),
        ("enum Event{Quit,Data(i32)} fn bad(e:Event)->bool{#(e is Event::Quit)}","HUE-C001"),
    ]{let f=Fixture::new(source);let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.iter().any(|d|d.code==code),"{source}: {:#?}",checked.diagnostics);}
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn enum_ctfe_matches_both_backends(){compare_native(&Fixture::new(ENUM_CTFE),0);}

const DEPENDENT_CAPACITY_METHODS:&str=r#"
struct Buffer<T;N>{data:[T;N]}
impl<T;N> Buffer<T;N>{
    fn grow(&self,value:T)->Buffer<T;N*2>{let data:[T;N*2]=[value;N*2];Buffer{data:data}}
    fn expand(value:T)->Buffer<T;N*2>{let data:[T;N*2]=[value;N*2];Buffer{data:data}}
    fn size(&self)->usize{N}
}
fn main()->i32{
    let b:Buffer<i32;3> = Buffer{data:[1,2,3]};
    let larger=b.grow(7);let twice=larger.grow(9);
    let other=Buffer::<i32;5>::expand(11);
    #[assert(larger.data.len()==6 && twice.data.len()==12 && other.data.len()==10)];
    if larger.size()!=6||twice.size()!=12||other.size()!=10||larger.data[5]!=7||twice.data[11]!=9||other.data[9]!=11{return 1;}
    0
}
"#;
#[test]
fn dependent_capacity_methods_materialize_only_requested_shapes(){
    let f=Fixture::new(DEPENDENT_CAPACITY_METHODS);let mut session=Session::default();let first=session.check(&f.0,Settings::default());assert!(first.diagnostics.is_empty(),"{:#?}",first.diagnostics);
    let again=session.check(&f.0,Settings::default());assert!(again.diagnostics.is_empty(),"{:#?}",again.diagnostics);
    let names=first.functions.iter().map(|f|f.signature.name.as_str()).collect::<Vec<_>>();
    assert!(!names.iter().any(|n|n.contains("Buffer::<24>")),"{names:?}");
    f.write("main.hue",&DEPENDENT_CAPACITY_METHODS.replace("N*2","N*3"));let warm=session.check(&f.0,Settings::default());let cold=Session::one_shot().check(&f.0,Settings::default());assert_eq!(warm.diagnostics,cold.diagnostics);assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-M009"),"{:#?}",warm.diagnostics);
}
#[test]
fn unused_dependent_capacity_methods_do_not_expand_forever(){
    let source=DEPENDENT_CAPACITY_METHODS.split("fn main").next().unwrap().to_owned()+"fn main()->i32{let b:Buffer<i32;3> = Buffer{data:[1,2,3]};if b.size()==3{0}else{1}}";
    let f=Fixture::new(&source);let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(!checked.functions.iter().any(|f|f.signature.name.contains("Buffer::<6>")));
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn dependent_capacity_methods_match_both_backends(){compare_native(&Fixture::new(DEPENDENT_CAPACITY_METHODS),0);}

#[test]
fn unused_overflowing_dependent_capacity_is_not_generated(){
    let f=Fixture::new("struct Tag<;N>{value:usize} impl<;N> Tag<;N>{fn grow(&self)->Tag<;N*2>{Tag{value:N}} fn size(&self)->usize{N}} fn main()->i32{let t:Tag<4096>=Tag{value:1};if t.size()==4096{0}else{1}}");
    let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    f.write("main.hue","struct Tag<;N>{value:usize} impl<;N> Tag<;N>{fn grow(&self)->Tag<;N*2>{Tag{value:N}}} fn main(){let t:Tag<4096>=Tag{value:1};t.grow();}");
    let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.iter().any(|d|d.message.contains("specialization budget")),"{:#?}",checked.diagnostics);
}

#[test]
fn dependent_capacity_requests_match_exact_concrete_receiver_heads(){
    let f=Fixture::new(r#"
struct Buf<T;N>{value:T}
impl<T;N> Buf<T;N>{fn size(&self)->usize{N}}
impl<;N> Buf<i32;N>{
    fn next(&self)->Buf<i32;N+1>{Buf{value:self.value}}
    fn create(v:i32)->Buf<i32;N+1>{Buf{value:v}}
}
impl<;N> Buf<u8;N>{
    fn next(&self)->Buf<u8;N*4096>{Buf{value:self.value}}
    fn create(v:u8)->Buf<u8;N*4096>{Buf{value:v}}
}
fn main()->i32{
    let b:Buf<i32;2> = Buf{value:7};let next=b.next();
    let created=Buf::<i32;4>::create(9);
    if next.size()==3 && created.size()==5 && next.value==7 && created.value==9{0}else{1}
}
"#);
    let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
}
#[test]
fn unused_dependent_capacity_declarations_still_check_overlap(){
    let f=Fixture::new("struct Tag<;N>{value:usize} impl<;N> Tag<;N>{fn next(&self)->Tag<;N+1>{Tag{value:N}}} impl<;N> Tag<;N>{fn next(&self)->Tag<;N+2>{Tag{value:N}}} fn main(){let t:Tag<2>=Tag{value:1};}");
    let checked=Session::one_shot().check(&f.0,Settings::default());assert!(checked.diagnostics.iter().any(|d|d.message.contains("overlapping inherent method")),"{:#?}",checked.diagnostics);
}

#[test]
#[ignore="requires packaged Hue native tools"]
fn associated_inference_matches_both_backends(){compare_native(&Fixture::new(include_str!("../examples/associated_inference/main.hue")),0);}

#[test]
#[ignore="requires packaged Hue native tools"]
fn inferred_record_constructors_match_both_backends(){compare_native(&Fixture::new(include_str!("../examples/inferred_records/main.hue")),0);}

#[test]
#[ignore="requires packaged Hue native tools"]
fn associated_patterns_match_both_backends(){compare_native(&Fixture::new(include_str!("../examples/associated_patterns/main.hue")),0);}

#[test]
#[ignore="requires packaged Hue native tools"]
fn associated_factories_match_both_backends(){compare_native(&Fixture::new(include_str!("../examples/associated_factories/main.hue")),0);}

#[test]
#[ignore="requires packaged Hue native tools"]
fn associated_chains_match_both_backends(){compare_native(&Fixture::new(include_str!("../examples/associated_chains/main.hue")),0);}

#[test]
#[ignore="requires packaged Hue native tools"]
fn streaming_buffer_matches_both_backends(){compare_native(&Fixture::new(include_str!("../examples/stream_buffer/main.hue")),0);}
fn streaming_oracle_fixture()->Fixture{
    let mut src=String::from("use std::io::buffer::empty;\n");
    for cap in [1usize,7,19,32] {
        src.push_str(&format!("fn case_{cap}()->bool{{let mut b=empty({cap});let z:u8=0;let mut bytes:[u8;{cap}]=[z;{cap}];\n"));
        let mut remaining=Vec::<u8>::new();
        let mut read_position=0usize;
        let mut backing=vec![0u8;cap];
        let mut rng=1234567u32+cap as u32;
        for op in 0..32 {
            rng=rng.wrapping_mul(1664525).wrapping_add(1013904223);
            let count=(rng>>9) as usize%(cap+2);
            match if op<4 {op} else {(rng>>26)%4} {
                0=>{
                    let tail=read_position+remaining.len();
                    let count=if op==0{cap}else{count};
                    let ok=count<=cap-tail;
                    if ok{
                        for i in 0..count{
                            let value=((rng>>((i%4)*8))%8) as u8;
                            backing[tail+i]=value;remaining.push(value);
                            src.push_str(&format!("bytes[{}]={value};",tail+i));
                        }
                    }
                    src.push_str(&format!("if b.commit({count})!={ok}{{return false;}}\n"));
                },
                1=>{
                    let count=if op==1{cap/2}else{count};
                    let ok=count<=remaining.len();
                    if ok{
                        remaining.drain(..count);read_position+=count;
                        if remaining.is_empty(){read_position=0;}
                    }
                    src.push_str(&format!("if b.consume({count})!={ok}{{return false;}}\n"));
                },
                2=>{
                    if read_position!=0{backing[..remaining.len()].copy_from_slice(&remaining);read_position=0;}
                    src.push_str("if !b.compact(&mut bytes){return false;}\n");
                },
                _=>{
                    src.push_str(&format!("if b.compact(bytes[0..{}]){{return false;}}\n",cap-1));
                }
            }
            let tail=read_position+remaining.len();
            let delimiter=(rng%8) as u8;
            let found=remaining.iter().position(|x|*x==delimiter);
            src.push_str(&format!("let r=b.readable({cap});let w=b.writable({cap});let d=b.through(&bytes,{delimiter});if !r.ok||r.start!={read_position}||r.end!={tail}||!w.ok||w.start!={tail}||w.end!={cap}||b.len()!={}||b.is_empty()!={}||b.tail_space()!={}{{return false;}}\n",remaining.len(),remaining.is_empty(),cap-tail));
            if let Some(i)=found{src.push_str(&format!("if !d.ok||d.start!={read_position}||d.end!={}{{return false;}}\n",read_position+i+1));}
            else{src.push_str("if d.ok{return false;}\n");}
            for (i,value) in backing.iter().enumerate(){src.push_str(&format!("if bytes[{i}]!={value}{{return false;}}"));}
            src.push('\n');
        }
        src.push_str("true}\n");
    }
    src.push_str("fn main()->i32{if !case_1(){return 1;}if !case_7(){return 2;}if !case_19(){return 3;}if !case_32(){return 4;}0}");
    Fixture::new(&src)
}
#[test]
fn streaming_buffer_freestanding_and_private_cursor(){
    let f=Fixture::new(&format!("#[target(freestanding)]\n{}",include_str!("../examples/stream_buffer/main.hue")));
    let checked=Session::one_shot().check(&f.0,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    f.write("main.hue","use std::io::buffer::empty; fn main(){let mut s=empty(8);s.tail=100;}");
    let checked=Session::one_shot().check(&f.0,Settings::default());
    assert!(!checked.diagnostics.is_empty(),"cursor must be private");
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn streaming_buffer_matches_independent_vec_model(){compare_native(&streaming_oracle_fixture(),0);}
const RETURNED_RANGE_SOURCE:&str=r#"
use std::io::buffer::empty;
use std::io::buffer::StreamBuffer;
fn measure(s:&StreamBuffer,bytes:&[u8])->usize{
    let r=s.readable(bytes.len());
    bytes[r.start..r.end].len()
}
fn main()->i32{
    let bytes:[u8;8]=[1,2,3,4,5,6,7,8];
    let mut s=empty(8);if !s.commit(7){return 1;}if !s.consume(3){return 2;}
    if measure(&s,&bytes)!=4{return 3;}
    if measure(&s,bytes[0..4])!=0{return 4;}
    0
}"#;
#[test]
fn returned_record_relations_are_rehomed_and_preserved(){
    let f=Fixture::new(RETURNED_RANGE_SOURCE);
    let mut session=Session::default();
    let checked=session.check(&f.0,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let again=session.check(&f.0,Settings::default());
    assert!(again.diagnostics.is_empty(),"{:#?}",again.diagnostics);
    for bad in [
        RETURNED_RANGE_SOURCE.replace("let r=s.readable(bytes.len());","let mut r=s.readable(bytes.len());r.start=100;"),
        RETURNED_RANGE_SOURCE.replace("let r=s.readable(bytes.len());","let r=s.readable(128);"),
        RETURNED_RANGE_SOURCE.replace("let r=s.readable(bytes.len());","let r=s.readable(bytes.len());let q=s.readable(128);").replace("bytes[r.start..r.end]","bytes[r.start..q.end]"),
    ] {
        f.write("main.hue",&bad);
        let warm=session.check(&f.0,Settings::default());let cold=Session::one_shot().check(&f.0,Settings::default());
        assert_eq!(warm.diagnostics,cold.diagnostics);
        assert!(cold.diagnostics.iter().any(|d|d.code=="HUE-M001"),"{:#?}",cold.diagnostics);
    }
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn returned_record_ranges_native_parity(){compare_native(&Fixture::new(RETURNED_RANGE_SOURCE),0);}
const PROVED_SUBSLICE_EXTENTS:&str=r#"
fn measure(bytes:&[u8],a:usize,b:usize)->usize
    req:[a<=b,b<=bytes.len()]
    ens:[result<=bytes.len()]
{
    let part=bytes[a..b];
    #[assert(part.len()<=bytes.len())];
    part.len()
}
fn nested(bytes:&[u8],a:usize,b:usize)->usize req:[a<=b,b<=bytes.len()] ens:[result<=bytes.len()]{
    let part=bytes[a..b];
    let n=part.len();
    if n==0{return 0;}
    let child=part[1..n];
    #[assert(child.len()<=part.len())];
    #[assert(child.len()<=bytes.len())];
    child.len()
}
fn main()->i32{
    let bytes:[u8;8]=[0,1,2,3,4,5,6,7];
    if measure(&bytes,2,7)!=5||measure(&bytes,0,8)!=8||measure(&bytes,8,8)!=0{return 1;}
    if nested(&bytes,2,7)!=4||nested(&bytes,4,4)!=0{return 2;}
    0
}"#;
#[test]
fn verified_subslice_length_is_bounded_by_backing(){
    let f=Fixture::new(PROVED_SUBSLICE_EXTENTS);
    let mut session=Session::default();
    let checked=session.check(&f.0,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let again=session.check(&f.0,Settings::default());
    assert!(again.diagnostics.is_empty(),"{:#?}",again.diagnostics);
    for wrong in [
        "fn bad(a:&[u8],b:&[u8],start:usize,end:usize) req:[start<=end,end<=a.len()]{let v=a[start..end];#[assert(v.len()<=b.len())];}",
        "fn bad(a:&[u8],start:usize,end:usize) req:[start<=end,end<=a.len()]{let v=a[start..end];#[assert(v.len()<a.len())];}",
        "fn bad(a:&[u8],start:usize,end:usize) req:[start<=end]{let v=a[start..end];#[assert(v.len()<=a.len())];}",
    ]{
        f.write("main.hue",wrong);
        let warm=session.check(&f.0,Settings::default());let cold=Session::one_shot().check(&f.0,Settings::default());
        assert_eq!(warm.diagnostics,cold.diagnostics);
        assert!(cold.diagnostics.iter().any(|d|d.code=="HUE-M001"||d.code=="HUE-M009"),"{:#?}",cold.diagnostics);
    }
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn verified_subslice_extents_native_parity(){compare_native(&Fixture::new(PROVED_SUBSLICE_EXTENTS),0);}

#[test]
fn reflected_field_metadata_respects_visibility_under_warm_edits(){
    let f=Fixture::new(r#"
        use schema::Payload;
        fn slots()->usize {
            let mut count:usize=0;
            #for field in fields_of[Payload] {
                #if field.needs_drop() && !field.is_copy() {
                    count += 1;
                }
            }
            count
        }
        fn main()->i32{if slots()==1 {0} else {1}}
    "#);
    f.write("schema.hue","pub struct Payload{pub data:u32, pub owner:@u32}");
    let mut session=Session::default();
    let checked=session.check(&f.0,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let code=native::emit(&checked).unwrap().units;
    f.write("schema.hue","pub struct Payload{pub data:u32, owner:@u32}");
    let warm=session.check(&f.0,Settings::default());
    let cold=Session::one_shot().check(&f.0,Settings::default());
    assert_eq!(warm.diagnostics,cold.diagnostics);
    assert!(warm.diagnostics.iter().any(|d|d.code=="HUE-C002"),"{:#?}",warm.diagnostics);
    f.write("schema.hue","pub struct Payload{pub data:u32, pub owner:@u32}");
    let again=session.check(&f.0,Settings::default());
    assert!(again.diagnostics.is_empty(),"{:#?}",again.diagnostics);
    assert_eq!(native::emit(&again).unwrap().units,code);
}
const SHARED_SLICE_IDENTITY: &str = r#"
fn view(data: &[i32]) -> &[i32] { data }
fn forward(data: &[i32], flag: bool) -> &[i32] {
    if flag { return view(data); }
    data
}
fn main() -> i32 {
    let mut data: [i32; 4] = [10, 20, 30, 40];
    let slice = forward(data[1..3], true);
    #[assert(slice.len() == 2)];
    if slice[0] != 20 || slice[1] != 30 { return 1; }
    data[1] = 99;
    if slice[0] != 99 { return 2; }
    0
}
"#;

#[test]
fn shared_slice_identity_keeps_caller_bounds_and_rejects_ambiguous_returns() {
    let fixture = Fixture::new(SHARED_SLICE_IDENTITY);
    let mut session = Session::default();
    let check = session.check(&fixture.0, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(native::emit(&check).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&check, false, false).is_ok());
    for (body, code) in [
        ("fn view(data: &[i32]) -> &[i32] { let local: [i32;1] = [42]; local[0..1] }", "HUE-M004"),
        ("fn ambiguous(a: &[i32], b: &[i32], flag: bool) -> &[i32] { if flag { return a; } b }", "HUE-M090"),
        ("fn shorter(a: &[i32], n:usize) -> &[i32] req:[a.len() >= 4 && n <= 3] { let end=n+1; a[0..end] }", "HUE-M004"),
        ("fn view(data: &[i32]) -> &[i32] { data } fn leak() -> &[i32] { let local: [i32;1] = [42]; view(local[0..1]) }", "HUE-M004"),
        ("fn view(data: &mut [i32]) -> &mut [i32] { data }", "HUE-M004"),
    ] {
        let edit = format!("{body}\nfn main()->i32{{0}}");
        fixture.write("main.hue", &edit);
        let warm = session.check(&fixture.0, Settings::default());
        let cold = Session::one_shot().check(&fixture.0, Settings::default());
        assert_eq!(warm.diagnostics, cold.diagnostics);
        assert!(warm.diagnostics.iter().any(|d| d.code == code), "{edit}: {:#?}", warm.diagnostics);
    }
    // A stale cache must never authorize the same function after its implementation
    // changes to return temporary storage, even with the same ABI and callers.
    let escaped = SHARED_SLICE_IDENTITY.replace("{ data }", "{ let local: [i32;1] = [42]; local[0..1] }");
    fixture.write("main.hue", &escaped);
    let warm = session.check(&fixture.0, Settings::default());
    let cold = Session::one_shot().check(&fixture.0, Settings::default());
    assert_eq!(warm.diagnostics, cold.diagnostics);
    assert!(warm.diagnostics.iter().any(|d| d.code == "HUE-M004"));
    fixture.write("main.hue", &SHARED_SLICE_IDENTITY.replace("slice[1] != 30", "slice[2] != 30"));
    let checked = session.check(&fixture.0, Settings::default());
    assert!(checked.diagnostics.iter().any(|d| d.code == "HUE-M001"), "{:#?}", checked.diagnostics);
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn shared_slice_identity_matches_native_backends() {
    compare_native(&Fixture::new(SHARED_SLICE_IDENTITY), 0);
}

const SHARED_SLICE_WINDOW: &str = r#"
fn middle(data: &[i32]) -> &[i32] req:[data.len() >= 3] { data[1..3] }
fn first(data: &[i32]) -> &[i32] req:[data.len() >= 1] { data[0..1] }
fn forward(data: &[i32]) -> &[i32] req:[data.len() >= 3] { first(middle(data)) }
fn main() -> i32 {
    let mut data: [i32; 6] = [10, 20, 30, 40, 50, 60];
    let selected = middle(data[2..6]);
    #[assert(selected.len() == 2)];
    let nested = forward(data[2..6]);
    #[assert(nested.len() == 1)];
    if selected[0] != 40 || selected[1] != 50 || nested[0] != 40 { return 1; }
    data[3] = 99;
    if selected[0] != 99 || nested[0] != 99 { return 2; }
    0
}
"#;

#[test]
fn shared_slice_window_keeps_nested_offsets_and_exact_caller_bounds() {
    let fixture = Fixture::new(SHARED_SLICE_WINDOW);
    let mut session = Session::default();
    let result = session.check(&fixture.0, Settings::default());
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert!(native::emit(&result).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&result, false, false).is_ok());
    for (edited, code) in [
        (SHARED_SLICE_WINDOW.replace("selected[1] != 50", "selected[2] != 50"), "HUE-M001"),
        (SHARED_SLICE_WINDOW.replace("middle(data[2..6])", "middle(data[2..4])"), "HUE-M009"),
        (SHARED_SLICE_WINDOW.replace("data[1..3]", "data[0..3]"), "HUE-M009"),
        ("fn choose(data:&[i32], flag:bool)->&[i32] req:[data.len()>=3]{if flag{return data[0..1];} data[2..3]} fn main()->i32{0}".to_owned(), "HUE-M090"),
    ] {
        fixture.write("main.hue", &edited);
        let warm = session.check(&fixture.0, Settings::default());
        let cold = Session::one_shot().check(&fixture.0, Settings::default());
        assert_eq!(warm.diagnostics,cold.diagnostics);
        assert!(warm.diagnostics.iter().any(|d|d.code==code), "{edited}: {:#?}",warm.diagnostics);
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn shared_slice_window_matches_native_backends() {
    compare_native(&Fixture::new(SHARED_SLICE_WINDOW),0);
}

const SHARED_SLICE_PREFIX: &str = r#"
fn prefix(data: &[i32], n: usize) -> &[i32]
    req:[n <= data.len()] ens:[result.len() == n] { data[0..n] }
fn forward(data: &[i32], n: usize) -> &[i32]
    req:[n <= data.len()] { prefix(data,n) }
fn observe(data: &[i32], n: usize) -> i32 req:[n <= data.len() && n > 0] {
    let selected = forward(data,n);
    #[assert(selected.len() == n)];
    selected[0]
}
fn main() -> i32 {
    let mut data: [i32; 5] = [10,20,30,40,50];
    let mut n: usize = 2;
    let selected = forward(data[2..5], n);
    n = 1;
    #[assert(selected.len() == 2)];
    let empty = prefix(data[2..5], 0);
    #[assert(empty.len() == 0)];
    if selected[0] != 30 || selected[1] != 40 || observe(data[2..5],n) != 30 { return 1; }
    data[2] = 99;
    if selected[0] != 99 { return 2; }
    0
}
"#;

#[test]
fn shared_slice_prefix_proves_dynamic_length_and_captures_argument_values() {
    let fixture = Fixture::new(SHARED_SLICE_PREFIX);
    let mut session = Session::default();
    let result = session.check(&fixture.0,Settings::default());
    assert!(result.diagnostics.is_empty(), "{:#?}",result.diagnostics);
    assert!(native::emit(&result).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&result,false,false).is_ok());
    for (edited,code) in [
        (SHARED_SLICE_PREFIX.replace("let mut n: usize = 2;", "let mut n: usize = 4;"),"HUE-M009"),
        (SHARED_SLICE_PREFIX.replace("selected[1] != 40", "selected[2] != 40"),"HUE-M001"),
        (SHARED_SLICE_PREFIX.replace("#[assert(selected.len() == 2)];", "#[assert(selected.len() == n)];"),"HUE-M009"),
        (SHARED_SLICE_PREFIX.replace("data[0..n]", "data[0..0]"),"HUE-M009"),
    ] {
        fixture.write("main.hue",&edited);
        let warm=session.check(&fixture.0,Settings::default());
        let cold=Session::one_shot().check(&fixture.0,Settings::default());
        assert_eq!(warm.diagnostics,cold.diagnostics);
        assert!(warm.diagnostics.iter().any(|d|d.code==code),"{edited}: {:#?}",warm.diagnostics);
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows,target_os="linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn shared_slice_prefix_matches_native_backends() {
    compare_native(&Fixture::new(SHARED_SLICE_PREFIX),0);
}

const SHARED_RECORD_SLICE: &str = r#"
#[invariant(len<=4)]
struct Data {items:[u64;4],len:usize}
struct Parent {data:Data,other:[u64;4]}
fn values(s:&Data)->&[u64] ens:[result.len()==s.len] {s.items[0..s.len]}
fn make(n:usize)->Data req:[n<=4] ens:[result.len==n] {Data{items:[10,20,30,40],len:n}}
fn run(n:usize)->u64 req:[n<=4] {
    let data=make(n);let view=values(&data);
    let mut i:usize=0;let mut sum:u64=0;
    while i<view.len() inv:[i<=view.len()] {sum=sum.wrapping_add(view[i]);i+=1;}
    sum
}
fn main()->i32 {
    let mut p=Parent{data:Data{items:[10,20,30,40],len:3},other:[100,200,300,400]};
    let view=values(&p.data);
    p.data.len=1;
    p.other[0]=1000;
    p.data.items[2]=99;
    #[assert(view.len()==3)];
    if view[0]!=10 || view[2]!=99 || run(0)!=0 || run(3)!=60 || run(4)!=100 {1}else{0}
}
"#;

#[test]
fn shared_record_slice_preserves_projection_and_captures_field_length() {
    let fixture=Fixture::new(SHARED_RECORD_SLICE);
    let mut session=Session::default();
    let result=session.check(&fixture.0,Settings::default());
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    assert!(native::emit(&result).is_ok());
    #[cfg(all(target_arch = "x86_64", any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&result,false,false).is_ok());
    for (edited,code) in [
        (SHARED_RECORD_SLICE.replace("view[2]!=99","view[3]!=99"),"HUE-M001"),
        (SHARED_RECORD_SLICE.replace("#[assert(view.len()==3)]","#[assert(view.len()==p.data.len)]"),"HUE-M009"),
        (SHARED_RECORD_SLICE.replace("{s.items[0..s.len]}","{let local:[u64;4]=[1,2,3,4];local[0..s.len]}"),"HUE-M004"),
        (SHARED_RECORD_SLICE.replace("s.items[0..s.len]","s.items[0..0]"),"HUE-M009"),
        ("struct Pair {a:[i32;2],b:[i32;2],flag:bool} fn choice(p:&Pair)->&[i32]{if p.flag{return p.a[0..1];} p.b[0..1]} fn main()->i32{0}".to_owned(),"HUE-M090"),
    ] {
        fixture.write("main.hue",&edited);
        let warm=session.check(&fixture.0,Settings::default());
        let cold=Session::one_shot().check(&fixture.0,Settings::default());
        assert_eq!(warm.diagnostics,cold.diagnostics);
        assert!(warm.diagnostics.iter().any(|d|d.code==code),"{edited}: {:#?}",warm.diagnostics);
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows,target_os="linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn shared_record_slice_matches_native_backends() {
    compare_native(&Fixture::new(SHARED_RECORD_SLICE),0);
}

const SHARED_RECORD_PREFIX_CHOICE: &str = include_str!("fixtures/shared_record_prefix_choice.hue");
const INLINE_STRING_BYTES_VIEW: &str = include_str!("fixtures/inline_string_bytes_view.hue");

#[test]
fn varying_record_prefix_lengths_keep_backing_and_require_actual_length_checks() {
    for source in [SHARED_RECORD_PREFIX_CHOICE, INLINE_STRING_BYTES_VIEW] {
        let fixture=Fixture::new(source);
        let result=Session::one_shot().check(&fixture.0, Settings::default());
        assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
        assert!(native::emit(&result).is_ok());
        #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
        assert!(native::emit_cranelift(&result,true,false).is_ok());
    }
    let fixture=Fixture::new(SHARED_RECORD_PREFIX_CHOICE);
    let mut session=Session::default();
    assert!(session.check(&fixture.0,Settings::default()).diagnostics.is_empty());
    for (source,code) in [
        (SHARED_RECORD_PREFIX_CHOICE.replace("if view.len()!=3{return 1;}",""),"HUE-M009"),
        (SHARED_RECORD_PREFIX_CHOICE.replace("return s.items[0..0]","return s.items[1..1]"),"HUE-M090"),
        (SHARED_RECORD_PREFIX_CHOICE.replace("s.items[0..s.len]}","{let local:[u8;4]=[1,2,3,4];local[0..s.len]}}"),"HUE-M004"),
    ] {
        fixture.write("main.hue",&source);
        let warm=session.check(&fixture.0,Settings::default());
        let cold=Session::one_shot().check(&fixture.0,Settings::default());
        assert_eq!(warm.diagnostics,cold.diagnostics);
        assert!(warm.diagnostics.iter().any(|d|d.code==code), "{source}: {:#?}", warm.diagnostics);
    }
    fixture.write("main.hue",SHARED_RECORD_PREFIX_CHOICE);
    assert!(session.check(&fixture.0,Settings::default()).diagnostics.is_empty());
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore = "set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn varying_record_prefix_and_inline_bytes_match_native_backends() {
    compare_native(&Fixture::new(SHARED_RECORD_PREFIX_CHOICE),0);
    compare_native(&Fixture::new(INLINE_STRING_BYTES_VIEW),0);
}
#[test]
fn fixed_and_initialized_inline_vectors_have_zero_copy_views() {
    let source=include_str!("fixtures/vec_slice_view.hue");
    let fixture=Fixture::new(source);
    let mut session=Session::default();
    let checked=session.check(&fixture.0,Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    fixture.write("main.hue",&source.replace("a[1].x!=20","a[2].x!=20"));
    assert!(!session.check(&fixture.0,Settings::default()).diagnostics.is_empty());
    fixture.write("main.hue",&source.replace("b[1].y!=4","b[2].y!=4"));
    assert!(!session.check(&fixture.0,Settings::default()).diagnostics.is_empty());
    fixture.write("main.hue",source);
    assert!(session.check(&fixture.0,Settings::default()).diagnostics.is_empty());
}
#[test]
fn forwarded_members_preserve_storage_mutability_and_lookup() {
    let source=include_str!("fixtures/forwarded_members.hue");
    let fixture=Fixture::new(source);
    let mut session=Session::default();
    let valid=session.check(&fixture.0,Settings::default());
    assert!(valid.diagnostics.is_empty(),"{:#?}",valid.diagnostics);
    assert!(native::emit(&valid).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&valid,true,false).is_ok());
    let cases=[
      (source.replace("#[forward] pub transform:Transform","pub transform:Transform"),"has no field"),
      (source.replace("pub hp:i32","pub hp:i32, pub x:i32").replace("Health{hp:9}","Health{hp:9,x:3}").replace("struct Transform { #[forward] pub position:Point }","struct Transform { pub x:i32, #[forward] pub position:Point }").replace("Transform{position:","Transform{x:8,position:"),"ambiguous forwarded field"),
      (source.replace("let mut p=","let p="),"mutable"),
      (source.replace("pub fn read(&self)->i32 { self.hp }","pub fn read(&self)->i32 { self.hp }\n pub fn deep(&self)->i32{self.hp}").replace("impl Health {","impl Point { pub fn read(&self)->i32{self.x} }\nimpl Health {").replace("struct Player { #[forward] pub transform:Transform, #[forward] pub health:Health }","struct Player { #[forward] pub transform:Point, #[forward] pub health:Health }").replace("Transform{position:Point{x:1,y:2}}","Point{x:1,y:2}").replace("p.transform.position.x","p.transform.x"),"ambiguous forwarded method"),
      ("struct Wrong { #[forward] pub value:u32 } fn main()->i32{let w=Wrong{value:0};0}".to_owned(),"embedded struct"),
    ];
    for (edited,expected) in cases {
      fixture.write("main.hue",&edited);
      let warm=session.check(&fixture.0,Settings::default());
      let cold=Session::one_shot().check(&fixture.0,Settings::default());
      assert_eq!(warm.diagnostics,cold.diagnostics);
      assert!(format!("{:#?}",warm.diagnostics).contains(expected),"{edited}: {:#?}",warm.diagnostics);
    }
    fixture.write("main.hue",source);
    assert!(session.check(&fixture.0,Settings::default()).diagnostics.is_empty());
}

#[test]
fn bracket_attributes_keep_macro_calls_and_proof_semantics_distinct() {
    use hue::syntax::{highlight, HighlightKind};
    let source=include_str!("fixtures/bracket_attributes.hue");
    let fixture=Fixture::new(source);
    let mut session=Session::default();
    let valid=session.check(&fixture.0,Settings::default());
    assert!(valid.diagnostics.is_empty(), "{:#?}",valid.diagnostics);
    assert!(native::emit(&valid).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&valid,true,false).is_ok());
    let tokens=highlight(source);
    let has=|name:&str,kind| tokens.iter().any(|t| t.kind==kind && source.get(t.start..t.end)==Some(name));
    assert!(has("forward",HighlightKind::Directive));
    assert!(has("abi",HighlightKind::Directive));
    assert!(has("assert",HighlightKind::Directive));
    assert!(has("keep",HighlightKind::Macro));
    assert!(has("advance",HighlightKind::Function));
    for edited in [
       source.replace("#[forward]", "#[forward(unknown)]"),
       source.replace("#[forward]", "#[forward] #[forward]"),
       source.replace("#[requires(x <= 4)]", "#[requires(x <= 2)]"),
       source.replace("#[check(p.status.hp==7)]","#[check(p.status.hp==7]"),
       source.replace("#[feature(never_enabled)] { missing_macro(); }","{ missing_macro(); }"),
    ] {
      fixture.write("main.hue",&edited);
      let warm=session.check(&fixture.0,Settings::default());
      let cold=Session::one_shot().check(&fixture.0,Settings::default());
      assert_eq!(warm.diagnostics,cold.diagnostics);
      assert!(!warm.diagnostics.is_empty(),"{edited}");
    }
    fixture.write("main.hue",include_str!("fixtures/bracket_serialize.hue"));
    let serialized=session.check(&fixture.0,Settings::default());
    assert!(serialized.diagnostics.is_empty(),"{:#?}",serialized.diagnostics);
    fixture.write("main.hue",source);
    assert!(session.check(&fixture.0,Settings::default()).diagnostics.is_empty());
}

#[test]
fn bracketed_metadata_does_not_become_a_standalone_declaration_macro() {
    use hue::syntax::{parse, ItemKind};
    let (old, errors)=parse(0,"#State[{ struct Inner { n:i32 } }] fn main()->i32{0}");
    assert!(errors.is_empty(),"{errors:#?}");
    assert!(matches!(old.items[0].kind,ItemKind::DeclarationMacro(_)));
    let (new, errors)=parse(0,"#[State({ struct Inner { n:i32 } })] struct Outer { n:i32 }");
    assert!(errors.is_empty(),"{errors:#?}");
    assert!(matches!(new.items[0].kind,ItemKind::Attributed{..}));
    let (_, errors)=parse(0,"#[State({ struct Inner { n:i32 } })]");
    assert!(!errors.is_empty());
}

#[test]
fn old_metadata_offers_exact_repairs() {
    use hue::syntax::parse;
    let cases=[
      ("struct Inner{pub x:i32}\r\nstruct Outer{\r\n/* \u{1f3b1} */ #forward[] pub inner:Inner\r\n}\r\nfn main()->i32{0}","#forward[]","#[forward]"),
      ("#abi[C]\r\nstruct Point{pub x:i32}\r\nfn main()->i32{0}","#abi[C]","#[abi(C)]"),
    ];
    for (source,old,new) in cases{
        let (_,errors)=parse(0,source);
        let d=errors.iter().find(|d|d.help.iter().any(|h|h.contains(new))).unwrap_or_else(||panic!("{errors:#?}"));
        assert_eq!(d.code,"HUE-P001");
        let start=source.find(old).unwrap();
        assert_eq!((d.span.start,d.span.end),(start,start+old.len()));
        assert_eq!(&source[d.span.start..d.span.end],old);
        let edited=format!("{}{}{}",&source[..d.span.start],new,&source[d.span.end..]);
        let (_,errors)=parse(0,&edited);
        assert!(errors.is_empty(),"{edited}: {errors:#?}");
        let fixture=Fixture::new(&edited);
        let checked=Session::one_shot().check(&fixture.0,Settings::default());
        assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    }
}

#[test]
fn staged_function_and_macro_delimiters_follow_resolved_names() {
    let fixture = Fixture::new("fn main() {}");
    fixture.write("defs.hue", "pub fn scalar(v:i32)->i32 {v} pub macro literal{($v:expr)=>{$v}}");
    let source = r#"
        use defs::scalar as call;
        use defs::literal as expand;
        fn identity<T:Copy>(v:T)->T {v}
        fn main()->i32 {
            let a = #call(4);
            let b = #defs::scalar(#expand[5]);
            let c = #identity(6);
            let d = #{ let mut i:i32=0; while i<3 { i+=1; } i };
            {
                use defs::scalar as local;
                let e = #local(local(2));
                #[assert(e==2)];
            }
            #[assert(a==4 && b==5 && c==6 && d==3)];
            scalar_runtime(a)
        }
        fn scalar_runtime(v:i32)->i32 {v}
    "#;
    fixture.write("main.hue", source);
    let mut session = Session::default();
    let valid = session.check(&fixture.0, Settings::default());
    assert!(valid.diagnostics.is_empty(), "{:#?}", valid.diagnostics);
    assert!(native::emit(&valid).is_ok());
    for (old, new) in [
        ("#call(4)", "#call[4]"),
        ("#defs::scalar(#expand[5])", "#defs::scalar[#expand[5]]"),
        ("#identity(6)", "#identity[6]"),
        ("#expand[5]", "#expand(5)"),
        ("#local(local(2))", "#local[local(2)]"),
    ] {
        let invalid = source.replace(old, new);
        fixture.write("main.hue", &invalid);
        let warm = session.check(&fixture.0, Settings::default());
        let cold = Session::one_shot().check(&fixture.0, Settings::default());
        assert_eq!(warm.diagnostics, cold.diagnostics);
        let repair = warm.diagnostics.iter().find(|d|
            d.code == "HUE-P001" && d.help.iter().any(|h| h.contains(old)))
            .unwrap_or_else(|| panic!("{invalid}: {:#?}", warm.diagnostics));
        assert_eq!(&invalid[repair.span.start..repair.span.end], new);
    }
    fixture.write("main.hue", "fn main() { let f=1; let x=#f(); }");
    let shadow = session.check(&fixture.0, Settings::default());
    assert!(shadow.diagnostics.iter().any(|d|d.code=="HUE-X012"), "{:#?}", shadow.diagnostics);
    fixture.write("main.hue", "struct Example {n:i32} fn main(){let n=#std::syntax::field_count(Example);}");
    let intrinsic = session.check(&fixture.0, Settings::default());
    assert!(intrinsic.diagnostics.iter().any(|d|d.code=="HUE-P001" &&
        d.help.iter().any(|h|h.contains("#std::syntax::field_count[Example]"))), "{:#?}", intrinsic.diagnostics);
    fixture.write("main.hue", source);
    assert!(session.check(&fixture.0, Settings::default()).diagnostics.is_empty());
}

#[test]
fn function_and_macro_namespaces_resolve_same_spellings_and_aliases() {
    let fixture = Fixture::new("fn main() {}");
    fixture.write("both.hue", r#"
        pub fn double(v:i32)->i32 {v}
        pub macro double { ($v:expr)=>{19} }
        pub fn only_function(v:i32)->i32 {v}
        pub macro only_macro { ($v:expr)=>{23} }
        pub fn visible(v:i32)->i32 {v}
        macro visible { ($v:expr)=>{91} }
        pub macro inverse { ($v:expr)=>{31} }
        fn inverse(v:i32)->i32 {v}
    "#);
    fixture.write("values.hue", "pub fn pair(v:i32)->i32{v} pub fn only_function(v:i32)->i32{v}");
    fixture.write("restricted.hue", "pkg fn mixed(v:i32)->i32{v} pub macro mixed{($v:expr)=>{33}}");
    fixture.write("patterns.hue", "pub macro pair{($v:expr)=>{17}} pub macro only_macro{($v:expr)=>{27}}");
    fixture.write("bridge.hue", "pub use both::double as duo; pub use values::pair; pub use patterns::pair; pub use both::visible;");
    let source = r#"
        use both::double as imported;
        use values::pair as pair;
        use patterns::pair as pair;
        use bridge::duo as forwarded;
        use both::visible;
        use both::inverse;
        use both as prefix;
        use patterns::pair as prefix;
        fn double<T:Copy>(v:T)->T{v}
        macro double {($v:expr)=>{29}}
        fn main()->i32{
            let a=#double(4);
            let generic=#double::<i32>(3);
            #[assert(generic==3)];
            let b=#double[4];
            let c=double(5);
            let d=#both::double(6);
            let e=#both::double[6];
            let f=#imported(7);
            let g=#imported[7];
            let h=#pair(8);
            let i=#pair[8];
            let j=#forwarded(9);
            let k=#forwarded[9];
            let l=#visible(10);
            let m=#inverse[10];
            let n2=#bridge::pair(12);
            let n3=#bridge::pair[12];
            let n4=#bridge::visible(13);
            let n5=#prefix::double(14);
            let n6=#prefix[14];
            #[assert(n2==12 && n3==17 && n4==13 && n5==14 && n6==17)];
            #[assert(a==4 && b==29 && d==6 && e==19 && f==7 && g==19)];
            #[assert(h==8 && i==17 && j==9 && k==19 && l==10 && m==31)];
            {
                use values::pair as scoped;
                use patterns::pair as scoped;
                let n=#scoped(11);
                let o=#scoped[11];
                #[assert(n==11 && o==17)];
            }
            let double=12;
            let q=#double[0];
            let imported=13;
            let p=#imported[12];
            #[assert(q==29 && double==12 && p==19 && imported==13)];
            if c==5 {0}else{1}
        }
    "#;
    fixture.write("main.hue", source);
    let mut session=Session::default();
    let valid=session.check(&fixture.0,Settings::default());
    assert!(valid.diagnostics.is_empty(),"{:#?}",valid.diagnostics);
    assert!(native::emit(&valid).is_ok());
    for (invalid, code, hint) in [
        ("use both::only_function; fn main()->i32{#only_function[1]}", "HUE-P001", Some("#only_function(1)")),
        ("use both::only_macro; fn main()->i32{#only_macro(1)}", "HUE-P001", Some("#only_macro[1]")),
        ("fn main()->i32{#both::visible[1]}", "HUE-P001", None),
        ("fn main()->i32{#both::inverse(1)}", "HUE-P001", Some("#both::inverse[1]")),
        ("use both::only_function as clash; use values::only_function as clash; fn main(){}", "HUE-R003", None),
        ("use both::only_macro as clash; use patterns::only_macro as clash; fn main(){}", "HUE-R003", None),
        ("pub use restricted::mixed; fn main(){}", "HUE-R004", None),
        ("fn clash(){} fn clash(){} fn main(){}", "HUE-R003", None),
        ("macro clash{()=>{1}} macro clash{()=>{2}} fn main(){}", "HUE-R003", None),
        ("fn main(){use values::pair as scoped; use both::only_function as scoped;}", "HUE-R003", None),
        ("fn main(){use both::double as alias; let alias=1; let x=#alias(1);}", "HUE-P001", None),
        ("fn double(v:i32)->i32{v} macro double{($v:expr)=>{$v}} fn main(){let double=1; let x=#double(1);}", "HUE-X012", None),
        ("use both::double as alias; fn main(){let alias=1; let x=#alias(1);}", "HUE-X012", None),
        ("fn main(){let x=#std::gpu::kernel_bytes(1);}", "HUE-P001", Some("#std::gpu::kernel_bytes[1]")),
    ] {
        fixture.write("main.hue", invalid);
        let warm=session.check(&fixture.0,Settings::default());
        let cold=Session::one_shot().check(&fixture.0,Settings::default());
        assert_eq!(warm.diagnostics,cold.diagnostics);
        assert!(warm.diagnostics.iter().any(|d|d.code==code &&
            hint.is_none_or(|h|d.help.iter().any(|text|text.contains(h)))),"{invalid}: {:#?}",warm.diagnostics);
    }
    fixture.write("main.hue",source);
    assert!(session.check(&fixture.0,Settings::default()).diagnostics.is_empty());
}

const MUT_VEC_VIEW: &str = include_str!("fixtures/vec_mut_slice_view.hue");

#[test]
fn mutable_inline_vector_view_preserves_exact_caller_backing_and_permissions() {
    let fixture=Fixture::new(MUT_VEC_VIEW);
    let mut session=Session::default();
    let result=session.check(&fixture.0,Settings::default());
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    assert!(native::emit(&result).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&result,false,false).is_ok());
    for (source,code) in [
        (MUT_VEC_VIEW.replace("a[1]=Item", "a[2]=Item"),"HUE-M001"),
        (MUT_VEC_VIEW.replace("b[0]=Item", "b[2]=Item"),"HUE-M001"),
        ("fn bad()->&mut [u32] {let mut a:[u32;2]=[1,2];a[0..1]} fn main()->i32{0}".to_owned(),"HUE-M004"),
        ("struct Pair {a:[i32;2],b:[i32;2],flag:bool} fn choice(p:&mut Pair)->&mut [i32]{if p.flag{return p.a[0..1];} p.b[0..1]} fn main()->i32{0}".to_owned(),"HUE-M090"),
        ("struct B {a:[i32;2],n:usize} fn changed(p:&mut B)->&mut [i32]{p.n=1;p.a[0..1]} fn main()->i32{let mut b=B{a:[1,2],n:2};let v=changed(&mut b);v[0]}".to_owned(),"HUE-M004"),
        ("struct B {a:[i32;2]} fn bad(p:&B)->&mut [i32]{p.a[0..1]} fn main()->i32{0}".to_owned(),"HUE-T004"),
        ("use std::collections::FixedVec; fn main()->i32 {let mut view:&mut [i32]; {let mut v=FixedVec::<i32;2>::new(0);v.push(1);view=v.as_mut_slice();} view[0]}".to_owned(),"HUE-M003"),
    ] {
        fixture.write("main.hue",&source);
        let warm=session.check(&fixture.0,Settings::default());
        let cold=Session::one_shot().check(&fixture.0,Settings::default());
        assert_eq!(warm.diagnostics,cold.diagnostics);
        assert!(warm.diagnostics.iter().any(|d|d.code.starts_with(code)),"{source}: {:#?}",warm.diagnostics);
    }
    fixture.write("main.hue",MUT_VEC_VIEW);
    assert!(session.check(&fixture.0,Settings::default()).diagnostics.is_empty());
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn mutable_inline_vector_view_matches_native_backends() {compare_native(&Fixture::new(MUT_VEC_VIEW),0);}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
fn private_wide_simd_returns_construct_in_the_hidden_result_slot() {
    let fixture=Fixture::new(include_str!("fixtures/direct_simd_return.hue"));
    let checked=Session::one_shot().check(&fixture.0,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    let dump=native::emit_cranelift(&checked,true,true).unwrap().code.ir.unwrap();
    for name in ["fill","sample"] {
        let section=dump.split("\n; ").find(|s|s.starts_with(name)).unwrap();
        assert!(!section.contains("explicit_slot") && !section.contains("trap"),"{section}");
        if name=="sample" {
            assert_eq!(section.matches("load.i16x8").count(),2,"{section}");
            assert!(section.contains("load.i16") && section.contains("+32"),"{section}");
        } else {assert!(section.contains("splat.i16x8"),"{section}");}
    }
}

#[test]
#[cfg(all(target_arch="x86_64",windows))]
fn local_frame_regions_reuse_only_equal_typed_noninterfering_unexposed_storage() {
    let fixture=Fixture::new(include_str!("fixtures/frame_reuse.hue"));
    let checked=Session::one_shot().check(&fixture.0,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let c=native::emit(&checked).unwrap();
    let declarations=c.units.iter().flat_map(|unit|unit.lines()).filter(|line|line.contains("hue_data_stack_v")&&line.contains("[256];")).count();
    assert_eq!(declarations,8,"C must use one storage declaration for sequential and exclusive branches, but two for simultaneous, exposed and different-type regions");
    let dump=native::emit_cranelift(&checked,true,true).unwrap().code.ir.unwrap();
    for (name,slots) in [("sequential",1),("simultaneous",2),("exposed",2),("different",2),("branch",1)] {
        let section=dump.split("\n; ").find(|s|s.starts_with(name)).unwrap();
        assert_eq!(section.matches("explicit_slot 1024, align = 4").count(),slots,"{section}");
    }
}

#[test]
fn overlapping_aggregate_assignment_keeps_rhs_snapshot_semantics() {
    let fixture=Fixture::new(include_str!("fixtures/overlap_destination.hue"));
    let checked=Session::one_shot().check(&fixture.0,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn overlap_and_frame_reuse_match_native_backends() {
    compare_native(&Fixture::new(include_str!("fixtures/overlap_destination.hue")),0);
    compare_native(&Fixture::new(include_str!("fixtures/frame_reuse.hue")),0);
}
#[test]
fn ordinary_fixed_aggregate_frame_reuse_is_conservative() {
    let fixture=Fixture::new(include_str!("fixtures/ordinary_frame_reuse.hue"));
    let checked=Session::one_shot().check(&fixture.0,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    {
        let dump=native::emit_cranelift(&checked,true,true).unwrap().code.ir.unwrap();
        let records=dump.split("\n; ").find(|s|s.starts_with("records")).unwrap();
        assert_eq!(records.matches("explicit_slot 36, align = 4").count(),1,"{records}");
        for (name,slots) in [("seq",1),("concurrent",2),("exposed",2),("choice",1)] {
            let section=dump.split("\n; ").find(|s|s.starts_with(name)).unwrap();
            assert_eq!(section.matches("explicit_slot 32, align = 4").count(),slots,"{section}");

        }
    }
}

#[test]
#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
#[ignore="set HUE_TEST_PORTABLE_CLI to Hue with its native tools"]
fn ordinary_frame_reuse_matches_native_backends() {
    compare_native(&Fixture::new(include_str!("fixtures/ordinary_frame_reuse.hue")),0);
}
