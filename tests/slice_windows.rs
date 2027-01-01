use hue::{Check, Session, Settings};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicUsize, Ordering},
};

struct SourceFile(PathBuf);

impl SourceFile {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        Self(std::env::temp_dir().join(format!(
            "hue-slice-windows-{}-{}.hue",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
        )))
    }

    fn write(&self, source: &str) {
        fs::write(&self.0, source).unwrap();
    }
}

impl Drop for SourceFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn check(source: &str, assume_allocation_success: bool) -> Check {
    let file = SourceFile::new();
    file.write(source);
    Session::default().check(
        &file.0,
        Settings {
            assume_allocation_success,
        },
    )
}

#[test]
fn overlapping_views_update_one_backing_and_arena_helpers_are_verified() {
    for example in ["slice_aliases.hue", "slice_arena.hue"] {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("examples/valid")
            .join(example);
        let checked = Session::default().check(&path, Settings::default());
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    }
}

#[test]
fn dynamic_slice_bounds_require_evidence_and_are_relative_to_the_view() {
    let accepted = r"
        fn read_tail(data: &[i32], start: usize, end: usize) -> i32
            req: [start < end, end <= data.len()]
        { let tail = data[start..end]; tail[0] }

        fn use_prefix(data: &mut [i32], n: usize) {
            if n > 0 && n <= data.len() {
                let prefix = data[0..n];
                prefix[0] = 9;
            }
        }

        fn empty() { let data = [1, 2]; let empty = data[2..2]; #[assert(empty.len() == 0)]; }
    ";
    let checked = check(accepted, false);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);

    for (source, message, status) in [
        (
            "fn f() { let a = [1, 2, 3, 4]; let v = a[1..3]; v[2]; }",
            "Index 2",
            "VIOLATION",
        ),
        (
            "fn f() { let a = [1, 2]; let v = a[2..1]; }",
            "Slice range is outside",
            "VIOLATION",
        ),
        (
            "fn f() { let a = [1, 2]; let v = a[0..3]; }",
            "Slice range is outside",
            "VIOLATION",
        ),
        (
            "fn f(n: usize) { let a = [1, 2]; let v = a[0..n]; }",
            "Slice range cannot be proven",
            "UNPROVEN",
        ),
        (
            "fn f(i: usize) { let a = [1, 2, 3]; let v = a[1..2]; v[i]; }",
            "Array access cannot be proven",
            "UNPROVEN",
        ),
    ] {
        let checked = check(source, false);
        let error = &checked.diagnostics[0];
        assert_eq!(error.code, "HUE-M001", "{source}: {error:#?}");
        assert_eq!(error.status.as_deref(), Some(status));
        assert!(error.message.contains(message));
        assert!(!error.required.is_empty() && !error.help.is_empty());
    }
}

#[test]
fn invalidated_views_report_storage_creation_and_its_end() {
    for (source, event, heap) in [
        (
            "fn f() { let view = { let a = [1, 2]; a[0..1] }; view[0]; }",
            "lexical scope",
            false,
        ),
        (
            "@fn f() { let mut a = @[1, 2]; let view = a[0..1]; a.push@(3); view[0]; }",
            "relocated",
            true,
        ),
        (
            "@fn f() { let a = @[1, 2]; let view = a[0..1]; ~a; view[0]; }",
            "destroyed",
            true,
        ),
    ] {
        let checked = check(source, heap);
        let error = &checked.diagnostics[0];
        assert_eq!(error.code, "HUE-M003", "{source}: {error:#?}");
        assert_eq!(error.status.as_deref(), Some("VIOLATION"));
        assert!(
            error
                .related
                .iter()
                .any(|related| related.message.contains("originated"))
        );
        assert!(
            error
                .related
                .iter()
                .any(|related| related.message.contains("created"))
        );
        assert!(
            error
                .related
                .iter()
                .any(|related| related.message.contains(event))
        );
    }
    let checked = check("fn f() { let mut a: [i32; 2]; let view = a[0..1]; }", false);
    assert_eq!(checked.diagnostics[0].code, "HUE-M002");
}

