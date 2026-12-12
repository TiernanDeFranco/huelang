#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]

use hue::{Session, Settings, VerificationStatus, native};
use std::{env, fs, path::PathBuf, process::Command, time::SystemTime};

fn checked_example() -> hue::Check {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/owned_shapes");
    let check = Session::default().check(&path, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(check.summaries.iter().all(|summary| {
        summary.status == VerificationStatus::Verified
            && !summary.assumes_allocation_success
            && !summary.assumes_foreign_contracts
    }));
    check
}

#[test]
fn erased_owner_uses_the_borrowed_descriptor_and_concrete_witnesses() {
    let check = checked_example();
    let c = native::emit_with_limit(&check, 1).unwrap();
    assert!(c.header.contains("sizeof(hue_trait_ref) == 16"));
    assert_eq!(c.units[0].matches("malloc(").count(), 2);
    assert_eq!(
        c.units[0]
            .matches("static const hue_trait_slot hue_trait_table_")
            .count(),
        2
    );
    let circle_measure = check
        .functions
        .iter()
        .find(|function| function.signature.name == "pkg::main::Shape::pkg::main::Circle::measure")
        .unwrap()
        .id;
    let source = &c.units[0];
    assert!(
        source.lines().any(|line| line.contains(&format!("hue_f{circle_measure}("))
            && line.contains(".data")),
        "{source}"
    );
    let object = native::emit_cranelift(&check, false, true).unwrap();
    assert!(!object.code.bytes.is_empty());
    let ir = object.code.ir.unwrap();
    // The later calls cross a block boundary or use a saved erased descriptor.
    let main = ir
        .split_once("; main (hue_f")
        .unwrap()
        .1
        .split("\n; ")
        .next()
        .unwrap();
    assert_eq!(main.matches("call_indirect").count(), 1);
    assert!(
        ir.split_once("; measure (hue_f")
            .unwrap()
            .1
            .contains("call_indirect")
    );
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn native_trait_owner_moves_and_borrows_do_not_allocate_or_duplicate_cleanup() {
    let clang = if let Some(path) = env::var_os("HUE_TEST_PORTABLE_CLI") {
        PathBuf::from(path)
            .parent()
            .unwrap()
            .join("libexec/llvm-mingw/bin/clang.exe")
    } else {
        PathBuf::from("clang")
    };
    let check = checked_example();
    let work = Fixture::new();
    let observer = work.0.join("observe.c");
    fs::write(
        &observer,
        r#"
#include <assert.h>
#include <stdint.h>
#include <stdlib.h>

int __real_main(void);
void *__real_malloc(size_t);
void __real_free(void *);
static int active, requests, releases, decline;
static void *live;

void *__wrap_malloc(size_t size) {
    if (!active) return __real_malloc(size);
    assert(!live && requests < 2);
    size_t expected = ++requests == 1 ? 4 : 16;
    assert(size == expected);
    if (decline == requests) return NULL;
    live = __real_malloc(size);
    assert(live && (uintptr_t)live % expected == 0);
    return live;
}

void __wrap_free(void *address) {
    if (active) {
        assert(address && address == live);
        ++releases;
        live = NULL;
    }
    __real_free(address);
}

int __wrap_main(void) {
    const char *scenario = getenv("HUE_TRAIT_ALLOC_FAILURE");
    decline = scenario ? *scenario - '0' : 0;
    active = 1;
    int status = __real_main();
    active = 0;
    assert(!live);
    if (decline) {
        assert(requests == decline && releases == decline - 1);
        return status == 9 + decline ? 0 : 91;
    }
    assert(requests == 2 && releases == 2);
    return status;
}
"#,
    )
    .unwrap();
    let c = native::emit_with_limit(&check, 1).unwrap();
    let source = work.0.join("shapes.c");
    fs::write(&source, format!("{}\n{}", c.header, c.units[0])).unwrap();
    let objects = work.0.join("shapes.o");
    let executable = work.0.join("shapes.exe");
    for (profile, release) in [("-O0", false), ("-O2", true)] {
        let object = native::emit_cranelift(&check, release, false).unwrap();
        fs::write(&objects, object.code.bytes).unwrap();
        for input in [&source, &objects] {
            let output = Command::new(&clang)
                .args([profile, "-fno-builtin-malloc", "-fno-builtin-free"])
                .arg(input)
                .arg(&observer)
                .arg("-Wl,--wrap=main,--wrap=malloc,--wrap=free")
                .arg("-o")
                .arg(&executable)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{input:?} {profile}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            for decline in ["0", "1", "2"] {
                let status = Command::new(&executable)
                    .env("HUE_TRAIT_ALLOC_FAILURE", decline)
                    .status()
                    .unwrap();
                assert_eq!(status.code(), Some(0), "{input:?} {profile} {decline}");
            }
        }
    }
}

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let clock = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!(
            "hue-native-trait-owner-{}-{clock}",
            std::process::id()
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
