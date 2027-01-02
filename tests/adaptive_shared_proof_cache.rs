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

#[test]
fn automatic_repeat_defers_only_memory_only_passes() {
    let f=Scratch::new();
    let cache=f.0.join("cache");
    fs::create_dir(&cache).unwrap();
    let p=main_path(&f,"pkg fn read(items:&[i32],i:usize)->i32{if i<items.len(){return items[i];}0} fn main()->i32{0}");
    let (ok,repeat)=check(&p,&cache,&["--repeat","3"]);
    assert!(ok,"{repeat}");
    let times=repeat["timings"].as_array().unwrap();
    assert_eq!(times.len(),3);
    assert_ne!(times[0]["persistent_cache"]["status"],"deferred_memory_only");
    for t in &times[1..] {
        assert_eq!(t["persistent_cache"]["status"],"deferred_memory_only");
        assert_eq!(t["persistent_cache"]["snapshot_read_ms"],0.0);
        assert_eq!(t["persistent_cache"]["bytes_before"],0);
        assert_eq!(t["persistent_cache"]["bytes_after"],0);
        assert_eq!(t["persistent_cache"]["hits"],0);
        assert_eq!(t["persistent_cache"]["misses"],0);
        assert_eq!(t["cache_misses"],0);
        assert!(t["cache_hits"].as_u64().unwrap()>0);
    }
    let proof=cache.join("proofs-v1.json");
    let snapshot=fs::read(&proof).unwrap();
    let (ok,hot)=check(&p,&cache,&[]);assert!(ok);
    assert!(stats(&hot)["hits"].as_u64().unwrap()>0);
    let (ok,clean)=check(&p,&cache,&["--clean"]);assert!(ok);
    assert_eq!(repeat["verification"],clean["verification"]);
    assert_eq!(hot["verification"],clean["verification"]);
    assert_eq!(fs::read(&proof).unwrap(),snapshot);
    for args in [
        vec!["--repeat","2","--shared-cache",cache.to_str().unwrap()],
        vec!["--repeat","2","--proof-cache-budget","16777216"],
        vec!["--repeat","2","--cache-explain"],
    ] {
        let (ok,r)=check(&p,&cache,&args);assert!(ok,"{r}");
        assert_ne!(r["timings"][1]["persistent_cache"]["status"],"deferred_memory_only");
    }
}

#[test]
fn implicit_session_edits_observe_latest_snapshot_and_preserve_fresh_proof() {
    use hue::{Session,Settings};
    let f=Scratch::new();
    let cache=f.0.join("cache");fs::create_dir(&cache).unwrap();
    let proof=cache.join("proofs-v1.json");
    let source="pkg fn read(items:&[i32],i:usize)->i32 req:[i<items.len()]{items[i]} fn main()->i32{let a=[7,8];read(&a,0)}";
    let p=main_path(&f,source);
    let mut session=Session::default();session.set_default_shared_proof_cache_path(proof.clone());
    let run=|s:&mut Session|s.check(&p,Settings::default());
    // This direct Session is compiled in the test profile. A separate CLI
    // writer must use that exact verifier build, not an optional release
    // portable compiler (PROFILE/OPT_LEVEL are part of the proof build key).
    let check_writer=|path:&Path| {
        let output=Command::new(env!("CARGO_BIN_EXE_hue"))
            .arg("check").arg(path).args(["--json","--timings","--shared-cache"])
            .arg(&cache).env("HUE_CACHE_DIR",&cache).output().unwrap();
        let v:Value=serde_json::from_slice(&output.stdout).unwrap();
        (output.status.success(),v)
    };
    let seed=run(&mut session);assert!(seed.diagnostics.is_empty(),"{:?}",seed.diagnostics);
    let original=fs::read(&proof).unwrap();

    // A different cache writer commits a distinct valid proof between checks.
    let other=f.0.join("other.hue");
    fs::write(&other,"pkg fn independent(xs:&[i32],n:usize)->i32 req:[n<xs.len()]{xs[n]} fn main()->i32{0}").unwrap();
    let (ok,writer)=check_writer(&other);assert!(ok,"{writer}");
    let concurrent=fs::read(&proof).unwrap();assert_ne!(concurrent,original);
    let noop=run(&mut session);
    assert!(noop.diagnostics.is_empty());assert_eq!(noop.persistent_cache.unwrap().status,"deferred_memory_only");
    assert_eq!(fs::read(&proof).unwrap(),concurrent);

    // The no-op has no publication duty after a cooperative prune, either.
    assert_eq!(hue::prune_proof_cache(&proof).unwrap().status,"missing");
    let noop=run(&mut session);assert_eq!(noop.persistent_cache.unwrap().status,"deferred_memory_only");
    assert!(!proof.exists());
    // Another real process seeds the now-pruned epoch.
    let (ok,_)=check_writer(&other);assert!(ok);
    let concurrent=fs::read(&proof).unwrap();

    // A real body edit must open the latest snapshot, not a previous epoch.
    fs::write(&p,source.replace("read(&a,0)","read(&a,1)")).unwrap();
    let edited=run(&mut session);assert!(edited.diagnostics.is_empty());
    let opened=edited.persistent_cache.unwrap();assert_eq!(opened.status,"loaded");assert_eq!(opened.bytes_before,concurrent.len() as u64);
    let fresh=Session::one_shot().check(&p,Settings::default());assert_eq!(edited.diagnostics,fresh.diagnostics);
    let (ok,writer_hot)=check_writer(&other);assert!(ok);assert!(stats(&writer_hot)["hits"].as_u64().unwrap()>0);

    // A held cooperative snapshot lock cannot block a memory-only pass.
    // A changed body must try the current lock and prove independently if busy.
    let lock=fs::read_dir(&cache).unwrap().filter_map(Result::ok)
        .map(|e|e.path()).find(|p|p.extension().is_some_and(|x|x=="lock")).unwrap();
    let held=fs::OpenOptions::new().read(true).write(true).open(lock).unwrap();
    held.lock().unwrap();
    let snapshot=fs::read(&proof).unwrap();
    let noop=run(&mut session);assert_eq!(noop.persistent_cache.unwrap().status,"deferred_memory_only");
    fs::write(&p,source).unwrap();
    let busy=run(&mut session);assert!(busy.diagnostics.is_empty());
    assert_eq!(busy.persistent_cache.unwrap().status,"busy");
    assert_eq!(fs::read(&proof).unwrap(),snapshot);
    held.unlock().unwrap();
    // Changing an actual target selection clears the frontend session state,
    // so even an equal source must not use the deferred-memory-only status.
    session.set_shader_backend(hue::ShaderBackend::Metal);
    let target=run(&mut session);assert!(target.diagnostics.is_empty());
    assert_ne!(target.persistent_cache.unwrap().status,"deferred_memory_only");

    // Corruption is not consumed by no-op; a contract edit invokes normal
    // validation and cannot accept an invalid call because of an old proof.
    fs::write(&proof,b"not a valid proof snapshot").unwrap();
    let noop=run(&mut session);assert_eq!(noop.persistent_cache.unwrap().status,"deferred_memory_only");
    assert_eq!(fs::read(&proof).unwrap(),b"not a valid proof snapshot");
    fs::write(&p,source.replace("i<items.len()","i<0")).unwrap();
    let bad=run(&mut session);assert!(!bad.diagnostics.is_empty());
    let fresh=Session::one_shot().check(&p,Settings::default());assert_eq!(bad.diagnostics,fresh.diagnostics);
    assert_ne!(bad.persistent_cache.unwrap().status,"deferred_memory_only");
}
