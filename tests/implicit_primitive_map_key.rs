use hue::{native, Session, Settings};
use std::{env,fs,path::PathBuf,process::Command,sync::atomic::{AtomicUsize,Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new()->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let root=env::temp_dir().join(format!("hue-implicit-map-key-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&root).unwrap();Self(root)
    }
    fn write(&self,source:&str){fs::write(self.0.join("main.hue"),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

const HASH:&str=r#"
use std::primitive::min_i32;
fn main()->i32 {
    let a:u64=42;
    if (&a).hash()==12058926934050108962 {min_i32(42,43)}else{1}
}
"#;
const EQUAL:&str=r#"
use std::primitive::min_i32;
fn main()->i32 {
    let a:u64=42;let b:u64=42;let c:u64=43;
    if (&a).equal(&b)&&!(&a).equal(&c){min_i32(42,43)}else{2}
}
"#;
#[test]
fn either_primitive_method_discovers_key_policy_without_collection_import(){
    let f=Fixture::new();let mut s=Session::default();
    s.set_proof_cache_path(f.0.join("proof.cache"));
    // Both spellings independently request their provider. Alternating
    // source with one method removed prevents one hint hiding another.
    for source in [HASH,EQUAL,HASH,EQUAL]{
        f.write(source);
        let warm=f.check(&mut s);let cold=f.check(&mut Session::default());
        for c in [&warm,&cold]{
            assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
            assert!(c.project.modules.iter().enumerate().any(|(id,_)|c.project.is_std_module(id)&&c.project.qualified_module(id)=="std::collections::key"));
            assert!(native::emit(c).is_ok());
        }
        assert_eq!(native::emit(&warm).unwrap().units,native::emit(&cold).unwrap().units);
    }
}

#[test]
fn unrelated_user_method_named_hash_preserves_scope_and_no_std_root(){
    let f=Fixture::new();
    f.write("struct Token{n:u64}impl Token{fn hash(&self)->u64{self.n}}fn main()->i32{let x=Token{n:42};if (&x).hash()==42{42}else{1}}");
    let c=f.check(&mut Session::default());assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    // No std identifier was supplied; a user method with this spelling
    // must not by itself activate a standard-library root.
    assert!(c.project.std_root.is_none());
}

#[test]
#[ignore="requires packaged Hue native C/Cranelift tools"]
fn actual_implicit_primitive_key_calls_execute_source_free(){
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let f=Fixture::new();let mut bins=Vec::new();
    let backends:&[&str]=if cfg!(all(target_os="macos",target_arch="aarch64")){&["c"]}else{&["c","cranelift"]};
    for (name,source) in [("hash",HASH),("equal",EQUAL)]{
        f.write(source);
        for backend in backends{for release in [false,true]{
            let out=f.0.join(format!("{name}-{backend}-{release}{}",env::consts::EXE_SUFFIX));
            let mut cmd=Command::new(&cli);cmd.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&out);
            if release{cmd.arg("--release");}
            let b=cmd.output().unwrap();assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));bins.push(out);
        }}
    }
    fs::remove_file(f.0.join("main.hue")).unwrap();
    for bin in bins{assert_eq!(Command::new(bin).current_dir(&f.0).env_remove("HUE_STD_PATH").status().unwrap().code(),Some(42));}
}
