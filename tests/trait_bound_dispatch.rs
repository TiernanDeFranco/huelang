use hue::{Check, Session, Settings, VerificationStatus};
use std::{
    collections::BTreeMap,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

const PROTOCOL: &str = r"
    export trait Read<Index> {
        export fn read(&self, channel: Index) -> i32
            req: [channel < 2]
            ens: [result >= 1];
    }

    export fn checked<T: pkg::lib::Read<usize>>(item: &T, channel: usize) -> i32
        req: [channel < 2]
        ens: [result >= 1]
    {
        item.read(channel)
    }

    export fn guarded<T: pkg::lib::Read<usize>>(item: &T, channel: usize) {
        if channel < 2 {
            let score = item.read(channel);
            [#assert: { score >= 1 }]
        }
    }
";

const MODEL: &str = r"
    export struct Low { export levels: [i32; 2] }
    export struct High { export levels: [i32; 2] }
";

const ADAPTER: &str = r"
    use protocol::lib::Read as ReadLevels;
    use model::lib::Low as LowSensor;
    impl ReadLevels<usize> for LowSensor {
        fn read(&self, channel: usize) -> i32 {
            let level = (*self).levels[channel];
            1
        }
    }
    impl protocol::lib::Read<usize> for model::lib::High {
        fn read(&self, channel: usize) -> i32 {
            let level = (*self).levels[channel];
            2
        }
    }
    impl ReadLevels<u8> for LowSensor {
        fn read(&self, channel: u8) -> i32 { 3 }
    }

    fn main() {
        let low = LowSensor { levels: [10, 12] };
        let high = model::lib::High { levels: [20, 24] };
        let lower = protocol::lib::checked(&low, 1);
        let upper = protocol::lib::checked(&high, 1);
        [#assert: { lower >= 1 && upper >= 1 }]
        protocol::lib::guarded(&low, 80);
        protocol::lib::guarded(&high, 0);
    }
";

#[test]
fn generic_trait_dispatch_verifies_across_three_packages() {
    let fixture = Fixture::new(ADAPTER);
    fixture.write("protocol.hue", PROTOCOL);
    fixture.write("model.hue", MODEL);
    let packages = fixture.packages();
    let check =
        Session::default().check_with_externs(&fixture.entry(), Settings::default(), &packages);
    assert_verified(&check);

    for name in ["model::lib::Low", "model::lib::High"] {
        for template in ["checked", "guarded"] {
            let instance_name = format!("{template}::<{name}>");
            let instance = check
                .functions
                .iter()
                .find(|function| function.signature.name == instance_name)
                .unwrap_or_else(|| panic!("Missing {instance_name}"));
            assert_eq!(instance.callees.len(), 1);
            let method = &check.functions[instance.callees[0]];
            assert!(method.signature.name.ends_with(&format!("::{name}::read")));
            assert!(method.signature.name.contains("Read::<u64>"));
            assert_eq!(
                check.summaries[instance.id].status,
                VerificationStatus::Verified
            );
        }
    }

    fixture.write(
        "main.hue",
        &ADAPTER.replace("checked(&high, 1)", "checked(&high, 2)"),
    );
    let bad =
        Session::default().check_with_externs(&fixture.entry(), Settings::default(), &packages);
    assert!(
        bad.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "HUE-M009"
                && diagnostic.status.as_deref() == Some("VIOLATION")),
        "{:#?}",
        bad.diagnostics
    );

    fixture.write(
        "main.hue",
        &format!(
            "{ADAPTER}\nimpl protocol::lib::Read<usize> for model::lib::Low {{ fn read(&self, channel: usize) -> i32 {{ 1 }} }}"
        ),
    );
    let duplicate =
        Session::default().check_with_externs(&fixture.entry(), Settings::default(), &packages);
    assert!(
        duplicate.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "HUE-R009"
                && diagnostic.message.contains("overlapping implementation")
                && !diagnostic.related.is_empty()
        }),
        "{:#?}",
        duplicate.diagnostics
    );
}

