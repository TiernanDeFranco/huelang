use hue::{Session, Settings, native, target::FirmwareTarget};
use std::{env, fs, path::PathBuf, time::SystemTime};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let dir = env::temp_dir().join(format!("hue-firmware-{}-{stamp}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn firmware_emission_requires_an_explicit_freestanding_target() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let mut session = Session::one_shot();
    fs::write(&entry, "fn main() -> i32 { 0 }").unwrap();
    let checked = session.check(&entry, Settings::default());
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_firmware_c(&checked, native::Optimizations::default()).is_err());

    fs::write(&entry, "#[target(freestanding)] fn main() -> i32 { 0 }").unwrap();
    let unchecked_target = session.check(&entry, Settings::default());
    assert!(native::emit(&unchecked_target).is_err());
    assert!(native::emit_firmware_c(&unchecked_target, native::Optimizations::default()).is_err());
    session.set_firmware_target(Some(FirmwareTarget::X86_64Qemu));
    let checked = session.check(&entry, Settings::default());
    let source = native::emit_firmware_c(&checked, native::Optimizations::default()).unwrap();
    assert!(source.header.contains("sizeof(long) == 8"));
    assert!(native::emit(&checked).is_err());
    assert!(source.links.is_empty() && source.foreign_units.is_empty());
    assert!(source.units.join("\n").contains("int main(void)"));
}

#[test]
fn firmware_storage_omits_hosted_heap_calls_even_before_c_optimization() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let empty = r#"
        #[target(freestanding)]
        fn main() {
            let values: @[i32] = @[];
            #[assert(values.len() == 0)];
        }
    "#;
    let refused = r#"
        #[target(freestanding)]
        #[allocator(std::alloc::Refuse)]
        @fn attempt() -> Option<@i32> { try_alloc@(42) }
        @fn main() -> i32 {
            let owner = attempt@();
            let mut values: @[u64] = @[];
            if values.try_push@(1) { return 1; }
            if owner != None { return 2; }
            0
        }
    "#;
    let slots = concat!(
        "#[target(freestanding)]\n",
        include_str!("../examples/custom_slot_growth/main.hue")
    );
    for (source, uses_slots) in [
        (empty, false),
        (refused, false),
        (include_str!("pass/std_freestanding_scratch.hue"), false),
        (slots, true),
    ] {
        fs::write(&entry, source).unwrap();
        let mut session = Session::one_shot();
        session.set_firmware_target(Some(FirmwareTarget::X86_64Qemu));
        let checked = session.check(&entry, Settings::default());
        assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
        for storage_elision in [false, true] {
            let emitted = native::emit_firmware_c(
                &checked,
                native::Optimizations {
                    storage_elision,
                    ..Default::default()
                },
            )
            .unwrap();
            assert!(emitted.links.is_empty() && emitted.c_sources.is_empty());
            assert_eq!(emitted.foreign_units.len(), usize::from(uses_slots));
            let body = emitted.units.join("\n");
            assert_eq!(body.contains("hue_c_slot_release("), uses_slots);
            assert_eq!(body.contains("hue_c_slot_resize("), uses_slots);
            for text in [emitted.header.as_str(), &body]
                .into_iter()
                .chain(emitted.foreign_units.iter().map(|unit| unit.text.as_str()))
            {
                for hosted in ["<stdlib.h>", "malloc(", "realloc(", "free(", "hue_fs_"] {
                    assert!(
                        !text.contains(hosted),
                        "{hosted} leaked into firmware: {text}"
                    );
                }
            }
        }
        if firmware_toolchain_available() {
            let build = hue(
                &fixture,
                &[
                    "build",
                    "main.hue",
                    "--firmware",
                    "x86_64-qemu",
                    "--out",
                    "storage.bin",
                    "--json",
                ],
            );
            assert_eq!(json(&build, true)["firmware"], "x86_64-qemu");
        }
    }
}

#[test]
fn rejects_a_reached_unprovided_allocator_before_firmware_emission() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    fs::write(
        &entry,
        "#[target(freestanding)] @fn main() { let block = try_alloc@(42); }",
    )
    .unwrap();
    let checked = Session::one_shot().check(&entry, Settings::default());
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|error| error.code == "HUE-M013"),
        "{:#?}",
        checked.diagnostics
    );
    assert!(native::emit_firmware_c(&checked, native::Optimizations::default()).is_err());
}

