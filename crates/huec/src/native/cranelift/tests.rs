use crate::{Session, Settings, native};
use std::{
    fs,
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

fn checked(source: &str, settings: Settings) -> crate::Check {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let nonce = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "hue-clif-{}-{nonce}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    fs::create_dir(&dir).unwrap();
    let path = dir.join("main.hue");
    fs::write(&path, source).unwrap();
    let result = Session::default().check(&path, settings);
    fs::remove_file(path).unwrap();
    fs::remove_dir(dir).unwrap();
    result
}

#[test]
fn scalar_sqrt_and_abs_lower_without_vector_storage() {
    let result=checked(r"
        fn square_root(x:f32)->f32{x.sqrt()}
        fn absolute(x:f64)->f64{x.abs()}
        fn finite(x:f32)->bool{x.is_finite()}
        fn main()->i32 {
            if square_root(4.0)!=2.0 || absolute(-1.0)!=1.0 || !finite(3.0) {return 1;}
            0
        }
    ",Settings::default());
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    let native=native::emit_cranelift(&result,false,true).unwrap();
    let ir=native.code.ir.unwrap();
    for (name,op) in [("square_root","sqrt.f32"),("absolute","fabs.f64"),("finite","bitcast.i32")] {
        let body=ir.split_once(&format!("; {name} (")).unwrap().1.split("\n; ").next().unwrap();
        assert!(body.contains(op) && !body.contains("explicit_slot") && !body.contains("stack_addr"),"{body}");
    }
}

#[test]
fn proof_removes_a_branch_but_keeps_a_needed_guard() {
    let result = checked(
        r#"
        fn get(a: &[i32], i: usize) -> i32 req: [i < a.len()] {
            if i < a.len() { return a[i]; }
            0
        }
        fn guarded(a: &[i32], i: usize) -> i32 {
            if i < a.len() { return a[i]; }
            0
        }
        fn main() -> i32 {
            let data = [18, 42];
            get(&data, 1);
            guarded(&data, 10)
        }
        "#,
        Settings::default(),
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let native = native::emit_cranelift(&result, false, true).unwrap();
    assert!(!native.code.bytes.is_empty());
    let ir = native.code.ir.unwrap();
    let body = |name: &str| {
        ir.split_once(&format!("; {name} ("))
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap()
    };
    let proven = body("get");
    let guarded = body("guarded");
    assert!(
        proven.contains("load.i32") && !proven.contains("brif"),
        "{proven}"
    );
    assert!(
        guarded.contains("load.i32") && guarded.contains("brif"),
        "{guarded}"
    );
    assert!(!proven.contains("explicit_slot") && !guarded.contains("explicit_slot"));
}

#[test]
fn bounded_data_stacks_use_independent_aligned_frame_or_bss_storage() {
    use cranelift_object::object::{File, Object, ObjectSection, ObjectSymbol, SectionKind};

    let source = r#"
        fn main() -> i32 {
            let mut left: [i32] = [10];
            let mut right: [u64] = data_stack(4);
            left.push(42);
            right.push(12);
            #[assert(right.capacity() == 4)];
            let view = left[1..2];
            view[0]
        }
        "#;
    let result = checked(source, Settings::default());
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let native = native::emit_cranelift(&result, false, true).unwrap();
    let without_assert = checked(
        &source.replace("#[assert(right.capacity() == 4)];", ""),
        Settings::default(),
    );
    let erased = native::emit_cranelift(&without_assert, false, true).unwrap();
    assert_eq!(native.code.bytes, erased.code.bytes);
    assert_eq!(native.code.ir, erased.code.ir);
    let ir = native.code.ir.unwrap();
    let frame=result.project.native_virtual_data_stacks();
    assert!(ir.contains("store") && !ir.contains("brif"),"{ir}");
    if frame {
        assert!(ir.contains("explicit_slot 8, align = 4")
            && ir.contains("explicit_slot 32, align = 8")
            && !ir.contains("symbol_value"),"{ir}");
    } else {
        assert!(ir.contains("symbol_value") && !ir.contains("explicit_slot"),"{ir}");
    }

    let object = File::parse(native.code.bytes.as_slice()).unwrap();
    let mut regions = Vec::new();
    for symbol in object.symbols() {
        let name = symbol.name().unwrap_or_default();
        assert!(!matches!(name, "malloc" | "realloc" | "free"));
        if name.starts_with("hue_data_stack_") {
            let section = object
                .section_by_index(symbol.section_index().unwrap())
                .unwrap();
            assert_eq!(section.kind(), SectionKind::UninitializedData);
            assert!(section.data().unwrap().is_empty());
            assert!(symbol.is_local());
            regions.push((name, symbol.address(), section.align()));
        }
    }
    assert_eq!(regions.len(), if frame {0}else{2}, "{regions:#?}");
    regions.sort_unstable();
    for ((_, address, section_align), align) in regions.into_iter().zip([4, 8]) {
        assert_eq!(address % align, 0);
        assert!(section_align >= align);
    }
}

#[test]
fn pools_equal_c_string_literals_across_functions() {
    use cranelift_object::object::{File, Object, ObjectSection, SectionKind};

    let result = checked(
        r#"
        use std::ffi::CStr;
        trusted ffi fn inspect(text: &CStr) effects: [Read(text)];
        fn other() {
            inspect(CStr::literal("asset élán"));
        }
        fn main() {
            inspect(CStr::literal("asset élán"));
            other();
            inspect(CStr::literal("asset élán backup"));
        }
        "#,
        Settings::default(),
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let native = native::emit_cranelift(&result, false, false).unwrap();
    let object = File::parse(native.code.bytes.as_slice()).unwrap();
    let mut data: Vec<_> = object
        .sections()
        .filter(|section| section.kind() == SectionKind::ReadOnlyData)
        .flat_map(|section| section.data().unwrap().split_inclusive(|byte| *byte == 0))
        .filter(|bytes| *bytes != [0])
        .collect();
    data.sort_unstable();
    assert_eq!(
        data,
        ["asset élán\0".as_bytes(), "asset élán backup\0".as_bytes()]
    );
}

#[test]
fn preserves_nonexclusive_provenance_and_erases_proof_operations() {
    let source = r#"
        fn main() -> i32 {
            let mut slot: i32;
            let address = ^mut slot;
            #[assert(Uninitialized(address, 1))];
            init(address, 42);
            let writable = address.as_mut();
            let readable = address.as_ref();
            *writable = 23;
            #[assert(Initialized(address, 1))];
            *readable
        }
    "#;
    let keep = checked(source, Settings::default());
    let drop = checked(
        &source
            .replace("#[assert(Uninitialized(address, 1))];", "")
            .replace("#[assert(Initialized(address, 1))];", ""),
        Settings::default(),
    );
    let first = native::emit_cranelift(&keep, false, true).unwrap();
    let second = native::emit_cranelift(&drop, false, true).unwrap();
    assert_eq!(first.code.ir, second.code.ir);
    assert_eq!(first.code.bytes, second.code.bytes);
    let ir = first.code.ir.unwrap();
    assert!(ir.contains("explicit_slot") && ir.contains("store"), "{ir}");
}

#[test]
fn compiles_concrete_generic_values_and_indirect_calls() {
    let result = checked(
        r#"
        struct Pair { left: i32, right: i32 }
        fn identity<T: Copy>(value: T) -> T { value }
        fn first() -> i32 { 18 }
        fn main() -> i32 {
            let callback: fn() -> i32 = first;
            let item = Pair { left: callback(), right: 8 };
            let copied = identity(item);
            copied.left
        }
        "#,
        Settings::default(),
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let native = native::emit_cranelift(&result, false, true).unwrap();
    let ir = native.code.ir.unwrap();
    assert!(
        ir.contains("call_indirect") && ir.contains("; identity "),
        "{ir}"
    );
}

#[test]
fn rejects_proof_errors_and_unverified_allocation_before_emission() {
    let result = checked("fn main() -> i32 { 1 / 0 }", Settings::default());
    let error = native::emit_cranelift(&result, false, false).err().unwrap();
    assert_eq!(error.code, "HUE-M007");
    let result = checked(
        "@fn main() -> i32 { let owner = @42; *owner }",
        Settings {
            assume_allocation_success: true,
        },
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let error = native::emit_cranelift(&result, false, false).err().unwrap();
    assert_eq!(error.code, "HUE-N002");
}

#[test]
fn scalar_rounding_does_not_materialize_vector_storage(){
    let result=checked("fn rounding(x:f64)->f64{x.round_ties_even()} fn main()->i32{if rounding(1.5)==2.0{0}else{1}}",Settings::default());
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    let ir=native::emit_cranelift(&result,false,true).unwrap().code.ir.unwrap();
    let body=ir.split_once("; rounding (").unwrap().1.split("\n; ").next().unwrap();
    assert!(body.contains("bitcast.i64")&&!body.contains("stack_addr")&&!body.contains("explicit_slot"),"{body}");
}

#[test]
fn medium_aggregate_copy_uses_exact_snapshot_vectors_in_release() {
    let result=checked(include_str!("../../../../../tests/fixtures/aggregate_exact_snapshot.hue"),Settings::default());
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    let release=native::emit_cranelift(&result,true,true).unwrap().code.ir.unwrap();
    let body=release.split_once("; change (").unwrap().1.split("\n; ").next().unwrap();
    assert!(body.contains("load.i8x16"),"{body}");
    assert!(!body.contains("%Memmove")&&!body.contains("%Memcpy"),"{body}");
    let dev=native::emit_cranelift(&result,false,true).unwrap().code.ir.unwrap();
    let body=dev.split_once("; change (").unwrap().1.split("\n; ").next().unwrap();
    assert!(body.contains("%Memmove")||body.contains("%Memcpy"),"{body}");
}
