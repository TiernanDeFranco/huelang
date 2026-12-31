use hue::{Session, Settings};
use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    sync::atomic::{AtomicUsize, Ordering},
};

struct Fixture(PathBuf);

impl Fixture {
    fn new(source: &str) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("hue-data-stack-{}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        fs::write(path.join("main.hue"), source).unwrap();
        Self(path)
    }

    fn entry(&self) -> PathBuf {
        self.0.join("main.hue")
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn verifies_freestanding_storage_and_reports_source_budget() {
    let project = Fixture::new(
        r#"
        #[target(freestanding)]
        static mut total: u32 = 0;
        fn main() {
            let mut vertices: [u32] = data_stack(5);
            let mut indices: [usize] = [];
            vertices.push(10);
            indices.push(0);
            total = vertices[indices[0]];
        }
    "#,
    );
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .args(["check", "--memory", "--json"])
        .arg(project.entry())
        .output()
        .unwrap();
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(), "{report:#}");
    assert_eq!(report["configuration"]["target"], "freestanding");
    assert_eq!(report["configuration"]["allocator"], Value::Null);
    let memory = &report["memory"];
    assert_eq!(memory["scope"], "typed_source_declarations");
    assert_eq!(memory["data_stack_region_count"], 2);
    assert_eq!(memory["data_stack_reserved_bytes"], 5 * 4 + 8);
    assert_eq!(memory["scalar_static_payload_bytes"], 4);
    assert_eq!(memory["may_allocate_heap"], false);
    assert_eq!(memory["native_stack_bytes"], Value::Null);
    assert_eq!(memory["data_stacks"][0]["capacity_elements"], 5);
    assert_eq!(memory["data_stacks"][1]["alignment_bytes"], 8);
}

#[test]
fn rejects_region_reentry_from_recursion_and_transitive_worker_callbacks() {
    for source in [
        r#"
        fn recursive(n: usize) {
            let scratch: [usize] = [1];
            if n > 0 { recursive(n - scratch[0]); }
        }
        fn main() { recursive(2); }
        "#,
        r#"
        trusted ffi @fn launch(job: fn(u64) -> u64, value: u64) -> u64
            effects: [Spawn(job), Alloc, Dealloc];
        fn compute(value: u64) -> u64 {
            let local: [u64] = [value];
            return local[0];
        }
        fn worker(value: u64) -> u64 { compute(value) }
        @fn main() { launch@(worker, 1); }
        "#,
    ] {
        let project = Fixture::new(source);
        let mut session=Session::default();
        session.set_source_os(hue::target::SourceOs::Linux); // fixed backing route
        let check = session.check(&project.entry(), Settings::default());
        assert!(
            check
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "HUE-M041"),
            "{source}\n{:#?}",
            check.diagnostics
        );
    }
}

#[test]
fn adding_an_indirect_entry_invalidates_the_storage_plan_on_a_warm_check() {
    let source = r#"
        fn compute(value: u64) -> u64 {
            let local: [u64] = [value];
            local[0]
        }
        fn relay(value: u64) -> u64 { compute(value) }
        fn main() { relay(1); }
    "#;
    let project = Fixture::new(source);
    let mut warm = Session::default();
    warm.set_source_os(hue::target::SourceOs::Linux);
    let initial = warm.check(&project.entry(), Settings::default());
    assert!(initial.diagnostics.is_empty(), "{:#?}", initial.diagnostics);

    let edited = source.replace("relay(1)", "let callback = relay; callback(1)");
    fs::write(project.entry(), edited).unwrap();
    let cached = warm.check(&project.entry(), Settings::default());
    let mut cold=Session::one_shot();
    cold.set_source_os(hue::target::SourceOs::Linux);
    let clean = cold.check(&project.entry(), Settings::default());
    assert_eq!(
        cached
            .diagnostics
            .iter()
            .map(|d| d.json(&cached.sources))
            .collect::<Vec<_>>(),
        clean
            .diagnostics
            .iter()
            .map(|d| d.json(&clean.sources))
            .collect::<Vec<_>>(),
    );
    assert!(cached.diagnostics.iter().any(|d| d.code == "HUE-M041"));
    assert!(cached.cache.hits > 0);
}

