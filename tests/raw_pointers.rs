use hue::{Session, Settings, VerificationStatus};
use serde_json::Value;
use std::{
    fmt::Write,
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static ID: AtomicUsize = AtomicUsize::new(0);
        Self(std::env::temp_dir().join(format!(
            "hue-raw-{}-{}.hue",
            std::process::id(),
            ID.fetch_add(1, Ordering::Relaxed)
        )))
    }

    fn write(&self, program: &str) {
        fs::write(&self.0, program).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[test]
fn values_aliases_and_owned_scalar_results_are_verified() {
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples");
    let settings = Settings::default();
    let mut session = Session::default();
    let inline = session.check(&examples.join("valid/values_references.hue"), settings);
    assert!(inline.diagnostics.is_empty(), "{:#?}", inline.diagnostics);
    assert_eq!(
        inline.inferred_requirements[0].as_deref(),
        Some("*position + amount fits i32")
    );
    assert!(inline.summaries.iter().all(|summary| {
        summary.status == VerificationStatus::Verified && !summary.effects.may_allocate
    }));
    let heap = examples.join("assumed-allocation/heap_values.hue");
    let owned = session.check(
        &heap,
        Settings {
            assume_allocation_success: true,
        },
    );
    assert!(owned.diagnostics.is_empty(), "{:#?}", owned.diagnostics);
    assert!(
        owned
            .summaries
            .iter()
            .all(|summary| summary.assumes_allocation_success)
    );
    let strict = session.check(&heap, settings);
    assert!(
        strict
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M010")
    );
}

#[test]
fn raw_addresses_are_copyable_and_keep_provenance_until_storage_changes() {
    let file = Fixture::new();
    file.write(
        r"
        fn local() {
            let mut value: i32;
            let address: ^mut i32 = ^mut value;
            value = 7;
            let copied = address;
            let a = &mut *address;
            *copied = 21;
            #[assert(*a == 21)]
            let ref_view = &*copied;
            let raw_view: ^i32 = ^*ref_view;
            #[assert(*raw_view == 21)]
        }

        @fn heap() {
            let mut owner = @1;
            let p = ^mut *owner;
            let moved = owner;
            *p = 42;
            #[assert(*moved == 42)]
            ~moved;
        }
    ",
    );
    let result = Session::default().check(
        &file.0,
        Settings {
            assume_allocation_success: true,
        },
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert!(!result.summaries[0].effects.may_allocate);
}

#[test]
fn unknown_raw_addresses_are_not_dereferenceable() {
    let file = Fixture::new();
    file.write(
        r#"
        ffi { #[trust(scalar_noalloc)] fn address() -> ^i32; }
        fn bad() -> i32 {
            let raw = address();
            if !raw.is_null() {
                return *raw;
            }
            0
        }
    "#,
    );
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["verify", "--json"])
        .arg(&file.0)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(1));
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    let error = &result["diagnostics"][0];
    assert_eq!(error["code"], "HUE-M021");
    assert_eq!(error["status"], "UNPROVEN");
    assert!(
        error["required"][0]
            .as_str()
            .unwrap()
            .contains("initialized, aligned")
    );
    assert!(
        error["reason"][0]
            .as_str()
            .unwrap()
            .contains("non-null address alone")
    );
    assert_eq!(
        error["related"][0]["location"]["source_line"]
            .as_str()
            .unwrap()
            .trim(),
        "let raw = address();"
    );
}

#[test]
fn reference_first_examples_and_local_raw_links_verify() {
    let mut session = Session::default();
    let examples = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/valid");
    for name in ["reference_first.hue", "reference_arena.hue"] {
        let checked = session.check(&examples.join(name), Settings::default());
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    }
    let file = Fixture::new();
    file.write(
        r"
        struct Link { target: ^i32 }
        fn through_link() {
            let mut value: i32;
            let raw = ^mut value;
            #[assert(Writable(raw, 1) && Uninitialized(raw, 1) && !Readable(raw, 1))];
            init(raw, 41);
            let link = Link { target: ^value };
            let observed = link.target.as_ref();
            let writer = raw.as_mut();
            #[assert(*observed == 41)];
            *writer = 42;
            #[assert(*observed == 42)];
            #[assert(Initialized(raw, 1) && !Uninitialized(raw, 1))];
        }
    ",
    );
    let checked = session.check(&file.0, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn raw_conversion_and_initialization_need_independent_evidence() {
    let file = Fixture::new();
    let mut session = Session::default();
    let settings = Settings {
        assume_allocation_success: true,
    };
    for (source, code, status, history) in [
        (
            "fn bad(p: ^i32) { if !p.is_null() { p.as_ref(); } }",
            "HUE-M021",
            Some("UNPROVEN"),
            None,
        ),
        (
            "fn bad() { let mut value: i32; (^mut value).as_ref(); }",
            "HUE-M002",
            Some("VIOLATION"),
            Some("without an initializer"),
        ),
        (
            "fn bad() { let value = 1; (^value).as_mut(); }",
            "HUE-T005",
            None,
            None,
        ),
        (
            "fn bad() { let mut value = 1; init(^mut value, 2); }",
            "HUE-M022",
            Some("VIOLATION"),
            Some("initialized here"),
        ),
        (
            "fn bad() -> &i32 { let v = 1; (^v).as_ref() }",
            "HUE-M004",
            Some("VIOLATION"),
            None,
        ),
        (
            "fn bad() { let r = { let v = 1; (^v).as_ref() }; *r; }",
            "HUE-M003",
            Some("VIOLATION"),
            Some("lexical scope"),
        ),
        (
            "@fn bad() { let mut v = @[1, 2]; let r = (^mut v[0]).as_mut(); v.push@(3); *r; }",
            "HUE-M003",
            Some("VIOLATION"),
            Some("relocated"),
        ),
        (
            "@fn bad() { let v = @1; let raw = ^*v; ~v; raw.as_ref(); }",
            "HUE-M003",
            Some("VIOLATION"),
            Some("destroyed"),
        ),
        (
            "fn bad(p: ^mut i32) { init(p, 2); }",
            "HUE-M021",
            Some("UNPROVEN"),
            None,
        ),
        (
            "fn bad() { let mut v = 1; let raw = ^mut v; std::thread::spawn(raw.as_mut(), raw.as_mut()); }",
            "HUE-T002",
            None,
            None,
        ),
    ] {
        file.write(source);
        let checked = session.check(&file.0, settings);
        let error = &checked.diagnostics[0];
        assert_eq!(error.code, code, "{source}: {:#?}", checked.diagnostics);
        assert_eq!(error.status.as_deref(), status, "{source}: {error:#?}");
        if let Some(event) = history {
            assert!(
                error
                    .related
                    .iter()
                    .any(|related| related.message.contains(event)),
                "{source}: {error:#?}"
            );
        }
    }
}

#[test]
fn raw_contracts_cannot_manufacture_provenance_or_initialization() {
    let file = Fixture::new();
    let mut session = Session::default();
    let settings = Settings::default();
    let read = "fn read(p: ^i32) -> i32 req: [Readable(p, 1)] { *p.as_ref() }";
    let fill = "fn fill(p: ^mut i32) req: [Writable(p, 1), Uninitialized(p, 1)] ens: [Initialized(p, 1)] { init(p, 3); }";
    let good = format!(
        "{fill} fn verified() -> i32 {{ let mut cell: i32; let p = ^mut cell; fill(p); *p.as_ref() }}"
    );
    file.write(&good);
    let check = session.check(&file.0, settings);
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    let composed = good.replace("Writable(p, 1), Uninitialized(p, 1)", "CanInitialize(p)");
    file.write(&format!("use std::memory::CanInitialize;\n{composed}"));
    let check = session.check(&file.0, settings);
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    for (source, status, fact) in [
        (
            format!("{read} fn call(p: ^i32) {{ read(p); }}"),
            "UNPROVEN",
            "Readable",
        ),
        (
            format!("{fill} fn call() {{ let mut n = 4; fill(^mut n); }}"),
            "VIOLATION",
            "Uninitialized",
        ),
        (good.replace("init(p, 3);", ""), "VIOLATION", "Initialized"),
    ] {
        file.write(&source);
        let checked = session.check(&file.0, settings);
        let cold = Session::one_shot().check(&file.0, settings);
        assert_eq!(checked.diagnostics, cold.diagnostics);
        assert!(
            checked.diagnostics.iter().any(|error| {
                error.code == "HUE-M009"
                    && error.status.as_deref() == Some(status)
                    && error.required.iter().any(|text| text.contains(fact))
            }),
            "{source}: {:#?}",
            checked.diagnostics
        );
    }
}

#[test]
fn invalid_raw_operations_keep_precise_failure_categories() {
    let file = Fixture::new();
    let mut session = Session::default();
    for (source, code, status, detail) in [
        (
            "fn bad() { let mut n: i32; let p = ^n; *p; }",
            "HUE-M002",
            Some("VIOLATION"),
            "Binding declared without an initializer",
        ),
        (
            "fn bad() { let mut n = 10; let mut p = ^n; *p = 2; }",
            "HUE-T005",
            None,
            "place is read-only",
        ),
        (
            "fn bad() -> i32 { let mut p: ^i32; if true { let n = 1; p = ^n; } return *p; }",
            "HUE-M003",
            Some("VIOLATION"),
            "Binding left its lexical scope here",
        ),
        (
            "@fn bad() { let n = @1; let p = ^*n; ~n; *p; }",
            "HUE-M003",
            Some("VIOLATION"),
            "Allocation destroyed here",
        ),
        (
            "@fn bad() { let mut n = @[1, 2]; let p = ^mut n[0]; n.push@(3); *p; }",
            "HUE-M003",
            Some("VIOLATION"),
            "relocat",
        ),
        (
            "fn bad(p: ^i32) { let view = &*p; }",
            "HUE-M021",
            Some("UNPROVEN"),
            "tracked storage identity",
        ),
        (
            "fn bad() { let n = 1; let p = ^n; let r = &mut *p; }",
            "HUE-T005",
            None,
            "place is read-only",
        ),
        (
            "fn bad() -> i32 { let items = [1, 2]; let p = ^items; return (*p)[2]; }",
            "HUE-M001",
            Some("VIOLATION"),
            "fixed array's bounds",
        ),
        (
            "fn address() -> ^i32 { let value = 12; ^value } fn bad() -> i32 { *address() }",
            "HUE-M021",
            Some("UNPROVEN"),
            "tracked storage identity",
        ),
        (
            "fn add(target: &mut i32, v: i32) { *target += v; } fn bad() { let mut n = 2147483647; add(&mut n, 1); }",
            "HUE-M009",
            Some("VIOLATION"),
            "*target + v fits i32",
        ),
        (
            "fn add(target: &mut i32, v: i32) { *target += v; } fn bad(v: i32) { let mut n = 2; add(&mut n, v); }",
            "HUE-M009",
            Some("UNPROVEN"),
            "*target + v fits i32",
        ),
    ] {
        file.write(source);
        let result = session.check(
            &file.0,
            Settings {
                assume_allocation_success: true,
            },
        );
        assert_eq!(
            result.diagnostics.len(),
            1,
            "{source}: {:#?}",
            result.diagnostics
        );
        let error = &result.diagnostics[0];
        assert_eq!(error.code, code, "{source}: {error:#?}");
        assert_eq!(error.status.as_deref(), status, "{source}: {error:#?}");
        assert!(
            format!("{error:?}").contains(detail),
            "{source}: {error:#?}"
        );
    }
}

#[test]
fn checked_updates_agree_with_concrete_signed_arithmetic() {
    let file = Fixture::new();
    let mut source = String::from(
        "fn add(target: &mut i8, v: i8) { *target += v; }\nfn sub(target: &mut i8, v: i8) { *target -= v; }\n",
    );
    let mut overflow_lines = Vec::new();
    let values = [i8::MIN, -1, 0, 1, i8::MAX];
    let mut line = 3;
    for (i, left) in values.into_iter().enumerate() {
        for (j, right) in values.into_iter().enumerate() {
            for (name, exact) in [
                ("add", left.checked_add(right)),
                ("sub", left.checked_sub(right)),
            ] {
                write!(
                    source,
                    "fn {name}_{i}_{j}() {{ let mut n: i8 = {left}; {name}(&mut n, {right});"
                )
                .unwrap();
                if let Some(value) = exact {
                    write!(source, " #[assert(n == {value})]").unwrap();
                } else {
                    overflow_lines.push(line);
                }
                writeln!(source, " }}").unwrap();
                line += 1;
            }
        }
    }
    file.write(&source);
    let result = Session::default().check(&file.0, Settings::default());
    let actual: Vec<_> = result
        .diagnostics
        .iter()
        .map(|error| {
            assert_eq!(error.code, "HUE-M009", "{error:#?}");
            assert_eq!(error.status.as_deref(), Some("VIOLATION"));
            result.sources.location(error.span)["line"]
                .as_u64()
                .unwrap()
        })
        .collect();
    assert_eq!(actual, overflow_lines);
}

#[test]
fn edits_recheck_writable_effects_and_owned_return_facts() {
    let file = Fixture::new();
    let settings = Settings {
        assume_allocation_success: true,
    };
    let mut session = Session::default();
    let source = r"
        fn add(target: &mut i32, v: i32) { *target += v; }
        @fn make() -> @i32 { @42 }
        fn update() { let mut value = 7; add(&mut value, 1); #[assert(value == 8)] }
        @fn payload() { let n = make@(); #[assert(*n == 42)] }
        fn unaffected() {}
    ";
    file.write(source);
    let way_in = session.check(&file.0, settings);
    assert!(way_in.diagnostics.is_empty(), "{:#?}", way_in.diagnostics);
    assert_eq!(session.check(&file.0, settings).cache.misses, 0);
    for (edited, site) in [
        (source.replace("+= v", "-= v"), "value == 8"),
        (source.replace("@42", "@43"), "*n == 42"),
    ] {
        file.write(&edited);
        let local = session.check(&file.0, settings);
        let clean = Session::default().check(&file.0, settings);
        assert_eq!(local.diagnostics, clean.diagnostics);
        assert_eq!(local.summaries, clean.summaries);
        assert_eq!(local.diagnostics.len(), 1);
        let error = &local.diagnostics[0];
        assert_eq!(error.code, "HUE-M009");
        assert_eq!(error.status.as_deref(), Some("VIOLATION"));
        assert_eq!(&edited[error.span.start..error.span.end], site);
        assert!(local.cache.hits > 0);
    }
}

#[test]
fn ordinary_copy_record_raw_reads_keep_explicit_provenance_without_private_export() {
    let file = Fixture::new();
    let mut session = Session::default();
    let source = r#"
        struct Pair { first:i32, second:i32 }
        fn direct(p:^Pair)->i32 req:[Readable(p,1)] { (*p).first }
        fn via_view(p:^Pair)->i32 req:[Initialized(p,1)] { (*p.as_ref()).first }
        fn main()->i32 {
            let mut pair=Pair{first:21,second:2};
            let read=^pair;
            let write=^mut pair;
            let before=direct(read);
            (*write.as_mut()).first=42;
            let after=via_view(read);
            if before==21 && after==42 {0}else{1}
        }
    "#;
    file.write(source);
    let checked=session.check(&file.0,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(checked.summaries.iter().all(|s|s.independently_verified()));
    assert!(hue::native::emit(&checked).is_ok());
    for bad in [
        source.replace("req:[Readable(p,1)]",""),
        source.replace("req:[Initialized(p,1)]",""),
        source.replace("fn main()->i32 {","fn opaque(p:^Pair)->i32 { direct(p) } fn main()->i32 {"),
    ] {
        file.write(&bad);
        let checked=session.check(&file.0,Settings::default());
        let cold=Session::one_shot().check(&file.0,Settings::default());
        assert_eq!(checked.diagnostics,cold.diagnostics);
        assert!(checked.diagnostics.iter().any(|e|matches!(e.code.as_str(),"HUE-M021"|"HUE-M009")),"{bad}: {:#?}",checked.diagnostics);
        assert!(hue::native::emit(&checked).is_err());
    }
}

#[test]
fn ordinary_raw_record_reads_do_not_admit_private_owner_or_untrusted_foreign_shapes() {
    let file=Fixture::new();
    let mut session=Session::default();
    let owner=r#"
        use std::string::String;
        struct State{note:@String,count:i32}
        trusted ffi export fn read(p:^State)->i32 req:[Readable(p,1),Initialized(p,1)] {
            (*p.as_ref()).count
        }
        fn main()->i32 {0}
    "#;
    // The established executable-only private read bridge remains legal.
    file.write(owner);
    let positive=session.check(&file.0,Settings::default());
    assert!(positive.diagnostics.is_empty(),"{:#?}",positive.diagnostics);
    assert!(hue::native::emit(&positive).is_ok());
    for bad in [
        owner.replace("trusted ffi export ",""),
        owner.replace("trusted ffi export ","ffi export "),
        owner.replace("req:[Readable(p,1),Initialized(p,1)]",""),
        r#"struct State{count:i32}
        ffi export fn read(p:^State)->i32 req:[Readable(p,1)] {(*p.as_ref()).count}
        fn main()->i32{0}"#.into(),
        r#"struct State{p:^i32,count:i32}
        fn read(p:^State)->i32 req:[Readable(p,1)] {(*p.as_ref()).count}
        fn main()->i32{0}"#.into(),
    ] {
        file.write(&bad);
        let checked=session.check(&file.0,Settings::default());
        assert!(!checked.diagnostics.is_empty(),"{bad} unexpectedly accepted");
        assert!(hue::native::emit(&checked).is_err());
    }
}
