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
            target_cpu: hue::native::TargetCpu::Baseline,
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
            "hue-storage-elision-{}-{stamp}-{}",
            std::process::id(),
            std::time::UNIX_EPOCH.elapsed().unwrap().as_nanos()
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
const CFG_CONSTANTS: &str = r"
    fn choose(x: i32) -> i32 req: [x >= 0, x <= 12] {
        if x == 7 { return x * 3; }
        x + 1
    }
    fn agree(flag: bool) -> i32 {
        let mut x = 0;
        if flag { x = 12; } else { x = 12; }
        x + 5
    }
    fn disagree(flag: bool) -> i32 {
        let mut x = 0;
        if flag { x = 12; } else { x = 14; }
        x + 5
    }
    fn bool_fact(flag: bool) -> i32 {
        if !flag { if flag { return 3; } return 4; }
        if flag { 8 } else { 9 }
    }
    fn backedge(n: i32) -> i32 req: [n >= 0, n <= 8] {
        let mut i = 0;
        let mut x = 2;
        while i < n {
            x = 3;
            i += 1;
        }
        x
    }
    fn write(p: &mut i32) { *p = 15; }
    fn alias(flag: bool) -> i32 {
        let mut x = 3;
        if flag { write(&mut x); }
        x
    }
    static mut state: i32 = 0;
    fn step() -> bool { state = 9; true }
    fn short_circuit(flag: bool) -> i32 {
        state = 0;
        if flag && step() { return state; }
        state
    }
    fn guarded_division(x: i32) -> i32 req: [x >= 0, x <= 2] {
        if x == 0 { return 0; }
        12 / x
    }
    fn main() -> i32 {
        if choose(7) != 21 || choose(5) != 6 { return 1; }
        if agree(true) != 17 || agree(false) != 17 { return 2; }
        if disagree(true) != 17 || disagree(false) != 19 { return 3; }
        if bool_fact(true) != 8 || bool_fact(false) != 4 { return 4; }
        if backedge(0) != 2 || backedge(1) != 3 || backedge(8) != 3 { return 5; }
        if alias(false) != 3 || alias(true) != 15 { return 6; }
        if short_circuit(false) != 0 || short_circuit(true) != 9 { return 7; }
        if guarded_division(0) != 0 || guarded_division(1) != 12 || guarded_division(2) != 6 { return 8; }
        0
    }
";

