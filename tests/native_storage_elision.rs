use hue::{
    Session, Settings,
    ir::{ExprKind, Function, Terminator},
    native::{self, Optimizations},
};
use std::{
    env, fs,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

const CALCULATE: &str = "
    fn calculate() -> i32 {
        let mut x = 10;
        let p = &mut x;
        *p += 5;
        return x;
    }

    fn main() -> i32 { calculate() }
";

const FLOW: &str = r"
    struct Pair { left: i32, right: i32 }

    fn flow(input: i32, multiply: bool) -> i32
        req: [input >= 0, input <= 8]
    {
        let mut x = input;
        let p = &mut x;
        let q = p;
        *q += 2;
        if multiply {
            *p *= 3;
        } else {
            *q -= 1;
        }
        let mut step: i32 = 0;
        while step < 3 {
            *p += 3;
            step += 1;
        }
        *q
    }

    fn write(p: &mut i32) {
        *p = 21;
    }

    fn escaped() -> i32 {
        let mut x = 2;
        let p = &mut x;
        let q = p;
        write(p);
        *q
    }

    fn raw_reborrow() -> i32 {
        let mut x = 4;
        let p = &mut x;
        let raw = ^mut *p;
        *raw = 12;
        *p += 3;
        x
    }

    fn reassigned(second: bool) -> i32 {
        let mut x = 10;
        let mut y = 20;
        let mut p = &mut x;
        if second {
            p = &mut y;
        };
        *p = 30;
        x + y
    }

    fn pieces(input: i32) -> i32 req: [input >= 0, input <= 8] {
        let mut pair = Pair { left: input, right: 2 };
        pair.left += 3;
        let mut data: [i32; 2] = [pair.left, pair.right];
        data[1] *= 4;
        data[0] + data[1]
    }

    fn addressed_field() -> i32 {
        let mut pair = Pair { left: 3, right: 5 };
        write(&mut pair.left);
        pair.left
    }
";

fn by_name<'a>(functions: &'a [std::sync::Arc<Function>], name: &str) -> &'a Function {
    functions
        .iter()
        .find(|function| function.signature.name == name)
        .unwrap()
}

#[test]
fn checked_scalar_reference_elides_to_a_literal() {
    let fixture = Fixture::new(CALCULATE);
    let check = fixture.check();
    let optimized = native::optimized_ir(&check).unwrap();
    let calculate = by_name(&optimized, "calculate");
    assert!(calculate.locals.is_empty());
    assert!(
        calculate
            .blocks
            .iter()
            .all(|block| block.instructions.is_empty())
    );
    assert!(calculate.blocks.iter().any(|block| matches!(
        &block.end,
        Terminator::Return(value) if matches!(value.kind, ExprKind::Int(15))
    )));

    let baseline = native::optimized_ir_with_options(
        &check,
        Optimizations {
            storage_elision: false,
            ..Default::default()
        },
    )
    .unwrap();
    let baseline = by_name(&baseline, "calculate");
    assert_eq!(
        baseline
            .locals
            .iter()
            .filter(|local| local.name == "x")
            .count(),
        1
    );
    let body = format!("{:#?}", baseline.blocks);
    assert!(body.contains("Borrow") && body.contains("Deref"), "{body}");
    assert_eq!(native::emit(&check).unwrap().promoted_storage, 1);
}

#[test]
fn alias_chains_cross_branches_and_loop_back_edges_but_addresses_stay_observable() {
    let fixture = Fixture::new(&model_workload());
    let check = fixture.check();
    let optimized = native::optimized_ir(&check).unwrap();
    let flow = by_name(&optimized, "flow");
    let body = format!("{:#?}", flow.blocks);
    assert!(
        !body.contains("Borrow") && !body.contains("Deref"),
        "{body}"
    );
    assert!(
        flow.blocks
            .iter()
            .filter(|block| matches!(block.end, Terminator::Branch { .. }))
            .count()
            >= 2
    );
    for name in ["escaped", "raw_reborrow", "reassigned", "addressed_field"] {
        let function = by_name(&optimized, name);
        let body = format!("{:#?}", function.blocks);
        assert!(
            body.contains("Borrow") && (body.contains("Deref") || body.contains("Field")),
            "{name}: {body}"
        );
    }
    let pieces = format!("{:#?}", by_name(&optimized, "pieces").blocks);
    assert!(
        !["Array", "Record", "Index", "Field"]
            .iter()
            .any(|kind| pieces.contains(kind)),
        "{pieces}"
    );
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    {
        let dump = native::emit_cranelift(&check, false, true)
            .unwrap()
            .code
            .ir
            .unwrap();
        for name in ["flow", "pieces"] {
            let body = dump
                .split_once(&format!("; {name} (hue_f"))
                .unwrap()
                .1
                .split("\n; ")
                .next()
                .unwrap();
            assert!(
                !body.contains("stack_addr") && !body.contains("explicit_slot"),
                "{body}"
            );
        }
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn optimized_and_unoptimized_native_runs_match_the_independent_model() {
    let hue = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let fixture = Fixture::new(&model_workload());
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            for elide in [false, true] {
                let mut command = Command::new(&hue);
                command.current_dir(&fixture.0).args([
                    "build",
                    "main.hue",
                    "--backend",
                    backend,
                    "--out",
                    "program.exe",
                ]);
                if release {
                    command.arg("--release");
                }
                if !elide {
                    command.arg("--no-storage-elision");
                }
                let built = command.output().unwrap();
                assert!(
                    built.status.success(),
                    "{}",
                    String::from_utf8_lossy(&built.stderr)
                );
                assert_eq!(
                    Command::new(fixture.0.join("program.exe"))
                        .status()
                        .unwrap()
                        .code(),
                    Some(0),
                    "{backend}, release={release}, storage_elision={elide}"
                );
            }
        }
    }
}

fn model_workload() -> String {
    use std::fmt::Write;
    let mut source = String::from(FLOW);
    source.push_str("\nfn main() -> i32 {\n");
    let mut error = 0;
    for input in 0..=8 {
        for multiply in [false, true] {
            error += 1;
            let expected = if multiply { 3 * input + 15 } else { input + 10 };
            writeln!(
                source,
                "    if flow({input}, {multiply}) != {expected} {{ return {error}; }}"
            )
            .unwrap();
        }
        error += 1;
        writeln!(
            source,
            "    if pieces({input}) != {} {{ return {error}; }}",
            input + 11
        )
        .unwrap();
    }
    source.push_str(
        "
        if escaped() != 21 { return 31; }
        if raw_reborrow() != 15 { return 32; }
        if reassigned(true) != 40 { return 33; }
        if reassigned(false) != 50 { return 34; }
        if addressed_field() != 21 { return 35; }
        0
    }",
    );
    source
}

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let stamp = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "hue-storage-elision-{}-{stamp}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("main.hue"), source).unwrap();
        Self(path)
    }

    fn check(&self) -> hue::Check {
        let result = Session::one_shot().check(&self.0, Settings::default());
        assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
        result
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(self.0.join("program.exe"));
        let _ = fs::remove_file(self.0.join("main.hue"));
        let _ = fs::remove_dir(&self.0);
    }
}
