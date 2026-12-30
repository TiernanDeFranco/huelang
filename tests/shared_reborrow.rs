use hue::{Session,Settings,native};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture{
 fn new(source:&str)->Self{
  static N:AtomicUsize=AtomicUsize::new(0);
  let root=std::env::temp_dir().join(format!("hue-reborrow-{}-{}",std::process::id(),N.fetch_add(1,Ordering::Relaxed)));
  fs::create_dir(&root).unwrap();fs::write(root.join("main.hue"),source).unwrap();Self(root)
 }
 fn write(&self,s:&str){fs::write(self.0.join("main.hue"),s).unwrap()}
 fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
#[test]
fn checked_shared_reborrow_uses_live_pointee_in_calls_and_bindings(){
 let f=Fixture::new(include_str!("fixtures/shared_reborrow.hue"));let c=f.check(&mut Session::default());
 assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
 assert!(native::emit(&c).is_ok());
 #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
 assert!(native::emit_cranelift(&c,true,false).is_ok());
}
#[test]
fn never_upgrade_permissions_reinterpret_or_extend_the_lender_lifetime(){
 let f=Fixture::new("fn main(){}");let mut s=Session::default();
 for bad in [
  "fn write(x:&mut i32){*x=2;} fn main(){let x=1;write(&x);}",
  "struct A{x:i32} struct B{x:i32} fn read(a:&A)->i32{a.x} fn main(){let mut b=B{x:1};let x=read(&mut b);}",
  "fn read(x:&i32)->i32{*x} fn main(){let mut x=2;let raw=^mut x;let y=read(raw);}",
  "fn escape()->&i32{let mut x=1;let p:&mut i32=&mut x;let r:&i32=p;r} fn main(){}",
  "fn bad(x:&mut i32){let v:&i32=x;*v=2;} fn main(){}",
 ]{
  f.write(bad);let c=f.check(&mut s);assert!(!c.diagnostics.is_empty(),"{bad}");
 }
 f.write(include_str!("fixtures/shared_reborrow.hue"));assert!(f.check(&mut s).diagnostics.is_empty());
}