#[test]
fn branch_local_facts_and_equal_predecessors_fold_without_guessing_at_joins() {
    let fixture = Fixture::new(CFG_CONSTANTS);
    let check = fixture.check();
    let ir = native::optimized_ir(&check).unwrap();
    for (name, expected) in [("choose", 21), ("agree", 17)] {
        let body = by_name(&ir, name);
        assert!(
            body.blocks.iter().any(|block| matches!(&block.end,
                Terminator::Return(value) if matches!(value.kind, ExprKind::Int(n) if n == expected)
            )),
            "{name}: {:#?}",
            body.blocks
        );
    }
    let different = by_name(&ir, "disagree");
    assert!(different.blocks.iter().any(|block| matches!(&block.end,
        Terminator::Return(value) if !matches!(value.kind, ExprKind::Int(_))
    )));
    let backedge = by_name(&ir, "backedge");
    assert!(backedge.blocks.iter().any(|block| matches!(&block.end,
        Terminator::Return(value) if !matches!(value.kind, ExprKind::Int(_))
    )));
    let effects = format!("{:#?}", by_name(&ir, "short_circuit").blocks);
    assert!(effects.contains("Call"), "{effects}");
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn branch_facts_match_runtime_for_all_optimization_modes() {
    let hue = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let fixture = Fixture::new(CFG_CONSTANTS);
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
const HOIST_WORKLOAD: &str = r"
    fn repeated(seed: u8, count: usize) -> u32 req: [count <= 8] {
        let mut result: u32 = 0;
        for i in 0..count {
            result += u32(seed) * 53 + 7;
            result += u32(seed) * 53 + 7;
        }
        result
    }
    fn guarded(x: u32, count: usize) -> u32 req: [count <= 8] {
        let mut result: u32 = 0;
        if x < 4294967295 {
            for i in 0..count { result = x + 1; }
        }
        result
    }
    fn changing(seed: u8, count: usize) -> u32 req: [count <= 8] {
        let mut v = seed;
        let mut result: u32 = 0;
        for i in 0..count {
            result += u32(v) * 53 + 7;
            v = u8((u32(v)+1)%256);
        }
        result
    }
    static mut calls: u8 = 0;
    fn tick() -> u8 { calls = u8((u32(calls)+1)%256); calls }
    fn with_effect(count: usize) -> u32 req: [count <= 8] {
        calls = 0;
        let mut result: u32 = 0;
        for i in 0..count {
            result += u32(tick()) * 53 + 7;
        }
        result
    }
    fn main() -> i32 {
        if repeated(0,0)!=0 || repeated(255,0)!=0 || repeated(3,2)!=664 || repeated(255,8)!=216352 { return 1; }
        if guarded(4294967295,0)!=0 || guarded(4294967295,8)!=0 || guarded(4294967294,1)!=4294967295 { return 2; }
        if changing(3,2)!=385 || changing(255,2)!=13529 { return 3; }
        if with_effect(0)!=0 || with_effect(2)!=173 || calls!=2 { return 4; }
        0
    }
";

#[test]
fn loop_hoisting_stages_one_total_expression_but_never_speculates_unsafe_work() {
    let fixture = Fixture::new(HOIST_WORKLOAD);
    let check = fixture.check();
    let ir = native::optimized_ir(&check).unwrap();
    let repeated = by_name(&ir, "repeated");
    let staged = repeated
        .locals
        .iter()
        .enumerate()
        .filter(|(_, l)| l.name.starts_with("$hoisted"))
        .collect::<Vec<_>>();
    assert_eq!(staged.len(), 1, "{:#?}", repeated.blocks);
    let id = staged[0].0;
    let pre = repeated
        .blocks
        .iter()
        .find(|b| {
            b.instructions
                .iter()
                .any(|i| matches!(i.kind, hue::ir::InstrKind::Live(l,Some(_)) if l==id))
        })
        .unwrap();
    assert!(matches!(pre.end, Terminator::Goto(_)), "{pre:#?}");
    for name in ["guarded", "changing", "with_effect"] {
        let f = by_name(&ir, name);
        assert!(
            f.locals.iter().all(|l| !l.name.starts_with("$hoisted")),
            "{name}: {:#?}",
            f.blocks
        );
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn loop_hoisting_matches_zero_iteration_effect_and_wrapping_oracles() {
    let hue = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let fixture = Fixture::new(HOIST_WORKLOAD);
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
                    "{backend} release={release} storage_elision={elide}"
                );
            }
        }
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn loop_hoisting_preserves_existing_vectorizable_record_maps() {
    let f = Fixture::new(
        r"struct Words {a:u32,b:u32}
        fn transform(mask:u32,values:&mut[Words]) {
            for i in 0..values.len() {
                let old=values[i]; let m=mask*1;
                values[i]=Words{a:old.a.bit_xor(m),b:old.b.bit_xor(m)};
            }
        }
        fn main()->i32 {let mut values=[Words{a:1,b:2},Words{a:3,b:4}];transform(3,&mut values);if values[0].a==2&&values[0].b==1&&values[1].a==0&&values[1].b==7{0}else{1}}",
    );
    let check = f.check();
    let dump = native::emit_cranelift(&check, true, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    let body = dump
        .split_once("; transform (")
        .unwrap()
        .1
        .split("\n; ")
        .next()
        .unwrap();
    assert!(
        body.contains("load.i32x4") && body.contains("bxor"),
        "{body}"
    );
}

const ONE_WRAP_WORKLOAD: &str = r"
fn bounded(x:u64,cap:u64)->u64 req:[cap>0,cap<=9223372036854775807,x<cap*2] { x%cap }
fn ordinary(x:u64,cap:u64)->u64 req:[cap>0] { x%cap }
fn guarded(x:u64,cap:u64)->u64 {
 if cap==0 {return 0;}
 if cap<=9223372036854775807 && x<cap*2 {return x%cap;}
 x%cap
}
fn convex_join(x:u64,cap:u64,flag:bool)->u64 req:[cap>0,cap<=9223372036854775807] {
 if flag && x<cap*2 {if x<cap{return x;} }
 x%cap
}
fn mutable(x:u64,cap:u64)->u64 req:[cap>0,cap<=9223372036854775807,x<cap*2] {
 let mut p=x;
 p=cap*2;
 p%cap
}
fn main()->i32 {
 if bounded(0,1)!=0 || bounded(16,17)!=16 || bounded(17,17)!=0 || bounded(33,17)!=16 || bounded(511,256)!=255 {return 1;}
 if ordinary(34,17)!=0 || ordinary(35,17)!=1 || ordinary(18446744073709551615,17)!=0 {return 2;}
 if guarded(34,17)!=0 || guarded(33,17)!=16 || guarded(17,0)!=0 || guarded(18446744073709551615,9223372036854775808)!=9223372036854775807 {return 3;}
 if convex_join(34,17,false)!=0 || convex_join(33,17,true)!=16 || convex_join(16,17,true)!=16 {return 4;}
 if mutable(33,17)!=0 {return 5;}
 0
}

";
#[test]
fn one_wrap_uses_relational_facts_not_a_literal_or_unchecked_assumption() {
    let f = Fixture::new(ONE_WRAP_WORKLOAD);
    let check = f.check();
    let ir = native::optimized_ir(&check).unwrap();
    let bounded = format!("{:#?}", by_name(&ir, "bounded").blocks);
    assert!(
        !bounded.contains("Rem,") && bounded.contains("Sub,"),
        "{bounded}"
    );
    let guarded = format!("{:#?}", by_name(&ir, "guarded").blocks);
    assert!(
        guarded.contains("Sub,") && guarded.matches("Rem,").count() == 1,
        "{guarded}"
    );
    for name in ["ordinary", "convex_join", "mutable"] {
        let body = format!("{:#?}", by_name(&ir, name).blocks);
        assert!(body.contains("Rem,"), "{name}: {body}");
    }
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    {
        let dump = native::emit_cranelift(&check, true, true)
            .unwrap()
            .code
            .ir
            .unwrap();
        let body = |name: &str| {
            dump.split_once(&format!("; {name} ("))
                .unwrap()
                .1
                .split("\n; ")
                .next()
                .unwrap()
        };
        assert!(!body("bounded").contains("urem"));
        assert!(body("bounded").contains("select"), "{}", body("bounded"));
        assert!(body("ordinary").contains("urem"));
        assert_eq!(body("guarded").matches("urem").count(), 1);
    }
}
#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn one_wrap_matches_generic_remainders_at_edges_and_overflow_boundaries() {
    let hue = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let fixture = Fixture::new(ONE_WRAP_WORKLOAD);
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
                    "{backend} release={release} storage={elide}"
                );
            }
        }
    }
}

