//! Native Apple C object cache: actual executable behavior and conservative misses.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]
use serde_json::Value;
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
    thread,
    time::{Duration, Instant, SystemTime},
};
struct Scratch(PathBuf);
impl Scratch {
    fn new() -> Self {
        let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let p = env::temp_dir().join(format!("hue-mac-c-cache-{}-{stamp}", std::process::id()));
        fs::create_dir(&p).unwrap();
        Self(p)
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
fn cli() -> PathBuf {
    env::var_os("HUE_TEST_PORTABLE_CLI")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")))
}
fn build(
    cli: &Path,
    root: &Path,
    project: &Path,
    cache: &Path,
    label: &str,
    args: &[&str],
    variables: &[(&str, &Path)],
) -> Value {
    let mut cmd = Command::new(cli);
    // Cargo injects dynamic-library lookup directories into test subprocesses.
    // Our fixture CLI is statically linked to its Rust dependencies and must
    // emulate an ordinary stock shell; production always fails closed on
    // these overrides. Explicit test overrides are applied after this.
    cmd.current_dir(project)
        .env_remove("DYLD_LIBRARY_PATH")
        .env_remove("DYLD_FALLBACK_LIBRARY_PATH")
        .env_remove("SDKROOT")
        .env_remove("CPATH")
        .env_remove("LIBRARY_PATH")
        .env("HUE_STD_PATH", root.join("std"))
        .arg("build")
        .arg(if project.join("main.hue").is_file() {
            "main.hue"
        } else {
            "."
        })
        .args([
            "--backend",
            "c",
            "--jobs",
            "2",
            "--json",
            "--timings",
            "--shared-cache",
        ])
        .arg(cache)
        .args(["--out", "app"])
        .args(args);
    for (k, v) in variables {
        cmd.env(k, v);
    }
    let t = Instant::now();
    let out = cmd.output().unwrap();
    let elapsed = t.elapsed().as_secs_f64() * 1000.0;
    let json: Value =
        serde_json::from_slice(&out.stdout).unwrap_or_else(|_| panic!("{label}: {out:?}"));
    assert!(
        out.status.success(),
        "{label}: {json:#}\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    println!(
        "{label}: wall {elapsed:.2} ms c_compile {} ms hits {} c_units {} generated {} source_bytes {}",
        json["native"]["c_compile_ms"],
        json["native"]["c_cache_hits"],
        json["native"]["c_units"],
        json["native"]["units"],
        json["native"]["source_bytes"]
    );
    json
}
fn hits(json: &Value) -> u64 {
    json["native"]["c_cache_hits"].as_u64().unwrap()
}
fn run(project: &Path, exit: i32) -> ExitStatus {
    let mut child = Command::new(project.join("app"))
        .current_dir(project)
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        if let Some(status) = child.try_wait().unwrap() {
            assert_eq!(status.code(), Some(exit));
            return status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("native fixture timed out: {}", project.display());
        }
        thread::sleep(Duration::from_millis(10));
    }
}
fn text_bytes(project: &Path) -> Vec<u8> {
    let out = Command::new("/usr/bin/otool")
        .args(["-s", "__TEXT", "__text"])
        .arg(project.join("app"))
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    // Ignore file name and virtual addresses, retain all instruction bytes.
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .skip(2)
        .flat_map(|line| line.split_whitespace().skip(1))
        .flat_map(|word| word.as_bytes().iter().copied())
        .collect()
}
fn entries(cache: &Path) -> Vec<PathBuf> {
    fs::read_dir(cache.join("c-objects"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "cobj"))
        .collect()
}

#[test]
#[ignore = "requires the stock Apple Silicon C SDK; no compiler/SDK env overrides"]
fn apple_c_cache_accepts_project_and_cli_opt_in() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch = Scratch::new();
    let cache = scratch.0.join("cache");
    let cli = cli();
    let project = scratch.0.join("portable manifest");
    fs::create_dir_all(project.join("src")).unwrap();
    let manifest = project.join("hue.toml");
    fs::write(&manifest, "name = \"portable_cache\"\nversion = \"0.1.0\"\n[build]\nc_cache = true\n").unwrap();
    fs::write(project.join("src/main.hue"), include_str!("../examples/compression/main.hue")).unwrap();
    let cold = build(&cli, root, &project, &cache, "manifest opt-in cold", &["--release"], &[]);
    assert_eq!(hits(&cold), 0);
    run(&project, 0);
    let warm = build(&cli, root, &project, &cache, "manifest opt-in warm", &["--release"], &[]);
    assert!(hits(&warm) > 0);
    run(&project, 0);
    let clean = build(&cli, root, &project, &cache, "manifest opt-in clean", &["--release","--clean"], &[]);
    assert_eq!(hits(&clean), 0);
    run(&project, 0);
    fs::write(&manifest, "name = \"portable_cache\"\nversion = \"0.1.0\"\n").unwrap();
    let explicit = build(&cli, root, &project, &cache, "CLI opt-in warm", &["--release","--c-cache"], &[]);
    assert_eq!(hits(&explicit), hits(&warm));
    run(&project, 0);
}