fn hue(fixture: &Fixture, args: &[&str]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_hue"))
        .current_dir(&fixture.0)
        .args(args)
        .output()
        .unwrap()
}

fn json(output: &std::process::Output, success: bool) -> serde_json::Value {
    assert_eq!(
        output.status.success(),
        success,
        "{}: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn manifest_recipe_implies_freestanding_and_rejects_conflicts() {
    let fixture = Fixture::new();
    let manifest = fixture.0.join("hue.toml");
    let entry = fixture.0.join("main.hue");
    let target = "name = \"firmware\"\n[build]\ntarget = \"x86_64-qemu\"\n";
    fs::write(&manifest, target).unwrap();
    fs::write(&entry, "fn main() -> i32 { 0 }").unwrap();
    json(&hue(&fixture, &["check", "--json"]), true);
    let run = hue(&fixture, &["run"]);
    assert!(!run.status.success());
    assert!(String::from_utf8_lossy(&run.stderr).contains("run the image in QEMU"));
    let backend = json(
        &hue(&fixture, &["build", "--backend", "cranelift", "--json"]),
        false,
    );
    assert_eq!(backend["diagnostics"][0]["code"], "HUE-B010");
    assert!(backend.to_string().contains("requires a C backend"));

    let explicit_target = hue(&fixture, &["build", "--firmware", "x86_64-qemu"]);
    assert!(!explicit_target.status.success());
    assert!(String::from_utf8_lossy(&explicit_target.stderr).contains("explicit --out"));

    fs::write(&entry, "#[target(hosted)] fn main() -> i32 { 0 }").unwrap();
    let conflict = json(&hue(&fixture, &["check", "--json"]), false);
    assert_eq!(conflict["diagnostics"][0]["code"], "HUE-R008");

    fs::write(&manifest, format!("{target}environment = \"hosted\"\n")).unwrap();
    let conflict = json(&hue(&fixture, &["check", "--json"]), false);
    assert_eq!(conflict["diagnostics"][0]["code"], "HUE-PKG001");
    assert!(
        conflict
            .to_string()
            .contains("requires a freestanding environment")
    );

    fs::write(&manifest, target.replace("x86_64-qemu", "generic-arm")).unwrap();
    let unknown = json(&hue(&fixture, &["check", "--json"]), false);
    assert_eq!(unknown["diagnostics"][0]["code"], "HUE-PKG001");
    assert!(unknown.to_string().contains("unsupported build.target"));
}

fn firmware_toolchain_available() -> bool {
    #[cfg(windows)]
    {
        let tools = std::path::Path::new(env!("CARGO_BIN_EXE_hue"))
            .parent()
            .unwrap()
            .join("libexec/llvm-mingw/bin");
        ["clang.exe", "ld.lld.exe"]
            .iter()
            .all(|tool| tools.join(tool).is_file())
    }
    #[cfg(not(windows))]
    {
        ["clang", "ld.lld"].iter().all(|tool| {
            std::process::Command::new(tool)
                .arg("--version")
                .output()
                .is_ok_and(|result| result.status.success())
        })
    }
}

#[test]
fn manifest_default_build_links_a_firmware_image_and_reports_reserved_memory() {
    if !firmware_toolchain_available() {
        eprintln!("skipping firmware link: requires Clang and LLD");
        return;
    }
    let fixture = Fixture::new();
    fs::write(fixture.0.join("main.hue"), "fn main() -> i32 { 0 }").unwrap();
    fs::write(
        fixture.0.join("hue.toml"),
        "name = \"app\"\n[build]\ntarget = \"x86_64-qemu\"\n",
    )
    .unwrap();
    let report = json(&hue(&fixture, &["build", "--json"]), true);
    assert_eq!(report["firmware"], "x86_64-qemu");
    assert_eq!(report["package"], "app");
    let artifact = fixture.0.join("target/hue/dev/app.bin");
    let bytes = fs::read(artifact).unwrap();
    let reported = &report["memory"];
    assert_eq!(reported["image_bytes"], bytes.len());
    assert_eq!(reported["stack_reserved_bytes"], 65536);
    assert_eq!(reported["mapped_capacity_bytes"], 1_048_576);
    assert_eq!(
        reported["resident_ram_bytes"].as_u64().unwrap(),
        reported["resident_non_stack_bytes"].as_u64().unwrap() + 65536,
    );
    assert!(reported["resident_non_stack_bytes"].as_u64().unwrap() > bytes.len() as u64);
    assert!(reported["peak_stack_bytes"].is_null());

    json(
        &hue(
            &fixture,
            &[
                "build",
                "--firmware",
                "x86_64-qemu",
                "--out",
                "custom.bin",
                "--json",
            ],
        ),
        true,
    );
    assert_eq!(bytes, fs::read(fixture.0.join("custom.bin")).unwrap());

    fs::write(fixture.0.join("hue.toml"), "name = \"app\"\n").unwrap();
    let report = json(&hue(&fixture, &["build", "--json"]), true);
    assert!(report.get("firmware").is_none());
    let executable = format!(".output/dev/app{}", env::consts::EXE_SUFFIX);
    assert!(fixture.0.join(executable).is_file());
}

#[test]
fn firmware_member_can_live_beside_a_hosted_executable() {
    if !firmware_toolchain_available() {
        eprintln!("skipping firmware link: requires Clang and LLD");
        return;
    }
    let fixture = Fixture::new();
    for member in ["firmware", "tool"] {
        let root = fixture.0.join(member);
        fs::create_dir(&root).unwrap();
        fs::write(root.join("main.hue"), "fn main() -> i32 { 0 }").unwrap();
    }
    fs::write(
        fixture.0.join("hue.toml"),
        r#"
name = "project"
default = "firmware"

[packages]
tool = "tool"

[packages.firmware]
path = "firmware"

[packages.firmware.build]
target = "x86_64-qemu"
"#,
    )
    .unwrap();
    let built = json(&hue(&fixture, &["build", "--all", "--json"]), true);
    let reports = built["targets"].as_array().unwrap();
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[0]["package"], "firmware");
    assert_eq!(reports[0]["firmware"], "x86_64-qemu");
    assert_eq!(reports[1]["package"], "tool");
    assert!(reports[1].get("firmware").is_none());
}