const RANGE_NARROW_WORKLOAD: &str = r"
fn narrow(x:i64,y:i64)->i64 {
 if x>=0 && x<=4294967295 && y>0 && y<=4294967295 { return x/y; }
 0
}
fn narrow_rem(x:u64,y:u64)->u64 {
 if x<=4294967295 && y>0 && y<=4294967295 { return x%y; }
 0
}
fn shift(x:i32)->i32 { if x>=0 { return x/8; } x/8 }
fn mod8(x:i32)->i32 { if x>=0 { return x%8; } x%8 }
fn contract(x:u64,y:u64)->u64 req:[x<=4294967295,y>0,y<=4294967295] {x/y}
fn full(x:i64,y:i64)->i64 req:[y>0] { x/y }
fn join(x:u64,flag:bool,y:u64)->u64 req:[y>0,y<=4294967295] {
 let mut v=x;
 if flag {v=5;} else {v=4294967296;}
 v/y
}
fn write(p:&mut u64){*p=4294967296;}
fn alias(x:u64)->u64 {
 let mut v=x;
 if v<=4294967295 { write(&mut v); return v/3; }
 0
}
fn backedge(n:usize,y:u64)->u64 req:[n<=2,y>0,y<=4294967295] { let mut x:u64=5; let mut result:u64=0; for i in 0..n { result=x/y; x=4294967296; } result }
fn small_num(seed:u8)->u64 { u64(seed)*53+7 }
fn small_den(seed:u8)->u64 { u64(seed)+17 }
fn callee_range(seed:u8)->u64 {let n=small_num(seed);let d=small_den(seed);n/d}
static mut effect_state:u8=0;
fn effect_cap()->u64 {effect_state=7;17}
fn proof_effect()->u64 {let d=effect_cap();let x:u64=99;x/d}
fn constant_cap(seed:u8)->u64 {if seed==0{16}else{16}}
fn proof_mask(x:u64,seed:u8)->u64 {let d=constant_cap(seed);x%d}
fn proof_shift(x:u64,seed:u8)->u64 {let d=constant_cap(seed);x/d}
fn proof_mul(x:u64,seed:u8)->u64 req:[x<=1152921504606846975] {let d=constant_cap(seed);x*d}
fn effect_pow2()->u64 {effect_state=8;16}
fn proof_effect_mod(x:u64)->u64 {let d=effect_pow2();x%d}
fn mask_bound(x:u64,y:u64)->u64 req:[y>0,y<=4294967295] {x.bit_and(4294967295)/y}
fn unknown_cap(seed:u8)->u64 {if seed==0{8}else{16}}
fn unknown_power(x:u64,seed:u8)->u64 {let d=unknown_cap(seed);x%d}
fn proven_edge(x:u64,cap:u64)->u64 req:[cap>0,cap==17,x<=33] {if x<cap*2{return x%cap;}x%cap}

