use sha2::{Digest, Sha256};
#[path = "crates/huec/std_bundle.rs"]
mod std_bundle;
use std::{env, fs, path::Path, process::Command};

fn hash_path(path: &Path, hash: &mut Sha256) {
    if path.is_dir() {
        let mut children: Vec<_> = fs::read_dir(path)
            .expect("read verifier source directory")
            .map(|entry| entry.expect("read source entry").path())
            .collect();
        children.sort();
        for child in children {
            hash_path(&child, hash);
        }
    } else {
        let name = path.to_string_lossy();
        let bytes = fs::read(path).expect("read verifier build input");
        hash.update((name.len() as u64).to_le_bytes());
        hash.update(name.as_bytes());
        hash.update((bytes.len() as u64).to_le_bytes());
        hash.update(bytes);
    }
}

// The firmware backend may link only this exact compiler-bundled arithmetic
// provider, never arbitrary user-provided C. Expand quoted includes at compiler
// build time so the native SDK has no dependency on a mutable std directory.
fn expand_quad(path: &Path, root: &Path, out: &mut String, depth: usize) {
    assert!(depth < 32 && path.starts_with(root), "invalid bundled quad inclusion");
    let source=fs::read_to_string(path).expect("read bundled SoftFloat source");
    for line in source.lines() {
        if let Some(name)=line.trim().strip_prefix("#include \"").and_then(|s| s.strip_suffix('"')) {
            let child=path.parent().unwrap().join(name).canonicalize().expect("resolve bundled Quad include");
            expand_quad(&child,root,out,depth+1);
        } else {
            out.push_str(line);out.push('\n');
        }
    }
}
fn bundle_quad_firmware() {
    let root=Path::new("std/src/num").canonicalize().expect("bundled numeric source");
    let mut source=String::new();
    expand_quad(&root.join("quad.c"),&root,&mut source,0);
    fs::write(Path::new(&env::var_os("OUT_DIR").unwrap()).join("hue_quad_firmware.c"),source)
        .expect("write bundled SoftFloat firmware unit");
}
fn main() {
    bundle_quad_firmware();
    // Recursive parsing, syntax decoding and verification share the CLI's
    // main stack. Reserve address space for bounded expression chains.
    // This affects the host compiler only, never a generated Hue binary.
    if env::var("TARGET").is_ok_and(|t| t.ends_with("windows-msvc")) {
        println!("cargo:rustc-link-arg-bin=hue=/STACK:33554432");
    }
    let mut hash = Sha256::new();
    println!("cargo:rerun-if-changed=std/src");
    println!("cargo:rerun-if-changed=crates/huec/std_bundle.rs");
    let (stdlib, _) = std_bundle::snapshot(Path::new("std/src")).expect("read bundled std");
    println!("cargo:rustc-env=HUE_STD_SHA256={stdlib}");
    hash.update(stdlib.as_bytes());
    for input in ["crates/huec/src", "Cargo.toml", "Cargo.lock", "build.rs"] {
        println!("cargo:rerun-if-changed={input}");
        hash_path(Path::new(input), &mut hash);
    }
    for key in ["TARGET", "PROFILE", "OPT_LEVEL", "CARGO_ENCODED_RUSTFLAGS"] {
        hash.update(key.as_bytes());
        hash.update(env::var_os(key).unwrap_or_default().as_encoded_bytes());
        hash.update([0]);
    }
    let rustc = env::var_os("RUSTC").expect("Cargo sets RUSTC");
    let version = Command::new(rustc)
        .arg("-vV")
        .output()
        .expect("read Rust compiler version");
    assert!(version.status.success(), "read Rust compiler version");
    hash.update(version.stdout);
    println!("cargo:rustc-env=HUE_PROOF_BUILD={:x}", hash.finalize());
}