const QEMU_MANIFEST: &str = "name = \"app\"\n[build]\ntarget = \"x86_64-qemu\"\n";

fn has_diagnostic(report: &serde_json::Value, code: &str) -> bool {
    report["diagnostics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|diagnostic| diagnostic["code"] == code)
}

#[test]
fn manifest_firmware_abi_flows_into_dependencies_and_rejects_conflicting_source() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let manifest = fixture.0.join("hue.toml");
    let dependency = fixture.0.join("layout");
    fs::create_dir(&dependency).unwrap();
    fs::write(dependency.join("hue.toml"), "name = \"layout\"\n").unwrap();
    fs::write(
        dependency.join("lib.hue"),
        r#"
        use std::ffi::CLong;
        pub fn width() -> usize ens: [result == size_of::<CLong>()] {
            size_of::<CLong>()
        }
        "#,
    )
    .unwrap();
    let dependencies = "\n[dependencies]\nlayout = \"layout\"\n";
    fs::write(&manifest, format!("{QEMU_MANIFEST}{dependencies}")).unwrap();
    let source = r#"
        use std::ffi::CLong;
        use layout::lib::width;
        #[abi(C)]
        struct Pair { tag: u8, word: CLong }
        fn main() -> i32 {
            let from_dependency = width();
            #[assert(from_dependency == 8)];
            #[assert(size_of::<[CLong; 2]>() == 16)];
            #[assert(size_of::<Pair>() == 16)];
            #[assert(offset_of::<Pair>(word) == 8)];
            0
        }
    "#;
    fs::write(&entry, source).unwrap();
    let board = json(&hue(&fixture, &["check", "--json"]), true);
    assert_eq!(board["configuration"]["target"], "freestanding");
    assert_eq!(board["configuration"]["c_abi"], "sysv64");

    fs::write(&entry, format!("#[c_abi(sysv64)]\n{source}")).unwrap();
    json(&hue(&fixture, &["check", "--json"]), true);

    fs::write(&entry, format!("#[c_abi(win64)]\n{source}")).unwrap();
    for command in ["check", "build"] {
        let conflict = json(&hue(&fixture, &[command, "--json"]), false);
        assert!(has_diagnostic(&conflict, "HUE-R008"));
        assert!(
            conflict
                .to_string()
                .contains("x86_64-qemu' requires sysv64")
        );
    }

    let host_width = if cfg!(windows) { 4 } else { 8 };
    fs::write(&manifest, format!("name = \"app\"\n{dependencies}")).unwrap();
    let hosted_source = format!(
        "use std::ffi::CLong; use layout::lib::width; fn main() -> i32 {{ \
         let w = width(); #[assert(w == {host_width})]; \
         #[assert(size_of::<CLong>() == {host_width})]; 0 }}"
    );
    fs::write(&entry, hosted_source).unwrap();
    let hosted = json(&hue(&fixture, &["check", "--json"]), true);
    assert_eq!(
        hosted["configuration"]["c_abi"],
        if cfg!(windows) { "win64" } else { "sysv64" }
    );
    if firmware_toolchain_available() {
        json(&hue(&fixture, &["build", "--json"]), true);
    }
}

