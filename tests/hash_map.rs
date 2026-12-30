use hue::{Check, Session, Settings, native, syntax::AllocationEffect};
use std::{
    env, fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let time = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = env::temp_dir().join(format!("hue-hash-map-{}-{time}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn check(&self, source: &str) -> Check {
        let entry = self.0.join("main.hue");
        fs::write(&entry, source).unwrap();
        Session::default().check(&entry, Settings::default())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("main.hue"));
        let _ = fs::remove_dir(&self.0);
    }
}

#[test]
fn conversion_tracks_allocation_and_static_lookup_is_free() {
    let check = Fixture::new().check(include_str!("../examples/hash_map/main.hue"));
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let summary = |name: &str| {
        let function = check
            .functions
            .iter()
            .find(|f| f.signature.name.ends_with(name))
            .unwrap();
        &check.summaries[function.id]
    };
    assert_eq!(summary("get_bytes").allocation, AllocationEffect::Free);
    assert!(!summary("get_bytes").effects.may_allocate);
    let conversion = summary("to_hash_map");
    assert_eq!(conversion.allocation, AllocationEffect::MayAllocate);
    assert!(conversion.effects.may_allocate && conversion.effects.may_deallocate);

    let c = native::emit(&check).unwrap();
    assert!(
        c.foreign_units
            .iter()
            .any(|unit| unit.text.contains("hue_hash_map_insert("))
    );
    let cl = native::emit_cranelift(&check, false, false).unwrap();
    assert!(!cl.code.bytes.is_empty());
}

#[test]
fn refused_insert_leaves_a_new_map_empty() {
    let check = Fixture::new().check(
        r#"
        use std::collections::HashMap;
        use std::alloc::Refuse;
        @fn main() {
            #[allocator(Refuse)]
            let mut map: HashMap<i32> = HashMap::new();
            let inserted = map.try_insert@("key", 4);
            #[assert(!inserted)];
            let len = map.len();
            #[assert(len == 0)];
            let item = map.get("key");
            #[assert(item == None)];
        }
        "#,
    );
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
}

