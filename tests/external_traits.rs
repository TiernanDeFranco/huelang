use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

const RULES: &str = r#"
    export trait Convert<To> {
        export fn convert(&self, value: To) -> To ens: [result == value];
    }
"#;

const TYPES: &str = "export struct Reading { export value: i32 }";

const ADAPTER: &str = r#"
    use dep::rules::lib::Convert as Cast;
    use dep::rules::api::Convert as Convert;
    use dep::rules::lib as Protocol;
    use dep::types::lib::Reading as Sample;
    use dep::types::records::Reading as Reading;
    use dep::types::lib as Models;

    impl dep::rules::api::Convert<i32> for Sample {
        fn convert(&self, value: i32) -> i32 { value }
    }
    impl Cast<i64> for Models::Reading {
        fn convert(&self, value: i64) -> i64 { value }
    }

    fn main() {
        let reading = Reading { value: 12 };
        let number = Cast::<i32>::Reading::convert(&reading, reading.value);
        let wide = Protocol::Convert::<i64>::Sample::convert(&reading, 14);
        let same = Convert::<i32>::Sample::convert(&reading, 13);
        [#assert: { number == 12 && wide == 14 && same == 13 }]
        let from_rules = dep::rules::lib::number();
        let from_types = dep::types::lib::number();
        let from_adapter = pkg::local::number();
        [#assert: { from_rules == 11 && from_types == 22 && from_adapter == 33 }]
    }
"#;

#[test]
fn a_third_package_can_implement_a_foreign_generic_trait_for_a_foreign_type() {
    let fixture = Fixture::new();
    let result = fixture.verify(&[], &[]);
    assert_eq!(result["status"], "VERIFIED", "{result:#}");
    assert_eq!(result["diagnostics"], json!([]));

    let methods = result["verification"].as_array().unwrap();
    for specialization in ["i32", "i64"] {
        let name =
            format!("rules::api::Convert::<{specialization}>::types::records::Reading::convert");
        let method = methods
            .iter()
            .find(|method| method["function"] == name)
            .unwrap_or_else(|| panic!("missing {name}: {methods:#?}"));
        assert_eq!(method["verified_ensures"], json!(["result == value"]));
    }
}

#[test]
fn aliases_do_not_create_another_cross_package_implementation_slot() {
    let fixture = Fixture::new();
    fixture.write(
        "main.hue",
        &format!(
            "{ADAPTER}\nimpl Convert<i32> for Reading {{ fn convert(&self, value: i32) -> i32 {{ value }} }}"
        ),
    );
    let result = fixture.verify(&[], &[]);
    assert_eq!(result["status"], "REJECTED", "{result:#}");
    let conflict = impl_conflict(&result);
    assert!(
        conflict["message"]
            .as_str()
            .unwrap()
            .contains("rules::api::Convert::<i32>"),
        "{conflict:#}"
    );
    assert!(location_is(&conflict["location"], "main.hue"));
    assert!(location_is(&conflict["related"][0]["location"], "main.hue"));
}

#[test]
fn two_packages_cannot_install_the_same_implementation_in_one_check() {
    let fixture = Fixture::new();
    fixture.write(
        "extra/lib.hue",
        r#"
            use rules::lib::Convert as To;
            use dep::types::lib::Reading as Sample;
            impl To<i32> for Sample {
                fn convert(&self, value: i32) -> i32 { value }
            }
        "#,
    );
    let result = fixture.verify(&[("extra", "extra/lib.hue")], &[]);
    assert_eq!(result["status"], "REJECTED", "{result:#}");
    let conflict = impl_conflict(&result);
    let locations = [&conflict["location"], &conflict["related"][0]["location"]];
    for path in ["main.hue", "extra/lib.hue"] {
        assert!(
            locations.iter().any(|location| location_is(location, path)),
            "{conflict:#}"
        );
    }
}

#[test]
fn only_pkg_resolves_as_the_package_root() {
    let fixture = Fixture::new();
    for root in ["crate", "package"] {
        fixture.write("main.hue", &ADAPTER.replace("pkg::", &format!("{root}::")));
        let result = fixture.verify(&[], &[]);
        assert_eq!(result["status"], "REJECTED", "{result:#}");
        assert!(
            result["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|error| {
                    error["code"] == "HUE-T002"
                        && error["message"]
                            .as_str()
                            .is_some_and(|message| message.contains(&format!("no item '{root}'")))
                }),
            "missing unresolved-path diagnostic for {root}: {result:#}"
        );
    }
}

#[test]
fn changing_an_external_trait_contract_invalidates_the_implementation_proof() {
    let fixture = Fixture::new();
    let proof_cache = fixture.0.join("proofs.json");
    let flags = ["--proof-cache", proof_cache.to_str().unwrap()];
    let original = fixture.verify(&[], &flags);
    assert_eq!(original["status"], "VERIFIED", "{original:#}");
    let warm = fixture.verify(&[], &flags);
    assert_eq!(warm["verification"], original["verification"]);
    assert!(
        warm["verification_cache"]["hits"].as_u64().unwrap() > 0,
        "{warm:#}"
    );

    fixture.write(
        "rules/api.hue",
        &RULES.replace("result == value", "result != value"),
    );
    let changed = fixture.verify(&[], &flags);
    let clean = fixture.verify(&[], &["--clean"]);
    assert_eq!(changed["status"], "REJECTED", "{changed:#}");
    assert_eq!(changed["diagnostics"], clean["diagnostics"]);
    assert_eq!(changed["verification"], clean["verification"]);
    assert!(
        changed["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|error| {
                error["code"] == "HUE-M009" && location_is(&error["location"], "rules/api.hue")
            }),
        "{changed:#}"
    );
}