#[test]
fn bound_lookup_rejects_missing_implementation_and_missing_effect_marker() {
    let source = r"
        trait Read { @fn read(&self) -> i32; }
        struct Sensor { id: i32 }
        impl Read for Sensor { fn read(&self) -> i32 { 7 } }
        @fn dispatch<T: Read>(item: &T) -> i32 { item.read@() }
        @fn main() {
            let value = Sensor { id: 5 };
            let result = dispatch@(&value);
            [#assert: { result == 7 }]
        }
    ";
    let fixture = Fixture::new(source);
    let mut session = Session::default();
    assert_verified(&session.check(&fixture.entry(), Settings::default()));

    fixture.write("main.hue", &source.replace("item.read@()", "item.read()"));
    let marker = session.check(&fixture.entry(), Settings::default());
    assert!(
        marker
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "HUE-T018"),
        "{:#?}",
        marker.diagnostics
    );

    fixture.write("main.hue", &source.replace("Sensor { id: 5 }", "5"));
    let missing = session.check(&fixture.entry(), Settings::default());
    assert!(
        missing.diagnostics.iter().any(|diagnostic| {
            diagnostic.code == "HUE-T015"
                && diagnostic
                    .message
                    .contains("no matching trait implementation")
                && !diagnostic.related.is_empty()
        }),
        "{:#?}",
        missing.diagnostics
    );
}

#[test]
fn changing_a_selected_implementation_invalidates_the_warm_proof() {
    let source = r"
        trait Read { fn read(&self) -> i32; }
        struct Sensor { id: i32 }
        impl Read for Sensor { fn read(&self) -> i32 { 1 } }
        fn dispatch<T: Read>(item: &T) -> i32 { item.read() }
        fn main() {
            let sensor = Sensor { id: 8 };
            let result = dispatch(&sensor);
            [#assert: { result == 1 }]
        }
    ";
    let fixture = Fixture::new(source);
    let mut session = Session::default();
    let settings = Settings::default();
    assert_verified(&session.check(&fixture.entry(), settings));
    let warm = session.check(&fixture.entry(), settings);
    assert_verified(&warm);
    assert_eq!(warm.cache.misses, 0);

    fixture.write("main.hue", &source.replace("-> i32 { 1 }", "-> i32 { 2 }"));
    let edited = session.check(&fixture.entry(), settings);
    let clean = Session::default().check(&fixture.entry(), settings);
    assert!(
        edited
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("assertion")),
        "{:#?}",
        edited.diagnostics
    );
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(edited.summaries, clean.summaries);
}

#[test]
fn external_import_cycle_points_to_the_adapter_layout() {
    let fixture = Fixture::new("fn main() {}");
    fixture.write(
        "protocol.hue",
        "use model::lib::Sensor; export trait Read { export fn read(&self); }",
    );
    fixture.write(
        "model.hue",
        "use protocol::lib::Read; export struct Sensor { id: i32 }",
    );
    let check = Session::default().check_with_externs(
        &fixture.entry(),
        Settings::default(),
        &fixture.packages(),
    );
    let cycle = check
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == "HUE-R005")
        .unwrap_or_else(|| panic!("{:#?}", check.diagnostics));
    assert!(cycle.message.contains("protocol") && cycle.message.contains("model"));
    assert!(!cycle.related.is_empty());
    assert!(
        cycle
            .help
            .iter()
            .any(|help| help.contains("package that imports both"))
    );
}

fn assert_verified(check: &Check) {
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(
        check
            .summaries
            .iter()
            .all(|summary| summary.status == VerificationStatus::Verified)
    );
}

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("hue-bound-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        let fixture = Self(path);
        fixture.write("main.hue", source);
        fixture
    }

    fn entry(&self) -> PathBuf {
        self.0.join("main.hue")
    }

    fn packages(&self) -> BTreeMap<String, PathBuf> {
        ["protocol", "model"]
            .into_iter()
            .map(|name| {
                (
                    name.to_owned(),
                    self.0.join("externs").join(name).join("lib.hue"),
                )
            })
            .collect()
    }

    fn write(&self, name: &str, source: &str) {
        let path = if name == "main.hue" {
            self.entry()
        } else {
            self.0
                .join("externs")
                .join(name.trim_end_matches(".hue"))
                .join("lib.hue")
        };
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, source).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
