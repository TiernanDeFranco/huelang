use hue::{Session,Settings,native,VerificationStatus,target::{SourceOs,FirmwareTarget},resolve::{PackageGraph,PackageKind,SourcePackage,TargetKind}};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture {
 fn new(source:&str)->Self{
   static NEXT:AtomicUsize=AtomicUsize::new(0);
   let f=Self(std::env::temp_dir().join(format!("hue-missing-provider-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
   fs::create_dir(&f.0).unwrap();f.write("main.hue",source);f
 }
 fn write(&self,file:&str,source:&str){let p=self.0.join(file);fs::create_dir_all(p.parent().unwrap()).unwrap();fs::write(p,source).unwrap();}
 fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const DECL:&str="provider Clock { fn now()->u32 ens:[result<100]; }";
const IMPL:&str="#[target(Windows)] impl Clock{fn now()->u32{42}}";
fn assert_missing(c:&hue::Check){
 assert!(c.diagnostics.iter().any(|d|d.message.contains("has no implementation")),"{:#?}",c.diagnostics);
 assert!(native::emit(c).is_err());
}
#[test]
fn missing_provider_is_typed_without_proof_and_unused_transitive_calls_are_not_emitted(){
 let f=Fixture::new(&format!("{DECL} fn get()->u32{{Clock::now()}} fn wrapper()->u32{{get()}} fn main()->i32{{0}}"));
 let mut s=Session::default();s.set_source_os(SourceOs::Linux);
 let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
 for name in ["get","wrapper"] {
   let id=c.project.functions.iter().position(|f|f.function.name==name).unwrap();
   assert_eq!(c.summaries[id].status,VerificationStatus::Unavailable);
   assert!(!c.summaries[id].independently_verified());
   assert!(c.inferred_contracts[id].is_none());
   assert!(!c.summaries[id].assumes_foreign_contracts);
 }
 assert!(c.runtime_entry_summary().unwrap().independently_verified());
 assert!(native::emit(&c).is_ok());
}
#[test]
fn direct_transitive_indirect_and_ffi_exports_are_hard_errors(){
 for source in [
   "fn main()->i32{if Clock::now()==0{0}else{1}}",
   "fn get()->u32{Clock::now()} fn forward()->u32{get()} fn main()->i32{if forward()==0{0}else{1}}",
   "fn get()->u32{Clock::now()} fn main()->i32{let cb:fn()->u32=get;if cb()==0{0}else{1}}",
   "fn main()->i32{let cb:fn()->u32=Clock::now;if cb()==0{0}else{1}}",
   "ffi export fn read_clock()->u32{Clock::now()} fn main()->i32{0}",
 ]{
   let f=Fixture::new(&format!("{DECL} {source}"));let mut s=Session::one_shot();s.set_source_os(SourceOs::Linux);
   assert_missing(&f.check(&mut s));
 }
}
#[test]
fn constant_dead_branch_is_not_reachable_and_ctfe_is_a_real_use(){
 let f=Fixture::new(&format!("{DECL} fn main()->i32{{if false{{let n=Clock::now();}} 0}}"));
 let mut s=Session::default();s.set_source_os(SourceOs::Linux);
 let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);assert!(native::emit(&c).is_ok());
 f.write("main.hue",&format!("{DECL} fn get()->u32{{Clock::now()}} fn main()->i32{{let n=#get();if n==42{{0}}else{{1}}}}"));
 assert_missing(&f.check(&mut s));
}
#[test]
fn warm_target_change_and_body_edit_do_not_reuse_unavailable_or_staged_proof(){
 let f=Fixture::new(&format!("{DECL} {IMPL} fn get()->u32{{Clock::now()}} fn main()->i32{{let n=#get();if n==42{{0}}else{{1}}}}"));
 let mut s=Session::default();s.set_source_os(SourceOs::Windows);
 let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
 let win=native::emit(&c).unwrap().units;
 s.set_source_os(SourceOs::Linux);assert_missing(&f.check(&mut s));
 s.set_source_os(SourceOs::Windows);let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);assert_eq!(native::emit(&c).unwrap().units,win);
 f.write("main.hue",&format!("{DECL} {} fn get()->u32{{Clock::now()}} fn main()->i32{{let n=#get();if n==42{{0}}else{{1}}}}",IMPL.replace("42","17")));
 let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);assert_ne!(native::emit(&c).unwrap().units,win);
}
#[test]
fn real_firmware_dependency_may_contain_unavailable_std_fs_calls(){
 let f=Fixture::new("use packet::lib::ready; fn main()->i32{ready()}");
 f.write("packet/lib.hue",r#"use std::fs::FileSystem;use std::ffi::CStr;
pub @fn disk()->usize{let mut data:[u8;1]=[0];let r=FileSystem::read_all@(CStr::literal("asset.bin"),&mut data);r.bytes}
pub fn ready()->i32{0}"#);
 let graph=PackageGraph{name:"root".into(), root:SourcePackage{entry:f.0.join("main.hue"),source_root:f.0.clone(),kind:PackageKind::Exe,dependencies:["packet".into()].into()}, dependencies:[("packet".into(),SourcePackage{entry:f.0.join("packet/lib.hue"),source_root:f.0.join("packet"), kind:PackageKind::Lib, dependencies:Default::default()})].into(),target:Some(TargetKind::Freestanding),firmware:Some(FirmwareTarget::X86_64Qemu),ape:false,forbid_heap:false, asset_limits: Default::default(),native_interfaces:Default::default(),package_dirs:[f.0.clone(),f.0.join("packet")].into()};
 let mut s=Session::default();
 let c=s.check_package(&graph,Settings::default());assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
 let source=native::emit_firmware_c(&c,native::Optimizations::default()).unwrap();assert!(source.c_sources.is_empty()&&source.links.is_empty()&&source.foreign_units.is_empty());
 f.write("main.hue","use packet::lib::disk; @fn main()->i32{let n=disk@();if n==0{0}else{1}}");
 let c=s.check_package(&graph,Settings::default());assert_missing(&c);
}

#[test]
fn trait_witness_and_foreign_callback_are_real_executable_edges(){
 let prefix="provider P {fn value()->i32;}";
 for source in [
   "trait Measure{fn measure(&self)->i32;} struct Item{value:i32} impl Measure for Item{fn measure(&self)->i32{P::value()}} fn read(item:&Measure)->i32{item.measure()} fn main()->i32{let item=Item{value:0};let witness:&Measure=&item;read(witness)}",
   "trusted ffi fn invoke(cb:fn(i32)->i32,n:i32)->i32 effects:[Call(cb)];fn callback(n:i32)->i32{P::value()} fn main()->i32{invoke(callback,0)}",
 ]{
   let f=Fixture::new(&format!("{prefix} {source}"));let mut s=Session::one_shot();s.set_source_os(SourceOs::Linux);
   assert_missing(&f.check(&mut s));
 }
}
#[test]
fn public_library_contract_cannot_export_unavailable_provider_body(){
 let f=Fixture::new("provider P{fn value()->i32;} pub fn get()->i32{P::value()}");
 let graph=PackageGraph{name:"lib".into(),root:SourcePackage{entry:f.0.join("main.hue"),source_root:f.0.clone(),kind:PackageKind::Lib,dependencies:Default::default()},dependencies:Default::default(),target:Some(TargetKind::Hosted),firmware:None,ape:false,forbid_heap:false, asset_limits: Default::default(),native_interfaces:Default::default(),package_dirs:[f.0.clone()].into()};
 let mut s=Session::default();s.set_source_os(SourceOs::Linux);
 assert_missing(&s.check_package(&graph,Settings::default()));
}

#[test]
fn native_gate_independently_refuses_unavailable_summary_even_if_diagnostics_removed(){
 let f=Fixture::new("provider P{fn f()->i32;} fn main()->i32{P::f()}");
 let mut s=Session::one_shot();s.set_source_os(SourceOs::Linux);
 let mut c=f.check(&mut s);assert_missing(&c);
 // Simulate a consumer intentionally discarding frontend diagnostics.
 // The native planning entry must still refuse an unavailable body.
 c.diagnostics.clear();
 let error=native::emit(&c).err().expect("native rejection");
 assert!(error.message.contains("verified definition")||error.message.contains("no implementation"),"{error:#?}");
}

#[test]
#[ignore="requires packaged native Hue CLI"]
fn unused_missing_provider_builds_source_free_native_on_both_backends(){
 let f=Fixture::new("provider P{fn f()->i32;} fn hidden()->i32{P::f()} fn main()->i32{0}");
 let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
 for backend in ["c","cranelift"]{
   let out=f.0.join(format!("{backend}.exe"));
   let b=std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--backend",backend,"--release","--out"]).arg(&out).output().unwrap();
   assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
 }
 fs::remove_file(f.0.join("main.hue")).unwrap();
 for backend in ["c","cranelift"]{
   assert_eq!(std::process::Command::new(f.0.join(format!("{backend}.exe"))).status().unwrap().code(),Some(0));
 }
}
