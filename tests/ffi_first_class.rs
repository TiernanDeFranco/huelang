use hue::{Session, Settings, VerificationStatus};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = env::temp_dir().join(format!(
            "hue-first-class-ffi-{}-{timestamp}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn check(&self, source: &str) -> hue::Check {
        let path = self.0.join("main.hue");
        fs::write(&path, source).unwrap();
        Session::default().check(&path, Settings::default())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn std_trust_is_audited_directly_and_propagates_only_to_dependent_consumers() {
    // No C source, link directive or inline block can mask a lost summary here.
    let library = Fixture::new();
    let entry = library.0.join("lib.hue");
    fs::write(
        &entry,
        "pub trusted ffi fn external() -> i32 effects: [];\n\
         pub fn wrapper() -> i32 { external() }\n\
         pub fn pure() -> i32 { 0 }",
    )
    .unwrap();
    let consumer = Fixture::new();
    let app = consumer.0.join("main.hue");
    let run = |command: &str, input: &Path, args: &[&str]| {
        let output = Command::new(env!("CARGO_BIN_EXE_hue"))
            .current_dir(&consumer.0)
            .env("HUE_STD_PATH", &entry)
            .arg(command)
            .arg(input)
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        let report: serde_json::Value = serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}\n{output:?}"));
        (output.status.success(), report)
    };
    let audit = |input: &Path, trusted: bool| {
        let (ok, report) = run("verify", input, &["--clean"]);
        assert!(ok, "{report:#}");
        assert_eq!(report["assumes_foreign_contracts"], trusted, "{report:#}");
        assert_eq!(
            report["status"],
            if trusted { "CONDITIONAL" } else { "VERIFIED" }
        );
        assert!(
            report["verification"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| {
                    row["function"] == "std::lib::wrapper"
                        && row["summary"]["assumes_foreign_contracts"] == true
                })
        );
        if trusted {
            let (ok, denied) = run("build", input, &["--deny-trusted-c", "--out", "denied.exe"]);
            assert!(!ok && !consumer.0.join("denied.exe").exists());
            assert!(
                denied["diagnostics"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|d| d["code"] == "HUE-B007"),
                "{denied:#}"
            );
        }
    };
    audit(&entry, true);
    for (call, trusted) in [("pure", false), ("wrapper", true)] {
        fs::write(
            &app,
            format!("use std::lib::{call}; fn main() -> i32 {{ {call}() }}"),
        )
        .unwrap();
        audit(&app, trusted);
    }
}

#[test]
fn abi_definitions_verify_and_bare_imports_remain_declared() {
    let result = Fixture::new().check(
        r#"
        ffi fn cos(x: f64) -> f64;
        ffi fn callback(value: i32) -> i32 abi: C { value }
        ffi export fn ready() -> i32 symbol: "hue_test_ready" { 17 }
        fn main() -> i32 { callback(0) }
    "#,
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    for (name, status) in [
        ("cos", VerificationStatus::Declared),
        ("callback", VerificationStatus::Verified),
        ("ready", VerificationStatus::Verified),
    ] {
        let function = result
            .functions
            .iter()
            .find(|f| f.signature.name == name)
            .unwrap();
        assert_eq!(result.summaries[function.id].status, status, "{name}");
        assert!(
            !result.summaries[function.id].assumes_foreign_contracts,
            "{name}"
        );
    }
}

#[test]
fn rejects_incompatible_interfaces_and_unmet_foreign_contracts() {
    let project = Fixture::new();
    for (source, code) in [
        ("ffi fn receives_owner(value: @i32);", "HUE-F002"),
        ("ffi fn unsupported() abi: Pascal;", "HUE-P001"),
        ("ffi fn invalid_link_name() symbol: \"x-y\";", "HUE-F019"),
        (
            "ffi fn left() symbol: \"shared_name\"; ffi fn right() symbol: \"shared_name\";",
            "HUE-F001",
        ),
        (
            "trusted ffi fn bounded(value: u32) -> u32 req: [value <= 100] effects: [];\n\
             fn main() { bounded(101); }",
            "HUE-M009",
        ),
        (
            "ffi export fn bounded(value: i32) -> i32 req: [value > 0] { value }",
            "HUE-F020",
        ),
        (
            "static mut count: i32 = 0; ffi export fn snapshot() -> i32 { count }",
            "HUE-F020",
        ),
        (
            "fn scratch() -> i32 { let mut values: [i32] = data_stack(1); values.push(1); values[0] }\n\
             ffi export fn reaches_scratch() -> i32 { scratch() }",
            "HUE-M041",
        ),
    ] {
        let result = if code=="HUE-M041" {
            let path=project.0.join("main.hue");fs::write(&path,source).unwrap();
            let mut session=Session::default();session.set_source_os(hue::target::SourceOs::Linux);
            session.check(&path,Settings::default())
        } else { project.check(source) };
        assert!(
            result.diagnostics.iter().any(|d| d.code == code),
            "{source}\n{:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn native_raw_entry_is_explicit_and_still_checked() {
    let project = Fixture::new();
    let update = r#"
        trusted ffi export fn update(p: ^mut i32)
            req: [Writable(p, 1), Initialized(p, 1)]
        { *p = 42; }
    "#;
    let valid = project.check(&format!(
        "{update} fn main() {{ let mut value = 1; update(^mut value); }}"
    ));
    assert!(valid.diagnostics.is_empty(), "{:#?}", valid.diagnostics);
    assert!(valid.assumes_foreign_contracts());
    assert!(
        valid.functions[0]
            .signature
            .ffi
            .as_ref()
            .unwrap()
            .trusted_caller
    );
    let rejected = Command::new(env!("CARGO_BIN_EXE_hue"))
        .current_dir(&project.0)
        .args([
            "build",
            "main.hue",
            "--out",
            "denied.exe",
            "--deny-trusted-c",
        ])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    assert!(String::from_utf8_lossy(&rejected.stderr).contains("HUE-B007"));
    assert!(!project.0.join("denied.exe").exists());

    for (source, code) in [
        (
            "ffi export fn read(p: ^i32) -> i32 { if p.is_null() { 0 } else { *p } }".into(),
            "HUE-M021",
        ),
        (
            "trusted ffi export fn read(p: ^i32) -> i32 { 0 }".into(),
            "HUE-F020",
        ),
        (
            format!(
                "{update} fn main() {{ let mut value = 1; update(^mut value); #[assert(value == 1)]; }}"
            ),
            "HUE-M009",
        ),
        (
            format!("{update} fn main(p: ^mut i32) {{ update(p); }}"),
            "HUE-M009",
        ),
    ] {
        let check = project.check(&source);
        assert!(
            check
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == code),
            "{source}\n{:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn disjoint_raw_entry_requires_complete_contracts_and_checks_callers() {
    let project = Fixture::new();
    let entry = r#"
        trusted ffi export fn update(a: ^mut i32, b: ^mut i32) -> i32
            req: [Writable(a, 1), Initialized(a, 1), Writable(b, 1), Initialized(b, 1), Disjoint(a, 1, b, 1)]
        { *a = 42; *b = 17; #[assert(*a == 42)]; *a }
    "#;
    let valid = project.check(&format!("{entry} fn main() {{ let mut a = 1; let mut b = 2; let n = update(^mut a, ^mut b); }}"));
    assert!(valid.diagnostics.is_empty(), "{:#?}", valid.diagnostics);
    assert!(valid.assumes_foreign_contracts());
    let wrong = entry.replace("#[assert(*a == 42)]", "#[assert(*a == 41)]");
    let no_disjoint = entry.replace(", Disjoint(a, 1, b, 1)", "");
    let no_init = entry.replace(", Initialized(b, 1)", "");
    let no_write = entry.replace(", Writable(b, 1)", "");
    for source in [wrong, no_disjoint, no_init, no_write,
        format!("{entry} fn main() {{ let mut a = 1; let n = update(^mut a, ^mut a); }}"),
        format!("{entry} fn main() {{ let mut a = 1; let mut b = 2; let n = update(^mut a, ^mut b); #[assert(a == 1)]; }}"),
    ] {
        let check = project.check(&source);
        assert!(!check.diagnostics.is_empty(), "unexpectedly verified: {source}");
    }
}

#[test]
fn trusted_foreign_boundaries_require_explicit_effects() {
    let project = Fixture::new();
    for source in [
        "trusted ffi fn scalar(value: i32) -> i32;",
        "fn wrap(value: i32) -> i32 { trusted C(value) -> i32 { return value; } }",
    ] {
        let missing = project.check(source);
        assert!(
            missing.diagnostics.iter().any(|diagnostic| {
                diagnostic.code == "HUE-F008" && diagnostic.message.contains("`effects`")
            }),
            "{source}\n{:#?}",
            missing.diagnostics
        );
    }
}

#[test]
fn trusted_effects_invalidate_only_the_declared_field_through_a_wrapper() {
    let project = Fixture::new();
    let source = r#"
        #[abi(C)]
        struct Hud { score: u32, shots_left: u32 }
        trusted ffi fn foreign_score(hud: &mut Hud) effects: [Write(hud.score)];
        fn set_score(hud: &mut Hud) { foreign_score(hud); }
        fn main() {
            let mut hud = Hud { score: 1, shots_left: 4 };
            set_score(&mut hud);
            #[assert(hud.shots_left == 4)];
        }
    "#;
    let check = project.check(source);
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(check.assumes_foreign_contracts());
    let changed = project.check(&source.replace("Write(hud.score)", "Write(hud)"));
    assert!(
        changed.diagnostics.iter().any(|d| d.code == "HUE-M009"),
        "{:#?}",
        changed.diagnostics
    );
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang and a host C compiler"]
fn native_ffi_calls_c_callbacks_and_named_hue_exports() {
    check_native_example("ffi_round_trip");
}

#[cfg(windows)]
#[test]
#[ignore = "requires packaged Windows Hue and user32.dll"]
fn native_ffi_calls_a_windows_dll_with_system_abi() {
    check_native_example("ffi_windows");
}

fn check_native_example(name: &str) {
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            assert!(
                !cfg!(windows),
                "set HUE_TEST_PORTABLE_CLI to the packaged Windows hue.exe"
            );
            env!("CARGO_BIN_EXE_hue").into()
        });
    let cli = fs::canonicalize(cli).unwrap();
    let project = Fixture::new();
    let example = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("examples")
        .join(name);
    for backend in ["c", "cranelift"] {
        let exe = project.0.join(format!("{backend}.exe"));
        let build = Command::new(&cli)
            .current_dir(&project.0)
            .arg("build")
            .arg(&example)
            .args(["--backend", backend, "--out"])
            .arg(&exe)
            .args(["--clean", "--json"])
            .output()
            .unwrap();
        assert!(
            build.status.success(),
            "{name}/{backend}: {}\n{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        );
        if name == "ffi_windows" && backend == "cranelift" {
            let report: serde_json::Value = serde_json::from_slice(&build.stdout).unwrap();
            assert_eq!(report["native"]["c_compile_invocations"], 0, "{report:#}");
        }
        let status = Command::new(&exe).status().unwrap();
        assert_eq!(status.code(), Some(0), "{name}/{backend}");
    }
}

// The standard library decides which tags or representations are valid;
// the checker only specializes and verifies the selected implementation.
#[test]
fn associated_output_specializes_without_container_intrinsics() {
    let result = Fixture::new().check(
        r#"
        trait Project {
            type Output;
            fn lower(self) -> Output;
        }
        impl Project for i32 {
            type Output = i32;
            fn lower(self) -> Output { self }
        }
        impl<T> Project for (T, T) {
            type Output = CLayout { x: T::Output, y: T::Output };
            fn lower(self) -> Output {
                Output { x: Project::<T>::lower(self.0), y: Project::<T>::lower(self.1) }
            }
        }
        ffi export fn pair(x: i32) -> Project<(i32,i32)>::Output {
            Project::<(i32,i32)>::lower((x,x))
        }
        fn main() -> i32 { 0 }
    "#,
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let c = hue::native::emit_with_limit(&result, 1).unwrap();
    assert!(c.header.contains("int32_t x; int32_t y;"));
}

#[test]
fn crepr_checks_nested_values_and_direct_layout_without_implicit_conversion() {
    let project = Fixture::new();
    let checked = project.check(r#"
        use std::ffi::CRepr;
        use std::result::Result;
        type Word = i32;
        type Maybe = Option<Word>;
        #[layout(C)]
        struct ScoreEntry { score: i32, id: u32 }
        ffi export fn copy_entry(x: ScoreEntry) -> ScoreEntry { x }
        fn emit(x: Maybe) -> CRepr<Maybe>::Repr { CRepr::<Option<Word>>::to_c(x) }
        fn read(x: CRepr<Maybe>::Repr) -> Option<Maybe> { CRepr::<Maybe>::from_c(x) }
        fn nested(x: CRepr<Option<Result<(i32,i32),u32>>>::Repr)
            -> Option<Option<Result<(i32,i32),u32>>> {
            CRepr::<Option<Result<(i32,i32),u32>>>::from_c(x)
        }
        fn one(x: [bool; 1]) -> CRepr<[bool; 1]>::Repr { CRepr::<[bool; 1]>::to_c(x) }
        fn two(x: [Option<i32>; 2]) -> CRepr<[Option<i32>; 2]>::Repr { CRepr::<[Option<i32>; 2]>::to_c(x) }
        fn three(x: [u16; 3]) -> CRepr<[u16; 3]>::Repr { CRepr::<[u16; 3]>::to_c(x) }
        fn four(x: [u8; 4]) -> CRepr<[u8; 4]>::Repr { CRepr::<[u8; 4]>::to_c(x) }
        fn main() -> i32 { 0 }
    "#);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(!checked.assumes_foreign_contracts());
    let c = hue::native::emit_with_limit(&checked, 1).unwrap();
    assert!(
        c.header
            .contains("struct ScoreEntry copy_entry(struct ScoreEntry)")
    );
}

#[test]
fn crepr_is_resolved_from_the_package_defining_the_implementation() {
    let project = Fixture::new();
    let lib = project.0.join("token.hue");
    fs::write(
        &lib,
        r#"
        use std::ffi::CRepr;
        pub struct Token { value: u32 }
        impl CRepr for Token {
            type Repr = u32;
            fn to_c(self) -> Repr { self.value }
            fn from_c(raw: Repr) -> Option<Self> {
                if raw == 0 { return None; }
                Option::Some(Token { value: raw })
            }
            fn inactive_c() -> Repr { 0 }
        }
    "#,
    )
    .unwrap();
    let main = project.0.join("main.hue");
    fs::write(
        &main,
        r#"
        use dep::widget::token::Token as Id;
        use std::ffi::CRepr;
        fn read(raw: CRepr<Option<Id>>::Repr) -> Option<Option<Id>> {
            CRepr::<Option<Id>>::from_c(raw)
        }
    "#,
    )
    .unwrap();
    let result = Session::default().check_with_externs(
        &main,
        Settings::default(),
        &[("widget".to_owned(), lib)].into(),
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

#[test]
fn crepr_rejects_missing_overlapping_and_unsafe_representations() {
    let project = Fixture::new();
    for (source, message) in [
        (
            "struct Hidden { x: i32 } fn f(x: CRepr<Option<Hidden>>::Repr) {}",
            "no implementation of CRepr for",
        ),
        (
            "fn f(x: CRepr<Option<@i32>>::Repr) {}",
            "no implementation of CRepr for @i32",
        ),
        (
            "impl CRepr for i32 { type Repr = u8; }",
            "overlapping implementations",
        ),
        (
            "struct Bad { x: i32 } impl CRepr for Bad { type Repr = CRepr<Bad>::Repr; }",
            "cyclic or excessive",
        ),
        (
            "struct Bad { x: i32 } impl CRepr for Bad { type Repr = i32; fn to_c(self) -> u8 { 0 } }",
            "signature does not match",
        ),
    ] {
        let result = project.check(&format!("use std::ffi::CRepr; {source}"));
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == "HUE-R009" && d.message.contains(message)),
            "{source}: {:#?}",
            result.diagnostics
        );
    }
    for source in [
        "ffi fn raw(x: Option<i32>);",
        "ffi fn raw(x: @i32);",
        "ffi export fn raw(x: &[i32]) {}",
    ] {
        let result = project.check(&format!("use std::ffi::CRepr; {source}"));
        assert!(!result.diagnostics.is_empty(), "{source}");
    }
}

#[cfg(windows)]
#[test]
#[ignore = "requires packaged Windows Hue with embedded C compiler"]
fn independent_c_caller_round_trips_crepr_through_both_backends() {
    check_native_example("ffi_crepr");
}

// The source-level return stays a Hue option. Only the entry owned by the
// native linker symbol has a projected, target-checked record result.
#[test]
fn generic_helper_feeds_two_monomorphic_native_exports() {
    let result = Fixture::new().check(
        r#"
        fn maybe<T: Copy>(present: u8, value: T) -> Option<T> {
            if present == 0 { None } else { Option::Some(value) }
        }

        ffi export fn maybe_i32(present: u8, value: i32) -> Option<i32> {
            maybe(present, value)
        }

        ffi export fn maybe_u32(present: u8, value: u32) -> Option<u32> {
            maybe(present, value)
        }

        fn main() -> i32 {
            let a: Option<i32> = maybe_i32(1, -123);
            let b: Option<u32> = maybe_u32(0, 42);
            if (a ?? 0) != -123 { return 1; }
            if b != None { return 2; }
            0
        }
    "#,
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert!(!result.assumes_foreign_contracts());
    for symbol in ["maybe_i32", "maybe_u32"] {
        let source = result
            .functions
            .iter()
            .find(|f| f.signature.name == symbol)
            .unwrap();
        assert!(source.signature.ffi.is_none());
        assert!(matches!(source.signature.ret, hue::ir::Type::Option(_)));
        let native = result
            .functions
            .iter()
            .find(|f| {
                f.signature
                    .ffi
                    .as_ref()
                    .is_some_and(|ffi| ffi.export && ffi.symbol == symbol)
            })
            .unwrap();
        assert!(
            matches!(&native.signature.ret,hue::ir::Type::Record(record) if record.c_layout.is_some())
        );
        assert_eq!(
            result.summaries[native.id].status,
            VerificationStatus::Verified
        );
    }
    let c = hue::native::emit_with_limit(&result, 1).unwrap();
    assert!(c.header.contains("uint8_t tag; int32_t item;"));
    assert!(c.header.contains("uint8_t tag; uint32_t item;"));
}

#[test]
fn projected_exports_keep_result_proofs_and_native_entry_restrictions() {
    let fixture = Fixture::new();
    let proved = fixture.check(
        r#"
        ffi export fn present(x:i32) -> Option<i32>
            ens: [result != None]
        { Option::Some(x) }
        fn main() -> i32 { present(0).inner() }
    "#,
    );
    assert!(proved.diagnostics.is_empty(), "{:#?}", proved.diagnostics);
    for (source, code) in [
        ("ffi export fn owner() -> @i32 { @9 }", "HUE-F002"),
        (
            "ffi export fn raw(x:Option<i32>) -> Option<i32>{x}",
            "HUE-F002",
        ),
        (
            "ffi export fn pre(x:i32)->Option<i32> req: [x>0] { Option::Some(x) }",
            "HUE-F020",
        ),
        (
            "struct Missing { n:u32 }
ffi export fn bad(x:u32)->Missing { Missing {n:x} }",
            "HUE-R009",
        ),
        (
            "ffi export fn poly<T: Copy>(x:T) -> Option<T> { Option::Some(x) }",
            "HUE-F019",
        ),
        (
            r#"
            use std::ffi::CRepr;
            static mut count: u32 = 0;
            struct Bad { n: u32 }
            impl CRepr for Bad {
                type Repr = u32;
                fn to_c(self) -> Repr { count }
                fn from_c(raw: Repr) -> Option<Self> { Option::Some(Bad{n:raw}) }
                fn inactive_c() -> Repr {0}
            }
            ffi export fn bad(x:u32) -> Bad { Bad { n:x } }
        "#,
            "HUE-F020",
        ),
    ] {
        let result = fixture.check(source);
        assert!(
            result.diagnostics.iter().any(|d| d.code == code),
            "{source}: {:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn associated_array_lengths_are_positive_and_bounded() {
    let fixture = Fixture::new();
    for count in [1, 3, 7, 32, 128, 256] {
        let result=fixture.check(&format!("use std::ffi::CRepr; fn get(raw: CRepr<[u8; {count}]>::Repr) -> Option<[u8; {count}]> {{ CRepr::<[u8; {count}]>::from_c(raw) }}"));
        assert!(
            result.diagnostics.is_empty(),
            "N={count}: {:#?}",
            result.diagnostics
        );
    }
    for count in [0, 257] {
        let result = fixture.check(&format!(
            "use std::ffi::CRepr; fn f(raw: CRepr<[u8; {count}]>::Repr) {{}}"
        ));
        assert!(
            result
                .diagnostics
                .iter()
                .any(|d| d.code == "HUE-R009" && d.message.contains("256")),
            "{:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn crepr_cli_points_at_the_failed_projection_in_text_and_json() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    let source = "use std::result::Result;\nstruct Missing { n: u32 }\nffi export fn broken() -> Option<Result<(i32, Missing), u32>> { None }\n";
    fs::write(&path, source).unwrap();
    let check = |extra: &[&str]| {
        let out = Command::new(env!("CARGO_BIN_EXE_hue"))
            .arg("check")
            .arg(&path)
            .args(extra)
            .output()
            .unwrap();
        assert!(!out.status.success());
        out
    };
    let output = check(&[]);
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let reason = "CRepr field path: broken.return.item.value.second";
    assert!(
        text.contains("error[HUE-R009]") && text.contains(reason),
        "{text}"
    );
    assert!(
        text.contains("Implement std::ffi::CRepr") && text.contains(":3:47"),
        "{text}"
    );

    let json: serde_json::Value = serde_json::from_slice(&check(&["--json"]).stdout).unwrap();
    let diag = &json["diagnostics"][0];
    assert_eq!(diag["code"], "HUE-R009");
    assert_eq!(diag["reason"][0], reason);
    assert_eq!(diag["location"]["column"], 27);
    assert_eq!(diag["location"]["end_column"], 62);
    let child = &diag["related"][0]["span"];
    let span = child["start"].as_u64().unwrap() as usize..child["end"].as_u64().unwrap() as usize;
    assert_eq!(&source[span], "Missing");
    assert!(diag["help"][0].as_str().unwrap().contains("inactive_c"));
}

#[test]
fn crepr_failures_follow_declared_fields_without_guessing_a_layout() {
    let fixture = Fixture::new();
    for (source,code,reason,help) in [
        ("use std::ffi::CRepr; struct Missing { n:u32 } struct Envelope { field: Missing }
          impl CRepr for Envelope { type Repr = CLayout { ticket: CRepr<Option<Missing>>::Repr }; }",
            "HUE-R009", "Repr.ticket.item", "Implement std::ffi::CRepr"),
        ("use std::ffi::CRepr; fn check(x:CRepr<Option<[@i32; 4]>>::Repr) {}",
            "HUE-R009", "Repr.item.items[]", "handle"),
        ("#[layout(C)] struct Record { n:u32, owner: @i32 } ffi export fn bad(x:Record) {}",
            "HUE-F002", "Record.owner (@i32)", "call-scoped view"),
        ("#[layout(C)] struct Inner { address: ^i32 } #[layout(C)] struct Outer { payload: [Inner; 2] }
          ffi export fn check(x:Outer) {}",
            "HUE-F002", "parameter x.payload[].address (^i32)", "raw address"),
        ("ffi export fn bad(x:Option<i32>)->Option<i32> {x}",
            "HUE-F002", "parameter x (Option<i32>)", "CRepr::<Option<i32>>::from_c(raw)"),
        ("ffi export fn bad()->@i32 { @1 }", "HUE-F002", "return (@i32)", "handle"),
        ("ffi fn read() -> Option<i32>;", "HUE-F002", "return (Option<i32>)", "from_c(raw)"),
        ("ffi fn send(x:Option<i32>);", "HUE-F002", "parameter x (Option<i32>)", "to_c(value)"),
    ] {
        let result = fixture.check(source);
        assert!(result.diagnostics.iter().any(|d| d.code == code
            && d.reason.iter().any(|s| s.contains(reason))
            && d.help.iter().any(|s| s.contains(help))), "{source}: {:#?}", result.diagnostics);
    }
    let result =
        fixture.check("struct Plain { unrelated: i32 } ffi export fn f()->Option<Plain> { None }");
    let diag = result
        .diagnostics
        .iter()
        .find(|d| d.code == "HUE-R009")
        .unwrap();
    assert_eq!(diag.reason, ["CRepr field path: f.return.item"]);
}