#[test]
fn write_permissions_and_mutation_facts_follow_the_backing() {
    let checked = check(
        r"
        fn write(view: &mut [i32]) req: [view.len() > 0] { view[0] = 9; }
        fn f() {
            let a = [1, 2, 3, 4];
            let narrow = a[1..3];
            let read: &[i32] = a[0..2];
            let snapshot = read[1];
            write(narrow);
            #[assert(a[0] == 1 && a[3] == 4 && snapshot == 2)];
            #[assert(read[1] == 2)];
        }
    ",
        false,
    );
    assert_eq!(checked.diagnostics.len(), 1, "{:#?}", checked.diagnostics);
    let error = &checked.diagnostics[0];
    assert_eq!(error.status.as_deref(), Some("UNPROVEN"));
    assert!(error.message.contains("assertion"));
    assert!(
        error
            .related
            .iter()
            .any(|related| related.message.contains("written"))
    );

    let checked = check(
        "fn f(data: &[i32; 4]) { let read = data[0..3]; let nested = read[1..2]; nested[0] = 0; }",
        false,
    );
    assert_eq!(checked.diagnostics[0].code, "HUE-T005");

    let checked = check("fn f() { let a = [1, 2]; a[0] = 0; }", false);
    assert_eq!(checked.diagnostics[0].code, "HUE-T005");

    let checked = check(
        "fn f() { let a = [1, 2]; let left = a[0..2]; let right = a[1..2]; std::thread::spawn(left, right); }",
        false,
    );
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|error| error.message.contains("spawn") || error.message.contains("thread"))
    );
}

#[test]
fn range_view_requires_a_proven_callee_bound() {
    let checked = check(
        r"
        fn get(data: &[i32], i: usize) -> i32 req: [i < data.len()] { data[i] }
        fn use_view(i: usize) {
            let a = [1, 2, 3];
            let view: &[i32] = a[1..2];
            get(view, i);
        }
    ",
        false,
    );
    assert_eq!(checked.diagnostics[0].code, "HUE-M009");
    assert_eq!(checked.diagnostics[0].status.as_deref(), Some("UNPROVEN"));
}

#[test]
fn foreign_read_checks_view_length_and_cache_edits_recheck_bounds() {
    let file = SourceFile::new();
    let source = r"
        #[trust(read_noalloc(data, count))]
        ffi fn read(data: ^i32, count: usize);
        fn f() { let a = [1, 2, 3, 4]; let view: &[i32] = a[2..4]; read(view, COUNT); }
    ";
    let settings = Settings::default();
    let mut session = Session::default();
    file.write(&source.replace("COUNT", "2"));
    assert!(session.check(&file.0, settings).diagnostics.is_empty());
    file.write(&source.replace("COUNT", "3"));
    let edited = session.check(&file.0, settings);
    let clean = Session::default().check(&file.0, settings);
    assert_eq!(edited.diagnostics, clean.diagnostics);
    assert_eq!(edited.diagnostics[0].code, "HUE-F006");
    assert_eq!(edited.diagnostics[0].status.as_deref(), Some("VIOLATION"));
}

#[test]
fn a_checked_subtraction_keeps_its_identity_as_a_slice_length() {
    let source = r#"
        use std::array::get;
        fn direct(data: &[i32], i: usize) -> i32
            req: [data.len() > 1, i < data.len() - 1]
        {
            let slice = data[1..data.len()];
            #[assert(slice.len() == data.len() - 1)];
            slice[i]
        }
        fn helper(data: &[i32], i: usize) -> i32
            req: [data.len() > 1, i < data.len() - 1]
        { get(data[1..data.len()], i) }
        fn two(data: &[i32], i: usize) -> i32
            req: [data.len() > 2, i < data.len() - 2]
        { data[2..data.len()][i] }
        fn main() -> i32 {
            let data = [3, 7, 9];
            if direct(&data,0) == 7 && helper(&data,1) == 9 && two(&data,0) == 9 { 0 } else { 1 }
        }
    "#;
    let checked = check(source, false);
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
}

#[test]
fn an_existing_length_term_cannot_validate_another_slice() {
    for source in [
        "fn f(a:&[i32],i:usize)->i32 req:[a.len()>2,i<a.len()-1] {a[2..a.len()][i]}",
        "fn f(a:&[i32],b:&[i32],i:usize)->i32 req:[a.len()>1,b.len()>1,i<a.len()-1] {b[1..b.len()][i]}",
        "fn f(a:&[i32],i:usize)->i32 req:[a.len()>2,i<a.len()-1] {a[1..a.len()-1][i]}",
        "fn f(a:&[i32],i:usize)->i32 req:[a.len()>1,i<=a.len()-1] {a[1..a.len()][i]}",
        "fn f(a:&[i32],i:usize)->i32 req:[a.len()>0,i<a.len()] {a[1..a.len()][i]}",
    ] {
        let checked = check(source, false);
        assert!(checked.diagnostics.iter().any(|d| d.code == "HUE-M001"), "{source}: {:#?}", checked.diagnostics);
    }
}