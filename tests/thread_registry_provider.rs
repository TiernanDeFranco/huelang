use hue::{Session,Settings,native,VerificationStatus,ffi::CAbi,target::{SourceOs,ExternalTarget}};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};

const METHODS:&[(&str,&str)]=&[
    ("launch","launch"),("shutdown","shutdown"),("register_key","bind"),
    ("create","create"),("stop","stop"),("attach","attach"),("detach","detach"),
    ("find_key","find"),("try_find_key","try_find"),("peek","peek"),("submit","submit"),("dispatch","dispatch"),("pump","pump"),
    ("run_to","run_to"),("busy","busy"),("sync","sync"),("publish","publish"),("push","push"),("pull","pull"),
];
struct Fixture(PathBuf);
impl Fixture{
    fn new(source:&str)->Self{
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let f=Self(std::env::temp_dir().join(format!("hue-thread-registry-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
        fs::create_dir(&f.0).unwrap();f.write("main.hue",source);f.write("pause.c","#include <windows.h>
void test_pause(void){Sleep(50);}
");f
    }
    fn write(&self,name:&str,source:&str){fs::write(self.0.join(name),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
    fn target(&self)->ExternalTarget{
        let mut t=ExternalTarget::new(CAbi::Win64);t.name=Some("MockRegistry".into());
        t.capabilities.insert("heap".into());t.capabilities.insert("thread".into());
        t.modules.insert("adapter".into(),self.0.join("adapter.hue"));t
    }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn id(c:&hue::Check,path:&str)->usize{c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
const HOST_PAUSE:&str=r#"use C "pause.c";trusted ffi fn test_pause() effects:[];"#;
const APP:&str=r#"
use std::thread::{Thread,ThreadRegistry,launch,shutdown,destination,bind,unbind,dispatch};
use C "pause.c";trusted ffi fn test_pause() effects:[];
fn worker(n:u64)->u64{n%1000}
fn snapshot(physics:&Thread)->i32{
    let mut accepted=physics.try_submit(42);let mut tries:usize=0;
    while !accepted&&tries<10{test_pause();accepted=physics.run(42);tries+=1;}
    if !accepted||!physics.wait(){return 1;}
    let mut latest=physics.latest()??0;let mut waited:usize=0;
    while latest!=42&&waited<10{test_pause();latest=physics.latest()??0;waited+=1;}
    if latest!=42{return 2;}
    let main=Thread::main();
    if !main.sync(physics)||main.id()!=1{return 3;}
    // Launched snapshot workers (unlike managed attach workers) do not
    // accept run_to, but their main mailbox and snapshot operations work.
    if physics.run_to(&main,21){return 4;}
    if !main.push(99)||!main.publish(7){return 5;}
    if (main.pull()??0)!=99||(main.latest()??0)!=7||main.pull()!=None{return 6;}
    42
}
// Native managed keys share the snapshot namespace but do not own pointer
// storage. The selected attach lease owns the independent scalar worker.
fn accept_managed(t:&Thread,main:&Thread)->bool{
    let mut ok=t.run_to(main,42);let mut tries:usize=0;
    while !ok&&tries<10{test_pause();ok=t.run_to(main,42);tries+=1;}
    ok
}
fn managed_result(main:&Thread)->bool{
    let mut received=main.pull()??0;let mut tries:usize=0;
    while received!=42&&tries<10{test_pause();received=main.pull()??0;tries+=1;}
    received==42
}
// Scalar direct and macro calls resolve to the selected native registry.
fn direct_dispatch(t:&Thread)->bool{
    let mut sent=dispatch(t.id(),worker,44);let mut tries:usize=0;
    while sent==0&&tries<10{test_pause();sent=ThreadRegistry::dispatch(t.id(),worker,44);tries+=1;}
    sent!=0
}
fn macro_dispatch(t:&Thread)->u8{let queued=#threaded[t]{45};queued}
// Main scalar jobs must be queued and drained in the same selected registry,
// regardless of the public legacy dispatch alias, macro, or provider spelling.
fn pump_main()->bool{
    let main=Thread::main();
    if main.id()!=1||destination("Main")!=1||Thread::pump(0)!=0{return false;}
    if ThreadRegistry::dispatch(main.id(),worker,44)!=1{return false;}
    if macro_dispatch(&main)!=1{return false;}
    if dispatch(main.id(),worker,46)!=1{return false;}
    if ThreadRegistry::pump(0)!=0{return false;}
    if Thread::pump(1)!=1||(main.latest()??0)!=44{return false;}
    if ThreadRegistry::pump(1)!=1||(main.latest()??0)!=45{return false;}
    if Thread::pump(9)!=1||(main.latest()??0)!=46{return false;}
    ThreadRegistry::pump(1)==0
}
fn accept_macro(t:&Thread)->bool{
    let mut sent=macro_dispatch(t);let mut tries:usize=0;
    while sent==0&&tries<10{test_pause();sent=macro_dispatch(t);tries+=1;}
    sent!=0
}
fn latest_dispatch(t:&Thread,wanted:u64)->bool{
    let mut observed=t.latest()??0;let mut tries:usize=0;
    while observed!=wanted&&tries<10{test_pause();observed=t.latest()??0;tries+=1;}
    observed==wanted
}
fn stale(t:&Thread)->bool{
    let mut guard:u64=91;
    let read=ThreadRegistry::peek(t.id(),&mut guard);
    let pull=ThreadRegistry::pull(t.id(),&mut guard);
    read==0&&pull==0&&guard==91&&ThreadRegistry::dispatch(t.id(),worker,1)==0&&t.latest()==None&&!t.run(1)&&!t.wait()&&!t.push(1)&&!t.publish(1)&&!t.busy()
}
@fn managed(prior:u64)->i32{
    let candidate=Thread::new@("Physics");
    if candidate==None{return 21;}
    let physics=candidate.inner();
    let key=physics.id();let duplicate=Thread::new@("Physics");
    if duplicate!=None{let other=duplicate.inner();other.stop();physics.stop();return 22;}
    if key<=1||key==prior||destination("Physics")!=key||physics.run(1){
        physics.stop();return 23;
    }
    let lease=bind@(key,worker);if lease.is_null(){physics.stop();return 24;}
    let duplicate_lease=ThreadRegistry::attach@(key,worker);
    if !duplicate_lease.is_null(){ThreadRegistry::detach(duplicate_lease);unbind(lease);physics.stop();return 25;}
    if physics.stop(){unbind(lease);return 26;}
    let main=Thread::main();
    let accepted=accept_managed(&physics,&main);
    // Accepted commands must be drained by detach even without an explicit
    // wait. Stop may not invalidate the live lease, including queued work.
    let stop_while_leased=physics.stop();
    unbind(lease);
    if !accepted||stop_while_leased||!managed_result(&main){physics.stop();return 27;}
    let second=ThreadRegistry::attach@(key,worker);
    if second.is_null(){physics.stop();return 28;}
    ThreadRegistry::detach(second);
    // A managed queue accepts an independently dispatched block without an
    // attach lease. Both source forms use the same destination key.
    if !direct_dispatch(&physics)||!physics.wait()||!latest_dispatch(&physics,44){
        physics.stop();return 34;
    }
    if !accept_macro(&physics)||!physics.wait()||!latest_dispatch(&physics,45){
        physics.stop();return 35;
    }
    if !physics.stop()||physics.stop()||!stale(&physics)||Thread::find("Physics")!=None{return 29;}
    let next=Thread::new@("Physics");if next==None{return 30;}
    let replacement=next.inner();let replacement_key=replacement.id();
    let old_rejected=stale(&physics)&&!physics.stop();
    if !replacement.stop()||replacement_key==key||replacement_key==prior||!old_rejected{return 31;}
    42
}
@fn main()->i32{
    if !pump_main(){return 36;}
    let owner=ThreadRegistry::launch@(worker,3);if owner.is_null(){return 10;}
    let named=Thread::register("Physics".bytes(),owner);
    if named==None{shutdown(owner);return 11;}
    let physics=named.inner();let key=physics.id();
    let found=Thread::find("Physics");
    if found==None||key<=1||destination("Main")!=1{
        shutdown(owner);return 12;
    }
    let found_thread=found.inner();if found_thread.id()!=key{shutdown(owner);return 12;}
    let selected=Thread::get("Physics");
    if selected==None{shutdown(owner);return 13;}
    let selected_thread=selected.inner();if selected_thread.id()!=key{shutdown(owner);return 13;}
    let other=launch@(worker,1);
    if other.is_null(){shutdown(owner);return 14;}
    let duplicate=Thread::register("Physics".bytes(),other);
    shutdown(other);
    if duplicate!=None{shutdown(owner);return 15;}
    // A managed create cannot reuse a name registered by a snapshot owner.
    let managed_duplicate=Thread::new@("Physics");
    if managed_duplicate!=None{let wrong=managed_duplicate.inner();wrong.stop();shutdown(owner);return 32;}
    if physics.stop(){shutdown(owner);return 33;}
    let observed=snapshot(&physics);
    ThreadRegistry::shutdown(owner);
    if observed!=42{return observed;}
    if Thread::find("Physics")!=None||destination("Physics")!=0||!stale(&physics){return 16;}
    let next=launch@(worker,1);if next.is_null(){return 17;}
    let again=Thread::register("Physics".bytes(),next);
    if again==None{shutdown(next);return 18;}
    let replacement=again.inner();let replacement_key=replacement.id();
    let looked_up=ThreadRegistry::find_key("Physics".bytes());
    let old_rejected=stale(&physics);
    shutdown(next);
    if replacement_key==key||replacement_key<=1||looked_up!=replacement_key||!old_rejected{return 19;}
    if !stale(&replacement)||Thread::find("Physics")!=None{return 20;}
    managed@(replacement_key)
}
"#;
const ADAPTER:&str=r#"
use std::thread::ThreadRegistry;
use C "mock.c";
pub trusted ffi @fn mock_launch(worker:fn(u64)->u64,capacity:usize)->^mut ()
    req:[capacity>0] effects:[Start(worker),Acquire(mock_shutdown),Dealloc];
pub trusted ffi fn mock_shutdown(owner:^mut ()) effects:[Release(owner)];
pub trusted ffi @fn mock_create(name:&[u8],capacity:usize)->u64 effects:[Read(name),RegistryCreate(mock_stop)];
pub trusted ffi fn mock_stop(key:u64)->u8 effects:[RegistryStop(key)];
pub trusted ffi @fn mock_attach(key:u64,worker:fn(u64)->u64)->^mut () effects:[Start(worker),Acquire(mock_detach),Dealloc];
pub trusted ffi fn mock_detach(binding:^mut ()) effects:[Release(binding)];
pub trusted ffi fn mock_register_key(owner:^mut (),name:&[u8])->u64 effects:[BorrowHandle(owner,mock_shutdown),Read(name)];
pub trusted ffi fn mock_find_key(name:&[u8])->u64 effects:[Read(name)];
pub trusted ffi fn mock_try_find_key(name:&[u8])->u64 effects:[Read(name)];
pub trusted ffi fn mock_peek(key:u64,output:&mut u64)->u8 effects:[Write(output)];
pub trusted ffi fn mock_submit(key:u64,input:u64)->u8 effects:[];
pub trusted ffi fn mock_dispatch(key:u64,block:fn(u64)->u64,input:u64)->u8 effects:[Dispatch(block)];
pub trusted ffi fn mock_pump(limit:usize)->usize effects:[QueueDrain(mock_dispatch)];
pub trusted ffi fn mock_run_to(key:u64,destination:u64,input:u64)->u8 effects:[];
pub trusted ffi fn mock_busy(key:u64)->u8 effects:[];
pub trusted ffi fn mock_sync(first:u64,second:u64)->u8 effects:[];
pub trusted ffi fn mock_publish(key:u64,value:u64)->u8 effects:[];
pub trusted ffi fn mock_push(key:u64,value:u64)->u8 effects:[];
pub trusted ffi fn mock_pull(key:u64,output:&mut u64)->u8 effects:[Write(output)];
pub trusted ffi fn test_pause() effects:[];
#[target(MockRegistry)] impl ThreadRegistry{
    use self::mock_launch as launch;
    use self::mock_shutdown as shutdown;
    use self::mock_create as create;
    use self::mock_stop as stop;
    use self::mock_attach as attach;
    use self::mock_detach as detach;
    use self::mock_register_key as register_key;
    use self::mock_find_key as find_key;
    use self::mock_try_find_key as try_find_key;
    use self::mock_peek as peek;
    use self::mock_submit as submit;
    use self::mock_dispatch as dispatch;
    use self::mock_pump as pump;
    use self::mock_run_to as run_to;
    use self::mock_busy as busy;
    use self::mock_sync as sync;
    use self::mock_publish as publish;
    use self::mock_push as push;
    use self::mock_pull as pull;
}
"#;
const MISSING:&str=r#"
use std::thread::ThreadRegistry;
#[target(MockRegistry)] impl ThreadRegistry{
    unavailable launch;unavailable shutdown;unavailable register_key;
    unavailable create;unavailable stop;unavailable attach;unavailable detach;
    unavailable find_key;unavailable try_find_key;unavailable peek;unavailable submit;unavailable dispatch;unavailable pump;
    unavailable run_to;unavailable busy;unavailable sync;unavailable publish;unavailable push;unavailable pull;
}
"#;
fn mock_c()->String{
    let mut text=String::new();
    for (method,raw) in METHODS{text.push_str(&format!("#define hue_std_thread_{raw} mock_{method}
"));}
    // Test-only explicit local registry implementation under its own names.
    // The reviewed worker and registry run on actual Win32, not a fake queue.
    text.push_str(include_str!("../std/src/thread/channel.c"));
    text.push_str("
void test_pause(void){Sleep(50);}
");
    text
}
fn custom_fixture(f:&Fixture){
    f.write("adapter.hue",ADAPTER);f.write("mock.c",&mock_c());
    for (name,text) in [("host.h",include_str!("../std/src/thread/host.h")),("identity.h",include_str!("../std/src/thread/identity.h")),("channel.h",include_str!("../std/src/thread/channel.h"))]{f.write(name,text);}
}
fn custom_app()->String{APP.replace(HOST_PAUSE,"use adapter::test_pause;")}
fn registry_pair(c:&hue::Check){
    let create=id(c,"std::thread::ThreadRegistry::create");let stop=id(c,"std::thread::ThreadRegistry::stop");
    let queued=id(c,"std::thread::ThreadRegistry::dispatch");assert_eq!(queued,id(c,"std::thread::dispatch"));
    let pump=id(c,"std::thread::ThreadRegistry::pump");
    let attach=id(c,"std::thread::ThreadRegistry::attach");let detach=id(c,"std::thread::ThreadRegistry::detach");
    let frame=|i:usize|serde_json::to_value(c.functions[i].signature.permission_frame.as_ref().unwrap()).unwrap();
    let open=frame(create);let close=frame(stop);let lease=frame(attach);let dispatch=frame(queued);let drain=frame(pump);
    assert_eq!(drain["queue_drain"].as_u64(),Some(queued as u64));assert_eq!(drain["allocates"],false);assert_eq!(drain["deallocates"],true);
    assert!(drain["dispatched_callbacks"].is_null()&&drain["handle"].is_null()&&drain["registry"].is_null());
    let wrapper=id(c,"std::thread::Thread::pump");
    assert!(c.summaries[wrapper].effects.may_deallocate&&!c.summaries[wrapper].effects.may_allocate);
    assert_eq!(dispatch["dispatched_callbacks"],serde_json::json!([1]));assert_eq!(dispatch["allocates"],false);assert_eq!(dispatch["deallocates"],false);
    assert!(dispatch["handle"].is_null()&&dispatch["registry"].is_null());
    assert_eq!(open["registry"]["Create"]["stop"].as_u64(),Some(stop as u64));assert_eq!(close["registry"]["Stop"]["parameter"].as_u64(),Some(0));
    assert_eq!(open["deallocates"],true);assert_eq!(close["deallocates"],true);assert!(open["handle"].is_null()&&close["handle"].is_null());
    assert_eq!(lease["handle"]["Acquire"]["closer"].as_u64(),Some(detach as u64));assert_eq!(lease["started_callbacks"][0].as_u64(),Some(1));
}
#[test]
fn hosted_registry_selects_exact_native_ids_and_ordinary_register_closer(){
    let f=Fixture::new(APP);let mut s=Session::default();s.set_proof_cache_path(f.0.join("proof.cache"));
    for os in [SourceOs::Windows,SourceOs::Linux,SourceOs::Macos,SourceOs::Windows]{
        s.set_source_os(os);let c=f.check(&mut s);valid(&c);
        for (method,raw) in METHODS{
            let i=id(&c,&format!("std::thread::ThreadRegistry::{method}"));
            assert_eq!(i,id(&c,&format!("std::thread::channel::ThreadRegistry::{method}")));
            let symbol=format!("hue_std_thread_{raw}");
            assert_eq!(c.functions[i].signature.ffi.as_ref().unwrap().symbol,symbol);
            assert!(c.functions[i].signature.foreign.is_some());
        }
        for method in ["launch","shutdown"]{
            assert_eq!(id(&c,&format!("std::thread::{method}")),id(&c,&format!("std::thread::ThreadRegistry::{method}")));
        }
        for (alias,method) in [("bind","attach"),("unbind","detach")]{
            assert_eq!(id(&c,&format!("std::thread::{alias}")),id(&c,&format!("std::thread::ThreadRegistry::{method}")));
        }
        registry_pair(&c);
        let close=id(&c,"std::thread::ThreadRegistry::shutdown");
        let r=id(&c,"std::thread::Thread::register");
        let frame=serde_json::to_value(c.functions[r].signature.permission_frame.as_ref().unwrap()).unwrap();
        assert_eq!(frame["handle_borrows"][0]["closer"].as_u64(),Some(close as u64));
        let native=native::emit(&c).unwrap();assert!(native.c_sources.iter().any(|(p,_)|p.ends_with("thread/channel.c")));
    }
}

#[test]
fn custom_registry_selects_managed_and_scalar_dispatch_but_not_raw_or_typed_copy(){
    let f=Fixture::new(&custom_app());custom_fixture(&f);let mut s=Session::default();
    s.set_source_os(SourceOs::Other);s.set_external_target(f.target());let c=f.check(&mut s);valid(&c);
    for (method,_) in METHODS{
        let i=id(&c,&format!("std::thread::ThreadRegistry::{method}"));assert_eq!(i,id(&c,&format!("adapter::mock_{method}")));
    }
    registry_pair(&c);
    let close=id(&c,"std::thread::ThreadRegistry::shutdown");let r=id(&c,"std::thread::Thread::register");
    let frame=serde_json::to_value(c.functions[r].signature.permission_frame.as_ref().unwrap()).unwrap();
    assert_eq!(frame["handle_borrows"][0]["closer"].as_u64(),Some(close as u64));
    let native=native::emit(&c).unwrap();assert_eq!(native.c_sources.len(),1);assert!(native.c_sources[0].0.ends_with("mock.c"));
    let raw=r#"use std::thread::channel::{hue_std_thread_launch,hue_std_thread_shutdown};
fn worker(n:u64)->u64{n}
@fn hidden(){let h=hue_std_thread_launch@(worker,1);if !h.is_null(){hue_std_thread_shutdown(h);}}"#;
    for source in [
        format!("{raw}@fn main(){{hidden@();}}"),
        format!("{raw}@fn main(){{let cb=hidden;cb@();}}"),
        format!("{raw}trusted ffi export @fn expose(){{hidden@();}}fn main(){{}}"),
        "use std::thread::channel::{hue_std_thread_attach,hue_std_thread_detach};fn worker(n:u64)->u64{n}@fn main(){let h=hue_std_thread_attach@(1,worker);if !h.is_null(){hue_std_thread_detach(h);}}".into(),
        "use std::thread::channel::hue_std_thread_dispatch;fn worker(n:u64)->u64{n}fn main(){let x=hue_std_thread_dispatch(1,worker,1);}".into(),
    ]{
        f.write("main.hue",&source);let mut c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-PKG004"&&d.message.contains("no hosted thread backend")),"{source}: {:#?}",c.diagnostics);
        c.diagnostics.clear();assert!(native::emit(&c).is_err());
    }
    let typed="use std::thread::Thread;struct Payload{n:u64}fn main(){let t=Thread::main();let p=Payload{n:42};let queued=#threaded[t,p]{p.n};}";
    f.write("main.hue",typed);let mut c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("typed copy dispatch is unavailable")),"{:#?}",c.diagnostics);
    c.diagnostics.clear();assert!(native::emit(&c).is_err());
    f.write("main.hue",&format!("{raw}use std::thread::ThreadRegistry;fn main()->i32{{42}}"));
    let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
    f.write("adapter.hue",MISSING);
    let c=f.check(&mut s);valid(&c);
    let i=id(&c,"std::thread::ThreadRegistry::launch");assert_eq!(c.summaries[i].status,VerificationStatus::Unavailable);
    let register=id(&c,"std::thread::Thread::register");
    assert_eq!(c.summaries[register].status,VerificationStatus::Unavailable);
    assert!(c.functions[i].signature.permission_frame.is_none()&&c.functions[register].signature.permission_frame.is_none());
    assert!(native::emit(&c).unwrap().c_sources.is_empty());
    f.write("main.hue",r#"use std::thread::{Thread,launch,shutdown};fn worker(n:u64)->u64{n}@fn main(){let h=launch@(worker,1);if !h.is_null(){shutdown(h);}}"#);
    let mut c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("ThreadRegistry::launch")&&d.message.contains("unavailable")),"{:#?}",c.diagnostics);
    c.diagnostics.clear();assert!(native::emit(&c).is_err());
    f.write("adapter.hue","fn unused(){}");let c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("provider 'ThreadRegistry' has no implementation")),"{:#?}",c.diagnostics);
    f.write("adapter.hue",&ADAPTER.replace("use self::mock_shutdown as shutdown;","unavailable shutdown;"));f.write("main.hue","fn main(){}");
    let c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F013"&&d.message.contains("concrete Release")),"{:#?}",c.diagnostics);
    for (binding,msg) in [("use self::mock_stop as stop;","concrete RegistryStop"),("use self::mock_detach as detach;","concrete Release")]{
        let member=if binding.contains("stop"){"stop"}else{"detach"};
        f.write("adapter.hue",&ADAPTER.replace(binding,&format!("unavailable {member};")));
        let mut c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F013"&&d.message.contains(msg)),"{:#?}",c.diagnostics);
        c.diagnostics.clear();assert!(native::emit(&c).is_err());
    }
    f.write("adapter.hue",&ADAPTER.replace("use self::mock_dispatch as dispatch;","unavailable dispatch;"));
    f.write("main.hue","use std::thread::ThreadRegistry;fn main(){}");
    // The concrete drain cannot obtain authority against an absent scalar
    // dispatch. This remains invalid even if neither slot is reached.
    let mut c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F013"&&d.message.contains("available concrete scalar Dispatch")),"{:#?}",c.diagnostics);
    c.diagnostics.clear();assert!(native::emit(&c).is_err());
    f.write("adapter.hue",&ADAPTER.replace("use self::mock_dispatch as dispatch;","unavailable dispatch;").replace("use self::mock_pump as pump;","unavailable pump;"));
    let c=f.check(&mut s);valid(&c);let queued=id(&c,"std::thread::ThreadRegistry::dispatch");
    let pump=id(&c,"std::thread::ThreadRegistry::pump");
    assert_eq!(c.summaries[pump].status,VerificationStatus::Unavailable);assert!(c.functions[pump].signature.permission_frame.is_none());
    assert_eq!(c.summaries[queued].status,VerificationStatus::Unavailable);assert!(c.functions[queued].signature.permission_frame.is_none());
    assert!(native::emit(&c).unwrap().c_sources.is_empty());
    for source in [
        "use std::thread::dispatch;fn worker(n:u64)->u64{n}fn main(){dispatch(1,worker,42);}",
        "use std::thread::Thread;fn main(){let t=Thread::main();let x=#threaded[t]{42};}",
    ]{
        f.write("main.hue",source);let mut c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("ThreadRegistry::dispatch")&&d.message.contains("unavailable")),"{source}: {:#?}",c.diagnostics);
        c.diagnostics.clear();assert!(native::emit(&c).is_err());
    }
    // Scalar dispatch alone may be supplied without a drain. No host fallback
    // for either Thread::pump or its selected provider method.
    f.write("adapter.hue",&ADAPTER.replace("use self::mock_pump as pump;","unavailable pump;"));
    f.write("main.hue","use std::thread::ThreadRegistry;fn main(){}");
    let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
    let d=id(&c,"std::thread::ThreadRegistry::pump");assert_eq!(c.summaries[d].status,VerificationStatus::Unavailable);assert!(c.functions[d].signature.permission_frame.is_none());
    f.write("main.hue","use std::thread::ThreadRegistry;fn worker(n:u64)->u64{n}fn main(){ThreadRegistry::dispatch(1,worker,42);}");
    let c=f.check(&mut s);valid(&c);let native=native::emit(&c).unwrap();assert_eq!(native.c_sources.len(),1);assert!(native.c_sources[0].0.ends_with("mock.c"));
    for source in [
        "use std::thread::Thread;fn main(){Thread::pump(1);}",
        "use std::thread::ThreadRegistry;fn main(){ThreadRegistry::pump(1);}",
    ]{
        f.write("main.hue",source);let mut c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("ThreadRegistry::pump")&&d.message.contains("unavailable")),"{:#?}",c.diagnostics);
        c.diagnostics.clear();assert!(native::emit(&c).is_err());
    }
    f.write("adapter.hue",MISSING);
    for source in [
        r#"use std::thread::Thread;@fn main(){let t=Thread::new@("managed");}"#,
        "use std::thread::Thread;fn main(){let t=Thread::main();let x=t.stop();}",
        "use std::thread::Thread;fn main(){Thread::pump(1);}",
        "use std::thread::{Thread,bind,unbind};fn worker(n:u64)->u64{n}@fn main(){let t=Thread::main();let h=bind@(t.id(),worker);if !h.is_null(){unbind(h);}}",
    ]{
        f.write("main.hue",source);let mut c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("ThreadRegistry")&&d.message.contains("unavailable")),"{source}: {:#?}",c.diagnostics);
        c.diagnostics.clear();assert!(native::emit(&c).is_err());
    }
}

#[test]
fn selected_registry_dispatch_retains_independent_callback_proof(){
    let f=Fixture::new("");custom_fixture(&f);let mut s=Session::default();
    for os in [SourceOs::Windows,SourceOs::Other]{
        s.set_source_os(os);if os==SourceOs::Other{s.set_external_target(f.target());}
        for worker in [
            "fn worker(n:u64)->u64 req:[n>0]{n}",
            "static mut shared:u64=42;fn worker(n:u64)->u64{shared}",
            "fn worker(n:u64)->u64{std::thread::Thread::pump(1);n}",
            "fn worker(n:u64)->u64{trusted C(n)->u64 effects:[]{return n;}}",
        ]{
            f.write("main.hue",&format!("use std::thread::dispatch;{worker}fn main(){{dispatch(1,worker,42);}}"));
            let c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F018"),"{worker}: {:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
        }
    }
}
#[test]
fn snapshot_launch_and_register_reject_wrong_owner_and_worker_bindings(){
    let f=Fixture::new("");let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    let imports="use std::thread::{Thread,ThreadJobs,launch,shutdown,bind,unbind};use std::thread::channel::ThreadChannels;fn worker(n:u64)->u64{n}";
    let launch="let h=launch@(worker,1);if h.is_null(){return;}";
    for body in [
        format!("{launch}ThreadJobs::close(h);"),
        format!("{launch}ThreadChannels::close(h);"),
        format!("{launch}unbind(h);"),
        format!(r#"{launch}shutdown(h);let t=Thread::register("X".bytes(),h);"#),
        r#"let h=ThreadJobs::start_u64@(worker,42);if !h.is_null(){let t=Thread::register("X".bytes(),h);ThreadJobs::close(h);}"#.into(),
        r#"let h=ThreadChannels::open_u64@(worker,1);if !h.is_null(){let t=Thread::register("X".bytes(),h);ThreadChannels::close(h);}"#.into(),
        "let h=ThreadChannels::open_u64@(worker,1);if !h.is_null(){shutdown(h);}".into(),
        "let t=Thread::main();let h=bind@(t.id(),worker);if !h.is_null(){shutdown(h);}".into(),
        "let t=Thread::main();let h=bind@(t.id(),worker);if !h.is_null(){unbind(h);unbind(h);}".into(),
        "let t=Thread::main();let h=bind@(t.id(),worker);if !h.is_null(){ThreadJobs::close(h);}".into(),
    ]{
        f.write("main.hue",&format!("{imports}@fn main(){{{body}}}"));let c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F014"),"{body}: {:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
    }
}

#[cfg(windows)]
#[test]
#[ignore="requires packaged Hue native tools"]
fn hosted_snapshot_registry_runs_source_free_both_backends(){
    let f=Fixture::new(APP);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for backend in ["c","cranelift"]{for release in [false,true]{
        let out=f.0.join(format!("{backend}-{release}.exe"));let mut cmd=std::process::Command::new(&cli);
        cmd.current_dir(&f.0).args(["build","main.hue","--backend",backend,"--out"]).arg(&out);if release{cmd.arg("--release");}
        let b=cmd.output().unwrap();assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
    }}
    for name in ["main.hue","pause.c"]{fs::remove_file(f.0.join(name)).unwrap();}
    for backend in ["c","cranelift"]{for release in [false,true]{assert_eq!(std::process::Command::new(f.0.join(format!("{backend}-{release}.exe"))).status().unwrap().code(),Some(42));}}
}

#[cfg(windows)]
#[test]
#[ignore="requires explicit local Win32 mock C compiler"]
fn custom_selected_registry_keeps_names_and_stale_keys_in_same_native_namespace(){
    let f=Fixture::new(&custom_app());custom_fixture(&f);
    let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("local mock C compiler").replace('\\',"/");
    let q=serde_json::to_string(&cc).unwrap();
    let profile=format!(r#"format=1
name="MockRegistry"
arch="x86_64"
abi="win64"
data_layout="llp64-le"
os="none"
environment="hosted"
backend="c"
capabilities=["heap","thread"]
entry="hue"
[modules]
adapter="adapter.hue"
[toolchain]
cc=[{q},"--target=x86_64-w64-windows-gnu"]
linker=[{q},"--target=x86_64-w64-windows-gnu"]
"#);f.write("target.toml",&profile);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));let out=f.0.join("custom.exe");
    let b=std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--target","target.toml","--release","--json","--out"]).arg(&out).output().unwrap();
    assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));let report:serde_json::Value=serde_json::from_slice(&b.stdout).unwrap();assert_eq!(report["native"]["c_units"],1);
    for name in ["main.hue","adapter.hue","mock.c","pause.c","host.h","identity.h","channel.h","target.toml"]{fs::remove_file(f.0.join(name)).unwrap();}
    assert_eq!(std::process::Command::new(out).status().unwrap().code(),Some(42));
}

#[test]
fn snapshot_registry_does_not_extend_ape_or_freestanding_native_authority(){
    use hue::resolve::{PackageGraph,SourcePackage,PackageKind,TargetKind};
    let f=Fixture::new("use std::thread::ThreadRegistry;fn main()->i32{42}");
    let graph=PackageGraph{name:"ape_registry".into(),root:SourcePackage{entry:f.0.join("main.hue"),source_root:f.0.clone(),kind:PackageKind::Exe,dependencies:Default::default()},
        dependencies:Default::default(),target:Some(TargetKind::Hosted),firmware:None,ape:true,forbid_heap:false, asset_limits: Default::default(),native_interfaces:Default::default(),package_dirs:[f.0.clone()].into()};
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);valid(&s.check_package(&graph,Settings::default()));
    f.write("main.hue","use std::thread::{launch,shutdown};fn worker(n:u64)->u64{n}@fn main(){let h=launch@(worker,1);if !h.is_null(){shutdown(h);}}");
    let c=s.check_package(&graph,Settings::default());assert!(c.diagnostics.iter().any(|d|d.code=="HUE-PKG004"&&d.message.contains("explicit native provider method bindings")),"{:#?}",c.diagnostics);assert!(native::emit(&c).is_err());
    f.write("main.hue","#[target(freestanding)] use std::thread::ThreadRegistry;fn main()->i32{42}");
    let c=f.check(&mut Session::default());assert!(c.diagnostics.iter().any(|d|d.message.contains("requires a hosted target")),"{:#?}",c.diagnostics);
}

const TYPED_MAIN:&str=r#"
use std::thread::{Thread,ThreadRegistry};
struct Small{a:[u64;16]}
struct Big{a:[u64;24]}
struct Tiny{n:u8}
struct Exact129{a:[u8;128],last:u8}
struct Aligned{n:u128}
fn scalar(n:u64)->u64{n}
@fn main()->i32{
    let main=Thread::main();
    if ThreadRegistry::dispatch(main.id(),scalar,42)!=1{return 1;}
    let mut small=Small{a:[7,7,7,7,7,7,7,7,7,7,7,7,7,7,7,7]};
    let q=#threaded[Thread::Main,small]{small.a[15]};
    small.a[15]=99;if q!=1{return 2;}
    let mut big=Big{a:[9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9,9]};
    let q=#threaded[Thread::Main,big]{big.a[23]};
    big.a[23]=99;if q!=1{return 3;}
    let mut tiny=Tiny{n:11};let q=#threaded[Thread::Main,tiny]{u64(tiny.n)};
    tiny.n=99;if q!=1{return 9;}
    let mut exact=Exact129{a:[3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3,3],last:13};
    let q=#threaded[Thread::Main,exact]{u64(exact.last)+u64(exact.a[127])};
    exact.last=99;if q!=1{return 10;}
    let mut aligned=Aligned{n:17};let q=#threaded[Thread::Main,aligned]{if aligned.n==17{17}else{0}};
    aligned.n=99;if q!=1{return 11;}
    if Thread::pump(0)!=0{return 4;}
    if Thread::pump(1)!=1||(main.latest()??0)!=42{return 5;}
    if ThreadRegistry::pump(1)!=1||(main.latest()??0)!=7{return 6;}
    if Thread::pump(1)!=1||(main.latest()??0)!=9{return 7;}
    if Thread::pump(1)!=1||(main.latest()??0)!=11{return 12;}
    if Thread::pump(1)!=1||(main.latest()??0)!=16{return 13;}
    if Thread::pump(1)!=1||(main.latest()??0)!=17{return 14;}
    if Thread::pump(1)!=0{return 8;}
    let mut count:usize=0;
    while count<32{let small=Tiny{n:2};let q=#threaded[Thread::Main,small]{u64(small.n)};if q!=1{return 15;}count+=1;}
    let tiny=Tiny{n:99};let q=#threaded[Thread::Main,tiny]{u64(tiny.n)};
    if q!=0||Thread::pump(100)!=32||(main.latest()??0)!=2{return 16;}
    let candidate=Thread::new@("Retired");if candidate==None{return 17;}
    let retired=candidate.inner();if !retired.stop(){return 18;}
    let tiny=Tiny{n:99};let q=#threaded[retired,tiny]{u64(tiny.n)};
    if q!=0{return 19;}
    42
}
"#;
fn copy_adapter(symbol:&str)->String{
    ADAPTER.replace("input:u64)->u8 effects:[Dispatch(block)];",
        &format!("input:u64)->u8 thread_copy: \"{symbol}\" effects:[Dispatch(block)];"))
}
fn copy_fixture(f:&Fixture,symbol:&str){
    custom_fixture(f);
    f.write("adapter.hue",&copy_adapter(symbol));
    f.write("mock.c",&format!("#define hue_std_thread_dispatch_copy {symbol}\n{}",mock_c()));
}
fn generated_copies(c:&hue::Check)->Vec<&hue::ir::Function>{
    c.functions.iter().filter(|f|f.signature.name.starts_with("$threaded_")&&f.signature.name.ends_with("_copy"))
        .map(|f|f.as_ref()).collect()
}
#[test]
fn typed_copy_selects_same_registry_module_and_tracks_warm_target_symbols(){
    let f=Fixture::new(TYPED_MAIN);copy_fixture(&f,"mock_dispatch_copy");
    let mut s=Session::default();s.set_proof_cache_path(f.0.join("proof.cache"));
    s.set_source_os(SourceOs::Other);s.set_external_target(f.target());
    for symbol in ["mock_dispatch_copy","hue_std_thread_dispatch_copy","mock_dispatch_copy"]{
        copy_fixture(&f,symbol);
        let c=f.check(&mut s);valid(&c);let copies=generated_copies(&c);assert_eq!(copies.len(),8);
        let dispatch=id(&c,"std::thread::ThreadRegistry::dispatch");
        for copy in copies{
            let ffi=copy.signature.ffi.as_ref().unwrap();assert_eq!(ffi.symbol,symbol);
            let meta=serde_json::to_value(ffi).unwrap();
            assert_eq!(meta["thread_copy_dispatch"][0].as_u64(),Some(dispatch as u64));
            assert!(meta["thread_copy_dispatch"][1].as_str().unwrap().ends_with("adapter.hue"));
        }
        let native=native::emit(&c).unwrap();assert_eq!(native.c_sources.len(),1);
        assert!(native.c_sources[0].0.ends_with("mock.c"));
    }
    // Same C symbol, another selected native module. No old C source or
    // cached adapter provenance survives the project retarget.
    f.write("adapter2.hue",&copy_adapter("mock_dispatch_copy").replace("mock.c","mock2.c"));
    f.write("mock2.c",&format!("#define hue_std_thread_dispatch_copy mock_dispatch_copy\n{}",mock_c()));
    let mut target=f.target();target.modules.insert("adapter".into(),f.0.join("adapter2.hue"));s.set_external_target(target);
    let c=f.check(&mut s);valid(&c);
    for copy in generated_copies(&c){
        let meta=serde_json::to_value(copy.signature.ffi.as_ref().unwrap()).unwrap();
        assert!(meta["thread_copy_dispatch"][1].as_str().unwrap().ends_with("adapter2.hue"));
    }
    let native=native::emit(&c).unwrap();assert_eq!(native.c_sources.len(),1);assert!(native.c_sources[0].0.ends_with("mock2.c"));
}
#[test]
fn missing_typed_copy_has_no_authority_and_private_symbol_is_not_callable(){
    let f=Fixture::new("use std::thread::Thread;struct Payload{n:u64}fn dormant(){let t=Thread::main();let p=Payload{n:42};let queued=#threaded[t,p]{p.n};}fn main()->i32{42}");
    custom_fixture(&f);let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(f.target());
    let c=f.check(&mut s);valid(&c);let copies=generated_copies(&c);assert_eq!(copies.len(),1);
    assert_eq!(c.summaries[copies[0].id].status,VerificationStatus::Unavailable);
    assert!(copies[0].signature.foreign.is_none()&&copies[0].signature.ffi.is_none()&&copies[0].signature.permission_frame.is_none());
    assert!(native::emit(&c).unwrap().c_sources.is_empty());
    f.write("main.hue",TYPED_MAIN);let mut c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("typed copy dispatch is unavailable")),"{:#?}",c.diagnostics);
    c.diagnostics.clear();assert!(native::emit(&c).is_err());
    copy_fixture(&f,"mock_dispatch_copy");
    for raw in [
        "trusted ffi fn illicit() symbol: \"mock_dispatch_copy\" effects:[];",
        "pub ffi export fn illicit() symbol: \"mock_dispatch_copy\" {}",
        "trusted ffi fn illicit() thread_copy: \"not_a_registry\" effects:[];",
    ]{
        f.write("main.hue",&format!("use std::thread::ThreadRegistry;{raw}fn main(){{}}"));
        let mut c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F019"||d.code=="HUE-R017"),"{raw}: {:#?}",c.diagnostics);
        c.diagnostics.clear();assert!(native::emit(&c).is_err());
    }
}
#[cfg(windows)]
#[test]
#[ignore="requires explicit local Win32 mock C compiler"]
fn custom_selected_registry_typed_main_runs_source_free(){
    let f=Fixture::new(TYPED_MAIN);copy_fixture(&f,"mock_dispatch_copy");
    let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("local mock C compiler").replace('\\',"/");
    let q=serde_json::to_string(&cc).unwrap();
    let profile=format!(r#"format=1
name="MockRegistry"
arch="x86_64"
abi="win64"
data_layout="llp64-le"
os="none"
environment="hosted"
backend="c"
capabilities=["heap","thread"]
entry="hue"
[modules]
adapter="adapter.hue"
[toolchain]
cc=[{q},"--target=x86_64-w64-windows-gnu"]
linker=[{q},"--target=x86_64-w64-windows-gnu"]
"#);f.write("target.toml",&profile);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for release in [false,true]{
        let out=f.0.join(format!("copy-{release}.exe"));
        let mut cmd=std::process::Command::new(&cli);cmd.current_dir(&f.0).args(["build","main.hue","--target","target.toml","--json","--out"]).arg(&out);
        if release{cmd.arg("--release");}
        let b=cmd.output().unwrap();assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
        let report:serde_json::Value=serde_json::from_slice(&b.stdout).unwrap();assert_eq!(report["native"]["c_units"],1);
    }
    for name in ["main.hue","adapter.hue","mock.c","pause.c","host.h","identity.h","channel.h","target.toml"]{fs::remove_file(f.0.join(name)).unwrap();}
    for release in [false,true]{assert_eq!(std::process::Command::new(f.0.join(format!("copy-{release}.exe"))).status().unwrap().code(),Some(42));}
}

#[test]
fn dormant_copy_metadata_is_validated_by_independent_native_plan_even_without_std_import(){
    let f=Fixture::new(r#"trusted ffi fn unrelated(x:u64)->u64 thread_copy:"unrelated_copy" effects:[];fn main()->i32{42}"#);
    let mut s=Session::default();let mut denied=f.check(&mut s);
    assert!(denied.diagnostics.iter().any(|d|d.code=="HUE-R017"||d.code=="HUE-F019"),"{:#?}",denied.diagnostics);
    denied.diagnostics.clear();assert!(native::emit(&denied).is_err());
    // Exercise the independent validator with complete typed and verified
    // function tables, not just the resolver's incomplete-check preflight.
    f.write("main.hue","trusted ffi fn unrelated(x:u64)->u64 effects:[];fn main()->i32{42}");
    let mut c=f.check(&mut s);valid(&c);assert!(native::emit(&c).is_ok());
    let i=id(&c,"unrelated");let count=c.functions.len();
    assert_eq!(count,c.reports.len());assert_eq!(count,c.summaries.len());
    c.project.functions[i].function.ffi.as_mut().unwrap().thread_copy=Some("unrelated_copy".into());
    std::sync::Arc::make_mut(&mut c.functions[i]).signature.ffi.as_mut().unwrap().thread_copy=Some("unrelated_copy".into());
    c.diagnostics.clear();let error=native::emit(&c).err().expect("independent native denial");
    assert!(error.message.contains("thread_copy metadata"),"{error:#?}");

    // Even with a canonical selected scalar method and no typed bridge, a
    // dormant reserved compiler/runtime copy symbol is rejected, independently
    // from a parsed-source diagnostic. Changing just one metadata field also
    // cannot fabricate the exact authored/typed pairing.
    f.write("main.hue","use std::thread::ThreadRegistry;fn main()->i32{42}");
    for symbol in ["hue_f0","hue_copy_callback_0","malloc","__imp_bad"]{
        let mut c=f.check(&mut s);valid(&c);assert!(native::emit(&c).is_ok());
        let i=id(&c,"std::thread::ThreadRegistry::dispatch");
        c.project.functions[i].function.ffi.as_mut().unwrap().thread_copy=Some(symbol.into());
        std::sync::Arc::make_mut(&mut c.functions[i]).signature.ffi.as_mut().unwrap().thread_copy=Some(symbol.into());
        c.diagnostics.clear();assert!(native::emit(&c).is_err(),"{symbol}");
    }
    let mut c=f.check(&mut s);valid(&c);let i=id(&c,"std::thread::ThreadRegistry::dispatch");
    std::sync::Arc::make_mut(&mut c.functions[i]).signature.ffi.as_mut().unwrap().thread_copy=Some("wrong_copy".into());
    c.diagnostics.clear();assert!(native::emit(&c).is_err());
    // A selected custom method cannot opt in with a different scalar ABI.
    custom_fixture(&f);
    f.write("adapter.hue",&copy_adapter("mock_dispatch_copy").replace("mock_dispatch(key:u64","mock_dispatch(key:u32"));
    s.set_source_os(SourceOs::Other);s.set_external_target(f.target());
    let mut c=f.check(&mut s);
    assert!(c.diagnostics.iter().any(|d|d.code=="HUE-F013"||d.code=="HUE-R017"||d.code=="HUE-F019"),"{:#?}",c.diagnostics);
    c.diagnostics.clear();assert!(native::emit(&c).is_err());
}
