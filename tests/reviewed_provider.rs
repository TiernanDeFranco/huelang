use hue::{Session,Settings,native,ffi::CAbi,resolve::TargetKind,target::{ExternalTarget,ReviewedProvider,SourceOs}};
use std::{env,fs,path::PathBuf,sync::atomic::{AtomicUsize,Ordering}};
use object::{Architecture,BinaryFormat,Endianness,SymbolFlags,SymbolKind,SymbolScope,
    write::{Object,StandardSection,Symbol,SymbolSection}};

const SOURCE:&str=r#"
use device::Storage;
fn main()->i32{
    let mut data:[u8;4]=[0,0,0,0];
    let n=Storage::read(&mut data);
    #[assert(n<=data.len())];
    if n==4 && data[0]==42 && data[3]==42 {42} else {1}
}
"#;
const MODULE:&str=r#"
pub provider Storage {
    fn read(out:&mut [u8])->usize ens:[result<=out.len()];
}
trusted ffi fn device_copy(out:&mut [u8])->usize
    ens:[result<=out.len()] effects:[Write(out)];
#[target(MockBoard)] impl Storage {
    fn read(out:&mut [u8])->usize {device_copy(out)}
}
pub fn bypass(out:&mut [u8])->usize {
    device_copy(out)
}
"#;

