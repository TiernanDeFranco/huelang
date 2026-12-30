use hue::{Check, Session, Settings, native};
use std::path::Path;

const SOURCE: &str = include_str!("../examples/runtime_requirements/main.hue");

fn check(source: &str) -> Check {
    Session::one_shot().check_edited_entry(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/runtime_requirements/main.hue"),
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

fn definition(c: &str, id: usize) -> &str {
    let marker = format!(" hue_f{id}(");
    let rest = c
        .match_indices(&marker)
        .find_map(|(start, marker)| {
            let rest = &c[start + marker.len()..];
            let (signature, _) = rest.split_once('\n')?;
            signature.ends_with(" {").then_some(rest)
        })
        .unwrap();
    rest.split_once("\n}\n}\n").unwrap().0
}

#[test]
fn runtime_guard_keeps_fallback_and_specializes_proven_callers() {
    let checked = check(SOURCE);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let source = native::emit_with_limit(&checked, 1).unwrap();
    let c = source.units.join("\n");
    let id = |name: &str| {
        checked
            .functions
            .iter()
            .position(|f| f.signature.name == name)
            .unwrap()
    };
    let guarded = id("get");
    let caller = id("from_input");
    let main = id("main");
    assert!(definition(&c, guarded).contains(".len"));
    assert!(definition(&c, caller).contains(&format!("hue_f{guarded}(")));
    assert!(!definition(&c, main).contains(&format!("hue_f{guarded}(")));
    let first_specialization = checked.functions.len();
    let specialized = definition(&c, first_specialization);
    assert!(specialized.contains(".data["));
    assert!(!specialized.contains(".len"));
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    assert!(native::emit_cranelift(&checked, false, false).is_ok());
}

#[test]
fn a_checked_requirement_does_not_waive_independent_memory_obligations() {
    let bad = check(&SOURCE.replace("i < xs.len()", "i <= xs.len()"));
    assert!(
        bad.diagnostics
            .iter()
            .any(|d| matches!(d.code.as_str(), "HUE-M001" | "HUE-M009")),
        "{:#?}",
        bad.diagnostics
    );
    assert!(native::emit(&bad).is_err());
}

#[test]
fn a_checked_requirement_cannot_hide_a_false_postcondition_on_failure() {
    let bad = check(&SOURCE.replace(
        "else { return false; }",
        "else { return false; } ens: [result]",
    ));
    assert!(!bad.diagnostics.is_empty());
    assert!(native::emit(&bad).is_err());
}

#[test]
fn panic_is_an_exit_not_a_proof_waiver() {
    let guarded = SOURCE.replace("else { return false; }", "else panic");
    let checked = check(&guarded);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let c = native::emit_with_limit(&checked, 1)
        .unwrap()
        .units
        .join("\n");
    let id = checked
        .functions
        .iter()
        .position(|f| f.signature.name == "write_first_half")
        .unwrap();
    assert!(definition(&c, id).contains("abort()"));
    let bad = check(&guarded.replace("i < 2", "i <= 4"));
    assert!(!bad.diagnostics.is_empty());
}

#[test]
fn deliberate_local_checks_refine_only_the_continuing_path() {
    let source = r#"
        fn read(xs: &[i32; 4], i: usize) -> i32 {
            #[check(i < 4)];
            #[assert(i < 4)];
            (*xs)[i]
        }
        fn main() -> i32 {
            let a: [i32; 4] = [0,1,2,3];
            read(&a, 0)
        }
    "#;
    for known in [false, true] {
        let source = if known {
            source.replace(
                "-> i32 {\n            #check",
                "-> i32 req: [i < 4] {\n            #check",
            )
        } else {
            source.to_string()
        };
        let checked = check(&source);
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        let c = native::emit_with_limit(&checked, 1)
            .unwrap()
            .units
            .join("\n");
        assert_eq!(c.contains("abort()"), !known, "{c}");
        #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
        for release in [false, true] {
            let ir = native::emit_cranelift(&checked, release, true)
                .unwrap()
                .code
                .ir
                .unwrap();
            assert_eq!(ir.contains("trap user1"), !known, "{ir}");
        }
    }
    for bad in [
        source.replace("#[check(i < 4)];", "#[check(i <= 4)];"),
        source.replace("#[check(i < 4)];", "#[check((*xs)[i] == 1)];"),
        source.replace("#[check(i < 4)];", "#[check(i)];"),
        source.replace("#[check(i < 4)];", "if i == 0 { #[check(i < 4)]; }"),
        "contract False(x: usize) ens: [x < 4] { #[check(x < 4)]; }".into(),
        "fn staged() { let x = #{ #[check(true)]; 1 }; }".into(),
    ] {
        let checked = check(&bad);
        assert!(!checked.diagnostics.is_empty(), "{bad}");
        assert!(native::emit(&checked).is_err());
    }
}
