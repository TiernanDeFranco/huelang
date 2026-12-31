use hue::{Session,Settings,native,VerificationStatus,ffi::CAbi,target::{ExternalTarget,SourceOs}};
use std::{fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};

struct Fixture(PathBuf);
impl Fixture {
    fn new(source:&str)->Self {
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let f=Self(std::env::temp_dir().join(format!("hue-entropy-provider-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed))));
        fs::create_dir(&f.0).unwrap();f.write("main.hue",source);f
    }
    fn write(&self,name:&str,source:&str){fs::write(self.0.join(name),source).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
    fn target(&self)->ExternalTarget{
        let mut t=ExternalTarget::new(CAbi::Win64);t.name=Some("MockEntropy".into());
        t.capabilities.insert("heap".into());t.modules.insert("adapter".into(),self.0.join("adapter.hue"));t
    }
}
impl Drop for Fixture {fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn id(c:&hue::Check,path:&str)->usize{c.project.lookup_function(0,&path.split("::").map(str::to_owned).collect::<Vec<_>>()).unwrap()}
fn valid(c:&hue::Check){assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);}
const HOST:&str=r#"
use std::crypto::{Entropy,fill};
@fn main()->i32 {
    let mut bytes:[u8;4]=[0,0,0,0];
    if !fill@(bytes[0..0]){return 1;}
    if !fill@(&mut bytes){return 2;}
    if Entropy::fill@(&mut bytes){42}else{3}
}
"#;
const FAILURE_APP:&str=r#"
use std::crypto::fill;
use std::crypto::random::fill as random_fill;
@fn main()->i32 {
    let mut bytes:[u8;6]=[77,9,9,9,9,88];
    if !fill@(bytes[1..1]) || bytes[0]!=77{return 1;}
    if fill@(bytes[1..5]){return 2;}
    for i in 1..5 {if bytes[i]!=0{return 3;}}
    if bytes[0]!=77||bytes[5]!=88{return 4;}
    bytes[2]=99;
    if random_fill@(bytes[2..3])||bytes[2]!=0||bytes[5]!=88{return 5;}
    42
}
"#;
// Deliberately failure-only test adapter, not a random generator. It makes a
// partial write before returning false to challenge the public wrapper.
const FAILURE_PURE:&str=r#"
use std::crypto::Entropy;
#[target(MockEntropy)] impl Entropy {
    @fn fill(out:&mut[u8])->bool {
        if out.len()==0{return true;}
        out[0]=123;false
    }
}
"#;
const FAILURE_ADAPTER:&str=r#"
use std::crypto::Entropy;
use C "failure.c";
trusted ffi @fn mock_entropy_failure(out:&mut[u8])->u8 effects:[Write(out)];
#[target(MockEntropy)] impl Entropy {
    @fn fill(out:&mut[u8])->bool {mock_entropy_failure@(out)!=0}
}
"#;
const FAILURE_C:&str=r#"
#include <stdint.h>
uint8_t mock_entropy_failure(uint8_t *out,uint64_t n) {
    if(n==0)return 1;
    out[0]=123;
    return 0;
}
"#;
const MISSING:&str=r#"
use std::crypto::Entropy;
#[target(MockEntropy)] impl Entropy {unavailable fill;}
"#;

#[test]
fn hosted_entropy_preserves_public_aliases_and_exact_native_boundary() {
    let f=Fixture::new(HOST);let mut s=Session::default();
    for os in [SourceOs::Windows,SourceOs::Linux,SourceOs::Macos,SourceOs::Windows] {
        s.set_source_os(os);let c=f.check(&mut s);valid(&c);
        assert_eq!(id(&c,"std::crypto::fill"),id(&c,"std::crypto::random::fill"));
        let selected=id(&c,"std::crypto::Entropy::fill");
        assert_eq!(selected,id(&c,"std::crypto::random::Entropy::fill"));
        let native_id=c.functions.iter().filter(|f|f.signature.ffi.as_ref().is_some_and(|ffi|ffi.symbol=="hue_crypto_random")).collect::<Vec<_>>();
        assert_eq!(native_id.len(),1);
        let native_id=native_id[0].id;
        assert!(c.functions[native_id].signature.foreign.is_some());
        assert!(c.reports[selected].reached_calls.iter().any(|call|call.callee==native_id));
        assert!(c.runtime_entry_summary().unwrap().assumes_foreign_contracts);
        let image=native::emit(&c).unwrap();
        assert_eq!(image.c_sources.iter().filter(|(path,_)|path.ends_with("crypto/random.c")).count(),1);
        if os==SourceOs::Windows{assert!(image.links.iter().any(|l|l.name=="bcrypt"));}
        if os==SourceOs::Macos{assert!(image.links.iter().any(|l|l.name=="Security.framework"));}
    }
}

#[test]
fn custom_entropy_failure_or_unavailable_never_reaches_the_host_adapter() {
    let f=Fixture::new(FAILURE_APP);f.write("adapter.hue",FAILURE_PURE);
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(f.target());
    let c=f.check(&mut s);valid(&c);
    assert!(c.runtime_entry_summary().unwrap().independently_verified());
    let image=native::emit(&c).unwrap();
    assert!(image.c_sources.is_empty()&&image.foreign_units.is_empty()&&image.links.is_empty());
    assert!(!c.functions.iter().any(|f|f.signature.ffi.as_ref().is_some_and(|ffi|ffi.symbol=="hue_crypto_random")));
    f.write("failure.c",FAILURE_C);f.write("adapter.hue",FAILURE_ADAPTER);
    let c=f.check(&mut s);valid(&c);
    assert!(c.runtime_entry_summary().unwrap().assumes_foreign_contracts);
    let image=native::emit(&c).unwrap();
    assert_eq!(image.c_sources.len(),1);assert!(image.c_sources[0].0.ends_with("failure.c"));
    assert!(image.links.iter().all(|l|l.name!="bcrypt"&&l.name!="Security.framework"));
    // The registered module can be present without linking its C source.
    f.write("main.hue","use std::crypto::fill;fn main()->i32{42}");
    let c=f.check(&mut s);valid(&c);assert!(native::emit(&c).unwrap().c_sources.is_empty());
    f.write("adapter.hue",MISSING);
    let c=f.check(&mut s);valid(&c);
    assert_eq!(c.summaries[id(&c,"std::crypto::Entropy::fill")].status,VerificationStatus::Unavailable);
    assert!(native::emit(&c).unwrap().c_sources.is_empty());
    for source in [
        FAILURE_APP,
        "use std::crypto::Entropy; @fn main(){let mut b:[u8;1]=[0];let x=Entropy::fill@(&mut b);}",
        "use std::crypto::fill; @fn main(){let mut b:[u8;1]=[0];let cb=fill;let x=cb@(&mut b);}",
        "use std::crypto::fill; @fn main(){let mut b:[u8;1]=[0];let x=fill@(b[0..0]);}",
    ] {
        f.write("main.hue",source);let mut c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.message.contains("Entropy::fill")&&d.message.contains("unavailable")),"{source}: {:#?}",c.diagnostics);
        c.diagnostics.clear();assert!(native::emit(&c).is_err());
    }
    // No provider declaration selected either: same no-fallback path.
    f.write("adapter.hue","fn unused(){}");f.write("main.hue",FAILURE_APP);
    let c=f.check(&mut s);assert!(c.diagnostics.iter().any(|d|d.code=="HUE-R017"&&d.message.contains("provider 'Entropy' has no implementation for selected target 'MockEntropy'")&&d.message.contains("implement 'fill'")),"{:#?}",c.diagnostics);
    assert!(native::emit(&c).is_err());
}