#[test]
fn both_firmware_build_routes_use_lp64_before_emission() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let manifest = fixture.0.join("hue.toml");
    let explicit = [
        "build",
        "main.hue",
        "--firmware",
        "x86_64-qemu",
        "--out",
        "explicit.bin",
        "--json",
    ];
    let source = |width| {
        format!(
            "use std::ffi::CLong; fn main() -> i32 {{ #[assert(size_of::<CLong>() == {width})]; 0 }}"
        )
    };
    fs::write(&manifest, QEMU_MANIFEST).unwrap();
    fs::write(&entry, source(4)).unwrap();
    let wrong_width = json(&hue(&fixture, &["build", "--json"]), false);
    assert!(has_diagnostic(&wrong_width, "HUE-M009"));

    if firmware_toolchain_available() {
        fs::write(&entry, source(8)).unwrap();
        let board = json(&hue(&fixture, &["build", "--json"]), true);
        assert_eq!(board["firmware"], "x86_64-qemu");
    }

    fs::remove_file(&manifest).unwrap();
    for (width, code) in [(4, "HUE-M009"), (8, "HUE-R008")] {
        let abi = if width == 8 {
            "#[c_abi(win64)]"
        } else {
            ""
        };
        fs::write(
            &entry,
            format!("#[target(freestanding)]{abi}\n{}", source(width)),
        )
        .unwrap();
        let result = json(&hue(&fixture, &explicit), false);
        assert!(has_diagnostic(&result, code), "{result:#}");
    }
    if firmware_toolchain_available() {
        fs::write(
            &entry,
            format!("#[target(freestanding)]\n{}", source(8)),
        )
        .unwrap();
        let board = json(&hue(&fixture, &explicit), true);
        assert_eq!(board["firmware"], "x86_64-qemu");
        assert!(fixture.0.join("explicit.bin").is_file());
    }
}

#[test]
fn firmware_recipe_is_part_of_the_persistent_proof_key() {
    let fixture = Fixture::new();
    let manifest = fixture.0.join("hue.toml");
    // Explicitly use the same C ABI and freestanding environment on both checks.
    // The board identity itself must still isolate the persistent proofs.
    fs::write(
        fixture.0.join("main.hue"),
        "#[c_abi(sysv64)] fn main() -> i32 { let n = 4; #[assert(n < 5)]; 0 }",
    )
    .unwrap();
    let args = ["check", "--json", "--proof-cache", "shared.proof"];
    let hits = |check: serde_json::Value| {
        check["verification_cache"]["persistent"]["hits"]
            .as_u64()
            .unwrap()
    };
    fs::write(&manifest, QEMU_MANIFEST).unwrap();
    assert_eq!(hits(json(&hue(&fixture, &args), true)), 0);
    assert_eq!(hits(json(&hue(&fixture, &args), true)), 1);

    fs::write(
        &manifest,
        "name = \"app\"\n[build]\nenvironment = \"freestanding\"\n",
    )
    .unwrap();
    assert_eq!(hits(json(&hue(&fixture, &args), true)), 0);
    assert_eq!(hits(json(&hue(&fixture, &args), true)), 1);
}