fn mask_runtime(x:u64,cap:u64)->u64 req:[cap>0,cap.bit_and(cap-1)==0] { x%cap }
fn guarded_power(x:u64,cap:u64)->u64 {
 if cap>0 && cap.bit_and(cap-1)==0{return x%cap;}
 if cap>0{return x%cap;}
 0
}
fn ordinary(x:u64,cap:u64)->u64 req:[cap>0]{x%cap}

fn main()->i32{
 if narrow(4294967295,3)!=1431655765 || narrow(4294967296,1)!=0 || narrow(-1,1)!=0 || narrow(10,0)!=0 {return 1;}
 if narrow_rem(4294967295,7)!=3 || narrow_rem(4294967296,1)!=0 || narrow_rem(25,0)!=0 {return 2;}
 if shift(17)!=2 || shift(-17)!=-2 || shift(-2147483648)!=-268435456 {return 3;}
 if mod8(17)!=1 || mod8(-17)!=-1 || mod8(-2147483648)!=0 {return 4;}
 if contract(4294967295,3)!=1431655765 || full(-9223372036854775808,2)!=-4611686018427387904 {return 5;}
 if join(0,true,1)!=5 || join(0,false,1)!=4294967296 {return 6;}
 if alias(0)!=1431655765 || alias(4294967296)!=0 {return 7;}
 if backedge(0,1)!=0 || backedge(1,1)!=5 || backedge(2,1)!=4294967296 {return 8;}
 if callee_range(0)!=0 || callee_range(3)!=8 || callee_range(255)!=49 || proof_effect()!=5 || effect_state!=7 {return 9;}
 if proof_mask(18446744073709551615,0)!=15 || proof_shift(18446744073709551615,1)!=1152921504606846975 || proof_mul(1152921504606846975,1)!=18446744073709551600 {return 10;}
 if proof_effect_mod(35)!=3 || effect_state!=8 || mask_bound(18446744073709551615,3)!=1431655765 {return 11;}
 if unknown_power(15,0)!=7 || unknown_power(15,1)!=15 || proven_edge(33,17)!=16 {return 12;}
 if mask_runtime(18446744073709551615,9223372036854775808)!=9223372036854775807||mask_runtime(35,16)!=3||mask_runtime(17,1)!=0{return 13;}
 if guarded_power(35,16)!=3||guarded_power(35,17)!=1||guarded_power(17,0)!=0||ordinary(35,17)!=1{return 14;}
 0
}
";
#[test]
#[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
fn proved_integer_ranges_narrow_divisions_without_weakening_other_paths() {
    let fixture = Fixture::new(RANGE_NARROW_WORKLOAD);
    let check = fixture.check();
    let dump = native::emit_cranelift(&check, true, true)
        .unwrap()
        .code
        .ir
        .unwrap();
    let body = |name: &str| {
        dump.split_once(&format!("; {name} ("))
            .unwrap()
            .1
            .split("\n; ")
            .next()
            .unwrap()
    };
    assert!(
        body("narrow").contains("ireduce.i32") && body("narrow").contains("udiv"),
        "{}",
        body("narrow")
    );
    assert!(
        body("narrow_rem").contains("ireduce.i32") && body("narrow_rem").contains("urem"),
        "{}",
        body("narrow_rem")
    );
    assert!(
        body("shift").contains("ushr") && body("shift").contains("sdiv"),
        "{}",
        body("shift")
    );
    assert!(
        body("mod8").contains("band") && body("mod8").contains("srem"),
        "{}",
        body("mod8")
    );
    assert!(
        body("contract").contains("ireduce.i32") && body("contract").contains("udiv"),
        "{}",
        body("contract")
    );
    assert!(
        body("callee_range").contains("ireduce.i32") && body("callee_range").contains("udiv"),
        "{}",
        body("callee_range")
    );
    assert!(
        body("full").contains("sdiv") && !body("full").contains("ireduce.i32"),
        "{}",
        body("full")
    );
    // Exact independently verified values and preserved path conditions, not
    // benchmark constants or trust assertions, must trigger these transforms.
    for (name, op) in [
        ("proof_mask", "band"),
        ("proof_shift", "ushr"),
        ("proof_mul", "ishl"),
        ("mask_runtime", "band"),
        ("proven_edge", "select"),
    ] {
        let b = body(name);
        assert!(
            b.contains(op) && !b.contains("urem") && !b.contains("udiv"),
            "{name}: {b}"
        );
    }
    let b = body("proof_effect_mod");
    assert!(
        b.contains("call") && b.contains("band") && !b.contains("urem"),
        "{b}"
    );
    let b = body("mask_bound");
    assert!(
        b.contains("band") && b.contains("ireduce.i32") && b.contains("udiv"),
        "{b}"
    );
    assert!(body("unknown_power").contains("urem"));
    assert!(body("ordinary").contains("urem"));
    assert_eq!(body("guarded_power").matches("urem").count(), 1);
    for name in ["join", "alias", "backedge"] {
        let b = body(name);
        assert!(b.contains("urem") || b.contains("udiv"), "{b}");
        assert!(!b.contains("ireduce.i32"), "{b}");
    }
}
#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn proved_range_narrowing_preserves_signed_extremes_and_backedge_results() {
    let hue = env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let fixture = Fixture::new(RANGE_NARROW_WORKLOAD);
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
                let output = command.output().unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                assert_eq!(
                    Command::new(fixture.0.join("program.exe"))
                        .status()
                        .unwrap()
                        .code(),
                    Some(0),
                    "{backend} release={release} storage={elide}"
                );
            }
        }
    }
}

