use hue::{Check, Session, Settings};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const HOSTED_ALLOCATION: Settings = Settings {
    assume_allocation_success: true,
};

#[test]
fn rejects_tuple_structs_and_numeric_record_fields() {
    let fixture = Fixture::new();
    for (source, code) in [
        ("struct EntityId(u32);", "HUE-P001"),
        ("struct Vertex(i32, i32);", "HUE-P001"),
        (
            "struct Vertex { x: i32, y: i32 } fn y(v: Vertex) -> i32 { v.1 }",
            "HUE-T016",
        ),
    ] {
        let check = fixture.check(source, Settings::default());
        assert!(
            check.diagnostics.iter().any(|error| error.code == code),
            "{source}\n{:#?}",
            check.diagnostics
        );
    }
}

fn sample() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/engine_scene")
}

#[test]
fn engine_sample_verifies_fields_traits_macros_and_cleanup() {
    let mut session = Session::default();
    let check = session.check(&sample(), HOSTED_ALLOCATION);
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let main = check
        .functions
        .iter()
        .find(|function| function.signature.name == "main")
        .unwrap();
    // Standard library attributes are expanded separately from the example.
    let entry_macros: Vec<_> = check
        .project
        .expansions
        .iter()
        .filter(|item| item.invocation.file == main.signature.declaration.file)
        .map(|item| item.name.as_str())
        .collect();
    assert_eq!(entry_macros, ["position"]);
    assert!(check.summaries[main.id].assumes_allocation_success);
    let writer = check
        .functions
        .iter()
        .find(|function| function.signature.name == "set_y")
        .unwrap();
    assert!(check.summaries[writer.id].effects.may_write_pointee);
    let warm = session.check(&sample(), HOSTED_ALLOCATION);
    assert_eq!(warm.cache.misses, 0);
    assert_eq!(warm.summaries, check.summaries);
    let strict = session.check(&sample(), Settings::default());
    assert!(
        strict
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M010")
    );
}

#[test]
fn projections_preserve_aliases_and_reject_invalid_storage_paths() {
    let fixture = Fixture::new();
    let source = r#"
        struct Point { x: i32, y: i32 }
        struct Mesh { data: @[i32] }
        struct DoubleMesh { data: @[i32], other: @[i32] }
        struct Pointer { ptr: &i32 }

        fn alias() {
            let mut point = Point { y: 2, x: 1 };
            let first = &mut point.x;
            let second = &mut point.x;
            *first = 4;
            *second += 1;
            #[assert(point.x == 5 && point.y == 2)]
            let copy = point;
            *first = 9;
            #[assert(copy.x == 5 && point.x == 9)]
        }

        fn before_scope_end() -> i32 {
            let point = Point { x: 1, y: 2 };
            let alias = &point.x;
            *alias
        }

        fn uninitialized() {
            let mut point: Point;
            point.x = 1;
        }

        @fn moved_mesh() -> i32 {
            let mesh = Mesh { data: @[4, 8] };
            let view: &[i32] = &mesh.data;
            let moved = mesh;
            let value = view[1];
            ~moved;
            value
        }

        @fn after_destroy() -> i32 {
            let mesh = Mesh { data: @[4, 8] };
            let view: &[i32] = &mesh.data;
            let moved = mesh;
            ~moved;
            view[1]
        }

        @fn sole_owner_extract() {
            let mesh = Mesh { data: @[4, 8] };
            let data = mesh.data;
            ~data;
        }

        @fn partial_move() {
            let mesh = DoubleMesh { data: @[4, 8], other: @[9] };
            let data = mesh.data;
        }

        fn escape() -> Pointer {
            let local = 1;
            Pointer { ptr: &local }
        }

        fn update(point: &mut Point) { (*point).x = 8; }

        fn clobbered_field_fact() {
            let mut point = Point { x: 1, y: 2 };
            let read = &point.x;
            update(&mut point);
            #[assert(*read == 1)]
        }
    "#;
    let result = fixture.check(source, HOSTED_ALLOCATION);
    let report_for = |name: &str| {
        let function = result
            .functions
            .iter()
            .find(|f| f.signature.name == name)
            .unwrap();
        &result.reports[function.id]
    };
    for good in ["alias", "before_scope_end", "moved_mesh", "sole_owner_extract", "update"] {
        assert!(
            report_for(good).diagnostics.is_empty(),
            "{good}: {:#?}",
            report_for(good).diagnostics
        );
    }
    for (bad, code) in [
        ("uninitialized", "HUE-M002"),
        ("after_destroy", "HUE-M003"),
        ("partial_move", "HUE-M090"),
        ("escape", "HUE-M004"),
        ("clobbered_field_fact", "HUE-M009"),
    ] {
        assert_eq!(
            report_for(bad).diagnostics[0].code,
            code,
            "{bad}: {:#?}",
            result.diagnostics
        );
    }
    assert!(
        report_for("after_destroy").diagnostics[0]
            .related
            .iter()
            .any(|entry| entry.message.contains("destroyed"))
    );
    assert_eq!(
        report_for("clobbered_field_fact").diagnostics[0]
            .status
            .as_deref(),
        Some("UNPROVEN")
    );
}