#[test]
fn rejects_returned_and_embedded_regions_and_invalid_capacity() {
    for source in [
        "fn build() -> [i32] { let values: [i32] = []; values }",
        "struct Boxed { values: [i32] } fn main() {}",
        "fn main() { let mut values: [i32] = data_stack(0); }",
        "#[target(freestanding)] fn main() { let mut values: [i32] = data_stack(4097); }",
        "fn main() { let mut values: [i32] = data_stack(536870913); }",
        "fn main() { let mut values: [i32] = []; let copied = values; }",
        "fn main() { let mut values: [i32] = []; let whole = &values; }",
    ] {
        let project = Fixture::new(source);
        let check = Session::default().check(&project.entry(), Settings::default());
        assert!(
            check
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "HUE-T048"),
            "{source}\n{:#?}",
            check.diagnostics
        );
    }
}

#[test]
#[ignore = "requires the packaged Windows CLI or host C compiler"]
fn mesh_storage_runs_on_both_backends_and_profiles() {
    let compiler = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to packaged hue.exe"),
    };
    let fixture = Fixture::new("");
    let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/data_stacks");
    for backend in ["c", "cranelift"].into_iter().filter(|b| !cfg!(all(target_os="macos",target_arch="aarch64")) || *b=="c") {
        for release in [false, true] {
            let executable = fixture.0.join(format!("{backend}-{release}.exe"));
            let mut build = Command::new(&compiler);
            build
                .current_dir(&fixture.0)
                .arg("build")
                .arg(&example)
                .args(["--backend", backend, "--deny-trusted-c", "--out"])
                .arg(&executable);
            if release {
                build.arg("--release");
            }
            let output = build.output().unwrap();
            assert!(output.status.success(), "{backend}: {output:?}");
            assert_eq!(Command::new(&executable).status().unwrap().code(), Some(0));
        }
    }
}

