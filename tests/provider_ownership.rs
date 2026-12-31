use hue::{Session,Settings,native,target::{SourceOs,ExternalTarget},ffi::CAbi,resolve::TargetKind};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};

const DECL:&str=r#"
use std::ffi::CStr;
pub provider Disk {
    @fn open(path:&CStr,status:&mut i32)->^mut ()
        effects:[Read(path),Write(status),Acquire(Disk::close)];
    @fn read(file:^mut (),out:&mut [u8],status:&mut i32)->usize
        ens:[result<=out.len()]
        effects:[BorrowHandle(file,Disk::close),Write(out),Write(status)];
    fn close(file:^mut ()) effects:[Release(file)];
}
"#;
const WIN:&str=r#"
#[target(Windows)]
impl Disk {
    use native_a::open as open;
    use native_a::read as read;
    use native_a::close as close;
}
"#;
const LINUX:&str=r#"
#[target(Linux)]
impl Disk {
    use native_b::open as open;
    use native_b::read as read;
    use native_b::close as close;
}
"#;
const ADAPTER:&str=r#"
use C "mock.c";
use std::ffi::CStr;
pub trusted ffi @fn open(name:&CStr,code:&mut i32)->^mut ()
    symbol:"mock_open"
    effects:[Read(name),Write(code),Acquire(close)];
pub trusted ffi @fn read(handle:^mut (),data:&mut [u8],code:&mut i32)->usize
    symbol:"mock_read"
    ens:[result<=data.len()]
    effects:[BorrowHandle(handle,close),Write(data),Write(code)];
pub trusted ffi fn close(handle:^mut ())
    symbol:"mock_close"
    effects:[Release(handle)];
