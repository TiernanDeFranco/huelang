use hue::{Check, Session, Settings};
use std::{
    fs,
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

static NEXT_DIR: AtomicUsize = AtomicUsize::new(0);

fn check(source: &str) -> Check {
    let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "hue-growth-{}-{stamp}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let entry = dir.join("main.hue");
    fs::write(&entry, source).unwrap();
    let result = Session::default().check(&entry, Settings::default());
    fs::remove_dir_all(dir).unwrap();
    result
}

#[test]
fn empty_growable_array_needs_no_allocator_or_release_permission() {
    let result = check(
        r#"
fn empty() -> usize {
    let values: @[u32] = @[];
    let length = values.len();
    ~values;
    #[assert(length == 0)];
    length
}
"#,
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let effects = result.summaries[0].effects;
    assert!(!effects.may_allocate && !effects.may_deallocate && !effects.may_resize);
}

const FULL_ARRAY_SETUP: &str = r#"
    let mut values: @[i32] = @[];
    if !values.try_push@(4) { return 0; }
    if !values.try_push@(5) { return 0; }
    if !values.try_push@(6) { return 0; }
    if !values.try_push@(7) { return 0; }
    let view = values[0..4];
"#;

#[test]
fn outcomes_track_lengths_and_keep_prior_views_on_refusal() {
    let result = check(&format!(
        r#"
@fn grow() -> i32 {{
    {FULL_ARRAY_SETUP}
    let appended = values.try_push@(8);
    if !appended {{
        #[assert(values.len() == 4)];
        #[assert(view[3] == 7)];
        return view[0];
    }}
    #[assert(values.len() == 5)];
    values[4]
}}
"#,
    ));
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

#[test]
fn cached_growth_rechecks_a_view_moved_to_the_success_edge() {
    let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "hue-growth-cache-{}-{stamp}-{}",
        std::process::id(),
        NEXT_DIR.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let entry = dir.join("main.hue");
    let cache = || {
        let mut session = Session::default();
        session.set_proof_cache_path(dir.join("proofs.json"));
        session.explain_cache(true);
        session
    };
    let source = format!(
        "@fn grow() -> i32 {{
            {FULL_ARRAY_SETUP}
            if !values.try_push@(8) {{ return view[0]; }}
            0
        }}"
    );
    fs::write(&entry, &source).unwrap();
    let settings = Settings::default();
    let mut session = cache();
    assert!(session.check(&entry, settings).diagnostics.is_empty());
    let warm = cache().check(&entry, settings);
    assert!(warm.diagnostics.is_empty());
    assert!(warm.cache_decisions.contains(&"persistent_hit"));

    fs::write(
        &entry,
        source.replace("if !values.try_push@(8)", "if values.try_push@(8)"),
    )
    .unwrap();
    let memory = session.check(&entry, settings);
    let disk = cache().check(&entry, settings);
    let clean = Session::default().check(&entry, settings);
    fs::remove_dir_all(dir).unwrap();
    assert!(clean
        .diagnostics
        .iter()
        .any(|error| error.code == "HUE-M003"));
    assert_eq!(memory.diagnostics, clean.diagnostics);
    assert_eq!(disk.diagnostics, clean.diagnostics);
}

#[test]
fn successful_append_invalidates_old_backing_views_even_with_spare_capacity() {
    for setup in [
        FULL_ARRAY_SETUP,
        r#"
    let mut values: @[i32] = @[];
    if !values.try_push@(4) { return 0; }
    let view = values[0..1];
"#,
    ] {
        let result = check(&format!(
            r#"
@fn grow() -> i32 {{
    {setup}
    if values.try_push@(8) {{ return view[0]; }}
    0
}}
"#,
        ));
        let error = result
            .diagnostics
            .iter()
            .find(|error| error.code == "HUE-M003")
            .unwrap_or_else(|| panic!("{:#?}", result.diagnostics));
        assert!(
            error
                .related
                .iter()
                .any(|note| note.message.contains("Successful growth")),
            "{error:#?}"
        );
    }
}

#[test]
fn refusal_is_exact_with_no_capacity_and_spare_capacity_needs_no_request() {
    let result = check(
        r#"
use std::alloc::Refuse;
@fn grow() -> i32 {
    let mut values: @[i32] = @[];
    {
        #[allocator(Refuse)]
        if values.try_push@(3) { return values[99]; }
        #[assert(values.len() == 0)];
    }
    if !values.try_push@(4) { return 0; }
    {
        #[allocator(Refuse)]
        if !values.try_push@(5) { return values[99]; }
        #[assert(values.len() == 2)];
    }
    values[1]
}
"#,
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

const SHAPES: &str = r#"
trait Shape { fn measure(self: &Self) -> i32; }
struct Circle { radius: i32 }
impl Shape for Circle { fn measure(self: &Circle) -> i32 { (*self).radius } }
"#;

#[test]
fn copied_descriptors_and_owned_payload_borrows_survive_slot_relocation() {
    for (item, init, access) in [
        (
            "&Shape",
            "let circle = Circle { radius: 4 }; let offered = &circle;",
            "values[0]",
        ),
        (
            "@Shape",
            r#"
    let pending = try_alloc@(Circle { radius: 4 });
    if pending == None { return 0; }
    let offered: @Shape = pending.inner();
"#,
            "&*values[0]",
        ),
    ] {
        let append = format!("{init}\nif !values.try_push@(offered) {{ return 1; }}");
        let fill_and_grow = format!("{append}\n").repeat(4);
        let result = check(&format!(
            r#"
{SHAPES}
@fn grow() -> i32 {{
    let mut values: @[{item}] = @[];
    {init}
    if !values.try_push@(offered) {{ return 0; }}
    let reference = {access};
    {fill_and_grow}
    reference.measure()
}}
"#
        ));
        assert!(
            result.diagnostics.is_empty(),
            "{item}\n{:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn refused_insertion_drops_the_offered_unique_owner() {
    let result = check(&format!(
        r#"
{SHAPES}
use std::alloc::Refuse;
@fn grow() -> i32 {{
    let mut values: @[@Shape] = @[];
    let pending = try_alloc@(Circle {{ radius: 4 }});
    if pending == None {{ return 0; }}
    let offered: @Shape = pending.inner();
    let reference = &*offered;
    {{
        #[allocator(Refuse)]
        if values.try_push@(offered) {{ return 1; }}
        return reference.measure();
    }}
}}
"#
    ));
    assert!(
        result
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M003"),
        "{:#?}",
        result.diagnostics
    );
}

#[test]
fn inline_existentials_prove_variable_index_bounds_before_dispatch() {
    let result = check(&format!(
        r#"
{SHAPES}
struct Rectangle {{ width: i32 }}
impl Shape for Rectangle {{ fn measure(self: &Rectangle) -> i32 {{ (*self).width }} }}
@fn inspect(index: usize) -> i32 {{
    let mut shapes: @[Shape] = @[];
    if !shapes.try_push@(Circle {{ radius: 4 }}) {{ return 0; }}
    if !shapes.try_push@(Rectangle {{ width: 5 }}) {{ return 1; }}
    if index < shapes.len() {{ return shapes[index].measure(); }}
    0
}}
"#
    ));
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

#[test]
fn inline_slot_borrows_are_invalidated_by_successful_append_or_move() {
    for operation in [
        r#"
    let mut shapes: @[Shape] = @[];
    if !shapes.try_push@(Circle { radius: 4 }) { return 0; }
    let reference = &shapes[0];
    if !shapes.try_push@(Circle { radius: 5 }) { return reference.measure(); }
    reference.measure()
"#,
        r#"
    let shape: Shape = Circle { radius: 4 };
    let reference = &shape;
    let moved = shape;
    reference.measure()
"#,
    ] {
        let result = check(&format!(
            r#"
{SHAPES}
@fn inspect() -> i32 {{
    {operation}
}}
"#
        ));
        assert!(
            result
                .diagnostics
                .iter()
                .any(|error| error.code == "HUE-M003"),
            "{operation}\n{:#?}",
            result.diagnostics
        );
    }
}
