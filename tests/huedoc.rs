use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

fn doc(path: &Path, test: bool) -> (bool, Value) {
    let mut command = Command::new(env!("CARGO_BIN_EXE_hue"));
    command.arg("doc").arg(path).arg("--json");
    if test {
        command.arg("--test");
    }
    let result = command.output().unwrap();
    let json = serde_json::from_slice(&result.stdout).unwrap_or_else(|_| {
        panic!(
            "{}\n{}",
            String::from_utf8_lossy(&result.stdout),
            String::from_utf8_lossy(&result.stderr)
        )
    });
    (result.status.success(), json)
}

#[test]
fn std_api_and_its_examples_come_from_hue_source() {
    let entry = Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src/lib.hue");
    let (ok, result) = doc(&entry, true);
    assert!(ok, "{result:#}");
    let docs = result["documentation"]["items"].as_array().unwrap();
    let find = |name: &str| docs.iter().find(|item| item["name"] == name).unwrap();
    assert!(
        find("std::lib")["docs"]
            .as_str()
            .unwrap()
            .contains("standard library")
    );
    let clone = find("std::clone::Clone::clone");
    assert_eq!(clone["allocation"], "may_allocate");
    assert!(clone["docs"].as_str().unwrap().contains("independent"));
    let reuse = find("std::clone::clone_into_i32x3");
    assert_eq!(reuse["allocation"], "free");
    assert_eq!(reuse["ensures"][0], "result == (destination.len() >= 3)");
    assert_eq!(
        find("std::array::get")["requires"][0],
        "index < items.len()"
    );
    assert_eq!(
        find("std::array::get")["ensures"][0],
        "CopiedFrom(result, old(items[index]))"
    );
    assert!(find("std::array::get")["foreign_effects"].is_null());
    assert_eq!(find("std::array::sort_pair_i32")["cost"], "Iterations <= 0");
    assert_eq!(
        find("std::array::all_nonnegative3_i32")["cost"],
        "Iterations <= items.len()"
    );
    assert!(find("std::array::len")["foreign_effects"].is_null());
    let slots = find("std::collections::SlotMap");
    assert_eq!(slots["signature"], "struct SlotMap<T; N>");
    assert!(slots["docs"].as_str().unwrap().contains("allocation-free"));
    let examples = result["example_checks"].as_array().unwrap();
    let push = find("std::collections::buffer::try_push");
    assert_eq!(push["allocation"], "free");
    assert!(
        push["signature"]
            .as_str()
            .unwrap()
            .contains("try_push<T: Copy>")
    );
    assert_eq!(push["ensures"][0], "used < storage.len() || result == None");
    assert!(examples.iter().any(|test| test["item"] == push["name"]));
    assert!(
        examples
            .iter()
            .any(|test| test["item"] == "std::collections::SlotMap")
    );
    assert!(examples.len() >= 2);
    for test in examples {
        let item = test["item"].as_str().unwrap();
        if !test["expected_failure"].is_null() {
            assert_eq!(test["status"], "EXPECTED_FAILURE");
            continue;
        }
        let shared = matches!(item, "std::memory::Shared" | "std::memory::Watch");
        let foreign = item == "std::ffi::CStr" && test["status"] == "CONDITIONAL";
        assert_eq!(
            test["status"],
            if shared || foreign {
                "CONDITIONAL"
            } else {
                "VERIFIED"
            }
        );
    }
    for name in ["std::memory::Shared", "std::memory::Watch"] {
        assert_eq!(find(name)["kind"], "struct");
        assert!(examples.iter().any(|test| test["item"] == name));
    }
    for status in ["CONDITIONAL", "VERIFIED"] {
        assert!(
            examples
                .iter()
                .any(|test| test["item"] == "std::ffi::CStr" && test["status"] == status)
        );
    }
}

