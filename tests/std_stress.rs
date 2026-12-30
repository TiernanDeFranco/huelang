//! Model and boundary checks for std. The normal test runs the verifier.
//! The opt-in test executes all four builds of each workload.
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::SystemTime,
};

#[path = "fixtures/sparse_mutations.rs"]
mod sparse_mutations;

const WORKLOADS: [&str; 14] = [
    "arena",
    "pool",
    "copy",
    "ffi",
    "ranges",
    "dense",
    "dense_mixed",
    "elements",
    "inline_buffer",
    "paired_store",
    "sparse",
    "sparse_store",
    "generations",
    "advance",
];

fn source(workload: &str) -> PathBuf {
    if matches!(workload, "inline_buffer" | "paired_store" | "sparse_store") {
        return Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("examples/{workload}/main.hue"));
    }
    Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("tests/fixtures/std_stress_{workload}.hue"))
}

#[test]
fn std_keeps_unchecked_reads_and_local_assumptions_out_of_the_library() {
    let run = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args([
            "verify",
            "std/src/lib.hue",
            "--audit",
            "--deny-unchecked",
            "--json",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&run.stdout).unwrap();
    assert!(run.status.success(), "{}", report["diagnostics"]);
    assert_eq!(report["assumes_local_trust"], false);
    let audit = &report["audit"];
    for name in [
        "unchecked_sites",
        "inactive_unchecked_sites",
        "missing_contracts",
    ] {
        assert_eq!(audit["summary"][name], 0, "{name}");
    }
    for site in audit["sites"].as_array().unwrap() {
        assert!(
            matches!(
                site["kind"].as_str(),
                Some("c_source" | "foreign_contract" | "trusted_c")
            ),
            "Review new std boundary: {site}"
        );
    }
    for name in [
        "std::array::get",
        "std::clone::copy_at",
        "std::clone::copy_slice",
        "std::clone::copy_within",
        "std::collections::buffer::swap_remove",
        "std::collections::sparse::lookup",
        "std::collections::sparse::next_generation",
        "std::collections::sparse::advance_generation",
        "std::memory::copy_prefix",
        "std::memory::swap_at",
    ] {
        let helper = audit["functions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|f| f["function"] == name)
            .unwrap();
        assert_eq!(helper["status"], "VERIFIED", "{name}");
        assert!(helper["transitive_sites"].as_array().unwrap().is_empty());
    }
}

#[test]
fn std_stress_programs_keep_their_expected_verification_boundaries() {
    for workload in WORKLOADS {
        let mut verify = Command::new(env!("CARGO_BIN_EXE_hue"));
        verify
            .arg("verify")
            .arg(source(workload))
            .args(["--deny-unchecked", "--audit", "--json"]);
        if workload != "ffi" {
            verify.arg("--deny-trust");
        }
        let run = verify.output().unwrap();
        let report: Value = serde_json::from_slice(&run.stdout).unwrap_or_else(|e| {
            panic!("{workload}: {e}: {}", String::from_utf8_lossy(&run.stderr))
        });
        assert!(
            run.status.success(),
            "{workload}: {}",
            report["diagnostics"]
        );
        let audit = &report["audit"];
        assert_eq!(audit["summary"]["unchecked_sites"], 0);
        assert_eq!(audit["summary"]["missing_contracts"], 0);
        assert_eq!(report["assumes_local_trust"], false, "{workload}");
        if workload == "ffi" {
            assert_eq!(audit["status"], "CONDITIONAL");
            assert!(
                audit["sites"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|s| s["kind"] == "foreign_contract")
            );
        } else {
            assert_eq!(audit["status"], "VERIFIED", "{workload}");
            assert_eq!(audit["summary"]["conditional_sites"], 0);
        }
    }
}

struct Scratch(PathBuf);
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
#[ignore = "requires the packaged Windows tools or a native Linux toolchain"]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn native_std_stress_matrix() {
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let cli = fs::canonicalize(cli).unwrap();
    let root = env::temp_dir().join(format!(
        "hue-std-stress-{}-{}",
        std::process::id(),
        SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let root = Scratch(root);
    for workload in WORKLOADS {
        for backend in ["c", "cranelift"] {
            for profile in ["dev", "release"] {
                let label = format!("{workload}-{backend}-{profile}");
                let exe = root.0.join(format!("{label}.exe"));
                let mut build = Command::new(&cli);
                build
                    .current_dir(&root.0)
                    .arg("build")
                    .arg(source(workload))
                    .args(["--backend", backend, "--clean", "--out"])
                    .arg(&exe);
                if profile == "release" {
                    build.arg("--release");
                }
                let built = build.output().unwrap();
                assert!(
                    built.status.success(),
                    "{label}: {} {}",
                    String::from_utf8_lossy(&built.stdout),
                    String::from_utf8_lossy(&built.stderr)
                );
                let run = Command::new(&exe).current_dir(&root.0).status().unwrap();
                assert_eq!(run.code(), Some(0), "{label}: {run}");
                eprintln!("{label} passed");
            }
        }
    }

    // Keep the runtime oracle independent of the very contract under test.
    // Only the private fault controls omit that contract and its caller assertion.
    let advance = include_str!("fixtures/std_stress_advance.hue").replace(
        "use std::collections::sparse::advance_generation;",
        "use counter::advance_generation;",
    );
    let sparse = include_str!("../std/src/collections/sparse.hue").replace("\r\n", "\n");
    let start = sparse.find("pub fn advance_generation(").unwrap();
    let (signature, rest) = sparse[start..].split_once("\n    ens:").unwrap();
    let body = rest
        .split_once("\n{")
        .unwrap()
        .1
        .split_once("\n}")
        .unwrap()
        .0;
    let issuer = format!("{signature}\n{{{body}\n}}\n");
    let replay = issuer.replace("last != expected", "last < expected");
    let missing = issuer.replace("generations[slot] = fresh;", "");
    let wrong = issuer.replace(
        "return None; }",
        "generations[slot] = expected; return None; }",
    );
    check_controls(
        &cli,
        &root,
        "counter",
        [
            ("advance", &advance, &issuer, 0),
            ("accept-replay", &advance, &replay, 88),
            ("missing-store", &advance, &missing, 87),
            ("write-on-refusal", &advance, &wrong, 85),
        ],
    );

    let generations = include_str!("fixtures/std_stress_generations.hue")
        .replace(
            "use std::collections::sparse::next_generation;",
            "use counter::next_generation;",
        )
        .replace("    #[assert(issued == last + 1)];", "")
        .replace("    #[assert(issued > last)];", "");
    let (_, tail) = sparse
        .split_once("pub fn next_generation(last: u32) -> Option<u32>")
        .unwrap();
    let (_, body) = tail.split_once("\n{\n").unwrap();
    let (body, _) = body.split_once("\n}\n").unwrap();
    let counter = format!("pub fn next_generation(last: u32) -> Option<u32> {{\n{body}\n}}\n");
    let repeated = counter.replace("last + 1", "last + 0");
    let wrapped = counter.replace("return None;", "return 0;");
    assert_ne!(counter, repeated);
    assert_ne!(counter, wrapped);
    check_controls(
        &cli,
        &root,
        "counter",
        [
            ("generation", &generations, &counter, 0),
            ("repeat-generation", &generations, &repeated, 81),
            ("wrap-generation", &generations, &wrapped, 83),
        ],
    );

    // A lease's slot is in range even when the lease is stale. Show that the
    // runtime oracle catches this distinct bug in a private copy of the module.
    let pool = include_str!("../std/src/alloc/pool.hue");
    let broken = pool.replacen(
        "!slot.occupied || slot.generation != lease.generation",
        "!slot.occupied",
        1,
    );
    assert_ne!(pool, broken, "update the stale-read mutation");
    let fixture = include_str!("fixtures/std_stress_pool.hue");
    let local = fixture.replace("use std::alloc::pool;", "use pool;");
    assert_ne!(fixture, local, "update the local pool import");
    check_controls(
        &cli,
        &root,
        "pool",
        [("control", &local, pool, 0), ("stale", &local, &broken, 35)],
    );

    // The helper and wrapper both rule out an extra store. Inject a
    // fault into the caller after the complete removal. This must fail
    // the independent full-row comparison on both backends.
    let buffer = include_str!("../std/src/collections/buffer.hue");
    let fixture = include_str!("fixtures/std_stress_dense.hue");
    let local = fixture.replace(
        "use std::collections::buffer::swap_remove;",
        "use buffer::swap_remove;",
    );
    assert_ne!(fixture, local, "update the local buffer import");
    let broken = local.replacen(
        "let last = count - 1;",
        "if dense.len > 0 { dense.data[0] = 97; } let last = count - 1;",
        1,
    );
    assert_ne!(local, broken, "update the dense removal mutation");
    check_controls(
        &cli,
        &root,
        "buffer",
        [
            ("control", &local, buffer, 0),
            ("clobber", &broken, buffer, 1),
        ],
    );

    // A late fault forces the runner to actually reach the final step
    // of the last schedule and compare a cell outside the replaced slot.
    let mixed = include_str!("fixtures/std_stress_dense_mixed.hue");
    let local = mixed.replace(
        "use std::collections::buffer::swap_remove;",
        "use buffer::swap_remove;",
    );
    assert_ne!(mixed, local);
    let broken = local.replacen(
        "model[count - 1] = value;",
        "model[count - 1] = value; if schedule == 4095 && step == 3 { dense.data[0] = 99; }",
        1,
    );
    assert_ne!(local, broken);
    check_controls(
        &cli,
        &root,
        "buffer",
        [("mixed", &local, buffer, 0), ("late", &broken, buffer, 1)],
    );

    // The method proofs allow constant-folding all comparisons in main.
    // Keep the native oracle separate and prove it sees a stale result
    // when the caller supplies the previous occupant of the reused slot.
    let example = include_str!("../examples/inline_buffer/main.hue");
    let ops = include_str!("../examples/inline_buffer/ops.hue");
    fs::write(
        root.0.join("model.hue"),
        include_str!("../examples/inline_buffer/model.hue"),
    )
    .unwrap();
    let stale = example.replace(
        "compare_values(left, right, reused,",
        "compare_values(left, right, right,",
    );
    assert_ne!(example, stale);
    check_controls(
        &cli,
        &root,
        "ops",
        [("values", example, ops, 0), ("previous", &stale, ops, 2)],
    );

    // Both supplied coordinates are in range. The old occupant is wrong.
    let example = include_str!("../examples/paired_store/main.hue");
    let ops = include_str!("../examples/paired_store/ops.hue");
    fs::write(
        root.0.join("model.hue"),
        include_str!("../examples/paired_store/model.hue"),
    )
    .unwrap();
    let stale = example.replace("stayed, store.selected)", "stayed, 2)");
    assert_ne!(example, stale);
    check_controls(
        &cli,
        &root,
        "ops",
        [("paired", example, ops, 0), ("stale-row", &stale, ops, 3)],
    );
    let model = paired_cases();
    let stale = model.replace("compare_39(store.selected,", "compare_39(1,");
    assert_ne!(model, stale);
    check_controls(
        &cli,
        &root,
        "ops",
        [("all-rows", &model, ops, 0), ("last-row", &stale, ops, 40)],
    );

    // A stale-generation lookup can still be memory-safe. Change only
    // the caller's request, leaving the independent expected input alone.
    let sparse = include_str!("../std/src/collections/sparse.hue");
    let local = include_str!("fixtures/std_stress_sparse.hue")
        .replace("use std::collections::sparse::", "use sparse::");
    let stale = local.replacen(
        "slot: slot, generation: generation",
        "slot: slot, generation: 0",
        1,
    );
    assert_ne!(local, stale);
    check_controls(
        &cli,
        &root,
        "sparse",
        [("keys", &local, sparse, 0), ("stale", &stale, sparse, 21)],
    );

    // Corrupt just the final inverse entry in the caller. Every access
    // is still in bounds. The independently keyed model must notice.
    let ops = include_str!("../examples/sparse_store/ops.hue");
    fs::write(
        root.0.join("model.hue"),
        include_str!("../examples/sparse_store/model.hue"),
    )
    .unwrap();
    fs::write(
        root.0.join("issue.hue"),
        include_str!("../examples/sparse_store/issue.hue"),
    )
    .unwrap();
    let issuance = include_str!("fixtures/std_stress_sparse_issue.hue");
    let rollback = issuance.replace(
        "if store.insert(first, 23)",
        "store.generations.data[slot] = 0; if store.insert(first, 23)",
    );
    let early_retirement = issuance.replace(
        "let last = store.spawn(slot, 44);",
        "store.generations.data[slot] = 4294967296; let last = store.spawn(slot, 44);",
    );
    assert_ne!(issuance, rollback);
    assert_ne!(issuance, early_retirement);
    check_controls(
        &cli,
        &root,
        "ops",
        [
            ("issue", issuance, ops, 0),
            ("rollback", &rollback, ops, 96),
            ("early-retirement", &early_retirement, ops, 103),
        ],
    );
    let model = include_str!("fixtures/std_stress_sparse_store.hue");
    let broken = model.replace(
        "expected[victim] = value;",
        "expected[victim] = value; if schedule == 255 && step == 3 { store.sparse.data[slot] = 4; }",
    );
    assert_ne!(model, broken);
    check_controls(
        &cli,
        &root,
        "ops",
        [("reuse", model, ops, 0), ("stale-index", &broken, ops, 22)],
    );

    // All accesses still fit. An extra caller write hides an unrelated
    // key on the last successful case of the survivor test.
    let rows = include_str!("fixtures/std_stress_sparse_survival.hue");
    let damaged = rows.replace(
        "// Check every original key",
        "if count == 4 && victim == 3 && watch == 2 && split { store.sparse.data[5] = 4; } // Check every original key",
    );
    assert_ne!(rows, damaged);
    check_controls(
        &cli,
        &root,
        "ops",
        [
            ("survival", rows, ops, 0),
            ("hidden-key", &damaged, ops, 23),
        ],
    );

    let refusal = include_str!("fixtures/std_stress_sparse_refusal.hue");
    let changed = refusal.replace("store.insert(tail, 330)", "store.insert(tail, 331)");
    assert_ne!(changed, refusal);
    check_controls(
        &cli,
        &root,
        "ops",
        [
            ("refusal", refusal, ops, 0),
            ("wrong-refusal-value", &changed, ops, 33),
        ],
    );

    let stationary = include_str!("fixtures/std_stress_sparse_stationary.hue");
    let changed = stationary.replace("store.insert(middle, 220)", "store.insert(middle, 221)");
    assert_ne!(stationary, changed);
    check_controls(
        &cli,
        &root,
        "ops",
        [
            ("stationary", stationary, ops, 0),
            ("wrong-stationary-value", &changed, ops, 37),
        ],
    );

    let moving = include_str!("fixtures/std_stress_sparse_moving.hue");
    let changed = moving.replace("store.insert(middle, 220)", "store.insert(middle, 221)");
    assert_ne!(moving, changed);
    check_controls(
        &cli,
        &root,
        "ops",
        [
            ("moving", moving, ops, 0),
            ("wrong-second-move", &changed, ops, 43),
        ],
    );

    let occupied = include_str!("fixtures/std_stress_sparse_occupied.hue");
    let wrong_guard = sparse_mutations::occupied_guard(ops, "==");
    // Exercise the faulty implementation independently of the caller proof.
    let control = occupied
        .lines()
        .filter(|line| !line.contains("#[assert(") || line.contains("watch <"))
        .collect::<Vec<_>>()
        .join("\n")
        .replace(
            "ens: [result == false, (*p).entities.len == old((*p).entities.len)]",
            "",
        );
    check_controls(
        &cli,
        &root,
        "ops",
        [
            ("occupied", occupied, ops, 0),
            // History rejects the repeated generation even with the bad
            // occupancy guard. The newer key rewires the inverse to 666,
            // so the third observation must miss the original key.
            ("missed-occupant", &control, &wrong_guard, 73),
        ],
    );

    let insert = include_str!("fixtures/std_stress_sparse_insert.hue");
    let corrupt = sparse_mutations::overwrite_full(ops);
    let control = insert
        .lines()
        .filter(|line| !line.contains("#[assert(") || line.contains("watch <"))
        .collect::<Vec<_>>()
        .join("\n");
    check_controls(
        &cli,
        &root,
        "ops",
        [
            ("insert", insert, ops, 0),
            ("overwrite-full", &control, &corrupt, 66),
        ],
    );

    let stale = include_str!("fixtures/std_stress_sparse_stale.hue");
    let changed = stale.replace("store.insert(tail, 330)", "store.insert(tail, 331)");
    assert_ne!(stale, changed);
    check_controls(
        &cli,
        &root,
        "ops",
        [
            ("stale", stale, ops, 0),
            ("wrong-stale-tail", &changed, ops, 45),
        ],
    );

    let keyed = include_str!("fixtures/std_stress_sparse_keyed.hue");
    let wrong_generation = sparse_mutations::lookup_generation(ops, "10");
    let wrong_tail = sparse_mutations::wrong_tail_component(ops);
    // The helper's new last row was below the original tail. Exercise
    // the independent runtime oracle without importing observer facts.
    let overwrite_new_tail = ops.replace(
        "self.remove_at(index)",
        "let taken = self.remove_at(index);
        if (*self).components.len > 0 {
            (*self).components.data[(*self).components.len - 1] = taken;
        };
        taken",
    );
    assert_ne!(overwrite_new_tail, ops);
    // Restore the weaker guard. This still meets remove_at's requirements
    // but accepts a tail sharing a third key's slot.
    let stale_tail = ops.replace(
        "if (*self).sparse.data[moved.slot] != last { return None; }",
        "if moved.slot == key.slot { return None; }",
    );
    assert_ne!(stale_tail, ops);
    let clobbered = keyed.replace(
        "// Check all surviving keys.",
        "if layout == 3 && count == 4 && victim == 3 && store.components.len > 1 {
            store.components.data[1] = 77;
        }",
    );
    assert_ne!(clobbered, keyed);
    let stale_write = keyed.replace(
        "// Check the live occupant immediately, before a later removal can mask damage.",
        "if victim < store.components.len { store.components.data[victim] = 77; }",
    );
    assert_ne!(stale_write, keyed);
    check_controls(
        &cli,
        &root,
        "ops",
        [
            ("by-key", keyed, ops, 0),
            ("fixed-generation", keyed, &wrong_generation, 32),
            ("wrong-tail-copy", keyed, &wrong_tail, 32),
            ("overwrite-new-tail", keyed, &overwrite_new_tail, 32),
            ("collision", keyed, &stale_tail, 31),
            ("wrong-component", &clobbered, ops, 32),
            ("stale-write", &stale_write, ops, 32),
        ],
    );
}

// Keep the expected sparse coordinate independent of the implementation.
// Search for the selected entity by identity in a Rust vector after removal.
fn paired_cases() -> String {
    use std::fmt::Write;
    let mut source = String::from("use model::Store;\nuse ops;\n");
    let mut main = String::from("fn main() -> i32 {\n");
    let mut case = 0;
    for len in 1usize..=4 {
        for victim in 0..len {
            for selected in 0..=len {
                let mut rows: Vec<_> = (1..=len).map(|i| (11 * i, 100 * i + 3)).collect();
                let key = selected.checked_sub(1).map(|i| rows[i].0);
                writeln!(
                    source,
                    "fn run_{case}() -> bool {{
                    let mut store: Store<i32>;
                    store.components.len=0; store.selected=0; store.entities.len=0;"
                )
                .unwrap();
                for (id, value) in &rows {
                    writeln!(source, "store.push({id},{value});").unwrap();
                }
                let removed = rows.swap_remove(victim).1;
                let expected = rows
                    .iter()
                    .position(|r| Some(r.0) == key)
                    .map_or(0, |i| i + 1);
                writeln!(
                    source,
                    "store.selected={selected}; let taken=store.remove({victim});"
                )
                .unwrap();
                let mut arguments = String::new();
                let mut parameters = String::new();
                let mut comparisons = String::new();
                for (i, (id, value)) in rows.iter().enumerate() {
                    write!(arguments, ",store.entities.data[{i}],store.read({i})").unwrap();
                    write!(parameters, ",e{i}:u32,c{i}:i32").unwrap();
                    write!(comparisons, " && e{i}=={id} && c{i}=={value}").unwrap();
                }
                writeln!(
                    source,
                    "compare_{case}(store.selected, taken, store.components.len{arguments}) }}
                    fn compare_{case}(actual:usize, removed:i32, count:usize{parameters}) -> bool {{
                    actual=={expected} && removed=={removed} && count=={}{comparisons} }}",
                    rows.len()
                )
                .unwrap();
                writeln!(main, "if !run_{case}() {{ return {}; }}", case + 1).unwrap();
                case += 1;
            }
        }
    }
    assert_eq!(case, 40);
    source + &main + "0 }\n"
}

#[test]
fn verify_every_paired_removal_against_the_vector_model() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/paired_store/main.hue");
    let checked = hue::Session::one_shot().check_edited_entry(
        &path,
        hue::Settings::default(),
        &Default::default(),
        paired_cases(),
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    // Unspecialized generic templates are declarations, not executed bodies.
    // Every instantiated body still has to be independently verified.
    assert!(checked.functions.iter().zip(&checked.summaries).all(|(f,s)|
        s.independently_verified() || (f.signature.type_params > 0
            && s.status == hue::VerificationStatus::Declared && !s.has_assumptions())),
        "non-independent: {:?}", checked.functions.iter().zip(&checked.summaries)
            .filter(|(f,s)| !s.independently_verified() && !(f.signature.type_params > 0
                && s.status == hue::VerificationStatus::Declared && !s.has_assumptions()))
            .map(|(f,s)|(&f.signature.name,s)).collect::<Vec<_>>());
}

#[test]
fn verify_key_removal_against_all_surviving_rows() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/sparse_store/main.hue");
    let checked = hue::Session::one_shot().check_edited_entry(
        &path,
        hue::Settings::default(),
        &Default::default(),
        include_str!("fixtures/std_stress_sparse_keyed.hue").to_owned(),
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    // Unspecialized generic templates are declarations, not executed bodies.
    // Every instantiated body still has to be independently verified.
    assert!(checked.functions.iter().zip(&checked.summaries).all(|(f,s)|
        s.independently_verified() || (f.signature.type_params > 0
            && s.status == hue::VerificationStatus::Declared && !s.has_assumptions())),
        "non-independent: {:?}", checked.functions.iter().zip(&checked.summaries)
            .filter(|(f,s)| !s.independently_verified() && !(f.signature.type_params > 0
                && s.status == hue::VerificationStatus::Declared && !s.has_assumptions()))
            .map(|(f,s)|(&f.signature.name,s)).collect::<Vec<_>>());
}

#[test]
fn sparse_generation_rejects_early_exhaustion_repetition_wrap_and_unchecked_overflow() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("std/src/collections/sparse.hue");
    let source = include_str!("../std/src/collections/sparse.hue").replace("\r\n", "\n");
    let verify = |input| {
        hue::Session::one_shot().check_edited_entry(
            &path,
            hue::Settings::default(),
            &Default::default(),
            input,
        )
    };
    let good = verify(source.clone());
    assert!(good.diagnostics.is_empty(), "{:#?}", good.diagnostics);
    assert!(good.summaries.iter().all(|s| s.independently_verified()));
    for (from, to, code) in [
        ("if last != expected { return None; }", "", "HUE-M009"),
        (
            "if last != expected { return None; }",
            "if last != expected { generations[slot] = expected; return None; }",
            "HUE-M009",
        ),
        ("generations[slot] = fresh;", "", "HUE-M009"),
        (
            "generations[slot] = fresh;",
            "if slot > 0 { generations[0] = fresh; } generations[slot] = fresh;",
            "HUE-M009",
        ),
        (
            "if expected == 4294967295",
            "if expected >= 4294967294",
            "HUE-M009",
        ),
        ("if expected == 4294967295 { return None; }", "", "HUE-M007"),
        ("if last == 4294967295", "if last >= 4294967294", "HUE-M009"),
        ("\n    last + 1\n", "\n    last + 0\n", "HUE-M009"),
        (
            "if last == 4294967295 { return None; }",
            "if last == 4294967295 { return 0; }",
            "HUE-M009",
        ),
        ("if last == 4294967295 { return None; }", "", "HUE-M007"),
    ] {
        assert_eq!(source.matches(from).count(), 1);
        let bad = verify(source.replace(from, to));
        assert!(
            bad.diagnostics.iter().any(|d| d.code == code),
            "{from} -> {to}: {:#?}",
            bad.diagnostics
        );
    }
}

#[test]
fn verify_sparse_issuance_and_terminal_retirement_for_every_slot() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/sparse_store/main.hue");
    let checked = hue::Session::one_shot().check_edited_entry(
        &path,
        hue::Settings::default(),
        &Default::default(),
        include_str!("fixtures/std_stress_sparse_issue.hue").to_owned(),
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    // Unspecialized generic templates are declarations, not executed bodies.
    // Every instantiated body still has to be independently verified.
    assert!(checked.functions.iter().zip(&checked.summaries).all(|(f,s)|
        s.independently_verified() || (f.signature.type_params > 0
            && s.status == hue::VerificationStatus::Declared && !s.has_assumptions())),
        "non-independent: {:?}", checked.functions.iter().zip(&checked.summaries)
            .filter(|(f,s)| !s.independently_verified() && !(f.signature.type_params > 0
                && s.status == hue::VerificationStatus::Declared && !s.has_assumptions()))
            .map(|(f,s)|(&f.signature.name,s)).collect::<Vec<_>>());
}

#[test]
fn verify_all_four_step_generation_schedules_against_the_slot_model() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/sparse_store/main.hue");
    let checked = hue::Session::one_shot().check_edited_entry(
        &path,
        hue::Settings::default(),
        &Default::default(),
        include_str!("fixtures/std_stress_sparse_store.hue").to_owned(),
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    // Unspecialized generic templates are declarations, not executed bodies.
    // Every instantiated body still has to be independently verified.
    assert!(checked.functions.iter().zip(&checked.summaries).all(|(f,s)|
        s.independently_verified() || (f.signature.type_params > 0
            && s.status == hue::VerificationStatus::Declared && !s.has_assumptions())),
        "non-independent: {:?}", checked.functions.iter().zip(&checked.summaries)
            .filter(|(f,s)| !s.independently_verified() && !(f.signature.type_params > 0
                && s.status == hue::VerificationStatus::Declared && !s.has_assumptions()))
            .map(|(f,s)|(&f.signature.name,s)).collect::<Vec<_>>());
}

#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn check_controls<const N: usize>(
    cli: &Path,
    root: &Scratch,
    name: &str,
    cases: [(&str, &str, &str, i32); N],
) {
    for (label, source, module, expected) in cases {
        fs::write(root.0.join("main.hue"), source).unwrap();
        fs::write(root.0.join(format!("{name}.hue")), module).unwrap();
        let verify = Command::new(cli)
            .current_dir(&root.0)
            .args([
                "verify",
                "main.hue",
                "--deny-trust",
                "--deny-unchecked",
                "--clean",
            ])
            .output()
            .unwrap();
        assert!(
            verify.status.success(),
            "{label}: {} {}",
            String::from_utf8_lossy(&verify.stdout),
            String::from_utf8_lossy(&verify.stderr)
        );
        for backend in ["c", "cranelift"] {
            let exe = root.0.join(format!("{name}-{label}-{backend}.exe"));
            let build = Command::new(cli)
                .current_dir(&root.0)
                .args([
                    "build",
                    "main.hue",
                    "--backend",
                    backend,
                    "--clean",
                    "--release",
                    "--out",
                ])
                .arg(&exe)
                .output()
                .unwrap();
            assert!(
                build.status.success(),
                "{label}/{backend}: {} {}",
                String::from_utf8_lossy(&build.stdout),
                String::from_utf8_lossy(&build.stderr)
            );
            let run = Command::new(&exe).current_dir(&root.0).status().unwrap();
            assert_eq!(run.code(), Some(expected), "{label}/{backend}: {run}");
            eprintln!("{name}-{label}-{backend} exit {expected} as expected");
        }
    }
}
