use serde_json::Value;
use std::{env,fs,path::{Path,PathBuf},process::Command,sync::atomic::{AtomicUsize,Ordering}};
struct Scratch(PathBuf);
impl Scratch {
    fn new()->Self{
        static N:AtomicUsize=AtomicUsize::new(0);
        let p=env::temp_dir().join(format!("hue-crypto-{}-{}-{}",std::process::id(),
            std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos(),N.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&p).unwrap();Self(p)
    }
    fn source(&self,s:&str)->PathBuf{let p=self.0.join("main.hue");fs::write(&p,s).unwrap();p}
}
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn fixture()->PathBuf{Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_oracle/main.hue")}
fn check(path:&Path,extra:&[&str])->(bool,Value){
    let r=Command::new(env!("CARGO_BIN_EXE_hue")).args(["verify","--audit","--json"]).arg(path).args(extra).output().unwrap();
    (r.status.success(),serde_json::from_slice(&r.stdout).unwrap())
}
#[test]
fn crypto_audit_distinguishes_native_provider_trust_from_bounds_proofs(){
    let(ok,r)=check(&fixture(),&["--deny-unchecked"]);assert!(ok,"{}",r["diagnostics"]);
    assert_eq!(r["status"],"CONDITIONAL");
    let s=&r["audit"]["summary"];
    assert_eq!(s["unchecked_sites"],0);
    assert_eq!(s["unverified_obligations"],0);
    for suffix in ["hue_crypto_sha256","hue_crypto_hmac_sha256","hue_crypto_verify_hmac_sha256","hue_crypto_random"] {
        assert!(r["audit"]["foreign_boundaries"].as_array().unwrap().iter()
            .any(|b| b["function"].as_str().is_some_and(|name|name.ends_with(suffix)) && b["conditional"]==true),"{suffix}: {r}");
    }
    let(ok,r)=check(&fixture(),&["--deny-trust"]);assert!(!ok,"{r}");
    assert!(r["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-V015"));
}
#[test]
fn crypto_provider_requires_host_and_explicit_effect_marker(){
    let f=Scratch::new();
    let(ok,r)=check(&f.source("#[target(freestanding)]\nuse std::crypto::fill;fn main()->i32{0}"),&[]);
    assert!(!ok,"{r}");
    assert!(r["diagnostics"].as_array().unwrap().iter().any(|d|d["message"].as_str().unwrap_or("").contains("requires a hosted target")));
    let(ok,r)=check(&f.source("use std::crypto::fill; fn main()->bool {let mut b:[u8;1]=[0];fill(&mut b)}"),&[]);
    assert!(!ok,"{r}");
}
#[test]
#[ignore="requires native C crypto provider and packaged Windows CLI"]
fn crypto_native_oracle_all_profiles(){ native_oracle(&fixture()); }
fn native_oracle(source:&Path){
    let cli=match env::var_os("HUE_TEST_PORTABLE_CLI"){
        Some(p)=>fs::canonicalize(p).unwrap(),
        None if !cfg!(windows)=>PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None=>panic!("set HUE_TEST_PORTABLE_CLI"),
    };
    let scratch=Scratch::new(); let exe=scratch.0.join(if cfg!(windows){"crypto.exe"}else{"crypto"});
    for backend in ["c","cranelift"]{for release in [false,true]{
        let mut cmd=Command::new(&cli);cmd.arg("build").arg(source).args(["--backend",backend,"--out"]).arg(&exe);
        if release{cmd.arg("--release");}
        let r=cmd.output().unwrap();assert!(r.status.success(),"{}\n{}",String::from_utf8_lossy(&r.stdout),String::from_utf8_lossy(&r.stderr));
        assert_eq!(Command::new(&exe).status().unwrap().code(),Some(0));
    }}
}

#[test]
fn hkdf_provider_audit_and_alias_negative(){
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_hkdf_oracle/main.hue");
    let(ok,r)=check(&source,&["--deny-unchecked"]);assert!(ok,"{}",r["diagnostics"]);
    assert_eq!(r["audit"]["summary"]["unchecked_sites"],0);
    assert_eq!(r["audit"]["summary"]["unverified_obligations"],0);
    let f=Scratch::new();
    let(ok,r)=check(&f.source("use std::crypto::hkdf_expand_sha256; @fn main()->bool {let z:u8=0;let mut b:[u8;32]=[z;32];let info:[u8;1]=[1];hkdf_expand_sha256@(&b,&info,&mut b)}"),&[]);
    assert!(!ok,"overlap must reject: {r}");
}
#[test]
#[ignore="requires native crypto provider and packaged Windows CLI"]
fn hkdf_native_oracle_all_profiles(){
    native_oracle(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_hkdf_oracle/main.hue"));
}
#[test]
fn aead_lifetime_alias_and_bad_key_audit(){
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_aead_oracle/main.hue");
    let(ok,r)=check(&source,&["--deny-unchecked"]);assert!(ok,"{}",r["diagnostics"]);
    assert_eq!(r["status"],"CONDITIONAL");
    assert_eq!(r["audit"]["summary"]["unchecked_sites"],0);
    assert_eq!(r["audit"]["summary"]["unverified_obligations"],0);
    let f=Scratch::new();
    let prefix="use std::crypto::aead::{GcmNonce,aes256_gcm_key,aes256_gcm_close,aes256_gcm_seal}; @fn main()->bool {let z:u8=0;let bytes:[u8;32]=[z;32];let nonce=GcmNonce{bytes:[z;12]};let k=aes256_gcm_key@(&bytes);if k.is_null(){return false;}let mut out:[u8;32]=[z;32];let plain:[u8;16]=[z;16];";
    for suffix in [
        "aes256_gcm_close(k);aes256_gcm_seal@(k,nonce,bytes[0..0],&plain,&mut out)}",
        "aes256_gcm_seal@(k,nonce,bytes[0..0],&plain,&mut out)}",
        "let r=aes256_gcm_seal@(k,nonce,bytes[0..0],out[0..16],&mut out);aes256_gcm_close(k);r}",
    ] {
        let(ok,r)=check(&f.source(&format!("{prefix}{suffix}")),&[]);
        assert!(!ok,"aead invalid lifetime/alias escaped: {r}");
    }
    let(ok,r)=check(&f.source("use std::crypto::aead::{aes256_gcm_key,aes256_gcm_close};@fn main()->bool{let z:u8=0;let bad:[u8;31]=[z;31];let k=aes256_gcm_key@(&bad);if k.is_null(){return false;}aes256_gcm_close(k);true}"),&[]);
    assert!(!ok,"bad key length accepted: {r}");
    // The widened shared-slice signature domain still doesn't accept an
    // arbitrary raw address in place of a declared checked handle protocol.
    let(ok,r)=check(&f.source("fn invalid(raw:^mut (),a:&[u8],b:&[u8],out:&mut [u8]) req:[Disjoint(a,a.len(),out,out.len()),Disjoint(b,b.len(),out,out.len())] {if out.len()>0 && a.len()>0 {out[0]=a[0];}} fn main()->i32{0}"),&[]);
    assert!(!ok,"raw authority accepted: {r}");
}
#[test]
#[ignore="requires native AES-GCM provider and packaged Windows CLI"]
fn aead_native_oracle_all_profiles(){
    native_oracle(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_aead_oracle/main.hue"));
}

#[test]
fn crypto_wipe_is_allocation_free_and_audited(){
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_memory/main.hue");
    let(ok,r)=check(&source,&["--deny-unchecked"]);assert!(ok,"{}",r["diagnostics"]);
    assert!(r["audit"]["foreign_boundaries"].as_array().unwrap().iter().any(|b|
        b["function"].as_str().is_some_and(|s|s.ends_with("hue_crypto_wipe")) &&
        b["effects"]["allocates"]==false));
}
#[test]
#[ignore="requires packaged native provider CLI"]
fn crypto_wipe_native_all_profiles(){
    native_oracle(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_memory/main.hue"));
}

#[test]
fn crypto_stream_lifetime_is_checked(){
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_stream_oracle/main.hue");
    let(ok,r)=check(&source,&["--deny-unchecked"]);assert!(ok,"{}",r["diagnostics"]);
    assert_eq!(r["audit"]["summary"]["unchecked_sites"],0);
    assert_eq!(r["audit"]["summary"]["unverified_obligations"],0);
    let f=Scratch::new();
    let p="use std::crypto::{sha256_begin,hash_update,hash_finish,hash_close};@fn main()->bool{let h=sha256_begin@();if h.is_null(){return false;}let msg:[u8;1]=[0];";
    for suffix in [
        "hash_close(h);hash_update@(h,&msg)}",
        "hash_update@(h,&msg)}",
        "hash_close(h);hash_close(h);true}",
    ]{
        let(ok,r)=check(&f.source(&format!("{p}{suffix}")),&[]);
        assert!(!ok,"invalid hash handle escaped: {r}");
    }
}
#[test]
#[ignore="requires native crypto provider and packaged Windows CLI"]
fn crypto_stream_native_all_profiles(){
    native_oracle(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_stream_oracle/main.hue"));
}

#[test]
fn crypto_stream_mac_provider_audit(){
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_stream_mac/main.hue");
    let(ok,r)=check(&source,&["--deny-unchecked"]);assert!(ok,"{}",r["diagnostics"]);
    assert_eq!(r["audit"]["summary"]["unchecked_sites"],0);
    assert_eq!(r["audit"]["summary"]["unverified_obligations"],0);
}
#[test]
#[ignore="requires native crypto provider and packaged Windows CLI"]
fn crypto_stream_mac_native_all_profiles(){
    native_oracle(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_stream_mac/main.hue"));
}

#[test]
fn portable_crypto_provider_audit_and_alias_refusal(){
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_portable_oracle/main.hue");
    let(ok,r)=check(&source,&["--deny-unchecked"]);assert!(ok,"{}",r["diagnostics"]);
    assert_eq!(r["audit"]["summary"]["unchecked_sites"],0);
    assert_eq!(r["audit"]["summary"]["unverified_obligations"],0);
    let f=Scratch::new();
    let(ok,r)=check(&f.source("use std::crypto::blake2b;fn main()->bool{let z:u8=0;let mut b:[u8;32]=[z;32];blake2b(&b,&mut b)}"),&[]);
    assert!(!ok,"overlapping digest unexpectedly accepted: {r}");
}
#[test]
#[ignore="requires packaged native C toolchain"]
fn portable_crypto_native_all_profiles(){
    native_oracle(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_portable_oracle/main.hue"));
}

#[test]
fn crypto_four_disjoint_read_views_are_required(){
    let f=Scratch::new();
    let source="fn transform(a:&[u8],b:&[u8],c:&[u8],d:&[u8],out:&mut[u8]) req:[Disjoint(a,a.len(),out,out.len()),Disjoint(b,b.len(),out,out.len()),Disjoint(c,c.len(),out,out.len()),Disjoint(d,d.len(),out,out.len())] {if a.len()>0&&b.len()>0&&c.len()>0&&d.len()>0&&out.len()>0{out[0]=a[0].bit_xor(b[0]).bit_xor(c[0]).bit_xor(d[0]);}} fn main()->i32{0}";
    let(ok,r)=check(&f.source(source),&["--deny-unchecked"]);assert!(ok,"{}",r["diagnostics"]);
    for missing in [
        "Disjoint(a,a.len(),out,out.len()),",
        "Disjoint(b,b.len(),out,out.len()),",
        "Disjoint(c,c.len(),out,out.len()),",
        ",Disjoint(d,d.len(),out,out.len())",
    ] {
        let(ok,r)=check(&f.source(&source.replace(missing,"")),&[]);
        assert!(!ok,"a missing full disjoint pair was accepted: {r}");
    }
}

#[test]
fn xchacha_provider_audit_and_alias_negative(){
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_xchacha_oracle/main.hue");
    let(ok,r)=check(&source,&["--deny-unchecked"]);assert!(ok,"{}",r["diagnostics"]);
    assert_eq!(r["audit"]["summary"]["unchecked_sites"],0);
    assert_eq!(r["audit"]["summary"]["unverified_obligations"],0);
    let f=Scratch::new();
    let(ok,r)=check(&f.source("use std::crypto::xchacha20_poly1305_seal;fn main()->bool{let z:u8=0;let mut key:[u8;32]=[z;32];let nonce:[u8;24]=[z;24];let data:[u8;16]=[z;16];xchacha20_poly1305_seal(&key,&nonce,data[0..0],&data,&mut key)}"),&[]);
    assert!(!ok,"key output alias accepted: {r}");
}
#[test]
#[ignore="requires packaged native C toolchain"]
fn xchacha_native_all_profiles(){
    native_oracle(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_xchacha_oracle/main.hue"));
}

#[test]
fn argon2id_provider_audit_and_alias_negative(){
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_argon2id_oracle/main.hue");
    let(ok,r)=check(&source,&["--deny-unchecked"]);assert!(ok,"{}",r["diagnostics"]);
    assert_eq!(r["audit"]["summary"]["unchecked_sites"],0);
    assert_eq!(r["audit"]["summary"]["unverified_obligations"],0);
    assert!(r["audit"]["foreign_boundaries"].as_array().unwrap().iter().any(|b|
        b["function"].as_str().is_some_and(|s|s.ends_with("hue_crypto_argon2id")) && b["effects"]["allocates"]==true));
    let f=Scratch::new();
    let(ok,r)=check(&f.source("use std::crypto::{argon2id,argon2id_default_params}; @fn main()->bool{let z:u8=0;let mut p:[u8;32]=[z;32];let salt:[u8;16]=[z;16];argon2id@(&p,&salt,argon2id_default_params(),&mut p)}"),&[]);
    assert!(!ok,"password/output alias accepted: {r}");
    let(ok,r)=check(&f.source("use std::crypto::{argon2id,argon2id_default_params}; fn main()->bool{let z:u8=0;let p:[u8;32]=[z;32];let salt:[u8;16]=[z;16];let mut out:[u8;32]=[z;32];argon2id(&p,&salt,argon2id_default_params(),&mut out)}"),&[]);
    assert!(!ok,"allocation-capable KDF accepted in pure fn: {r}");
}
#[test]
#[ignore="requires packaged native C toolchain"]
fn argon2id_native_all_profiles(){
    native_oracle(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_argon2id_oracle/main.hue"));
}

#[test]
fn ed25519_provider_audit(){
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_ed25519_oracle/main.hue");
    let(ok,r)=check(&source,&["--deny-unchecked"]);assert!(ok,"{}",r["diagnostics"]);
    assert_eq!(r["audit"]["summary"]["unchecked_sites"],0);
    assert_eq!(r["audit"]["summary"]["unverified_obligations"],0);
    for name in ["hue_crypto_ed25519_public","hue_crypto_ed25519_sign","hue_crypto_ed25519_verify"]{
        assert!(r["audit"]["foreign_boundaries"].as_array().unwrap().iter().any(|b|
            b["function"].as_str().is_some_and(|s|s.ends_with(name)) && b["effects"]["allocates"]==false));
    }
    let (ok,r)=check(&source,&["--deny-trust"]);assert!(!ok,"native provider must remain explicit trust: {r}");
}
#[test]
#[ignore="requires packaged native C toolchain"]
fn ed25519_native_all_profiles(){
    native_oracle(&Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/crypto_ed25519_oracle/main.hue"));
}

#[cfg(target_os="macos")]
#[test]
#[ignore="requires native Apple C compiler and system crypto providers"]
fn macos_native_crypto_oracles_execute_without_project_sources(){
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let cli=Path::new(env!("CARGO_BIN_EXE_hue"));
    let scratch=Scratch::new();
    let cases=[
        "crypto_oracle","crypto_hkdf_oracle","crypto_stream_oracle","crypto_stream_mac",
        "crypto_memory","crypto_portable_oracle","crypto_xchacha_oracle",
        "crypto_argon2id_oracle","crypto_ed25519_oracle","unsupported_aes",
    ];
    for name in cases {
        let source=if name=="unsupported_aes"{
            // The Mac C provider must fail closed; never call seal/open
            // with a null or unowned handle to bypass checked lifetimes.
            b"use std::crypto::aead::{aes256_gcm_key,aes256_gcm_close}; @fn main()->i32{let z:u8=0;let bytes:[u8;32]=[z;32];let key=aes256_gcm_key@(&bytes);if key.is_null(){return 0;}aes256_gcm_close(key);1}".to_vec()
        }else{fs::read(root.join("examples").join(name).join("main.hue")).unwrap()};
        for release in [false,true]{
            let key=format!("{name}-{release}");
            let project=scratch.0.join(format!("{key}-source"));
            let run=scratch.0.join(format!("{key}-run"));
            fs::create_dir(&project).unwrap();fs::create_dir(&run).unwrap();
            let main=project.join("main.hue");fs::write(&main,&source).unwrap();
            let exe=run.join("crypto");
            let mut build=Command::new(cli);
            build.current_dir(&project).env("HUE_STD_PATH",root.join("std"))
                .arg("build").arg(&main).args(["--backend","c","--jobs","2","--out"]).arg(&exe);
            if release{build.arg("--release");}
            let result=build.output().unwrap();
            assert!(result.status.success(),"{key}: {}\n{}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
            fs::remove_dir_all(&project).unwrap();
            // Verify actual reached platform dependencies, not merely the
            // source projection. Hash-only/portable binaries need no Security.
            let linked=Command::new("/usr/bin/otool").arg("-L").arg(&exe).output().unwrap();
            assert!(linked.status.success());
            let libraries=String::from_utf8_lossy(&linked.stdout);
            assert_eq!(libraries.contains("Security.framework"),name=="crypto_oracle","{key}: {libraries}");
            assert!(!libraries.contains("libcrypto"),"{key}: {libraries}");
            assert_eq!(Command::new(&exe).current_dir(&run).env_remove("HUE_STD_PATH").status().unwrap().code(),Some(0),"{key}");
        }
    }
}

#[cfg(target_os="macos")]
#[test]
#[ignore="requires native Apple C compiler and system crypto providers"]
fn macos_native_crypto_failures_and_output_boundaries(){
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    let scratch=Scratch::new();
    let native=root.join("std/src/crypto");
    let exe=scratch.0.join("native-contracts");
    let mut build=Command::new("/usr/bin/xcrun");
    build.args(["-sdk","macosx","clang","-std=c11","-O2","-Wall","-Wextra","-Werror","-framework","Security"])
        .arg(root.join("tests/fixtures/crypto/macos_native_contracts.c"));
    for source in ["hash.c","random.c","aead.c","portable.c","ed25519_provider.c"]{
        build.arg(native.join(source));
    }
    let result=build.arg("-o").arg(&exe).output().unwrap();
    assert!(result.status.success(),"{}",String::from_utf8_lossy(&result.stderr));
    let result=Command::new(exe).output().unwrap();
    assert!(result.status.success(),"{}\n{}",String::from_utf8_lossy(&result.stdout),String::from_utf8_lossy(&result.stderr));
    assert!(String::from_utf8_lossy(&result.stdout).contains("AES-GCM unavailable output unchanged"));
    // Existing native fixtures exercise the real production wrappers with
    // deterministic injection, not a substitute system RNG or crypto primitive.
    for source in [
        "examples/crypto_oracle/native_failure.c",
        "examples/crypto_hkdf_oracle/native_limit.c",
        "examples/crypto_argon2id_oracle/native_fault.c",
    ]{
        let input=root.join(source);
        let exe=scratch.0.join(input.file_stem().unwrap());
        let result=Command::new("/usr/bin/xcrun")
            .args(["-sdk","macosx","clang","-std=c11","-O2","-Wall","-Wextra","-Werror"])
            .arg(input).arg("-o").arg(&exe).output().unwrap();
        assert!(result.status.success(),"{source}: {}",String::from_utf8_lossy(&result.stderr));
        assert!(Command::new(exe).status().unwrap().success(),"{source}");
    }
}