#[test]
fn declarations_and_construction_reject_bad_fields_and_recursive_layouts() {
    let fixture = Fixture::new();
    let rejected = |source, expected| {
        let check = fixture.check(source, Settings::default());
        assert!(
            check
                .diagnostics
                .iter()
                .any(|entry| entry.code == "HUE-T016" && entry.message.contains(expected)),
            "{:#?}",
            check.diagnostics
        );
    };
    rejected("struct R { x: i32, x: i32 }", "duplicate");
    rejected("struct R { next: &R }", "recursive");
    rejected("struct R<T> { x: &T }", "generic");
    rejected(
        "struct R { x: i32 } fn f() { let r = R { y: 1 }; }",
        "missing initializer",
    );
    rejected(
        "struct R { x: i32 } fn f() { let r = R { x: 0, x: 1 }; }",
        "more than once",
    );
    fixture.write("m.hue", "pkg struct R { x: i32 }");
    rejected("fn f() { let r = m::R { x: 0 }; }", "private");
    rejected("fn f(r: m::R) -> i32 { r.x }", "private");
}

#[test]
fn record_impls_use_canonical_identity_and_verified_inherited_contracts() {
    let fixture = Fixture::new();
    fixture.write("points.hue", "pkg struct Point { pkg x: i32 }");
    let source = r#"
        use points::Point as Coord;
        trait Horizontal {
            #[ensures(result == (*self).x)]
            fn read(&self) -> i32;
        }
        impl Horizontal for points::Point {
            fn read(&self) -> i32 { (*self).x }
        }
        fn read() -> i32 {
            let p = Coord { x: 8 };
            let x = Horizontal::Coord::read(&p);
            #[assert(x == 8)]
            x
        }
    "#;
    let check = fixture.check(source, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let rejected = fixture.check(
        &source.replace("-> i32 { (*self).x }", "-> i32 { 0 }"),
        Settings::default(),
    );
    assert!(
        rejected
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M009")
    );
    let duplicate = fixture.check(
        &format!("{source} impl Horizontal for Coord {{ fn read(&self) -> i32 {{ 0 }} }}"),
        Settings::default(),
    );
    assert!(
        duplicate
            .diagnostics
            .iter()
            .any(|error| error.message.contains("overlapping implementation"))
    );
}

#[test]
fn same_named_traits_use_their_defining_modules_and_prove_their_own_contracts() {
    let fixture = Fixture::new();
    fixture.write(
        "combat.hue",
        "pkg trait Read { pkg fn read(&self) -> i32 ens: [result == 11]; }",
    );
    fixture.write(
        "inventory.hue",
        "pkg trait Read { pkg fn read(&self) -> i32 ens: [result == 12]; }",
    );
    let source = r#"
        struct Player { id: i32 }
        impl pkg::combat::Read for Player {
            fn read(&self) -> i32 { 11 }
        }
        impl pkg::inventory::Read for Player {
            fn read(&self) -> i32 { 12 }
        }
        fn inspect(player: &Player) {
            let health = pkg::combat::Read::Player::read(player);
            let count = pkg::inventory::Read::Player::read(player);
            #[assert(health == 11 && count == 12)]
        }
    "#;
    let settings = Settings::default();
    let check = fixture.check(source, settings);
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let inspect = check
        .functions
        .iter()
        .find(|function| function.signature.name == "inspect")
        .unwrap();
    let [first, second] = inspect.callees.as_slice() else {
        panic!("expected two distinct trait calls: {:?}", inspect.callees);
    };
    let names = [
        &check.functions[*first].signature.name,
        &check.functions[*second].signature.name,
    ];
    assert!(names.iter().any(|name| name.contains("combat::Read")));
    assert!(names.iter().any(|name| name.contains("inventory::Read")));

    let ambiguous = fixture.check(
        &format!("{source}\nuse combat::Read;\nuse inventory::Read;"),
        settings,
    );
    let error = &ambiguous.diagnostics[0];
    assert_eq!(error.code, "HUE-R003", "{:#?}", ambiguous.diagnostics);
    let original = &ambiguous.sources.files[error.span.file].text;
    assert!(original[error.span.start..error.span.end].contains("inventory::Read"));
    let first = error.related[0].span;
    assert!(original[first.start..first.end].contains("combat::Read"));
    assert!(
        error
            .help
            .iter()
            .any(|help| help.contains("`as`") && help.contains("qualified")),
        "{error:#?}"
    );
}

#[test]
fn explicit_trait_arguments_select_concrete_implementations_and_keep_their_checks() {
    let fixture = Fixture::new();
    fixture.write(
        "api.hue",
        "pkg trait Convert<To> { pkg @fn convert(&self) -> To; }",
    );
    let source = r#"
        struct Player { id: i32 }
        impl pkg::api::Convert<i32> for Player {
            fn convert(&self) -> i32 ens: [result == 42] { 42 }
        }
        impl pkg::api::Convert<bool> for Player {
            fn convert(&self) -> bool ens: [result == true] { true }
        }
        @fn inspect(player: &Player) {
            let score = pkg::api::Convert::<i32>::Player::convert@(player);
            let active = pkg::api::Convert::<bool>::Player::convert@(player);
            #[assert(score == 42 && active)]
        }
    "#;
    let settings = Settings::default();
    let check = fixture.check(source, settings);
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    let missing_marker = fixture.check(
        &source.replace("Player::convert@(player)", "Player::convert(player)"),
        settings,
    );
    assert!(
        missing_marker
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-T018" && !error.related.is_empty()),
        "{:#?}",
        missing_marker.diagnostics
    );

    let ambiguous = fixture.check(&source.replace("::<i32>", ""), settings);
    assert!(
        ambiguous.diagnostics.iter().any(|error| {
            error.code == "HUE-T002"
                && error.message.contains("more than one")
                && error.message.contains("::<")
        }),
        "{:#?}",
        ambiguous.diagnostics
    );
}

#[test]
fn aliases_do_not_create_a_second_implementation_of_the_same_trait_instance() {
    let fixture = Fixture::new();
    fixture.write(
        "api.hue",
        "pkg trait Convert<To> { pkg fn convert(&self) -> To; }",
    );
    fixture.write("result.hue", "pkg struct Score { pkg points: i32 }");
    let source = r#"
        use api::Convert as Adapt;
        use result::Score as Points;
        struct Player { id: i32 }
        impl api::Convert<result::Score> for Player {
            fn convert(&self) -> result::Score { result::Score { points: 1 } }
        }
        impl Adapt<Points> for Player {
            fn convert(&self) -> Points { Points { points: 2 } }
        }
    "#;
    let check = fixture.check(source, Settings::default());
    assert!(
        check.diagnostics.iter().any(|error| {
            error.code == "HUE-R009"
                && error.message.contains("overlapping implementation")
                && !error.related.is_empty()
        }),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
fn changing_a_trait_argument_import_rechecks_the_selected_proof() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    fixture.write(
        "modes.hue",
        "pkg struct Warm { value: i32 } pkg struct Cold { value: i32 }",
    );
    let source = r#"
        use modes::Warm as Selected;
        struct Player { id: i32 }
        trait Score<Mode> { fn score(&self) -> i32; }
        impl Score<modes::Warm> for Player {
            fn score(&self) -> i32 ens: [result == 1] { 1 }
        }
        impl Score<modes::Cold> for Player {
            fn score(&self) -> i32 ens: [result == 2] { 2 }
        }
        fn inspect(player: &Player) {
            let points = Score::<Selected>::Player::score(player);
            #[assert(points == 1)]
        }
    "#;
    fs::write(&path, source).unwrap();
    let settings = Settings::default();
    let mut session = Session::default();
    let baseline = session.check(&path, settings);
    assert!(
        baseline.diagnostics.is_empty(),
        "{:#?}",
        baseline.diagnostics
    );
    assert_eq!(session.check(&path, settings).cache.misses, 0);

    fs::write(
        &path,
        source.replace("use modes::Warm as Selected", "use modes::Cold as Selected"),
    )
    .unwrap();
    let changed = session.check(&path, settings);
    let fresh = Session::default().check(&path, settings);
    assert_eq!(changed.diagnostics, fresh.diagnostics);
    assert!(
        changed
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M009"),
        "{:#?}",
        changed.diagnostics
    );
}

#[test]
fn record_layout_and_constructor_macro_edits_match_clean_checks() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    let source = r#"
        struct Frame { index: usize }
        macro frame { () => { Frame { index: 1 } } }
        fn read() -> i32 {
            let frame = #frame[];
            let data = [0, 8];
            data[frame.index]
        }
        fn unrelated() -> i32 { 7 }
    "#;
    fs::write(&path, source).unwrap();
    let mut session = Session::default();
    let settings = Settings::default();
    assert!(session.check(&path, settings).diagnostics.is_empty());
    assert_eq!(session.check(&path, settings).cache.misses, 0);

    fs::write(&path, source.replace("index: 1", "index: 2")).unwrap();
    let expansion_edit = session.check(&path, settings);
    assert_eq!(expansion_edit.cache.misses, 1);
    assert_eq!(expansion_edit.diagnostics[0].code, "HUE-M001");
    assert_eq!(
        expansion_edit.diagnostics,
        Session::default().check(&path, settings).diagnostics
    );

    fs::write(&path, source.replace("index: usize", "other: usize")).unwrap();
    let layout_edit = session.check(&path, settings);
    assert!(
        layout_edit
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-T016")
    );
    assert_eq!(layout_edit.type_cache.hits, 1);
    assert_eq!(
        layout_edit.diagnostics,
        Session::default().check(&path, settings).diagnostics
    );
}

#[test]
fn symbols_json_exposes_field_and_inferred_local_locations() {
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("symbols")
        .arg(sample())
        .args(["--json", "--assume-allocation-success"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let value: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    let symbols = value["symbols"].as_array().unwrap();
    let transform = symbols
        .iter()
        .find(|symbol| symbol["name"] == "pkg::scene::Transform")
        .unwrap();
    assert_eq!(transform["fields"][0]["name"], "position");
    assert_eq!(transform["fields"][0]["type_syntax"], "Vec2i");
    assert!(
        transform["fields"][0]["location"]["path"]
            .as_str()
            .unwrap()
            .ends_with("scene.hue")
    );
    let main = symbols
        .iter()
        .find(|symbol| symbol["name"] == "pkg::main::main")
        .unwrap();
    assert!(
        main["locals"]
            .as_array()
            .unwrap()
            .iter()
            .any(|local| local["name"] == "spawn" && local["type"] == "std::math::Vec2i")
    );
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("hue-record-{}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, source: &str) {
        fs::write(self.0.join(name), source).unwrap();
    }

    fn check(&self, source: &str, settings: Settings) -> Check {
        let path = self.0.join("main.hue");
        fs::write(&path, source).unwrap();
        Session::default().check(&path, settings)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn exhaustive_matches_check_payloads_and_destroy_the_selected_owner() {
    let fixture = Fixture::new();
    let source = r#"
        fn choose(maybe: Option<i32>) -> i32 {
            match maybe { Some(value) => value, None => 0 }
        }
        fn choose_bool(active: bool) -> i32 {
            match active { false => 1, _ => 2 }
        }
        fn staged() -> i32 {
            #match true { true => 4, false => 9 }
        }
        @fn use_owner() -> i32 {
            let owner: Option<@i32> = @11;
            match owner { Some(value) => *value, None => 0 }
        }
        @fn use_expired() -> i32 {
            let owner = @9;
            let old = &*owner;
            let optional: Option<@i32> = owner;
            match optional { Some(_) => (), None => () };
            *old
        }
    "#;
    let check = fixture.check(source, HOSTED_ALLOCATION);
    assert_eq!(check.diagnostics.len(), 1, "{:#?}", check.diagnostics);
    assert_eq!(check.diagnostics[0].code, "HUE-M003");
    assert!(
        check.diagnostics[0]
            .related
            .iter()
            .any(|entry| entry.message.contains("destroyed"))
    );
    let staged = check
        .functions
        .iter()
        .find(|f| f.signature.name == "staged")
        .unwrap();
    assert_eq!(
        check.inferred_contracts[staged.id].as_deref(),
        Some("result == 4")
    );
}

#[test]
fn matches_reject_missing_patterns_and_redundant_arms() {
    let fixture = Fixture::new();
    for (source, message) in [
        (
            "fn f(x: Option<i32>) -> i32 { match x { Some(k) => k } }",
            "add an arm for None",
        ),
        (
            "fn f(x: bool) -> i32 { match x { _ => 1, true => 2 } }",
            "already covered",
        ),
        (
            "fn f(x: bool) -> i32 { match x { None => 1, _ => 2 } }",
            "does not match",
        ),
    ] {
        let check = fixture.check(source, Settings::default());
        assert_eq!(
            check.diagnostics[0].code, "HUE-T017",
            "{:#?}",
            check.diagnostics
        );
        assert!(
            check.diagnostics[0].message.contains(message),
            "{:#?}",
            check.diagnostics
        );
    }
}

const ASSOCIATED_FUNCTIONS: &str = include_str!("../examples/associated_functions/main.hue");

#[test]
fn concrete_record_associated_functions_are_direct_checked_calls() {
    let p = Fixture::new();
    p.write("main.hue", ASSOCIATED_FUNCTIONS);
    let result = p.check(ASSOCIATED_FUNCTIONS, Settings::default());
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

#[test]
fn associated_functions_preserve_visibility_and_cannot_be_dot_called() {
    let p = Fixture::new();
    p.write("model.hue", r#"
        pub struct Counter { pub points:i32 }
        impl Counter {
            pub fn new(points:i32)->Self { Counter { points:points } }
            fn hidden()->Self { Counter { points:0 } }
        }
    "#);
    for (source, expected) in [
        ("fn main()->i32 { let c = model::Counter::new(9); c.points }", None),
        ("use model::Counter; fn main()->i32 { let c = Counter::new(9); c.points }", None),
        ("use model::Counter as Count; fn main()->i32 { let c = Count::new(9); c.points }", None),
        ("fn main()->i32 { let c = model::Counter::hidden(); c.points }", Some("private")),
        ("fn main()->i32 { let c = model::Counter::new(1); let d = c.new(2); d.points }", Some("new")),
    ] {
        let checked = p.check(source, Settings::default());
        if let Some(expected) = expected {
            assert!(!checked.diagnostics.is_empty(), "{source}");
            assert!(checked.diagnostics.iter().any(|d| d.message.contains(expected)), "{:#?}", checked.diagnostics);
        } else {
            assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        }
    }
}

#[test]
fn associated_function_conflicts_rejected_and_generic_forms_supported() {
    let p = Fixture::new();
    let checked=p.check("struct S {x:i32} impl S {fn new()->Self {S{x:1}} fn new(self)->Self {self}} fn main(){}",Settings::default());
    assert!(checked.diagnostics.iter().any(|d|d.message.contains("overlapping")),"{:#?}",checked.diagnostics);
    let checked=p.check("struct S<T> {x:T} impl<T> S<T> {fn new(x:T)->Self {S{x:x}}} fn main()->i32{let value=S::<i32>::new(9);value.x}",Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
}

#[test]
#[ignore = "requires packaged candidate Hue or Unix host C toolchain"]
fn associated_functions_run_in_both_native_backends() {
    let fixture = Fixture::new();
    fixture.write("main.hue", ASSOCIATED_FUNCTIONS);
    let cli = std::env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let verified = Command::new(&cli).current_dir(&fixture.0)
        .args(["verify", "main.hue", "--deny-trust", "--deny-unchecked"])
        .output().unwrap();
    assert!(verified.status.success(), "{verified:?}");
    for backend in ["c", "cranelift"] {
        for profile in [None, Some("--release")] {
            let mut cmd = Command::new(&cli);
            cmd.current_dir(&fixture.0)
                .args(["build", "main.hue", "--backend", backend, "--out", "app.exe", "--deny-trusted-c"]);
            if let Some(profile) = profile { cmd.arg(profile); }
            let output = cmd.output().unwrap();
            assert!(output.status.success(), "{output:?}");
            assert!(Command::new(fixture.0.join("app.exe")).status().unwrap().success());
        }
    }
}