const PROOF_HOIST_WORKLOAD: &str = r"
    #[invariant(x>=-2147483648 && x<=2147483647 && d>=2 && d<=2147483520)]
    struct Bounded {x:i64,d:i64}
    struct Raw {x:i64,d:i64}
    fn quotient(p:Bounded,count:usize)->i64 req:[count<=8] {
        let mut result:i64=0;
        for i in 0..count {result=p.x/p.d;}
        result
    }
    fn remainder(p:Bounded,count:usize)->i64 req:[count<=8] {
        let mut result:i64=0;
        for i in 0..count {result=p.x%p.d;}
        result
    }
    fn guarded(p:Raw,count:usize)->i64 req:[count<=8] {
        let mut result:i64=0;
        for i in 0..count {if p.d>0 {result=p.x/p.d;}}
        result
    }
    fn signed_edge(p:Raw,count:usize)->i64 req:[count<=8] {
        let mut result:i64=0;
        for i in 0..count {if p.d<0 {if p.x> -9223372036854775808 {result=p.x/p.d;}}}
        result
    }
    fn changing(p:Bounded,count:usize)->i64 req:[count<=8] {
        let mut q=p;
        let mut result:i64=0;
        for i in 0..count {result=q.x/q.d; q=Bounded{x:0,d:2};}
        result
    }
    fn borrowed(p:&Bounded,count:usize)->i64 req:[count<=8] {
        let mut result:i64=0;
        for i in 0..count {result=p.x/p.d;}
        result
    }
    fn main()->i32 {
        if quotient(Bounded{x:-2147483648,d:3},0)!=0 || quotient(Bounded{x:-2147483648,d:3},8)!=-715827882 {return 1;}
        if remainder(Bounded{x:-2147483648,d:3},0)!=0 || remainder(Bounded{x:-2147483648,d:3},8)!=-2 {return 2;}
        if guarded(Raw{x:9223372036854775807,d:0},0)!=0 || guarded(Raw{x:9223372036854775807,d:0},8)!=0 || guarded(Raw{x:42,d:3},4)!=14 {return 3;}
        if signed_edge(Raw{x:-9223372036854775808,d:-1},0)!=0 || signed_edge(Raw{x:-9223372036854775808,d:-1},8)!=0 || signed_edge(Raw{x:-42,d:-3},4)!=14 {return 4;}
        if changing(Bounded{x:42,d:3},1)!=14 || changing(Bounded{x:42,d:3},2)!=0 {return 5;}
        let p=Bounded{x:42,d:3};
        if borrowed(&p,0)!=0 || borrowed(&p,7)!=14 {return 6;}
        0
    }