#[test]
#[ignore = "requires the stock Apple Silicon C SDK; no compiler/SDK env overrides"]
fn apple_c_object_cache_hits_and_invalidates() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch = Scratch::new();
    let cache = scratch.0.join("cache");
    let cli = cli();
    let source = include_str!("../examples/compression/main.hue")
        .replace("@fn main() -> i32 {", "@fn codec_main() -> i32 {");
    let source = format!(
        "use C \"probe.c\";\nuse C \"probe.m\";\ntrusted ffi fn cache_probe()->i32 effects: [];\ntrusted ffi fn cache_objc_probe()->i32 effects: [];\n{source}\n@fn main()->i32{{let s=codec_main@();if s!=0{{return 100+s;}}let objc=cache_objc_probe();if objc!=23{{return objc;}}cache_probe()}}\n"
    );
    let a = scratch.0.join("a");
    let b = scratch.0.join("b");
    for p in [&a, &b] {
        fs::create_dir(p).unwrap();
        fs::write(p.join("main.hue"), &source).unwrap();
        fs::write(p.join("probe.c"),"#include \"probe.h\"\n#ifndef HUE_MAC_CACHE_TEST_BIAS_89\n#define HUE_MAC_CACHE_TEST_BIAS_89 2\n#endif\nint cache_probe(void){return BASE+HUE_MAC_CACHE_TEST_BIAS_89;}\n").unwrap();
        fs::write(p.join("probe.h"), "#define BASE 7\n").unwrap();
        fs::write(p.join("probe_objc.h"), "#define HUE_OBJC_BASE 21\n").unwrap();
        fs::write(
            p.join("probe.m"),
            "#include \"probe_objc.h\"\n#ifndef HUE_MAC_OBJC_CACHE_TEST_BIAS_89\n#define HUE_MAC_OBJC_CACHE_TEST_BIAS_89 2\n#endif\nint cache_objc_probe(void){return @encode(int)[0]=='i'?HUE_OBJC_BASE+HUE_MAC_OBJC_CACHE_TEST_BIAS_89:1;}\n",
        )
        .unwrap();
    }
    let cold = build(&cli, root, &a, &cache, "cold release", &["--release"], &[]);
    assert_eq!(hits(&cold), 0);
    run(&a, 9);
    let all =
        cold["native"]["units"].as_u64().unwrap() + cold["native"]["c_units"].as_u64().unwrap();
    assert!(all >= 6); // C and Objective-C units use distinct cache identities
    let original = fs::read(a.join("app")).unwrap();
    let original_text = text_bytes(&a);
    assert!(!original_text.is_empty());
    let warm = build(
        &cli,
        root,
        &a,
        &cache,
        "same path warm release",
        &["--release"],
        &[],
    );
    assert_eq!(hits(&warm), all);
    run(&a, 9);
    println!(
        "same-source Mach-O byte-identical: {}",
        fs::read(a.join("app")).unwrap() == original
    );
    assert_eq!(
        text_bytes(&a),
        original_text,
        "same-source cached instruction bytes differ"
    );
    let cross = build(
        &cli,
        root,
        &b,
        &cache,
        "cross-project warm release",
        &["--release"],
        &[],
    );
    assert!(hits(&cross) >= 3);
    run(&b, 9);
    let warm = build(
        &cli,
        root,
        &b,
        &cache,
        "cross-project repeated release",
        &["--release"],
        &[],
    );
    assert_eq!(hits(&warm), all);
    let cached_text = text_bytes(&b);
    let clean = build(
        &cli,
        root,
        &b,
        &cache,
        "stock uncached release",
        &["--release", "--clean"],
        &[],
    );
    assert_eq!(hits(&clean), 0);
    run(&b, 9);
    assert_eq!(
        text_bytes(&b),
        cached_text,
        "uncached versus cached executable instruction mismatch"
    );
    fs::write(b.join("probe.h"), "#define BASE 9\n").unwrap();
    let changed = build(
        &cli,
        root,
        &b,
        &cache,
        "changed same-size header",
        &["--release"],
        &[],
    );
    assert!(hits(&changed) < all);
    run(&b, 11);
    let changed = build(
        &cli,
        root,
        &b,
        &cache,
        "changed macro",
        &["--release", "--c-define", "HUE_MAC_CACHE_TEST_BIAS_89=5"],
        &[],
    );
    assert!(hits(&changed) < all);
    run(&b, 14);
    let dev = build(
        &cli,
        root,
        &b,
        &cache,
        "changed profile",
        &["--c-define", "HUE_MAC_CACHE_TEST_BIAS_89=5"],
        &[],
    );
    assert_eq!(hits(&dev), 0);
    run(&b, 14);
    let dev_warm = build(
        &cli,
        root,
        &b,
        &cache,
        "warm dev",
        &["--c-define", "HUE_MAC_CACHE_TEST_BIAS_89=5"],
        &[],
    );
    assert_eq!(hits(&dev_warm), all);
    run(&b, 14);
    let objects = entries(&cache);
    assert!(objects.len() >= all as usize);
    for p in &objects {
        let mut bytes = fs::read(p).unwrap();
        bytes[0] ^= 1;
        fs::write(p, bytes).unwrap();
    }
    let repaired = build(
        &cli,
        root,
        &b,
        &cache,
        "corrupt checksum miss and regenerate",
        &["--c-define", "HUE_MAC_CACHE_TEST_BIAS_89=5"],
        &[],
    );
    assert_eq!(hits(&repaired), 0);
    run(&b, 14);
    let repaired = build(
        &cli,
        root,
        &b,
        &cache,
        "repaired warm",
        &["--c-define", "HUE_MAC_CACHE_TEST_BIAS_89=5"],
        &[],
    );
    assert_eq!(hits(&repaired), all);
    run(&b, 14);
    let stock = Path::new("/usr/bin/cc");
    let explicit = build(
        &cli,
        root,
        &b,
        &cache,
        "explicit compiler bypass",
        &[
            "--cc",
            "/usr/bin/cc",
            "--c-define",
            "HUE_MAC_CACHE_TEST_BIAS_89=5",
        ],
        &[],
    );
    assert_eq!(hits(&explicit), 0);
    run(&b, 14);
    let custom = build(
        &cli,
        root,
        &b,
        &cache,
        "HUE_CC bypass",
        &["--c-define", "HUE_MAC_CACHE_TEST_BIAS_89=5"],
        &[("HUE_CC", stock)],
    );
    assert_eq!(hits(&custom), 0);
    run(&b, 14);
    let sdk = Command::new("/usr/bin/xcrun")
        .arg("--show-sdk-path")
        .output()
        .unwrap();
    assert!(sdk.status.success());
    let sdk = PathBuf::from(String::from_utf8(sdk.stdout).unwrap().trim());
    let override_sdk = build(
        &cli,
        root,
        &b,
        &cache,
        "exact stock SDK override distinct identity",
        &["--c-define", "HUE_MAC_CACHE_TEST_BIAS_89=5"],
        &[("SDKROOT", &sdk)],
    );
    assert_eq!(hits(&override_sdk), 0);
    run(&b, 14);
    let stock_sdk_warm = build(&cli,root,&b,&cache,"exact stock SDKROOT warm",&["--c-define", "HUE_MAC_CACHE_TEST_BIAS_89=5"],&[("SDKROOT", &sdk)]);
    assert_eq!(hits(&stock_sdk_warm), all);
    run(&b,14);
    let loader_override = build(
        &cli,
        root,
        &b,
        &cache,
        "explicit loader environment bypass",
        &["--c-define", "HUE_MAC_CACHE_TEST_BIAS_89=5"],
        &[("DYLD_LIBRARY_PATH", &scratch.0)],
    );
    assert_eq!(hits(&loader_override), 0);
    run(&b, 14);
    let wrapper = scratch.0.join("wrapper");
    fs::create_dir(&wrapper).unwrap();
    let cc = wrapper.join("cc");
    fs::write(&cc, "#!/bin/sh\nexec /usr/bin/cc \"$@\"\n").unwrap();
    fs::set_permissions(&cc, fs::Permissions::from_mode(0o700)).unwrap();
    let mut path = vec![wrapper];
    path.extend(env::split_paths(&env::var_os("PATH").unwrap()));
    let path = PathBuf::from(env::join_paths(path).unwrap());
    let path_override = build(
        &cli,
        root,
        &b,
        &cache,
        "PATH wrapper bypass",
        &["--c-define", "HUE_MAC_CACHE_TEST_BIAS_89=5"],
        &[("PATH", &path)],
    );
    assert_eq!(hits(&path_override), 0);
    run(&b, 14);
    // Modify generated Hue code, not a vendor/helper translation unit.
    let changed_source = source.replace("cache_probe()}\n", "if cache_probe()==14{15}else{99}}\n");
    assert_ne!(changed_source, source);
    fs::write(b.join("main.hue"), changed_source).unwrap();
    let body = build(
        &cli,
        root,
        &b,
        &cache,
        "changed Hue caller",
        &["--c-define", "HUE_MAC_CACHE_TEST_BIAS_89=5"],
        &[],
    );
    assert!(hits(&body) < all && hits(&body) >= 3);
    run(&b, 15);
    // Objective-C's own headers/macros must invalidate its separately
    // namespaced object; all C units remain reusable.
    fs::write(b.join("probe_objc.h"), "#define HUE_OBJC_BASE 31\n").unwrap();
    let objc_header = build(
        &cli,
        root,
        &b,
        &cache,
        "Objective-C same-size header",
        &["--c-define", "HUE_MAC_CACHE_TEST_BIAS_89=5"],
        &[],
    );
    assert_eq!(hits(&objc_header), all - 1);
    run(&b, 33);
    let objc_macro = build(
        &cli,
        root,
        &b,
        &cache,
        "Objective-C macro",
        &[
            "--c-define",
            "HUE_MAC_CACHE_TEST_BIAS_89=5",
            "--c-define",
            "HUE_MAC_OBJC_CACHE_TEST_BIAS_89=5",
        ],
        &[],
    );
    assert!(hits(&objc_macro) < all && hits(&objc_macro) >= 3);
    run(&b, 36);
    let objc_warm = build(
        &cli,
        root,
        &b,
        &cache,
        "Objective-C repeated macro",
        &[
            "--c-define",
            "HUE_MAC_CACHE_TEST_BIAS_89=5",
            "--c-define",
            "HUE_MAC_OBJC_CACHE_TEST_BIAS_89=5",
        ],
        &[],
    );
    assert_eq!(hits(&objc_warm), all);
    run(&b, 36);
    let tiny = scratch.0.join("tiny");
    fs::create_dir(&tiny).unwrap();
    fs::write(tiny.join("main.hue"), "fn main()->i32{0}").unwrap();
    for label in ["tiny cold bypass", "tiny warm bypass"] {
        let t = build(&cli, root, &tiny, &cache, label, &["--release"], &[]);
        assert_eq!(hits(&t), 0);
        run(&tiny, 0);
    }
}

