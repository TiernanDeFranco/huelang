use hue::{Check, Session, Settings};
use std::{
    fmt::Write as _,
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "hue-data-stack-{}-{}.hue",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        ));
        fs::write(&path, source).unwrap();
        Self(path)
    }

    fn check(&self) -> Check {
        Session::default().check(&self.0, Settings::default())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn verify(source: &str) -> Check {
    Fixture::new(source).check()
}

#[test]
fn independent_growth_keeps_overlapping_views_and_reuses_capacity() {
    let result = verify(
        r"
        fn f(flag: bool) {
            let mut a: [i32] = data_stack(2);
            let mut b: [u32] = [3];
            a.push(10);
            let view = a[0..1];
            let alias = &mut a[0];
            if flag {
                b.push(4);
            }
            a.push(20);
            let full = a.try_push(30);
            #[assert(!full)];
            #[assert(a.len() == a.capacity())];
            #[assert(a.capacity() == 2)];
            #[assert(view.len() == 1)];
            *alias = 7;
            #[assert(view[0] == 7)];
            #[assert(a[1] == 20)];
            #[assert(b[0] == 3)];

            let popped = a.pop();
            #[assert(popped != None)];
            #[assert(popped.inner() == 20)];
            let fresh = a[0..1];
            #[assert(fresh[0] == 7)];
            let last = a.pop();
            #[assert(last.inner() == 7)];
            let empty = a[0..0];
            let missing = a.pop();
            #[assert(missing == None)];
            #[assert(empty.len() == 0)];
            let pushed = a.try_push(41);
            #[assert(pushed)];
            #[assert(a[0] == 41)];
        }
        ",
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    assert!(result.reports.iter().all(|report| {
        report.allocation_origin.is_none() && !report.reached_resize && !report.reached_deallocation
    }));
}

#[test]
fn rejects_overflow_and_access_beyond_initialized_prefix() {
    for (source, code, message) in [
        (
            "fn f() { let mut a: [i32] = data_stack(1); a.push(1); a.push(2); }",
            "HUE-M040",
            "reserved capacity",
        ),
        (
            "fn f() { let mut a: [i32] = data_stack(2); a.push(1); a[1]; }",
            "HUE-M001",
            "data-stack array",
        ),
        (
            "fn f() { let mut a: [i32] = data_stack(2); a.push(1); let view = a[0..1]; a.push(2); view[1]; }",
            "HUE-M001",
            "slice",
        ),
        (
            "fn f() { let mut a: [i32] = data_stack(2); let missing = a.pop(); missing.inner(); }",
            "HUE-M006",
            "Optional extraction",
        ),
    ] {
        let result = verify(source);
        let error = &result.diagnostics[0];
        assert_eq!(error.code, code, "{source}: {:#?}", result.diagnostics);
        assert_eq!(error.status.as_deref(), Some("VIOLATION"));
        assert!(error.message.contains(message), "{error:#?}");
        assert!(!error.required.is_empty() && !error.help.is_empty());
    }
}

#[test]
fn unknown_data_stack_bounds_are_rejected() {
    let result = verify("fn f(i: usize) -> i32 { let a: [i32] = [1]; a[i] }");
    let error = &result.diagnostics[0];
    assert_eq!(error.code, "HUE-M001", "{:#?}", result.diagnostics);
    assert_eq!(error.status.as_deref(), Some("UNPROVEN"));
}

#[test]
fn pop_and_scope_exit_invalidate_views_with_history() {
    for (source, event) in [
        (
            "fn f() { let mut a: [i32] = [3, 7]; let view = a[0..1]; a.pop(); a.push(8); view[0]; }",
            "pop invalidated",
        ),
        (
            "fn f() { let view = { let a: [i32] = [3]; a[0..1] }; view[0]; }",
            "backing lifetime ended",
        ),
        (
            "fn f() { let mut a: [i32] = [3]; let ptr = &a[0]; a.pop(); *ptr; }",
            "pop invalidated",
        ),
    ] {
        let result = verify(source);
        let error = &result.diagnostics[0];
        assert_eq!(
            error.code, "HUE-M003",
            "{source}: {:#?}",
            result.diagnostics
        );
        assert_eq!(error.status.as_deref(), Some("VIOLATION"));
        for fragment in ["originated", "created", event] {
            assert!(
                error
                    .related
                    .iter()
                    .any(|note| note.message.contains(fragment)),
                "{fragment} missing from {error:#?}"
            );
        }
    }
}

#[test]
fn local_loop_checks_each_reachable_length_and_try_push_branch() {
    let result = verify(
        r"
        fn fill(flag: bool) {
            let mut a: [usize] = data_stack(3);
            for i in 0..3 {
                if !a.try_push(i) {
                    #[assert(false)];
                }
            }
            #[assert(a.len() == 3 && a[2] == 2)];
            if a.try_push(9) {
                #[assert(false)];
            }
            if flag {
                a.pop();
            }
            #[assert(a.len() >= 2)];
        }
        ",
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

#[test]
fn structural_and_alias_mutations_on_one_path_discard_stale_facts() {
    let source = r"
        fn stale(flag: bool) {
            let mut a: [i32] = [1, 2];
            let stale = a[0..1];
            if flag { a.pop(); }
            stale[0];
        }
    ";
    let result = verify(source);
    let error = &result.diagnostics[0];
    assert_eq!(error.code, "HUE-M003", "{:#?}", result.diagnostics);
    assert!(
        error
            .related
            .iter()
            .any(|note| note.message.contains("pop invalidated"))
    );

    let source = r"
        fn stale() {
            let mut a: [i32] = [1, 2];
            let left = a[0..2];
            let right = a[1..2];
            #[assert(left[1] == 2)];
            right[0] = 7;
            #[assert(left[1] == 2)];
        }
    ";
    let result = verify(source);
    let error = &result.diagnostics[0];
    assert_eq!(error.code, "HUE-M009", "{:#?}", result.diagnostics);
    assert_eq!(error.status.as_deref(), Some("VIOLATION"));
    assert!(
        error
            .related
            .iter()
            .any(|note| note.message.contains("last written"))
    );
}

#[test]
fn short_push_pop_sequences_match_a_bounded_array_model() {
    const STEPS: usize = 4;
    let mut source = String::new();
    for capacity in 1..=3 {
        for mask in 0..(1 << STEPS) {
            writeln!(
                source,
                "fn sequence_{capacity}_{mask}() {{ let mut array: [usize] = data_stack({capacity});",
            )
            .unwrap();
            let mut expected = Vec::new();
            for value in 0..STEPS {
                if mask & (1 << value) != 0 {
                    let can_push = expected.len() < capacity;
                    if can_push {
                        expected.push(value);
                    }
                    writeln!(
                        source,
                        "let pushed = array.try_push({value}); #[assert(pushed == {can_push})];",
                    )
                    .unwrap();
                } else {
                    source.push_str("let popped = array.pop();");
                    if let Some(value) = expected.pop() {
                        writeln!(source, "#[assert(popped.inner() == {value})];").unwrap();
                    } else {
                        source.push_str("#[assert(popped == None)];");
                    }
                }
                writeln!(source, "#[assert(array.len() == {})];", expected.len()).unwrap();
                for (index, element) in expected.iter().enumerate() {
                    writeln!(source, "#[assert(array[{index}] == {element})];").unwrap();
                }
            }
            source.push_str("}\n");
        }
    }
    let result = verify(&source);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

#[test]
fn nested_iteration_checks_appends_after_each_bound_change() {
    let accepted = r"
        fn main() {
            let mut a: [usize] = data_stack(4);
            for i in 0..2 {
                for j in 0..2 {
                    a.push(i + j);
                }
            }
            #[assert(a.len() == 4)];
            #[assert(a[0] == 0 && a[1] == 1 && a[2] == 1 && a[3] == 2)];
            a.push(a.pop().inner());
            #[assert(a.len() == 4 && a[3] == 2)];
        }
    ";
    let result = verify(accepted);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);

    let reduced = accepted.replace("data_stack(4)", "data_stack(3)");
    let result = verify(&reduced);
    let error = &result.diagnostics[0];
    assert_eq!(error.code, "HUE-M040", "{:#?}", result.diagnostics);
    assert_eq!(error.status.as_deref(), Some("VIOLATION"));
    assert!(error.known.iter().any(|fact| fact.contains(".len() == 3")));
}

#[test]
fn a_view_can_cross_a_checked_call_when_its_region_stays_live() {
    let result = verify(
        r"
        fn replace(view: &mut [i32])
            req: [view.len() > 0]
        { view[0] = 11; }

        fn main() {
            let mut a: [i32] = [2, 3, 4];
            let write = a[1..2];
            replace(write);
            #[assert(a[0] == 2 && a[2] == 4)];
        }
        ",
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
}

#[test]
fn returned_raw_addresses_carry_no_data_stack_access_permission() {
    let address = "fn address() -> ^i32 { let a: [i32] = [1]; return ^a[0]; }";
    let result = verify(address);
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);

    let source = format!("{address} fn main() {{ let p = address(); if !p.is_null() {{ *p; }} }}");
    let result = verify(&source);
    let error = &result.diagnostics[0];
    assert_eq!(error.code, "HUE-M021", "{:#?}", result.diagnostics);
    assert!(error.message.contains("verified provenance"));
    assert_ne!(error.status.as_deref(), Some("PROVEN"));

    let result = verify("fn leak() -> &[i32] { let a: [i32] = [1]; a[0..1] }");
    assert_eq!(result.diagnostics[0].code, "HUE-M004");
}

#[test]
fn built_in_array_clear_preserves_capacity_but_invalidates_nonempty_views() {
    let result=verify(include_str!("fixtures/array_clear.hue"));
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    assert!(hue::native::emit(&result).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(hue::native::emit_cranelift(&result,true,false).is_ok());
    let retained=verify("fn main()->i32{let mut a:[i32]=data_stack(2);let empty=a[0..0];a.clear();#[assert(empty.len()==0)];0}");
    assert!(retained.diagnostics.is_empty(),"{:#?}",retained.diagnostics);
    for (src,code) in [
        ("fn main()->i32{let mut a:[i32]=data_stack(2);a.push(1);let old=a[0..1];a.clear();old[0]}","HUE-M003"),
        ("@fn main()->i32{let mut a:@[i32]=@[];if !a.try_push@(1){return 0;}let old=a[0..1];a.clear();old[0]}","HUE-M003"),
        ("fn main()->i32{let a:[i32]=data_stack(2);a.clear();0}","HUE-T005"),
    ] {let failed=verify(src);assert!(failed.diagnostics.iter().any(|d|d.code==code),"{src}: {:#?}",failed.diagnostics);}
}
#[test]
fn built_in_array_truncate_clamps_and_invalidates_only_possible_shrink() {
    let result=verify(include_str!("fixtures/array_truncate.hue"));
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    assert!(hue::native::emit(&result).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(hue::native::emit_cranelift(&result,true,false).is_ok());
    let bounded=verify("fn f(n:usize) req:[n<=9] {let mut a:[i32]=[1,2,3];a.truncate(n);#[assert(a.len()<=n&&a.len()<=3)];} fn main(){f(2);}");
    assert!(bounded.diagnostics.is_empty(),"{:#?}",bounded.diagnostics);
    let symbolic=verify("fn f(n:usize) req:[n<=8] {let mut a:[usize]=data_stack(8);for i in 0..n{a.push(i);}let old=a[0..a.len()];a.truncate(a.len());#[assert(old.len()==a.len())];let len=a.len();a.truncate(len);#[assert(a.len()==len)];} fn main(){f(4);}");
    assert!(symbolic.diagnostics.is_empty(),"{:#?}",symbolic.diagnostics);
    for (src,code) in [
        ("fn main()->i32{let mut a:[i32]=[1,2];let old=a[0..2];a.truncate(1);old[0]}","HUE-M003"),
        ("@fn main()->i32{let mut a:@[i32]=@[];if !a.try_push@(1){return 0;}if !a.try_push@(2){return 0;}let old=a[0..2];a.truncate(1);old[0]}","HUE-M003"),
        ("fn main()->i32{let mut a:[i32]=[1,2];a.truncate(1);a[1]}","HUE-M001"),
        ("fn main()->i32{let a:[i32]=[1,2];a.truncate(1);0}","HUE-T005"),
    ] {let failed=verify(src);assert!(failed.diagnostics.iter().any(|d|d.code==code),"{src}: {:#?}",failed.diagnostics);}
}
#[test]
fn ordered_array_remove_preserves_prefix_and_invalidates_only_possible_mutation(){
    let result=verify(include_str!("fixtures/array_remove.hue"));
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    assert!(hue::native::emit(&result).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(hue::native::emit_cranelift(&result,true,false).is_ok());
    for (src,code) in [
        ("fn main()->i32{let mut a:[i32]=[1,2];let old=a[0..2];a.remove(1);old[0]}","HUE-M003"),
        ("@fn main()->i32{let mut a:@[i32]=@[];if !a.try_push@(1){return 0;}if !a.try_push@(2){return 0;}let old=a[0..2];a.remove(1);old[0]}","HUE-M003"),
        ("fn main()->i32{let mut a:[i32]=[1,2];a.remove(0);a[1]}","HUE-M001"),
        ("fn main()->i32{let a:[i32]=[1,2];a.remove(0);0}","HUE-T005"),
    ]{let failed=verify(src);assert!(failed.diagnostics.iter().any(|d|d.code==code),"{src}: {:#?}",failed.diagnostics);}
}