#[test]
fn documents_public_proof_declarations_and_verified_guarantees() {
    let dir = std::env::temp_dir().join(format!("hue-proof-docs-{}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("proofs.hue");
    fs::write(
        &path,
        r#"
/// Capacity of the item model.
pub spec fn MaxCount() -> i32 = 99;

/// Counts accepted by the model.
pub contract ValidCount(n: i32) { 0 < n && n <= MaxCount() }

/// A reusable bound on an accepted count.
pub contract CountCap(n: i32)
    req: [ValidCount(n)]
    ens: [n <= MaxCount()]
{
    #[assert(n <= MaxCount())];
}
"#,
    )
    .unwrap();
    let (ok, result) = doc(&path, false);
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
    assert!(ok, "{result:#}");
    let items = result["documentation"]["items"].as_array().unwrap();
    let find = |name: &str| {
        let mut matching = items.iter().filter(|item| item["name"] == name);
        let item = matching
            .next()
            .unwrap_or_else(|| panic!("missing {name}: {result:#}"));
        assert!(matching.next().is_none(), "duplicate {name}: {result:#}");
        assert!(item["allocation"].is_null());
        item
    };

    let model = find("pkg::proofs::MaxCount");
    assert_eq!(model["kind"], "specification function");
    assert_eq!(model["signature"], "pub spec fn MaxCount() -> i32 = 99;");
    assert!(model["verified"].is_null());

    let predicate = find("pkg::proofs::ValidCount");
    assert_eq!(predicate["kind"], "contract");
    assert_eq!(
        predicate["signature"],
        "pub contract ValidCount(n: i32) { 0 < n && n <= MaxCount() }"
    );
    assert!(predicate["verified"].is_null());

    let proof = find("pkg::proofs::CountCap");
    assert_eq!(proof["kind"], "verified contract");
    assert_eq!(proof["signature"], "contract CountCap(n: i32)");
    assert_eq!(proof["requires"][0], "ValidCount(n)");
    assert_eq!(proof["ensures"][0], "n <= MaxCount()");
    assert_eq!(proof["verified"], "VERIFIED");
    assert_eq!(proof["docs"], "A reusable bound on an accepted count.\n");
}

#[test]
fn std_negative_docs_explain_distinct_failures_and_check_the_repairs() {
    let entry = Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src/lib.hue");
    let (ok, result) = doc(&entry, true);
    assert!(ok, "{result:#}");
    let tests = result["example_checks"].as_array().unwrap();
    let failures: Vec<_> = tests
        .iter()
        .filter(|test| test["status"] == "EXPECTED_FAILURE")
        .collect();
    assert_eq!(failures.len(), 5);
    let find = |code: &str, status: &str| {
        failures
            .iter()
            .map(|case| &case["diagnostics"][0])
            .find(|error| error["code"] == code && error["status"] == status)
            .unwrap()
    };
    let comparison = find("HUE-M009", "VIOLATION");
    assert_eq!(
        comparison["location"]["source_line"],
        "    #[assert_eq(42, 41)];"
    );
    let unknown = find("HUE-M001", "UNPROVEN");
    assert_eq!(unknown["location"]["source_line"], "    items[i]");
    assert_eq!(unknown["location"]["column"], 5);
    assert!(unknown["known"][0].as_str().unwrap().contains("0 <= i"));
    assert_eq!(unknown["required"][0], "0 <= i and i < items.len()");
    assert!(
        unknown["reason"][0]
            .as_str()
            .unwrap()
            .contains("No dominating condition")
    );
    assert!(unknown["help"].to_string().contains("if i < items.len()"));
    assert!(unknown["help"].to_string().contains("req: ["));

    let exact = find("HUE-M001", "VIOLATION");
    assert_eq!(exact["location"]["source_line"], "    items[3]");
    assert_eq!(exact["contradiction"], true);
    assert!(
        exact["known"][0]
            .as_str()
            .unwrap()
            .contains("items.len() = 3")
    );
    assert!(
        exact["required"][0]
            .as_str()
            .unwrap()
            .contains("Valid indices are 0, 1, 2")
    );
    assert!(
        exact["help"][0]
            .as_str()
            .unwrap()
            .contains("increase the declared array length")
    );
    assert!(!exact["help"].to_string().contains("Guard"));

    let absent = find("HUE-M006", "VIOLATION");
    assert_eq!(absent["known"][0], "the option is None");
    assert_eq!(
        absent["reason"][0],
        "The current facts establish that the option is None."
    );
    assert!(absent["help"].to_string().contains("??"));
    let uninitialized = find("HUE-M002", "VIOLATION");
    assert_eq!(uninitialized["location"]["source_line"], "    value");
    for item in [
        "std::array::get",
        "std::array::try_get",
        "std::option::or_i32",
    ] {
        assert!(
            tests
                .iter()
                .any(|test| test["item"] == item && test["status"] == "VERIFIED")
        );
    }
}

#[test]
fn expected_failure_requires_the_right_reason_and_location() {
    let path = std::env::temp_dir().join(format!("hue-negative-docs-{}.hue", std::process::id()));
    let symbolic = "fn ex(n: usize) {\n    #[assert(for i in 0..n { i < 4 })]\n}";
    let definite = "fn ex() {\n    #[assert(1 == 2)]\n}";
    for (fence, body, passes) in [
        (
            "hue,fail,HUE-M092,UNPROVEN,2,UNSUPPORTED_ANALYSIS",
            symbolic,
            true,
        ),
        ("hue,fail,HUE-M092,UNPROVEN,2", symbolic, false),
        ("hue,fail,HUE-M092,UNPROVEN,2,PROOF_BUDGET", symbolic, false),
        ("hue,fail,HUE-M009,VIOLATION,2", definite, true),
        ("hue,fail,HUE-M009,UNPROVEN,2", definite, false),
        ("hue,fail,HUE-M009,VIOLATION,1", definite, false),
        ("hue,fail,HUE-M006,VIOLATION,2", definite, false),
        ("hue,fail,HUE-M009,VIOLATION,2", "fn ex() {}", false),
        (
            "hue,fail,HUE-M009,VIOLATION,2",
            "fn ex() {\n    #[assert(1 == 2)]\n}\nfn twice() { #[assert(false)] }",
            false,
        ),
    ] {
        let mut source = format!("/// ```{fence}\n");
        for line in body.lines() {
            source.push_str(&format!("/// {line}\n"));
        }
        source.push_str("/// ```\npub fn documented() {}\n");
        fs::write(&path, source).unwrap();
        let (ok, result) = doc(&path, true);
        assert_eq!(ok, passes, "{fence}: {result:#}");
        let example = &result["example_checks"][0];
        assert_eq!(
            example["status"],
            if passes {
                "EXPECTED_FAILURE"
            } else {
                "REJECTED"
            }
        );
        assert_eq!(example["location"]["line"], 1);
    }
    fs::remove_file(path).unwrap();
}

#[test]
fn doc_assertions_fail_with_their_own_obligation_and_original_origin() {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("hue-doc-test-{}-{id}", std::process::id()));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("main.hue");
    fs::write(
        &path,
        r#"
//! An example package.

/// A direct source doc.
pub fn published() -> i32 { 7 }

/// This doc is separated by a blank line.

pub fn unrelated() {}

use visibility;

/* /// This looks like a doc comment. */
pub fn ordinary() {}

/// Demonstrates a rejected example.
/// ```hue,check
/// fn example() {
///     #[assert(1 == 2)]
/// }
/// ```
pub fn invalid_example() {}
"#,
    )
    .unwrap();
    let other = dir.join("visibility.hue");
    fs::write(&other, "/// Package-only helper.\npkg fn hidden() {}").unwrap();
    let (ok, generated) = doc(&path, false);
    assert!(ok, "{generated:#}");
    let items = generated["documentation"]["items"].as_array().unwrap();
    let find = |name: &str| items.iter().find(|item| item["name"] == name).unwrap();
    assert_eq!(
        find("pkg::main::published")["inferred_ensures"],
        "result == 7"
    );
    assert_eq!(
        find("pkg::main::published")["docs"],
        "A direct source doc.\n"
    );
    assert_eq!(find("pkg::main::unrelated")["docs"], "");
    assert_eq!(find("pkg::main::ordinary")["docs"], "");
    assert!(
        !items
            .iter()
            .any(|item| item["name"] == "pkg::visibility::hidden")
    );
    assert!(generated["example_checks"].as_array().unwrap().is_empty());

    let (ok, checked) = doc(&path, true);
    assert!(!ok);
    let result = &checked["example_checks"][0];
    assert_eq!(result["item"], "pkg::main::invalid_example");
    assert_eq!(result["status"], "REJECTED");
    assert!(
        result["location"]["path"]
            .as_str()
            .unwrap()
            .ends_with("main.hue")
    );
    assert_eq!(result["diagnostics"][0]["code"], "HUE-M009");
    assert_eq!(result["diagnostics"][0]["status"], "VIOLATION");
    fs::remove_file(&path).unwrap();
    fs::remove_file(other).unwrap();
    fs::remove_dir(&dir).unwrap();
}