";

#[test]
fn proof_directed_hoist_uses_initialized_record_invariants_without_speculating_traps() {
    let fixture=Fixture::new(PROOF_HOIST_WORKLOAD);
    let check=fixture.check();
    let ir=native::optimized_ir(&check).unwrap();
    let staged_division=|f:&Function| f.blocks.iter().flat_map(|b|&b.instructions).any(|i|{
        match &i.kind {
            hue::ir::InstrKind::Live(id,Some(expr)) if f.locals[*id].name.starts_with("$hoisted") => {
                let repr=format!("{expr:?}");
                repr.contains("Binary(Div,") || repr.contains("Binary(Rem,")
            }
            _=>false
        }
    });
    for name in ["quotient","remainder"] {
        let f=by_name(&ir,name);
        assert!(staged_division(f),"{name}: {:#?}",f.blocks);
    }
    for name in ["guarded","signed_edge","changing","borrowed"] {
        let f=by_name(&ir,name);
        assert!(!staged_division(f),"{name}: {:#?}",f.blocks);
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or a Unix C toolchain"]
fn proof_directed_hoist_matches_native_signed_and_zero_iteration_oracles() {
    let hue=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let fixture=Fixture::new(PROOF_HOIST_WORKLOAD);
    for backend in ["c","cranelift"] {
        for release in [false,true] {
            let mut command=Command::new(&hue);
            command.current_dir(&fixture.0).args(["build","main.hue","--backend",backend,"--out","program.exe"]);
            if release{command.arg("--release");}
            let built=command.output().unwrap();
            assert!(built.status.success(),"{}",String::from_utf8_lossy(&built.stderr));
            assert_eq!(Command::new(fixture.0.join("program.exe")).status().unwrap().code(),Some(0),"{backend}, release={release}");
        }
    }
}