fn impl_conflict(result: &Value) -> &Value {
    result["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|error| {
            error["code"] == "HUE-R009"
                && error["message"]
                    .as_str()
                    .unwrap()
                    .contains("overlapping implementation")
        })
        .unwrap_or_else(|| panic!("missing implementation conflict: {result:#}"))
}

fn location_is(location: &Value, path: &str) -> bool {
    location["path"]
        .as_str()
        .is_some_and(|actual| Path::new(actual).ends_with(path))
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir =
            std::env::temp_dir().join(format!("hue-extern-{}-{stamp}-{id}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        for subdir in ["rules", "types", "extra"] {
            fs::create_dir(dir.join(subdir)).unwrap();
        }
        let fixture = Self(dir);
        fixture.write("main.hue", ADAPTER);
        fixture.write("rules/api.hue", RULES);
        fixture.write("rules/local.hue", "pkg fn number() -> i32 { 11 }");
        fixture.write(
            "rules/lib.hue",
            "export use pkg::api::Convert; export fn number() -> i32 { pkg::local::number() }",
        );
        fixture.write("types/records.hue", TYPES);
        fixture.write("types/local.hue", "pkg fn number() -> i32 { 22 }");
        fixture.write(
            "types/lib.hue",
            "export use pkg::records::Reading; export fn number() -> i32 { pkg::local::number() }",
        );
        fixture.write("local.hue", "pkg fn number() -> i32 { 33 }");
        fixture
    }

    fn write(&self, name: &str, source: &str) {
        fs::write(self.0.join(name), source).unwrap();
    }

    fn verify(&self, extra_packages: &[(&str, &str)], flags: &[&str]) -> Value {
        let mut command = Command::new(env!("CARGO_BIN_EXE_hue"));
        command
            .arg("verify")
            .arg(self.0.join("main.hue"))
            .arg("--json");
        for (name, entry) in [("rules", "rules/lib.hue"), ("types", "types/lib.hue")]
            .into_iter()
            .chain(extra_packages.iter().copied())
        {
            command
                .arg("--extern")
                .arg(format!("{name}={}", self.0.join(entry).display()));
        }
        let output = command.args(flags).output().unwrap();
        assert!(
            matches!(output.status.code(), Some(0 | 1)),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| panic!("{error}: {}", String::from_utf8_lossy(&output.stdout)))
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for name in [
            "main.hue",
            "local.hue",
            "rules/api.hue",
            "rules/local.hue",
            "rules/lib.hue",
            "types/records.hue",
            "types/local.hue",
            "types/lib.hue",
            "extra/lib.hue",
            "proofs.json",
        ] {
            let _ = fs::remove_file(self.0.join(name));
        }
        for subdir in ["rules", "types", "extra"] {
            let _ = fs::remove_dir(self.0.join(subdir));
        }
        let _ = fs::remove_dir(&self.0);
    }
}