#[test]
fn hash_map_requires_a_live_owner_validated_key_value_type_and_call_marker() {
    let fixture = Fixture::new();
    for (body, wanted) in [
        (
            "fn main() -> usize { let map: HashMap<i32> = HashMap::new(); let moved = map; map.len() }",
            "HUE-M003",
        ),
        (
            "fn main() -> usize { let map: HashMap<i32> = HashMap::new(); ~map; map.len() }",
            "HUE-M003",
        ),
        (
            "fn main() { let map: HashMap<i32> = HashMap::new(); let bytes: [u8; 1] = [97]; map.get(bytes[0..1]); }",
            "HUE-T004",
        ),
        (
            "fn main() { let map: HashMap<[u8; 2]> = HashMap::new(); }",
            "HUE-T015",
        ),
        (
            r#"@fn main() { let mut map: HashMap<i32> = HashMap::new(); map.try_insert("key", 4); }"#,
            "HUE-T018",
        ),
    ] {
        let source = format!("use std::collections::HashMap;\n{body}");
        let result = fixture.check(&source);
        assert!(
            result.diagnostics.iter().any(|diag| diag.code == wanted),
            "{body}\n{:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn owning_map_lookup_and_removal_lower_on_both_backends() {
    let check = Fixture::new().check(include_str!("../examples/hash_map/owners.hue"));
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    native::emit(&check).unwrap();
    native::emit_cranelift(&check, false, false).unwrap();
}

#[test]
fn insertion_ownership_and_map_views_cannot_escape_their_backing() {
    const IMPORTS: &str = r#"
        use std::alloc::Refuse;
        use std::collections::HashMap;
        use std::string::String;
    "#;
    const MAP_WITH_VIEW: &str = r#"
        let mut map: HashMap<@String> = HashMap::new();
        if !map.try_insert@("key", String::new()) { return 0; }
        let found = map.get("key");
        if found == None { return 0; }
        let view = found.inner();
    "#;

    let fixture = Fixture::new();
    for (setup, body, expected) in [
        (
            "",
            r#"
            let mut map: HashMap<@String> = HashMap::new();
            let owner = String::new();
            let alias = owner.as_string();
            if !map.try_insert@("key", owner) { return 0; }
            alias.len()
            "#,
            "HUE-M003",
        ),
        (
            "",
            r#"
            let mut map: HashMap<@String> = HashMap::new();
            let first = String::from@("backing");
            if first == None { return 0; }
            let owner = first.inner();
            let alias = owner.as_string();
            {
                #[allocator(Refuse)]
                let inserted = map.try_insert@("key", owner);
                #[assert(!inserted)];
            }
            alias.len()
            "#,
            "HUE-M003",
        ),
        (
            "",
            r#"
            let mut map: HashMap<@i32> = HashMap::new();
            let first = try_alloc@(5);
            if first == None { return 0; }
            let owner = first.inner();
            let alias = &*owner;
            if !map.try_insert@("key", owner) { return 0; }
            let copied = *alias;
            0
            "#,
            "HUE-M003",
        ),
        (
            MAP_WITH_VIEW,
            r#"
            if !map.try_insert@("key", String::new()) { return 0; }
            view.len()
            "#,
            "HUE-M003",
        ),
        (
            MAP_WITH_VIEW,
            r#"
            map.remove("key");
            view.len()
            "#,
            "HUE-M003",
        ),
        (
            MAP_WITH_VIEW,
            r#"
            if map.try_insert@("key", String::new()) {
                let length = map.len();
            }
            view.len()
            "#,
            "HUE-M003",
        ),
        (
            MAP_WITH_VIEW,
            r#"
            let mut other: HashMap<@String> = HashMap::new();
            other.try_insert@(view, replace(map));
            0
            "#,
            "HUE-M003",
        ),
        (MAP_WITH_VIEW, "~map; view.len()", "HUE-M003"),
        (MAP_WITH_VIEW, "dispose(map); view.len()", "HUE-M003"),
        (
            MAP_WITH_VIEW,
            r#"
            let removed = map.remove("key");
            if removed == None { return 0; }
            let owner = removed.inner();
            ~owner;
            let repeated = removed.inner();
            repeated.len()
            "#,
            "HUE-M003",
        ),
    ] {
        let source = format!(
            "{IMPORTS}
             fn dispose(map: HashMap<@String>) {{ ~map; }}
             fn replace(map: HashMap<@String>) -> @String {{ ~map; String::new() }}
             @fn main() -> usize {{ {setup} {body} }}"
        );
        let result = fixture.check(&source);
        assert!(
            result.diagnostics.iter().any(|diag| diag.code == expected),
            "{body}\n{:#?}",
            result.diagnostics
        );
    }
}

#[test]
fn a_map_view_cannot_be_returned_after_the_map_is_destroyed() {
    let check = Fixture::new().check(
        r#"
        use std::collections::HashMap;
        use std::string::String;
        @fn escaped() -> string {
            let mut map: HashMap<@String> = HashMap::new();
            if !map.try_insert@("key", String::new()) { return ""; }
            map.get("key") ?? ""
        }
        "#,
    );
    assert!(
        check.diagnostics.iter().any(|diag| diag.code == "HUE-M004"),
        "{:#?}",
        check.diagnostics
    );
}

#[test]
fn generic_fixed_map_uses_custom_keys_and_columnar_copy_payloads() {
    let fixture=Fixture::new();
    let source=include_str!("../examples/generic_fixed_map/main.hue");
    let check=fixture.check(source);
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert!(check.functions.iter().zip(&check.summaries).filter(|(f,_)|f.signature.name.contains("impl(std::collections::fixed_map::FixedMap")).all(|(_,s)|!s.effects.may_allocate && !s.effects.may_deallocate));
    assert!(native::emit(&check).is_ok());
    #[cfg(all(target_arch="x86_64", any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&check,false,false).is_ok());
    let bad=source.replace("impl MapKey for Key","impl NoKey for Key");
    assert!(!fixture.check(&bad).diagnostics.is_empty());
}