#[test]
fn default_data_stack_reservation_infers_branches_and_literal_loop_bounds() {
    let project=Fixture::new(r#"
        fn branch(flag:bool)->i32{
            let mut branch:[i32]=[];
            if flag {branch.push(1);branch.push(2);} else {branch.push(3);}
            branch.push(4);branch[0]
        }
        fn sixty_five()->u8 {
            let mut large:[u8]=[];
            for i in 0..65 {large.push(u8(i));}
            large[64]
        }
        fn observed()->usize {let observed:[u8]=[];observed.capacity()}
        fn fallible()->bool {let mut fallible:[u8]=[];fallible.try_push(9)}
        fn explicit()->usize {let explicit:[u8]=data_stack(96);explicit.capacity()}
        fn main()->i32{
            if sixty_five()!=64||branch(true)!=1||observed()!=64||!fallible()||explicit()!=96{return 1;}
            0
        }
    "#);
    let output=Command::new(env!("CARGO_BIN_EXE_hue")).args(["check","--memory","--json"]).arg(project.entry()).output().unwrap();
    let report:Value=serde_json::from_slice(&output.stdout).unwrap();
    assert!(output.status.success(),"{report:#}");
    let rows=report["memory"]["data_stacks"].as_array().unwrap();
    let fallback=if cfg!(any(all(windows,target_arch="x86_64"),all(target_os="macos",target_arch="aarch64"))) {2_147_483_648u64}else{64};
    for (name,n) in [("branch",3),("large",65),("observed",fallback),("fallible",fallback),("explicit",96)] {
        let row=rows.iter().find(|r|r["binding"]==name).expect(name);
        assert_eq!(row["capacity_elements"],n,"{row:#}");
    }
    assert_eq!(report["memory"]["may_allocate_heap"],false);
}

#[test]
fn inferred_data_stack_peak_handles_pops_and_guarded_runtime_bounds() {
    let project=Fixture::new(r#"
        fn reuse()->usize {
            let mut scratch:[u8]=[];
            for i in 0..65 {scratch.push(u8(i));scratch.pop();}
            scratch.len()
        }
        fn guarded(count:usize)->usize {
            if count>65{return 0;}
            let mut guarded:[u8]=[];
            for i in 0..count {guarded.push(7);}
            guarded.len()
        }
        fn contracted(count:usize)->usize req:[count<=65] {
            let mut contracted:[u8]=[];
            for i in 0..count {contracted.push(7);}
            contracted.len()
        }
        fn exclusive(flag:bool)->usize {
            let mut exclusive:[u8]=[];
            if flag {for i in 0..65{exclusive.push(1);}}
            else {for i in 0..40{exclusive.push(2);}}
            exclusive.len()
        }
        fn early_exit()->usize{
            let mut early:[u8]=[];
            for i in 0..65{early.push(1);if i<64{continue;}early.pop();}
            early.len()
        }
        fn main()->i32{
            if reuse()!=0||guarded(65)!=65||contracted(65)!=65||exclusive(false)!=40||early_exit()!=64{return 1;}
            0
        }
    "#);
    let out=Command::new(env!("CARGO_BIN_EXE_hue")).args(["check","--memory","--json"]).arg(project.entry()).output().unwrap();
    let report:Value=serde_json::from_slice(&out.stdout).unwrap();
    assert!(out.status.success(),"{report:#}");
    let rows=report["memory"]["data_stacks"].as_array().unwrap();
    for (name,n) in [("scratch",1),("guarded",65),("contracted",65),("exclusive",65),("early",65)] {
        let row=rows.iter().find(|r|r["binding"]==name).expect(name);
        assert_eq!(row["capacity_elements"],n,"{row:#}");
    }
    assert_eq!(report["memory"]["may_allocate_heap"],false);
}

#[test]
#[cfg(any(all(windows,target_arch="x86_64"),all(target_os="macos",target_arch="aarch64")))]
fn large_literal_append_loop_proves_initialized_prefix_and_bounds() {
    let source=include_str!("../examples/bulk_data_stack/main.hue");
    let project=Fixture::new(source);
    let checked=Session::one_shot().check(&project.entry(),Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    for bad in [
        "fn main()->u8 {let mut a:[u8]=data_stack(100000);for i in 0..100000{a.push(42);}a[100000]}",
        "fn main(){let mut a:[u8]=data_stack(99999);for i in 0..100000{a.push(42);}}",
        "fn main()->u8 {let mut a:[u8]=[];for i in 0..100000{a.push(42);}let v=a[0..1];a.pop();v[0]}",
    ] {
        let project=Fixture::new(bad);
        let checked=Session::one_shot().check(&project.entry(),Settings::default());
        assert!(!checked.diagnostics.is_empty(),"unexpectedly verified {bad}");
    }
}

#[test]
#[cfg(any(all(windows,target_arch="x86_64"),all(target_os="macos",target_arch="aarch64")))]
fn runtime_and_varying_fills_keep_symbolic_bounds() {
    for source in [
        include_str!("../examples/dynamic_bulk_data_stack/main.hue"),
        include_str!("../examples/varying_data_stack/main.hue"),
    ] {
        let project=Fixture::new(source);
        let check=Session::one_shot().check(&project.entry(),Settings::default());
        assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    }
    for bad in [
        "fn f(n:usize) -> u8 req:[n<=100000] {let mut a:[u8]=[];for i in 0..n{a.push(42);}a[n]} fn main()->u8{f(1)}",
        "fn f(n:usize) req:[n<=100000] {let mut a:[u8]=[];for i in 0..n{a.push(u8(i));}} fn main(){f(1);}",
        "fn f(n:usize) -> u8 req:[n<=100000] {let mut a:[u8]=[];for i in 0..n{a.push(42);}if n==0{return 0;}let v=a[0..1];a.pop();v[0]} fn main()->u8{f(1)}",
    ]{
        let project=Fixture::new(bad);
        let check=Session::one_shot().check(&project.entry(),Settings::default());
        assert!(!check.diagnostics.is_empty(),"unexpectedly verified {bad}");
    }
}

#[test]
#[cfg(any(all(windows,target_arch="x86_64"),all(target_os="macos",target_arch="aarch64")))]
fn observable_default_capacity_is_full_virtual_region_on_native_host() {
    let project=Fixture::new(r#"
        fn main()->i32{
            let mut scratch:[u8]=[];
            if scratch.capacity()!=2147483648{return 1;}
            for i in 0..65 { if !scratch.try_push(42){return 2;} }
            if scratch.len()!=65{return 3;}
            let mut fixed:[u8]=data_stack(1);
            if !fixed.try_push(1)||fixed.try_push(2){return 4;}
            0
        }
    "#);
    let check=Session::one_shot().check(&project.entry(),Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    let rows:Vec<_>=check.data_stack_regions().collect();
    assert_eq!(rows.iter().find(|r|r.binding=="scratch").unwrap().capacity_elements,2_147_483_648);
    assert_eq!(rows.iter().find(|r|r.binding=="fixed").unwrap().capacity_elements,1);
}

#[test]
fn repeated_clear_reuses_one_inferred_data_stack_slot() {
    let project=Fixture::new("fn steady()->i32{let mut data:[i32]=[];for i in 0..100 {data.push(11);data.clear();} if data.len()==0{0}else{1}} fn main()->i32{steady()}");
    let out=Command::new(env!("CARGO_BIN_EXE_hue")).args(["verify","--memory","--json"]).arg(project.entry()).output().unwrap();
    assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stdout));
    let report:Value=serde_json::from_slice(&out.stdout).unwrap();
    let row=&report["memory"]["data_stacks"][0];
    assert_eq!(row["capacity_elements"],1,"{row:#}");
    assert_eq!(row["reserved_bytes"],4,"{row:#}");
}
#[test]
fn literal_truncation_bounds_peak_without_capacity_observation() {
    for (src,capacity) in [
        (include_str!("fixtures/truncate_peak.hue"),5),
        ("fn main(){let mut data:[u32]=[];for i in 0..100 inv:[data.len()<=6]{data.truncate(4);data.push(11);data.push(12);}}",6),
        ("fn main(){let mut data:[u32]=[1,2,3,4];data.truncate(1);data.push(7);data.push(8);}",4),
        ("fn main(){let mut data:[u32]=[];for i in 0..2{data.truncate(1000);data.push(1);}}",2),
        ("fn main(){let mut data:[u32]=[];for i in 0..5{data.push(1);if i==0{data.truncate(1);}}}",5),
    ]{
        let project=Fixture::new(src);
        let checked=Session::one_shot().check(&project.entry(),Settings::default());
        assert!(checked.diagnostics.is_empty(),"{src}: {:#?}",checked.diagnostics);
        let rows:Vec<_>=checked.data_stack_regions().collect();
        assert_eq!(rows.iter().find(|r|r.binding=="data").unwrap().capacity_elements,capacity,"{src}");
    }
}

#[cfg(all(target_os="macos",target_arch="aarch64"))]
#[test]
#[ignore="requires Apple Silicon and installed Apple C SDK"]
fn macos_private_virtual_data_stack_programs_run_source_free(){
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from)
        .unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let build=Fixture::new("");let runtime=Fixture::new("");
    let cache=build.0.join("cache");let mut artifacts=Vec::new();
    for example in ["virtual_data_stack","huge_data_stack","bulk_data_stack","dynamic_bulk_data_stack","varying_data_stack","activation_data_stack","inferred_data_stack"]{
        let input=build.0.join(format!("{example}.hue"));
        fs::copy(root.join("examples").join(example).join("main.hue"),&input).unwrap();
        let verified=Command::new(&cli).env("HUE_STD_PATH",root.join("std")).args(["verify","--audit","--deny-unchecked","--json"]).arg(&input).output().unwrap();
        let report:Value=serde_json::from_slice(&verified.stdout).unwrap();
        assert!(verified.status.success(),"{example}: {report:#}");
        assert_eq!(report["status"],"VERIFIED");assert_eq!(report["audit"]["summary"]["unchecked_sites"],0);
        for profile in ["dev","release"]{
            let exe=runtime.0.join(format!("{example}-{profile}"));
            let mut cmd=Command::new(&cli);cmd.env("HUE_STD_PATH",root.join("std")).arg("build").arg(&input)
                .args(["--backend","c","--deny-trusted-c","--jobs","2","--json","--out"]).arg(&exe).arg("--shared-cache").arg(&cache);
            if profile=="release"{cmd.arg("--release");}
            let result=cmd.output().unwrap();assert!(result.status.success(),"{example}/{profile}: {result:?}");
            let symbols=Command::new("/usr/bin/nm").arg("-u").arg(&exe).output().unwrap();assert!(symbols.status.success());
            let refs=String::from_utf8_lossy(&symbols.stdout);
            assert!(!refs.lines().any(|line|matches!(line.split_whitespace().last(),Some("_malloc"|"_calloc"|"_realloc"|"_free"))),"{example}/{profile}: {refs}");
            if example!="inferred_data_stack"{
                for symbol in ["_mmap","_mprotect","_munmap"]{assert!(refs.lines().any(|line|line.split_whitespace().last()==Some(symbol)),"{example}/{profile} missing {symbol}: {refs}");}
            }
            artifacts.push((example,profile,exe));
        }
    }
    drop(build); // Remove private source, compiler output and cache before run.
    for (example,profile,exe) in artifacts{
        let result=Command::new(&exe).current_dir(&runtime.0).env_remove("HUE_STD_PATH").output().unwrap();
        assert!(result.status.success(),"{example}/{profile}: {result:?}");
        println!("PASS Apple source-free C {example}/{profile}, no heap allocator references");
    }
}

#[cfg(all(target_os="macos",target_arch="aarch64"))]
#[test]
fn macos_native_and_same_abi_external_do_not_share_stack_backing_proofs(){
    use hue::{ffi::CAbi,target::{ExternalTarget,SourceOs},native};
    // Deliberately exceed the persistent typed body's workload threshold.
    // The same unnamed external target has identical OS and C ABI; only
    // the native activation storage decision distinguishes the module body.
    let mut source=String::from("fn leaf(n:u32)->u32{n}\n");
    for n in 0..130{
        source.push_str(&format!("fn work_{n}(n:u32)->u32{{let v0=leaf(n);"));
        for i in 1..16{source.push_str(&format!("let v{i}=leaf(v{});",i-1));}
        source.push_str("v15}\n");
    }
    source.push_str("fn main()->i32{let mut scratch:[u8]=[];let accepted=scratch.try_push(1);if accepted&&scratch.capacity()>0{0}else{1}}");
    let fixture=Fixture::new(&source);let cache=fixture.0.join("cache/proofs.json");
    let check=|external:bool,cached:bool|{
        let mut session=Session::one_shot();session.set_source_os(SourceOs::Macos);
        if external{session.set_external_target(ExternalTarget::new(CAbi::AppleArm64));}
        if cached{session.set_shared_proof_cache_path(cache.clone());}
        let check=session.check(&fixture.entry(),Settings::default());
        assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        let row=check.data_stack_regions().find(|r|r.binding=="scratch").unwrap();
        assert_eq!(row.capacity_elements,if external{64}else{2_147_483_648});
        let generated=native::emit(&check).unwrap();
        assert_eq!(generated.units.iter().any(|u|u.contains("hue_ds_begin(")),!external);
        check
    };
    let host=check(false,true);assert_eq!(host.persistent_type_hits,0);
    let host_warm=check(false,true);assert!(host_warm.persistent_type_hits>=128);
    let foreign=check(true,true);assert_eq!(foreign.persistent_type_hits,0);
    let foreign_warm=check(true,true);assert!(foreign_warm.persistent_type_hits>=128);
    let host_again=check(false,true);assert!(host_again.persistent_type_hits>=128);
    assert_eq!(host_again.functions,check(false,false).functions);
    assert_eq!(foreign_warm.functions,check(true,false).functions);
    // Freestanding retains its fixed capacity and no native OS provider.
    let bare=Fixture::new("#[target(freestanding)] fn main()->i32{let mut scratch:[u8]=[];let accepted=scratch.try_push(1);if accepted&&scratch.capacity()>0{0}else{1}}");
    let mut session=Session::one_shot();session.set_firmware_target(Some(hue::target::FirmwareTarget::X86_64Qemu));
    let check=session.check(&bare.entry(),Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert_eq!(check.data_stack_regions().next().unwrap().capacity_elements,64);
    let emitted=native::emit_firmware_c(&check,native::Optimizations::default()).unwrap();
    assert!(!emitted.units.iter().any(|u|u.contains("hue_ds_begin("))&&emitted.foreign_units.is_empty());
}
