use hue::{Session,Settings,native};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture {
    fn new(s:&str)->Self {
        static N:AtomicUsize=AtomicUsize::new(0);
        let path=std::env::temp_dir().join(format!("hue-plain-trait-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();fs::write(path.join("main.hue"),s).unwrap();Self(path)
    }
    fn update(&self,s:&str){fs::write(self.0.join("main.hue"),s).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const GOOD:&str=include_str!("fixtures/plain_generic_traits.hue");
#[test]
fn direct_and_bound_generic_witnesses_with_types_and_extents(){
    let f=Fixture::new(GOOD);let mut s=Session::default();let c=f.check(&mut s);
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    let native=native::emit(&c).unwrap();
    assert!(!native.units.is_empty());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(hue::native::emit_cranelift(&c,true,false).is_ok());
}
#[test]
fn rejects_overlap_unbound_parameters_and_wrong_nominal_layout_and_recovers_warm(){
    let f=Fixture::new(GOOD);let mut s=Session::default();
    for bad in [
        GOOD.replace("fn read<B:Size>", "impl Size for Boxed<i32>{fn count(&self)->usize{99}} fn read<B:Size>"),
        GOOD.replace("fn read<B:Size>", "impl<U> Size for Boxed<U>{fn count(&self)->usize{99}} fn read<B:Size>"),
        GOOD.replace("impl<T> Size for Boxed<T>", "impl<T,U> Size for Boxed<T>"),
        GOOD.replace("let y:Boxed<u64> = Boxed{value:9,count:3};", "let y:u64 = 9;"),
        GOOD.replace("fn count(&self)->usize{self.count}", "fn count(&self)->usize{false}"),
    ] {
        f.update(&bad);let c=f.check(&mut s);assert!(!c.diagnostics.is_empty(),"{bad}");
    }
    f.update(GOOD);assert!(f.check(&mut s).diagnostics.is_empty());
    f.update(&GOOD.replace("fn count(&self)->usize{N}","fn count(&self)->usize{N+1}"));
    let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
}

#[test]
fn direct_capacity_records_and_inline_text_keep_real_type_and_extent() {
    const CAP:&str=include_str!("fixtures/capacity_generic_traits.hue");
    const STR:&str=include_str!("fixtures/capacity_string_trait.hue");
    let f=Fixture::new(CAP);let mut session=Session::default();
    let c=f.check(&mut session);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_ok());
    f.update(&CAP.replace("Pair<Buffer<i32;3>,Buffer<u8;3>> = Pair{left:a,right:Buffer{data:[1,2,3]}}","Pair<Buffer<i32;3>,Buffer<u8;4>> = Pair{left:a,right:b}"));
    assert!(!f.check(&mut session).diagnostics.is_empty());
    f.update(&CAP.replace("struct Counter<;N>{tag:usize}","struct Counter<;N>{tag:usize} struct Impostor<;N>{tag:usize}").replace("let c:Counter<7> = Counter{tag:0};","let c:Impostor<7> = Impostor{tag:0};"));
    assert!(!f.check(&mut session).diagnostics.is_empty());
    f.update(&CAP.replace("Pair<Buffer<T;N>,Buffer<U;N>>","Pair<Buffer<T;N>,Buffer<U;M>>"));
    assert!(!f.check(&mut session).diagnostics.is_empty());
    f.update(STR);let c=f.check(&mut session);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(hue::native::emit_cranelift(&c,true,false).is_ok());
}