#[test]
fn entropy_keeps_hosted_import_and_explicit_allocation_rules() {
    let f=Fixture::new("#[target(freestanding)] use std::crypto::Entropy; fn main()->i32{42}");
    let c=f.check(&mut Session::default());
    assert!(c.diagnostics.iter().any(|d|d.message.contains("requires a hosted target")),"{:#?}",c.diagnostics);
    f.write("main.hue","use std::crypto::fill;fn main()->bool{let mut b:[u8;1]=[0];fill(&mut b)}");
    let c=f.check(&mut Session::default());assert!(!c.diagnostics.is_empty());
}

#[cfg(windows)]
#[test]
#[ignore="requires explicit local mock Windows C compiler"]
fn selected_custom_native_failure_zeroes_entire_buffer_without_host_crypto() {
    let f=Fixture::new(FAILURE_APP);f.write("adapter.hue",FAILURE_ADAPTER);f.write("failure.c",FAILURE_C);
    let cc=std::env::var("HUE_TEST_CUSTOM_CC").expect("local mock C compiler").replace('\\',"/");
    let q=serde_json::to_string(&cc).unwrap();
    let profile=format!(r#"format=1
name="MockEntropy"
arch="x86_64"
abi="win64"
data_layout="llp64-le"
os="none"
environment="hosted"
backend="c"
capabilities=["heap"]
entry="hue"
[modules]
adapter="adapter.hue"
[toolchain]
cc=[{q},"--target=x86_64-w64-windows-gnu"]
linker=[{q},"--target=x86_64-w64-windows-gnu"]
"#);
    f.write("target.toml",&profile);
    let cli=std::env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let out=f.0.join("custom.exe");
    let b=std::process::Command::new(&cli).current_dir(&f.0).args(["build","main.hue","--target","target.toml","--release","--json","--out"]).arg(&out).output().unwrap();
    assert!(b.status.success(),"{} {}",String::from_utf8_lossy(&b.stdout),String::from_utf8_lossy(&b.stderr));
    let report:serde_json::Value=serde_json::from_slice(&b.stdout).unwrap();assert_eq!(report["native"]["c_units"],1);
    for file in ["main.hue","adapter.hue","failure.c","target.toml"]{fs::remove_file(f.0.join(file)).unwrap();}
    assert_eq!(std::process::Command::new(out).status().unwrap().code(),Some(42));
}
