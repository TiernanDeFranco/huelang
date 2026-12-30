use hue::{Session,Settings,native};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
struct Fixture(PathBuf);
impl Fixture{
    fn new(source:&str)->Self{
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let path=std::env::temp_dir().join(format!("hue-gamepad-{}-{}-{}",std::process::id(),std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap();fs::write(path.join("main.hue"),source).unwrap();Self(path)
    }
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const PURE:&str=r#"use std::input::gamepad; use std::input::gamepad::{State,Button};
fn main()->i32 {
    #[assert(size_of::<State>()==16)];#[assert(offset_of::<State>(left_x)==6)];#[assert(offset_of::<State>(left_trigger)==14)];
    let previous=gamepad::empty();
    let current=State{packet:1,buttons:4097,left_x:-32768,left_y:32767,right_x:0,right_y:-7,left_trigger:0,right_trigger:255};
    if !gamepad::pressed(&previous,&current,Button::South) || !gamepad::held(&current,Button::DpadUp) || gamepad::held(&current,Button::North){return 1;}
    if !gamepad::released(&current,&previous,Button::South)||gamepad::pressed(&current,&current,Button::South){return 2;}
    let a=gamepad::axis(current.left_x);let b=gamepad::axis(current.left_y);let t=gamepad::trigger(current.right_trigger);
    if a.to_f32()!=-1.0||b.to_f32()!=1.0||t.to_f32()!=1.0 {return 3;} 0
}"#;
#[test]
fn pure_gamepad_snapshots_are_freestanding_and_do_not_link_platform(){
    let f=Fixture::new(&format!("#[target(freestanding)]\n{PURE}"));
    let c=f.check(&mut Session::one_shot());assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!((0..c.project.modules.len()).all(|id|c.project.qualified_module(id)!="std::input::gamepad::windows"));
    // Hosted code using only portable snapshots also must not link XInput.
    let hosted=Fixture::new(PURE);let c=hosted.check(&mut Session::one_shot());
    assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    let native=native::emit(&c).unwrap();assert!(!native.c_sources.iter().any(|s|s.0.ends_with("input/gamepad/xinput.c")));
}
#[cfg(windows)]
const ACTUAL:&str=r#"use std::input::gamepad; use std::input::gamepad::State;
@fn main()->i32 {
    #[assert(size_of::<State>()==16)];#[assert(offset_of::<State>(left_x)==6)];#[assert(offset_of::<State>(left_trigger)==14)];
    let mut status:i32=-1;let p=gamepad::open@(&mut status);if p.is_null(){return 1;}
    let mut state=gamepad::empty();let invalid=gamepad::poll(p,4,&mut state);
    if invalid!=gamepad::invalid_slot()||state.buttons!=0||state.packet!=0 {gamepad::close(p);return 2;}
    let result=gamepad::poll(p,0,&mut state);let stopped=gamepad::stop(p);gamepad::close(p);if stopped!=0{return 4;}
    if result!=0 && (state.packet!=0||state.buttons!=0||state.left_x!=0||state.left_trigger!=0){return 3;} 0
}"#;
#[test]
#[cfg(windows)]
fn xinput_provider_is_opaque_and_needs_explicit_capability_on_external_target(){
    let f=Fixture::new(ACTUAL);
    let mut s=Session::default();let checked=f.check(&mut s);assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let emitted=native::emit(&checked).unwrap();assert!(emitted.c_sources.iter().any(|source|source.0.ends_with("input/gamepad/xinput.c")));
    let mut target=hue::target::ExternalTarget::new(hue::ffi::CAbi::Win64);target.capabilities.insert("heap".into());
    s.set_external_target(target.clone());let rejected=f.check(&mut s);assert!(rejected.diagnostics.iter().any(|d|d.message.contains("std::gamepad")),"{:#?}",rejected.diagnostics);
    target.capabilities.insert("gamepad".into());s.set_external_target(target);let accepted=f.check(&mut s);assert!(accepted.diagnostics.is_empty(),"{:#?}",accepted.diagnostics);
    fs::write(f.0.join("main.hue"),ACTUAL.replace("gamepad::close(p);if stopped", "gamepad::close(p); let stale=gamepad::poll(p,0,&mut state);if stopped")).unwrap();
    assert!(!f.check(&mut s).diagnostics.is_empty());
    fs::write(f.0.join("main.hue"),ACTUAL.replace("gamepad::close(p);if stopped","gamepad::close(p);let stale_stop=gamepad::stop(p);if stopped")).unwrap();
    assert!(!f.check(&mut s).diagnostics.is_empty());
}
