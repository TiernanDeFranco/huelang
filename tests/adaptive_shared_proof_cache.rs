use serde_json::Value;
use std::{fs,path::{Path,PathBuf},process::Command,sync::atomic::{AtomicUsize,Ordering}};

struct Scratch(PathBuf);
impl Scratch{fn new()->Self{static N:AtomicUsize=AtomicUsize::new(0);let p=std::env::temp_dir().join(format!("hue-adaptive-proof-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));fs::create_dir(&p).unwrap();Self(p)}}
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn check(p:&Path,cache:&Path,args:&[&str])->(bool,Value){
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let r=Command::new(cli).arg("check").arg(p).args(["--json","--timings"]).args(args)
        .env("HUE_CACHE_DIR",cache).output().unwrap();
    let v=serde_json::from_slice(&r.stdout).unwrap_or_else(|e|panic!("{e}: {}",String::from_utf8_lossy(&r.stdout)));
    (r.status.success(),v)
}
fn stats(v:&Value)->&Value{&v["timings"][0]["persistent_cache"]}
fn main_path(f:&Scratch,text:&str)->PathBuf{let p=f.0.join("main.hue");fs::write(&p,text).unwrap();p}
#[test]
fn automatic_cheap_bypass_does_not_open_or_delete_explicit_snapshot(){
    let f=Scratch::new();let cache=f.0.join("cache");fs::create_dir(&cache).unwrap();
    let p=main_path(&f,"fn main()->i32 {let n=17;return n+3;}");
    let proof=cache.join("proofs-v1.json");
    let (ok,cold)=check(&p,&cache,&[]);assert!(ok,"{cold}");
    assert_eq!(stats(&cold)["status"],"bypassed_cheap");assert_eq!(stats(&cold)["skipped_cheap"],1);
    assert_eq!(cold["timings"][0]["cache_hits"],0);assert_eq!(cold["timings"][0]["cache_misses"],1);
    assert!(!proof.exists());
    let (ok,clean)=check(&p,&cache,&["--clean"]);assert!(ok);assert_eq!(cold["verification"],clean["verification"]);
    let path=cache.to_str().unwrap();
    let (ok,_)=check(&p,&cache,&["--shared-cache",path]);assert!(ok);
    let original=fs::read(&proof).unwrap();
    let (ok,explicit)=check(&p,&cache,&["--shared-cache",path]);assert!(ok);
    assert_eq!(stats(&explicit)["skipped_cheap"],0);assert_eq!(stats(&explicit)["hits"],1);
    let (ok,hot)=check(&p,&cache,&[]);assert!(ok);
    assert_eq!(stats(&hot)["status"],"bypassed_cheap");assert_eq!(stats(&hot)["snapshot_read_ms"],0.0);
    assert_eq!(stats(&hot)["bytes_before"],0);assert_eq!(hot["verification"],clean["verification"]);
    assert_eq!(fs::read(&proof).unwrap(),original);
    let (ok,explained)=check(&p,&cache,&["--cache-explain"]);assert!(ok);
    assert_eq!(stats(&explained)["skipped_cheap"],0);assert_eq!(stats(&explained)["hits"],1);
    let private=f.0.join("private.json");
    let (ok,_)=check(&p,&cache,&["--proof-cache",private.to_str().unwrap()]);assert!(ok);
    let (ok,local)=check(&p,&cache,&["--proof-cache",private.to_str().unwrap()]);assert!(ok);
    assert_eq!(stats(&local)["skipped_cheap"],0);assert_eq!(stats(&local)["hits"],1);
    let (ok,budget)=check(&p,&cache,&["--proof-cache-budget","16777216"]);assert!(ok);
    assert_eq!(stats(&budget)["skipped_cheap"],0);assert_eq!(stats(&budget)["hits"],1);
    let (ok,repeat)=check(&p,&cache,&["--repeat","2"]);assert!(ok);
    assert_eq!(stats(&repeat)["skipped_cheap"],0);
}
#[test]
fn mixed_policy_reverifies_cheap_and_reuses_expensive_proofs(){
    let f=Scratch::new();let cache=f.0.join("cache");fs::create_dir(&cache).unwrap();
    let p=main_path(&f,r#"
pkg fn cheap()->i32{let n=17;return n+3;}
pkg fn expensive(items:&[i32],i:usize)->i32{if i<items.len(){return items[i];}0}
fn main()->i32{0}
"#);
    let (ok,cold)=check(&p,&cache,&[]);assert!(ok,"{cold}");
    assert_eq!(stats(&cold)["skipped_cheap"],2,"{cold}");
    let path=cache.join("proofs-v1.json");let original=fs::read(&path).unwrap();
    let (ok,hot)=check(&p,&cache,&[]);assert!(ok,"{hot}");
    assert_eq!(stats(&hot)["skipped_cheap"],2);assert_eq!(stats(&hot)["hits"],1);
    assert_eq!(hot["timings"][0]["cache_hits"],1);assert_eq!(hot["timings"][0]["cache_misses"],2);
    assert_eq!(fs::read(&path).unwrap(),original);
    let (ok,clean)=check(&p,&cache,&["--clean"]);assert!(ok);assert_eq!(hot["verification"],clean["verification"]);
    // Explicit users may already have cached cheap records. A mixed
    // automatic check leaves those entries untouched, rather than purging.
    let (ok,_)=check(&p,&cache,&["--shared-cache",cache.to_str().unwrap()]);assert!(ok);
    let explicit=fs::read(&path).unwrap();
    assert_ne!(explicit,original);
    let (ok,mixed)=check(&p,&cache,&[]);assert!(ok);
    assert_eq!(stats(&mixed)["skipped_cheap"],2);assert_eq!(stats(&mixed)["hits"],1);
    assert_eq!(fs::read(&path).unwrap(),explicit);
    // A retained unrelated snapshot must survive an all-cheap invocation.
    fs::write(&p,"fn main()->i32{0}").unwrap();
    let (ok,bypass)=check(&p,&cache,&[]);assert!(ok);assert_eq!(stats(&bypass)["status"],"bypassed_cheap");
    assert_eq!(stats(&bypass)["snapshot_read_ms"],0.0);
    assert_eq!(fs::read(&path).unwrap(),explicit);
}
#[test]
fn cache_admission_never_accepts_invalid_constant_or_pointer_operation(){
    let f=Scratch::new();let cache=f.0.join("cache");fs::create_dir(&cache).unwrap();
    for text in [
        "fn main()->i32{let n:i32=2147483647;n+1}",
        "pkg fn bad(items:&[i32],i:usize)->i32{items[i]} fn main()->i32{0}",
    ]{
        let p=main_path(&f,text);
        let (ok,default)=check(&p,&cache,&[]);assert!(!ok,"{default}");
        let (ok,clean)=check(&p,&cache,&["--clean"]);assert!(!ok,"{clean}");
        assert_eq!(default["diagnostics"],clean["diagnostics"]);
        assert_eq!(default["verification"],clean["verification"]);
    }
}
