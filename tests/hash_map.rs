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
            #allocator[Refuse]
            let mut map: HashMap<i32> = HashMap::new();
            let inserted = map.try_insert@("key", 4);
            #assert[!inserted];
            let len = map.len();
            #assert[len == 0];
            let item = map.get("key");
            #assert[item == None];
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