#[test]
#[ignore = "requires the stock Apple Silicon C SDK; measures matched builds, not a performance gate"]
fn apple_c_object_cache_matched_build_timings() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch = Scratch::new();
    let cache = scratch.0.join("cache");
    let cli = cli();
    let a = scratch.0.join("a");
    let b = scratch.0.join("b");
    for p in [&a, &b] {
        fs::create_dir(p).unwrap();
        fs::copy(
            root.join("examples/compression/main.hue"),
            p.join("main.hue"),
        )
        .unwrap();
    }
    let first = build(&cli, root, &a, &cache, "seed A", &["--release"], &[]);
    assert_eq!(hits(&first), 0);
    run(&a, 0);
    let all =
        first["native"]["units"].as_u64().unwrap() + first["native"]["c_units"].as_u64().unwrap();
    let cross = build(
        &cli,
        root,
        &b,
        &cache,
        "first B cross-project",
        &["--release"],
        &[],
    );
    assert!(hits(&cross) >= 3);
    run(&b, 0);
    let mut uncached = Vec::new();
    let mut warm = Vec::new();
    for _ in 0..3 {
        let t = Instant::now();
        let report = build(
            &cli,
            root,
            &b,
            &cache,
            "matched uncached",
            &["--release", "--clean"],
            &[],
        );
        uncached.push(t.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(hits(&report), 0);
        run(&b, 0);
        let expected = text_bytes(&b);
        let t = Instant::now();
        let report = build(&cli, root, &b, &cache, "matched warm", &["--release"], &[]);
        warm.push(t.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(hits(&report), all);
        run(&b, 0);
        assert_eq!(text_bytes(&b), expected);
    }
    uncached.sort_by(f64::total_cmp);
    warm.sort_by(f64::total_cmp);
    println!(
        "Matched stock Apple C release build wall ms, clean {uncached:?}, warm {warm:?}, medians {:.2}/{:.2}",
        uncached[1], warm[1]
    );
}

fn copy_source_tree(from: &Path, to: &Path) {
    fs::create_dir(to).unwrap();
    for item in fs::read_dir(from).unwrap() {
        let path = item.unwrap().path();
        let target = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy_source_tree(&path, &target);
        } else {
            fs::copy(path, target).unwrap();
        }
    }
}