#[test]
fn firmware_header_parser_uses_the_freestanding_elf_target() {
    if !firmware_toolchain_available() {
        eprintln!("skipping header ABI verification: requires Clang and LLD");
        return;
    }
    let fixture = Fixture::new();
    fs::write(fixture.0.join("hue.toml"), QEMU_MANIFEST).unwrap();
    fs::write(
        fixture.0.join("layout.h"),
        r#"
        #if __STDC_HOSTED__ || !defined(__ELF__) || defined(__linux__) || defined(_WIN32)
        #error Expected the freestanding ELF board target
        #endif
        _Static_assert(sizeof(long) == 8, "LP64 required");
        typedef long BoardWord;
        "#,
    )
    .unwrap();
    fs::write(
        fixture.0.join("main.hue"),
        r#"use C "layout.h"; fn main() -> i32 { #[assert(size_of::<BoardWord>() == 8)]; 0 }"#,
    )
    .unwrap();
    json(&hue(&fixture, &["check", "--json"]), true);
}

#[test]
fn firmware_uses_only_slot_backed_container_helpers() {
    let fixture = Fixture::new();
    let path = fixture.0.join("main.hue");
    fs::write(
        &path,
        include_str!("../examples/hash_map/slot_firmware.hue"),
    )
    .unwrap();
    let mut session = Session::one_shot();
    session.set_firmware_target(Some(FirmwareTarget::X86_64Qemu));
    let checked = session.check(&path, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let source = native::emit_firmware_c(&checked, native::Optimizations::default()).unwrap();
    assert!(source.header.contains("#define HUE_HASH_SLOTS 1"));
    assert!(
        source
            .foreign_units
            .iter()
            .any(|unit| unit.text.contains("#define HUE_STRING_SLOTS 64"))
    );
    assert!(source.c_sources.is_empty() && source.links.is_empty());
}

#[test]
fn large_freestanding_data_stack_never_links_virtual_provider() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    fs::write(&entry, format!("#[target(freestanding)]\n{}", include_str!("../examples/virtual_data_stack/main.hue"))).unwrap();
    let mut session=Session::one_shot();
    session.set_firmware_target(Some(FirmwareTarget::X86_64Qemu));
    let checked=session.check(&entry, Settings::default());
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    let emitted=native::emit_firmware_c(&checked,native::Optimizations::default()).unwrap();
    assert!(emitted.foreign_units.is_empty() && emitted.links.is_empty());
    let c=emitted.units.join("\n");
    assert!(c.contains("hue_data_stack_v"));
    assert!(!c.contains("hue_ds_begin") && !c.contains("hue_ds_prefix") && !c.contains("malloc("),"{c}");
}

#[test]
fn firmware_quad_embeds_only_reviewed_provider() {
    let fixture=Fixture::new();
    let entry=fixture.0.join("main.hue");
    fs::write(&entry,include_str!("../examples/firmware_quad/main.hue")).unwrap();
    let mut session=Session::one_shot();
    session.set_firmware_target(Some(FirmwareTarget::X86_64Qemu));
    let checked=session.check(&entry,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let source=native::emit_firmware_c(&checked,native::Optimizations::default()).unwrap();
    assert!(source.c_sources.is_empty()&&source.links.is_empty());
    assert_eq!(source.foreign_units.len(),1);
    assert!(source.foreign_units[0].text.contains("hue_quad_add("));
    assert!(!source.foreign_units[0].text.contains("#include \"vendor/"));
    assert!(!source.foreign_units[0].text.contains("#include \"unity.h\""));
    if firmware_toolchain_available(){
        let result=json(&hue(&fixture,&["build","main.hue","--firmware","x86_64-qemu","--out","quad.bin","--json"]),true);
        assert_eq!(result["firmware"],"x86_64-qemu");
    }
    // A lookalike name and unrelated foreign code never acquire that exemption.
    for bad in [
        "#[target(freestanding)] trusted ffi fn hue_quad_add(a:u64,b:u64)->u64 effects:[];fn main()->i32{if hue_quad_add(1,2)==3{0}else{1}}",
        "#[target(freestanding)] trusted ffi fn arbitrary()->u64 effects:[];fn main()->i32{let a:f128=1.5;let b:f128=2.25;let c=a+b;if c==a{return 1;}if arbitrary()==0{0}else{1}}",
    ]{
        fs::write(&entry,bad).unwrap();
        let checked=session.check(&entry,Settings::default());
        assert!(native::emit_firmware_c(&checked,native::Optimizations::default()).is_err());
    }
}
