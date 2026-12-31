use hue::{native,Session,Settings};
use std::{env,fs,path::PathBuf,process::Command,sync::atomic::{AtomicUsize,Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new(source:&str)->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let path=env::temp_dir().join(format!("hue-collections-facade-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();fs::write(path.join("main.hue"),source).unwrap();Self(path)
    }
    fn write(&self,source:&str){fs::write(self.0.join("main.hue"),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

const LEAF:&str=r#"
use std::collections as c;
fn main()->i32{
    let a:[Option<i32>;2]=[None,Option::Some(42)];
    let x=c::buffer::get(&a,1);
    x??0
}
"#;
const MAP_SET:&str=include_str!("fixtures/derived_mapkey.hue");

#[test]
fn leaf_check_keeps_exact_module_set_and_grouped_map_set_derive_still_checks(){
    let f=Fixture::new(LEAF);let mut s=Session::default();s.set_proof_cache_path(f.0.join("proof.cache"));
    for source in [LEAF,MAP_SET,MAP_SET,LEAF]{
        f.write(source);
        let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
        let mut loaded=c.project.modules.iter().enumerate().filter(|(id,_)|
            c.project.is_std_module(*id)&&c.project.module_source(*id).is_some())
            .map(|(id,_)|c.project.qualified_module(id)).collect::<Vec<_>>();
        loaded.sort();
        if source==LEAF{
            assert_eq!(loaded,["std::collections","std::collections::buffer","std::lib"],"{loaded:?}");
        }else{
            for name in ["std::collections::map","std::collections::set","std::collections::key","std::collections::fixed_set"]{
                assert!(loaded.contains(&name.to_owned()),"{loaded:?}");
            }
        }
        assert!(native::emit(&c).is_ok());
    }
}

#[test]
#[ignore="requires packaged Hue native C/Cranelift tools"]
fn actual_leaf_and_grouped_map_set_derive_execute_source_free(){
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let f=Fixture::new(LEAF);let mut bins=Vec::new();
    let backends:&[&str]=if cfg!(all(target_os="macos",target_arch="aarch64")){&["c"]}else{&["c","cranelift"]};
    for (name,source,wanted) in [("leaf",LEAF,42),("map-set",MAP_SET,0)]{
        f.write(source);
        for backend in backends{for release in [false,true]{
            let out=f.0.join(format!("{name}-{backend}-{release}{}",env::consts::EXE_SUFFIX));
            let mut cmd=Command::new(&cli);cmd.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&out);
            if release{cmd.arg("--release");}
            let b=cmd.output().unwrap();assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));bins.push((out,wanted));
        }}
    }
    fs::remove_file(f.0.join("main.hue")).unwrap();
    for (bin,wanted) in bins{assert_eq!(Command::new(bin).current_dir(&f.0).env_remove("HUE_STD_PATH").status().unwrap().code(),Some(wanted));}
}

#[test]
fn dependency_glob_can_introduce_qualified_facade_alias_after_discovery(){
    let f=Fixture::new("use dep::api::*; @fn main()->i32{let map=Bag::Map::<u64,u64>::new(); if map.len()==0{42}else{1}}");
    fs::create_dir(f.0.join("bindings")).unwrap();let dep=f.0.join("bindings/lib.hue");
    fs::write(&dep,"pub use std::collections as Bag;").unwrap();
    // The glob supplies Bag only after initial lexical path discovery. Eager
    // fallback must already have resolved the facade's reexports.
    let external=format!("api={}",dep.display());
    let output=Command::new(env!("CARGO_BIN_EXE_hue")).current_dir(&f.0)
        .args(["verify","main.hue","--extern",&external,"--json"]).output().unwrap();
    assert!(output.status.success(),"{} {}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
}
