use serde_json::Value;
use std::{fs,path::{Path,PathBuf},process::Command,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture{
    fn new()->Self{static NEXT:AtomicUsize=AtomicUsize::new(0);let path=std::env::temp_dir().join(format!("hue-cache-inventory-{}-{}-{}",std::process::id(),std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos(),NEXT.fetch_add(1,Ordering::Relaxed)));fs::create_dir(&path).unwrap();Self(path)}
    fn run(&self,path:&Path,operation:&str,explicit:bool)->Value{
        let mut c=Command::new(env!("CARGO_BIN_EXE_hue"));c.args(["cache",operation]).env("HUE_CACHE_DIR",path);
        if explicit{c.arg(path);} let out=c.arg("--json").output().unwrap();assert!(out.status.success(),"{}",String::from_utf8_lossy(&out.stderr));serde_json::from_slice(&out.stdout).unwrap()
    }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn layer<'a>(r:&'a Value,n:&str)->&'a Value{r["layers"].as_array().unwrap().iter().find(|l|l["name"]==n).unwrap()}
#[test]
fn inventory_counts_known_layers_and_never_touches_payloads(){
    let f=Fixture::new();let root=f.0.join("cache");fs::create_dir(&root).unwrap();
    let key="a".repeat(64);
    fs::write(root.join("proofs-v1.json"),[0u8;13]).unwrap();
    fs::write(root.join(format!(".hue-proof-{key}.lock")),[0u8;3]).unwrap();
    fs::write(root.join(format!(".hue-proof-{key}.tmp")),[0u8;5]).unwrap();
    for (dir,ext,n) in [("syntax-v1","ast",17),("patterns-v1","mac",19),("typed-v1","ir",23),("cranelift-objects-v1","obj",29),("c-objects","cobj",31)]{
        let d=root.join(dir);fs::create_dir(&d).unwrap();fs::write(d.join(format!("{key}.{ext}")),vec![1u8;n]).unwrap();
        fs::write(d.join("unrelated.dat"),[2u8;7]).unwrap();
        fs::write(d.join("lock"),[3u8;2]).unwrap();
        fs::write(d.join(format!(".hue-cache-stage-v2.{key}.1.2.tmp")),[4u8;3]).unwrap();
        fs::create_dir(d.join(format!("{}.{}","b".repeat(64),ext))).unwrap();
    }
    let stencil=root.join("cranelift-stencils-v1");fs::create_dir(&stencil).unwrap();fs::write(stencil.join("stencils.pack"),[5u8;37]).unwrap();fs::write(stencil.join("stencils.1.2.tmp"),[6u8;11]).unwrap();
    fs::write(root.join("notes.txt"),[7u8;9]).unwrap();let unrelated=root.join("unknown");fs::create_dir(&unrelated).unwrap();fs::write(unrelated.join("big.bin"),[8u8;100]).unwrap();
    let report=f.run(&root,"inventory",true);
    assert_eq!(report["schema"],"hue.cache-inventory.v1");assert_eq!(report["artifact_files"],7);assert_eq!(report["stored_bytes"],169);assert_eq!(report["staging_bytes"],31);assert_eq!(report["lock_bytes"],13);assert_eq!(report["recognized_bytes"],213);
    assert_eq!(report["ignored_regular_bytes"],44);assert_eq!(report["ignored_entries"],12);
    assert_eq!(layer(&report,"cranelift-stencils-v1")["budget_basis"],"decoded_payload_bytes");
    assert_eq!(f.run(&root,"stats",true),report);assert_eq!(f.run(&root,"inventory",false),report);
    assert_eq!(fs::read(root.join("proofs-v1.json")).unwrap(),vec![0;13]);
    assert_eq!(fs::read(unrelated.join("big.bin")).unwrap(),vec![8;100]);
    assert_eq!(fs::read(root.join("syntax-v1").join(format!(".hue-cache-stage-v2.{key}.1.2.tmp"))).unwrap(),vec![4;3]);
    let legacy=f.run(&root.join("proofs-v1.json"),"stats",true);assert_eq!(legacy["status"],"invalid");
}
#[test]
fn missing_and_malformed_cache_roots_are_not_created(){
    let f=Fixture::new();let root=f.0.join("not-created");let r=f.run(&root,"inventory",true);assert_eq!(r["status"],"missing");assert_eq!(r["recognized_bytes"],0);assert!(!root.exists());
    fs::create_dir(&root).unwrap();fs::write(root.join("syntax-v1"),b"not a bucket").unwrap();let r=f.run(&root,"inventory",true);assert_eq!(layer(&r,"syntax-v1")["status"],"not_directory");assert_eq!(r["recognized_bytes"],0);assert_eq!(fs::read(root.join("syntax-v1")).unwrap(),b"not a bucket");
}
#[test]
fn redirected_bucket_is_not_traversed_if_symlink_creation_supported(){
    let f=Fixture::new();let root=f.0.join("cache");let outside=f.0.join("other");fs::create_dir(&root).unwrap();fs::create_dir(&outside).unwrap();fs::write(outside.join(format!("{}.ast","a".repeat(64))),[1u8;99]).unwrap();
    #[cfg(unix)] let linked=std::os::unix::fs::symlink(&outside,root.join("syntax-v1"));
    #[cfg(windows)] let linked=std::os::windows::fs::symlink_dir(&outside,root.join("syntax-v1"));
    #[cfg(any(unix,windows))] if linked.is_ok(){let r=f.run(&root,"inventory",true);assert_eq!(layer(&r,"syntax-v1")["status"],"redirected");assert_eq!(r["stored_bytes"],0);assert_eq!(r["skipped_redirects"],1);}
}

#[test]
fn deep_audit_checks_payload_integrity_and_reports_compression_without_writes(){
    let f=Fixture::new();let root=f.0.join("cache");let bucket=root.join("syntax-v1");fs::create_dir_all(&bucket).unwrap();
    let key="a".repeat(64);let good=bucket.join(format!("{key}.ast"));let decoded=vec![42u8;65536];let encoded=hue::cache_codec::encode(&decoded);let mut hash=blake3::Hasher::new();hash.update(key.as_bytes());hash.update(&encoded);let mut payload=hash.finalize().as_bytes().to_vec();payload.extend_from_slice(&encoded);fs::write(&good,&payload).unwrap();
    let audit=|success:bool|{let out=Command::new(env!("CARGO_BIN_EXE_hue")).args(["cache","audit"]).arg(&root).arg("--json").output().unwrap();assert_eq!(out.status.success(),success,"{}",String::from_utf8_lossy(&out.stderr));serde_json::from_slice::<Value>(&out.stdout).unwrap()};
    let first=audit(true);let a=&layer(&first,"syntax-v1")["audit"];assert_eq!(a["valid_files"],1);assert_eq!(a["decoded_bytes"],65536);assert!(layer(&first,"syntax-v1")["stored_bytes"].as_u64().unwrap()<65536);
    let bad=bucket.join(format!("{}.ast","b".repeat(64)));fs::write(&bad,&payload).unwrap(); // mismatched filename checksum
    let unknown=bucket.join("unrelated.ast");fs::write(&unknown,b"not cache").unwrap();
    let second=audit(false);let a=&layer(&second,"syntax-v1")["audit"];assert_eq!(a["valid_files"],1);assert_eq!(a["invalid_files"],1);assert_eq!(a["issues"][0]["file"],bad.file_name().unwrap().to_str().unwrap());
    assert_eq!(fs::read(&bad).unwrap(),payload);assert_eq!(fs::read(&good).unwrap(),payload);assert_eq!(fs::read(&unknown).unwrap(),b"not cache");assert!(!bucket.join("lock").exists());
}

#[test]
fn configured_budget_is_proportional_and_invalid_values_refuse(){
    let f=Fixture::new();let root=f.0.join("cache");
    let run=|raw:&str|Command::new(env!("CARGO_BIN_EXE_hue")).args(["cache","inventory"]).arg(&root).arg("--json").env(hue::cache_limits::ENV,raw).output().unwrap();
    let out=run("1048576");assert!(out.status.success());let report:Value=serde_json::from_slice(&out.stdout).unwrap();assert_eq!(report["configured_budget_bytes"],1048576);assert!(report["publication_budget_bytes"].as_u64().unwrap()<=1048576);
    let sum:u64=report["layers"].as_array().unwrap().iter().map(|l|l["effective_publication_bytes"].as_u64().unwrap()).sum();assert_eq!(sum,report["publication_budget_bytes"].as_u64().unwrap());assert!(!root.exists());
    let bad=run("not-a-number");assert!(!bad.status.success());assert!(String::from_utf8_lossy(&bad.stderr).contains(hue::cache_limits::ENV));assert!(!root.exists());
    let zero=run("0");assert!(zero.status.success());let zero:Value=serde_json::from_slice(&zero.stdout).unwrap();assert_eq!(zero["publication_budget_bytes"],0);
}
