use hue::{Session,Settings,native};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture {
    fn new(source:&str)->Self{
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let path=std::env::temp_dir().join(format!("hue-mapkey-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();fs::write(path.join("main.hue"),source).unwrap();Self(path)
    }
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
    fn write(&self,source:&str){fs::write(self.0.join("main.hue"),source).unwrap();}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}

#[test]
fn derive_mapkey_nested_types_and_alias_are_statically_generated(){
    for source in [include_str!("fixtures/derived_mapkey.hue"),include_str!("fixtures/derived_mapkey_freestanding.hue")] {
        let f=Fixture::new(source);let c=f.check(&mut Session::default());
        assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
        let native_source=source.replace("#[target(freestanding)]","");
        let hosted=Fixture::new(&native_source);let c=hosted.check(&mut Session::default());
        assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
        assert!(native::emit(&c).is_ok(),"{:?}",native::emit(&c).err());
        #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
        assert!(native::emit_cranelift(&c,true,false).is_ok());
    }
}
#[test]
fn derive_mapkey_rechecks_field_shape_and_coherence_on_warm_edit(){
    let source="use std::collections::MapKey; #[derive(MapKey)] struct K{a:u64} fn main(){}";
    let f=Fixture::new(source);let mut s=Session::default();
    assert!(f.check(&mut s).diagnostics.is_empty());
    f.write(&source.replace("a:u64","a:f32"));
    assert!(f.check(&mut s).diagnostics.iter().any(|d|d.code=="HUE-T015"));
    f.write(include_str!("fail/derive_mapkey_duplicate_impl.hue"));
    assert!(!f.check(&mut s).diagnostics.is_empty());
    f.write(&source.replace("a:u64","a:u64,b:bool"));
    let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_ok());
}