// Object writer is only a structural/hash fixture, not a native behavioral
// proof or runnable implementation. Native test links real C separately.
fn object_bytes(arch:Architecture,symbol:&str,weak:bool)->Vec<u8>{
    let mut obj=Object::new(BinaryFormat::Elf,arch,Endianness::Little);
    let section=obj.section_id(StandardSection::Text);
    obj.append_section_data(section,&[0xc3],1);
    obj.add_symbol(Symbol{name:symbol.as_bytes().to_vec(),value:0,size:1,kind:SymbolKind::Text,
        scope:SymbolScope::Linkage,weak,section:SymbolSection::Section(section),flags:SymbolFlags::None});
    obj.write().unwrap()
}
struct Fixture(PathBuf);
impl Fixture{
    fn new()->Self{
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let dir=env::temp_dir().join(format!("hue-reviewed-provider-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&dir).unwrap();
        let f=Self(dir);f.write("main.hue",SOURCE);f.write("device.hue",MODULE);
        fs::write(f.0.join("provider.o"),object_bytes(Architecture::X86_64,"device_copy",false)).unwrap();f
    }
    fn write(&self,name:&str,value:&str){fs::write(self.0.join(name),value).unwrap();}
    fn target(&self)->ExternalTarget{
        let mut t=ExternalTarget::new(CAbi::Sysv64);t.name=Some("MockBoard".into());t.environment=TargetKind::Freestanding;
        t.modules.insert("device".into(),self.0.join("device.hue"));
        t.reviewed_provider=Some(ReviewedProvider{module:"device".into(),provider:"Storage".into(),method:"read".into(),
            symbol:"device_copy".into(),object:self.0.join("provider.o"),blake3:blake3::hash(&fs::read(self.0.join("provider.o")).unwrap()).to_hex().to_string()});t
    }
    fn session(&self,t:ExternalTarget)->Session{
        let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(t);s
    }
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn failed(c:&hue::Check,needle:&str){
    assert!(c.diagnostics.iter().any(|d|d.message.contains(needle)),"{:#?}",c.diagnostics);
    assert!(native::emit_c_external_freestanding(c,native::Optimizations::default(),"board_main").is_err());
}

#[test]
fn exact_registered_caller_buffer_bridge_is_conditional_and_links_only_reached_snapshot(){
    let f=Fixture::new();let t=f.target();let mut s=f.session(t.clone());
    let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    let summary=c.runtime_entry_summary().unwrap();
    assert!(summary.assumes_foreign_contracts&&!summary.independently_verified());
    let src=native::emit_c_external_freestanding(&c,native::Optimizations::default(),"board_main").unwrap();
    let object=src.reviewed_provider_object.unwrap();
    assert_eq!(object.symbol,"device_copy");
    assert_eq!(object.bytes,fs::read(f.0.join("provider.o")).unwrap());
    assert!(src.c_sources.is_empty()&&src.foreign_units.is_empty()&&src.links.is_empty());
    // Exact same source/target but changed object content cannot reuse proof.
    let mut changed=object.bytes.clone();let last=changed.len()-1;changed[last]^=1;
    fs::write(f.0.join("provider.o"),changed).unwrap();
    // A verified Check remains usable only while the newly read object
    // still matches its exact digest. Native emission rechecks the pin.
    assert!(native::emit_c_external_freestanding(&c,native::Optimizations::default(),"board_main").err().expect("stale object must reject emission").message.contains("digest mismatch"));
    failed(&f.check(&mut s),"digest mismatch");
    // No native method reached, missing input should not link or block.
    f.write("main.hue","use device::Storage;fn main()->i32{0}");
    fs::remove_file(f.0.join("provider.o")).unwrap();
    let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit_c_external_freestanding(&c,native::Optimizations::default(),"board_main").unwrap().reviewed_provider_object.is_none());
}

#[test]
fn native_leaf_requires_exact_target_identity_frame_contract_and_pin(){
    let f=Fixture::new();let original=f.target();let mut s=f.session(original.clone());
    let mut no=original.clone();no.reviewed_provider=None;s.set_external_target(no);
    assert!(!f.check(&mut s).diagnostics.is_empty());
    let mut bad=original.clone();bad.reviewed_provider.as_mut().unwrap().method="anything_else".into();
    s.set_external_target(bad);failed(&f.check(&mut s),"reviewed provider");
    s.set_external_target(original.clone());
    f.write("device.hue",&MODULE.replace("effects:[Write(out)]","effects:[Read(out),Write(out)]"));
    failed(&f.check(&mut s),"reviewed provider");
    f.write("device.hue",MODULE);
    fs::write(f.0.join("provider.o"),b"not an ELF object").unwrap();
    s.set_external_target(f.target());failed(&f.check(&mut s),"not an object");
    fs::write(f.0.join("provider.o"),object_bytes(Architecture::Aarch64,"device_copy",false)).unwrap();
    s.set_external_target(f.target());failed(&f.check(&mut s),"selected little-endian");
    fs::write(f.0.join("provider.o"),object_bytes(Architecture::X86_64,"wrong_symbol",false)).unwrap();
    s.set_external_target(f.target());failed(&f.check(&mut s),"one strong global");
    fs::write(f.0.join("provider.o"),object_bytes(Architecture::X86_64,"device_copy",true)).unwrap();
    s.set_external_target(f.target());failed(&f.check(&mut s),"one strong global");
}

#[test]
fn direct_unauthorized_second_parent_cannot_reuse_a_valid_admission(){
    let f=Fixture::new();let mut s=f.session(f.target());
    f.write("main.hue",r#"
        use device::{Storage,bypass};
        fn main()->i32{let mut data:[u8;4]=[0,0,0,0];
           let n=Storage::read(&mut data); let k=bypass(&mut data); if n==k {0}else{1}}
    "#);
    failed(&f.check(&mut s),"exact direct selected");
    f.write("main.hue","use device::bypass;fn main()->i32{let mut data:[u8;4]=[0,0,0,0];let n=bypass(&mut data);0}");
    failed(&f.check(&mut s),"exact direct selected");
}

#[test]
fn indirect_and_export_paths_are_not_approved(){
    let f=Fixture::new();let mut s=f.session(f.target());
    f.write("main.hue",r#"use device::Storage;fn main()->i32{
       let mut bytes:[u8;4]=[0,0,0,0]; let call:fn(&mut [u8])->usize=Storage::read;
       let n=call(&mut bytes);0
    }"#);
    let c=f.check(&mut s);assert!(!c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit_c_external_freestanding(&c,native::Optimizations::default(),"board_main").is_err());
    f.write("main.hue",r#"use device::Storage;ffi export fn read(out:&mut [u8])->usize{Storage::read(out)} fn main()->i32{0}"#);
    let c=f.check(&mut s);assert!(!c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit_c_external_freestanding(&c,native::Optimizations::default(),"board_main").is_err());
}

fn manifest(f:&Fixture,cc:&str,lld:&str)->String{
    let review=f.target().reviewed_provider.unwrap();
    format!(r#"
format=1
name="MockBoard"
arch="x86_64"
abi="sysv64"
data_layout="lp64-le"
os="none"
environment="freestanding"
backend="c"
capabilities=[]
entry="vendor-main"
entry_symbol="board_main"
[modules]
device="device.hue"
[reviewed_provider]
module="device"
provider="Storage"
method="read"
symbol="device_copy"
object="provider.o"
blake3="{}"
contract="write-buffer-noalloc-v1"
[toolchain]
cc=[{},"--target=x86_64-unknown-none-elf","-ffreestanding","-fno-builtin","-fno-stack-protector","-fno-pic"]
linker=[{},"-m","elf_x86_64","-static"]
startup=["startup.o","runtime.o"]
link_arguments=["{{startup}}","{{objects}}","-o","{{output}}"]
"#,review.blake3,serde_json::to_string(cc).unwrap(),serde_json::to_string(lld).unwrap())
}
fn cli(f:&Fixture,args:&[&str],ok:bool)->serde_json::Value{
    let binary=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from)
        .unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let out=std::process::Command::new(binary).current_dir(&f.0).args(args).arg("--json").output().unwrap();
    let report:serde_json::Value=serde_json::from_slice(&out.stdout).unwrap_or_else(|e|panic!("{e}: {out:?}"));
    assert_eq!(out.status.success(),ok,"{report}");report
}
#[test]
fn cli_explicit_heap_forbid_remains_strict_even_with_reviewed_object(){
    let f=Fixture::new();
    f.write("board.toml",&manifest(&f,"not-run-clang","not-run-lld"));
    f.write("hue.toml","name=\"fixture\"\n[targets]\nMockBoard=\"board.toml\"\n[build]\nheap=\"forbid\"\n");
    let bad=cli(&f,&["verify",".","--target","MockBoard","--audit"],false);
    assert!(bad["diagnostics"].to_string().contains("build.heap"),"{bad}");
}

#[test]
#[ignore="requires HUE_TEST_CUSTOM_CC and HUE_TEST_LLD; optional WSL distro"]
fn actual_native_pinned_leaf_link_and_source_free_run(){
    let f=Fixture::new();
    let cc=env::var("HUE_TEST_CUSTOM_CC").expect("installed cross-capable clang");
    let lld=env::var("HUE_TEST_LLD").expect("installed LLD");
    f.write("provider.c",r#"#include <stdint.h>
uint64_t device_copy(uint8_t *out,uint64_t n){ for(uint64_t i=0;i<n;++i)out[i]=42;return n; }
"#);
    f.write("startup.S",r#".text
.global _start
.type _start,@function
_start:
  andq $-16, %rsp
  call board_main
  movl %eax, %edi
  movl $60, %eax
  syscall
"#);
    f.write("runtime.c",r#"#include <stddef.h>
#include <stdint.h>
void *memcpy(void *to,const void *from,size_t n){unsigned char*d=to;const unsigned char*s=from;for(size_t i=0;i<n;i++)d[i]=s[i];return to;}
void *memmove(void *to,const void *from,size_t n){unsigned char*d=to;const unsigned char*s=from;if((uintptr_t)d<(uintptr_t)s){for(size_t i=0;i<n;i++)d[i]=s[i];}else{while(n){--n;d[n]=s[n];}}return to;}
void *memset(void *to,int b,size_t n){unsigned char*d=to;for(size_t i=0;i<n;i++)d[i]=(unsigned char)b;return to;}
int memcmp(const void *aa,const void *bb,size_t n){const unsigned char*a=aa,*b=bb;for(size_t i=0;i<n;i++){if(a[i]!=b[i])return (int)a[i]-(int)b[i];}return 0;}
_Noreturn void abort(void){__builtin_trap();for(;;){}}
"#);
    for (source,out) in [("provider.c","provider.o"),("startup.S","startup.o"),("runtime.c","runtime.o")] {
        let p=std::process::Command::new(&cc).current_dir(&f.0).args([
            "--target=x86_64-unknown-none-elf","-ffreestanding","-fno-builtin","-fno-stack-protector","-fno-pic","-O2","-c",source,"-o",out]).output().unwrap();
        assert!(p.status.success(),"{p:?}");
    }
    f.write("board.toml",&manifest(&f,&cc,&lld));
    f.write("hue.toml","name=\"fixture\"\n[targets]\nMockBoard=\"board.toml\"\n");
    let report=cli(&f,&["verify",".","--target","MockBoard","--audit"],true);
    assert_eq!(report["status"],"CONDITIONAL");
    let build=cli(&f,&["build",".","--target","MockBoard","--out","board.elf","--release"],true);
    assert_eq!(build["status"],"BUILT");
    let elf=f.0.join("board.elf");
    let bytes=fs::read(&elf).unwrap();
    // A later malicious/accidental competing startup definition must fail
    // before publishing, even if the external linker could accept duplicates.
    f.write("duplicate.c","#include <stdint.h>\nuint64_t device_copy(uint8_t *p,uint64_t n){(void)p;return n;}\n");
    let p=std::process::Command::new(&cc).current_dir(&f.0).args([
        "--target=x86_64-unknown-none-elf","-ffreestanding","-fno-builtin","-fno-stack-protector",
        "-fno-pic","-O2","-c","duplicate.c","-o","duplicate.o"]).output().unwrap();
    assert!(p.status.success(),"{p:?}");
    let manifest_original=manifest(&f,&cc,&lld);
    f.write("board.toml",&manifest_original.replace("startup=[\"startup.o\",\"runtime.o\"]","startup=[\"startup.o\",\"runtime.o\",\"duplicate.o\"]"));
    let bad=cli(&f,&["build",".","--target","MockBoard","--out","board.elf","--release"],false);
    assert!(bad.to_string().contains("startup object also defines reviewed provider symbol"),"{bad}");
    assert_eq!(fs::read(&elf).unwrap(),bytes);
    f.write("board.toml",&manifest_original);
    use object::{Object as _,ObjectSymbol as _};
    let obj=object::File::parse(bytes.as_slice()).unwrap();
    assert!(obj.symbols().any(|sym|sym.name().ok()==Some("device_copy")&&!sym.is_undefined()));
    // The published image no longer needs any Hue or C source or provider object.
    for source in ["provider.c","provider.o","main.hue","device.hue","startup.S","startup.o","runtime.c","runtime.o","duplicate.c","duplicate.o","board.toml"] {
        fs::remove_file(f.0.join(source)).unwrap();
    }
    if cfg!(windows) {
      if let Some(distro)=env::var_os("HUE_TEST_WSL_DISTRO"){
        let path=std::process::Command::new("wsl.exe").arg("-d").arg(&distro)
          .args(["--","wslpath","-a"]).arg(elf.to_string_lossy().replace('\\',"/")).output().unwrap();
        assert!(path.status.success(),"{path:?}");
        let text=String::from_utf8(path.stdout).unwrap();
        let ran=std::process::Command::new("wsl.exe").arg("-d").arg(distro).arg("--").arg(text.trim()).status().unwrap();
        assert_eq!(ran.code(),Some(42));
      }
    }else if cfg!(all(target_os="linux",target_arch="x86_64")){
      assert_eq!(std::process::Command::new(&elf).status().unwrap().code(),Some(42));
    }
}