"#;
const C:&str=r#"
#include <stdint.h>
#include <stdlib.h>
void *mock_open(const char *name,int32_t *status) {
    if (name[0]!='g') {*status=1;return NULL;}
    uint8_t *h=malloc(1);
    if(!h){*status=2;return NULL;}
    *h=42;*status=0;return h;
}
uint64_t mock_read(void *handle,uint8_t *out,uint64_t cap,int32_t *status) {
    if(!cap){*status=3;return 0;}
    out[0]=*(const uint8_t*)handle;*status=0;return 1;
}
void mock_close(void *handle){free(handle);}
"#;
const MAIN:&str=r#"
@fn exercise(path:&CStr)->i32 {
    let mut status:i32=0;
    let h=Disk::open@(path,&mut status);
    if h.is_null(){return -1;}
    let alias=h;
    let mut out:[u8;1]=[0];
    let n=Disk::read@(alias,&mut out,&mut status);
    #[assert(n<=out.len())];
    Disk::close(h);
    if n==1 && status==0 && out[0]==42{42}else{1}
}
@fn main()->i32{
    let good=exercise@(CStr::literal("good"));
    let bad=exercise@(CStr::literal("bad"));
    if good==42 && bad==-1{42}else{1}
}
"#;
struct Fixture(PathBuf);
impl Fixture {
    fn new(main:&str)->Self{
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let f=Self(std::env::temp_dir().join(format!("hue-provider-ownership-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
        fs::create_dir(&f.0).unwrap();f.write("main.hue",main);
        for letter in ["a","b"] {
            f.write(&format!("native_{letter}.hue"),&ADAPTER.replace("mock_",&format!("mock_{letter}_")).replace("mock.c",&format!("mock_{letter}.c")));
            f.write(&format!("mock_{letter}.c"),&C.replace("mock_",&format!("mock_{letter}_")));
        }
        f
    }
    fn write(&self,name:&str,source:&str){fs::write(self.0.join(name),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
fn denied(c:&hue::Check,code:&str){
    assert!(c.diagnostics.iter().any(|d|d.code==code),"{:#?}",c.diagnostics);
    assert!(native::emit(c).is_err());
}
fn id(c:&hue::Check,path:&str)->usize {
    c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()
}
fn selection(c:&hue::Check,module:&str){
    valid(c);assert!(c.assumes_foreign_contracts());
    for method in ["open","read","close"] {
        let binding=id(c,&format!("Disk::{method}"));
        assert_eq!(binding,id(c,&format!("{module}::{method}")));
        assert!(c.functions[binding].signature.foreign.is_some());
    }
}

#[test]
fn ownership_provider_directly_binds_original_foreign_ids_and_warm_changes_target(){
    let f=Fixture::new(&format!("{DECL}{WIN}{LINUX}{MAIN}"));
    let mut s=Session::default();s.set_proof_cache_path(f.0.join("proof.cache"));
    for (os,module,native_file,absent) in [
        (SourceOs::Windows,"native_a","mock_a.c","mock_b.c"),
        (SourceOs::Linux,"native_b","mock_b.c","mock_a.c"),
        (SourceOs::Windows,"native_a","mock_a.c","mock_b.c"),
    ] {
        s.set_source_os(os);
        let checked=f.check(&mut s);selection(&checked,module);
        let source=native::emit(&checked).unwrap();
        assert!(source.c_sources.iter().any(|(p,_)|p.ends_with(native_file)));
        assert!(!source.c_sources.iter().any(|(p,_)|p.ends_with(absent)));
    }
    // Same target and same call bodies, but the binding itself changes.
    f.write("main.hue",&format!("{DECL}{}{LINUX}{MAIN}",WIN.replace("native_a","native_b")));
    selection(&f.check(&mut s),"native_b");
    f.write("main.hue",&format!("{DECL}{WIN}{LINUX}{MAIN}"));
    selection(&f.check(&mut s),"native_a");
    // No warm proof may survive a changed selected ownership protocol.
    f.write("native_a.hue",&ADAPTER.replace("mock_","mock_a_").replace("mock.c","mock_a.c")
        .replace("Write(data),Write(code)","Read(data),Write(data),Write(code)"));
    denied(&f.check(&mut s),"HUE-F013");
}

#[test]
fn ownership_provider_preserves_nullable_lifetime_and_non_escaping_handle_checks(){
    let f=Fixture::new("");
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    let open=r#"let mut status:i32=0;let h=Disk::open@(CStr::literal("good"),&mut status);"#;
    let guard="if h.is_null(){return;}";
    for (body,code) in [
        (format!(r#"{open}let mut data:[u8;1]=[0];Disk::read@(h,&mut data,&mut status);"#),"HUE-F014"),
        (format!("{open}{guard}Disk::close(h);Disk::close(h);"),"HUE-F014"),
        (format!(r#"{open}{guard}let alias=h;Disk::close(h);let mut data:[u8;1]=[0];Disk::read@(alias,&mut data,&mut status);"#),"HUE-F014"),
        (format!("{open}{guard}"),"HUE-F015"),
        (format!("{open}let _nested=[h];"),"HUE-F015"),
        ("let _release=Disk::close;".into(),"HUE-F001"),
    ] {
        f.write("main.hue",&format!("{DECL}{WIN}@fn main(){{{body}}}"));
        denied(&f.check(&mut s),code);
    }
    f.write("main.hue",&format!("{DECL}{WIN}@fn escape()->^mut (){{ {open} h }} fn main(){{}}"));
    denied(&f.check(&mut s),"HUE-F015");
    let second=DECL.replace("use std::ffi::CStr;","").replace("Disk","OtherDisk");
    let bind=WIN.replace("Disk","OtherDisk").replace("native_a","native_b");
    f.write("main.hue",&format!("{DECL}{WIN}{second}{bind}@fn main(){{{open}{guard}OtherDisk::close(h);}}"));
    denied(&f.check(&mut s),"HUE-F014");
    f.write("main.hue",&format!("{DECL}{WIN}fn borrowed(h:^mut ()) effects:[BorrowHandle(h,Disk::close)]{{Disk::close(h);}} fn main(){{}}"));
    denied(&f.check(&mut s),"HUE-F015");
}

#[test]
fn native_bindings_reject_wrong_contract_extra_effect_duplicates_and_fake_authority(){
    let f=Fixture::new("");
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    for (source,code) in [
        (format!("{}{WIN}{MAIN}",DECL.replace("Acquire(Disk::close)","Acquire(native_a::close)")),"HUE-R017"),
        (format!("{}{WIN}{MAIN}",DECL.replace("result<=out.len()","result<out.len()")),"HUE-R018"),
        (format!("{DECL}{}{MAIN}",WIN.replace("use native_a::read as read;","use native_a::close as read;")),"HUE-R017"),
        (format!("{DECL}{}{MAIN}",WIN.replace("use native_a::open as open;","@fn open(path:&CStr,status:&mut i32)->^mut () {native_a::open@(path,status)}")),"HUE-R017"),
        (format!("{DECL}{} fn main(){{}}",WIN.replace("use native_a::open as open;","use native_a::open;")),"HUE-S001"),
    ] {
        f.write("main.hue",&source);
        let checked=f.check(&mut s);
        if code=="HUE-S001" {assert!(checked.diagnostics.iter().any(|d|d.message.contains("explicit alias")),"{:#?}",checked.diagnostics);assert!(native::emit(&checked).is_err());}
        else {denied(&checked,code);}
    }
    f.write("main.hue",&format!("{DECL}{WIN}{MAIN}"));
    let source=ADAPTER.replace("mock_","mock_a_").replace("mock.c","mock_a.c");
    let extra_close=r#"pub trusted ffi fn other_close(handle:^mut ()) effects:[Release(handle)];"#;
    f.write("native_a.hue",&format!("{} {extra_close}",source.replace("Acquire(close)","Acquire(other_close)")));
    denied(&f.check(&mut s),"HUE-F013");
    f.write("native_a.hue",&source);
    f.write("main.hue","struct Plain{value:i32} impl Plain{use native_a::close as close;} fn main(){}");
    denied(&f.check(&mut s),"HUE-R017");
    // Even an unused capacity template must not silently accept a
    // provider-only member. No capacity instance is materialized here.
    f.write("main.hue","struct Buffer<T;N>{data:[T;N]} impl<T;N> Buffer<T;N>{use native_a::close as close;} fn main(){}");
    denied(&f.check(&mut s),"HUE-R017");
    f.write("main.hue","fn fake()->^mut () effects:[Acquire(close)] {return null;} fn main(){}");
    assert!(!f.check(&mut s).diagnostics.is_empty());
    f.write("main.hue","fn fake(h:^mut ()) -> ^mut () effects:[BorrowHandle(h,native_a::close),Acquire(native_a::close)] {h} fn main(){}");
    let checked=f.check(&mut s);
    assert!(checked.diagnostics.iter().any(|d|d.reason.iter().any(|reason|reason.contains("Only BorrowHandle"))),"{:#?}",checked.diagnostics);
    // Same exact scalar signature and frame; duplicate native ID still forbidden.
    for source in [
        r#"provider Pair{fn a()->i32 effects:[];fn b()->i32 effects:[];}
trusted ffi fn native_value()->i32 effects:[];
#[target(Windows)] impl Pair{use self::native_value as a;use self::native_value as b;} fn main(){}"#,
        r#"provider One{fn a()->i32 effects:[];} provider Two{fn b()->i32 effects:[];}
trusted ffi fn native_value()->i32 effects:[];
#[target(Windows)] impl One{use self::native_value as a;}
#[target(Windows)] impl Two{use self::native_value as b;} fn main(){}"#,
    ] {
        f.write("main.hue",source);denied(&f.check(&mut s),"HUE-R017");
    }
}

#[test]
fn unavailable_ownership_provider_has_no_foreign_frame_and_cannot_be_emitted(){
    let f=Fixture::new(&format!("{DECL}{WIN}fn main()->i32{{0}}"));
    let mut s=Session::default();s.set_source_os(SourceOs::Other);
    let checked=f.check(&mut s);valid(&checked);
    let open=id(&checked,"Disk::open");
    assert!(checked.functions[open].signature.foreign.is_none()&&checked.functions[open].signature.permission_frame.is_none());
    assert!(!checked.summaries[open].assumes_foreign_contracts);
    assert!(native::emit(&checked).unwrap().c_sources.is_empty());
    f.write("main.hue",&format!("{DECL}{WIN}{MAIN}"));
    denied(&f.check(&mut s),"HUE-R017");
    // Invalid abstract shape fails even without a selected target.
    f.write("main.hue",&format!("{} fn main(){{}}",DECL.replace("@fn open","fn open")));
    denied(&f.check(&mut s),"HUE-F013");
}

#[test]
fn malformed_abstract_and_native_handle_frames_fail_without_panicking(){
    let f=Fixture::new("");
    let mut s=Session::default();s.set_source_os(SourceOs::Windows);
    // The concrete binding may have a valid raw handle while the abstract
    // declaration lies about the type. Typed equality rejects first; even
    // the remaining frame checks may not publish a signature or panic.
    for declared in [
        DECL.replace("file:^mut (),out:","file:i32,out:"),
        DECL.replace("fn close(file:^mut ())","fn close(file:i32)"),
    ] {
        f.write("main.hue",&format!("{declared}{WIN}fn main(){{}}"));
        denied(&f.check(&mut s),"HUE-T017");
        // With no selected native implementation, the abstract malformed
        // frame must still be checked using the missing slot's own types.
        s.set_source_os(SourceOs::Other);
        let checked=f.check(&mut s);
        assert!(checked.diagnostics.iter().any(|d|matches!(d.code.as_str(),"HUE-T041"|"HUE-F013")),"{:#?}",checked.diagnostics);
        assert!(native::emit(&checked).is_err());
        s.set_source_os(SourceOs::Windows);
    }
    f.write("main.hue",&format!("{DECL}{WIN}fn main(){{}}"));
    // Partially failed native effect lowering cannot turn an invalid raw
    // formal/index into a fabricated BorrowHandle or a frame array index.
    f.write("native_a.hue",&ADAPTER.replace("mock_","mock_a_").replace("mock.c","mock_a.c")
        .replace("read(handle:^mut ()","read(handle:i32"));
    let checked=f.check(&mut s);
    assert!(checked.diagnostics.iter().any(|d|d.code=="HUE-T017"),"{:#?}",checked.diagnostics);
    assert!(checked.diagnostics.iter().any(|d|matches!(d.code.as_str(),"HUE-T041"|"HUE-F013")),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_err());
    f.write("native_a.hue",&ADAPTER.replace("mock_","mock_a_").replace("mock.c","mock_a.c"));
    valid(&f.check(&mut s));
}

#[test]
fn unused_registered_native_provider_not_linked_and_freestanding_reachability_stays_closed(){
    let f=Fixture::new("use adapter::Disk;fn main()->i32{0}");
    f.write("sdk.hue",&format!("{DECL}{}",WIN.replace("Windows","MockDisk")));
    let mut target=ExternalTarget::new(CAbi::Win64);target.name=Some("MockDisk".into());
    target.capabilities.insert("heap".into());target.modules.insert("adapter".into(),f.0.join("sdk.hue"));
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(target);
    let checked=f.check(&mut s);valid(&checked);
    assert!(native::emit(&checked).unwrap().c_sources.is_empty());
    // A separate freestanding profile cannot gain existing native authority.
    let mut target=ExternalTarget::new(CAbi::Sysv64);target.name=Some("MockDisk".into());target.environment=TargetKind::Freestanding;
    target.modules.insert("adapter".into(),f.0.join("sdk.hue"));s.set_external_target(target);
    f.write("main.hue",&format!("use adapter::Disk;use std::ffi::CStr;{MAIN}"));
    let checked=f.check(&mut s);assert!(checked.diagnostics.iter().any(|d|matches!(d.code.as_str(),"HUE-PKG004"|"HUE-M013"|"HUE-PKG002")),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_err());
}

#[test]
fn ape_rejects_reached_bound_native_provider_id_but_not_unused_bindings(){
    let f=Fixture::new(&format!("{DECL}{WIN}{LINUX}fn main()->i32{{0}}"));
    let graph=|root:&std::path::Path|hue::resolve::PackageGraph {
        name:"ape_ownership".into(),
        root:hue::resolve::SourcePackage {
            entry:root.join("main.hue"),source_root:root.to_path_buf(),
            kind:hue::resolve::PackageKind::Exe,dependencies:Default::default(),
        },
        dependencies:Default::default(),target:Some(TargetKind::Hosted),firmware:None,ape:true,
        forbid_heap:false, asset_limits: Default::default(),native_interfaces:Default::default(),package_dirs:[root.to_path_buf()].into(),
    };
    let mut s=Session::default();
    for os in [SourceOs::Windows,SourceOs::Linux] {
        s.set_source_os(os);
        f.write("main.hue",&format!("{DECL}{WIN}{LINUX}fn main()->i32{{0}}"));
        valid(&s.check_package(&graph(&f.0),Settings::default()));
        for source in [MAIN.to_owned(),MAIN.replace("Disk::open@",if os==SourceOs::Windows{"native_a::open@"}else{"native_b::open@"})] {
            f.write("main.hue",&format!("{DECL}{WIN}{LINUX}{source}"));
            let checked=s.check_package(&graph(&f.0),Settings::default());
            assert!(checked.diagnostics.iter().any(|d|d.code=="HUE-PKG004"&&d.message.contains("explicit native provider method bindings")),"{:#?}",checked.diagnostics);
            assert!(native::emit(&checked).is_err());
        }
    }
}
#[test]
#[ignore="requires packaged Hue native C/Cranelift toolchains"]
fn selected_ownership_provider_runs_real_c_handle_paths_on_both_backends(){
    let f=Fixture::new(&format!("{DECL}{WIN}{LINUX}{MAIN}"));
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from)
        .unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    for backend in ["c","cranelift"] {
        let out=f.0.join(format!("{backend}.exe"));
        let built=std::process::Command::new(&cli).current_dir(&f.0)
            .args(["build","main.hue","--backend",backend,"--release","--out"]).arg(&out).output().unwrap();
        assert!(built.status.success(),"{} {}",String::from_utf8_lossy(&built.stdout),String::from_utf8_lossy(&built.stderr));
        assert_eq!(std::process::Command::new(out).current_dir(&f.0).status().unwrap().code(),Some(42));
    }
}