// The Apple cache intentionally admits only sufficiently large eligible C
// workloads. Metal source bytes do not count toward the 256 KiB threshold,
// and compact literal lowering can put these fixtures below it. Use a real, runtime-checked C data workload
// alongside each unchanged GPU oracle; this is not padding or an override.
fn add_eligible_c_workload(project: &Path) {
    use std::fmt::Write as _;
    let src = project.join("src");
    let mut c = String::from("#include <stdint.h>\nstatic const uint32_t words[40000]={\n");
    let mut expected = 0u32;
    for i in 0..40000u32 {
        let value = i.wrapping_mul(2654435761).wrapping_add(0x4d3c2b1a);
        expected = expected.wrapping_add(value);
        write!(&mut c, "{value}u,").unwrap();
        if i % 16 == 15 {
            c.push('\n');
        }
    }
    writeln!(&mut c, "}};\nint cache_workload_probe(void){{uint32_t sum=0;for(unsigned i=0;i<40000;i++)sum+=words[i];return sum=={expected}u?0:99;}}").unwrap();
    assert!(c.len() > 256 * 1024);
    fs::write(src.join("cache_workload.c"), c).unwrap();
    let main = src.join("main.hue");
    let original = fs::read_to_string(&main).unwrap();
    let signature = if original.contains("@fn main()->i32 {") {
        "@fn main()->i32 {"
    } else {
        "@fn main() -> i32 {"
    };
    assert_eq!(original.matches(signature).count(), 1);
    let mut source = original.replacen(
        signature,
        &format!("{signature}\n    let cache_status=cache_workload_probe();if cache_status!=0{{return cache_status;}}"),
        1,
    );
    // Keep the original leading module documentation attached to its module.
    let at = source.find('\n').unwrap() + 1;
    source.insert_str(at, "use C \"cache_workload.c\";\ntrusted ffi fn cache_workload_probe()->i32 effects: [];\n");
    fs::write(main, source).unwrap();
}

#[test]
#[ignore = "requires stock Apple Silicon native C and Metal SDK (offscreen only)"]
fn apple_objc_cache_real_metal_outputs() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch = Scratch::new();
    let cli = cli();
    for (name, expected_units) in [
        ("render_metal_compute", 10),
        ("render_metal_hdr", 8),
        ("render_metal_indexed", 8),
    ] {
        let original = root.join("examples").join(name);
        let project = scratch.0.join(name);
        fs::create_dir(&project).unwrap();
        fs::copy(original.join("hue.toml"), project.join("hue.toml")).unwrap();
        copy_source_tree(&original.join("src"), &project.join("src"));
        add_eligible_c_workload(&project);
        let cache = scratch.0.join(format!("{name}-cache"));
        let flags = ["--release", "--shader-backend", "metal", "--c-cache"];
        let cold = build(
            &cli,
            root,
            &project,
            &cache,
            &format!("{name} cold"),
            &flags,
            &[],
        );
        assert_eq!(hits(&cold), 0);
        let all =
            cold["native"]["c_units"].as_u64().unwrap() + cold["native"]["units"].as_u64().unwrap();
        assert_eq!(all, expected_units, "{name} native unit inventory changed");
        run(&project, 0);
        let warm = build(
            &cli,
            root,
            &project,
            &cache,
            &format!("{name} warm"),
            &flags,
            &[],
        );
        assert_eq!(hits(&warm), all);
        run(&project, 0);
        let text = text_bytes(&project);
        let clean = build(
            &cli,
            root,
            &project,
            &cache,
            &format!("{name} clean"),
            &["--release", "--shader-backend", "metal", "--clean"],
            &[],
        );
        assert_eq!(hits(&clean), 0);
        assert_eq!(text_bytes(&project), text);
        fs::remove_dir_all(project.join("src")).unwrap();
        fs::remove_dir_all(&cache).unwrap();
        run(&project, 0);
        println!(
            "PASS {name}: real native GPU output cached and source-free clean, identical instructions"
        );
    }
}
