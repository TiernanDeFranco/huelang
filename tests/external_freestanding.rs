use hue::{native,Session,Settings,ffi::CAbi,resolve::TargetKind,target::{ExternalTarget,SourceOs}};
use std::{env,fs,path::PathBuf,process::Command,sync::atomic::{AtomicUsize,Ordering}};

struct Fixture(PathBuf);
impl Fixture{
    fn new(source:&str)->Self{
        static NEXT:AtomicUsize=AtomicUsize::new(0);
        let dir=env::temp_dir().join(format!("hue-external-free-{}-{}",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&dir).unwrap();let f=Self(dir);f.write("main.hue",source);
        f.write("hue.toml","name=\"external_free\"\n[targets]\nMockBoard=\"board.toml\"\n");
        f.write("board.toml",PROFILE);f
    }
    fn write(&self,p:&str,s:&str){fs::write(self.0.join(p),s).unwrap();}
    fn check(&self,s:&mut Session)->hue::Check{s.check(&self.0.join("main.hue"),Settings::default())}
    fn cli(&self,args:&[&str],ok:bool)->serde_json::Value{
        let binary=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from)
            .unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
        let p=Command::new(binary).current_dir(&self.0).args(args).arg("--json").output().unwrap();
        let report:serde_json::Value=serde_json::from_slice(&p.stdout)
            .unwrap_or_else(|e|panic!("{e}: {p:?}"));
        assert_eq!(p.status.success(),ok,"{report}\n{}",String::from_utf8_lossy(&p.stderr));report
    }
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
const PROFILE:&str=r#"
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
[toolchain]
cc="mock-compiler-not-invoked"
linker="mock-linker-not-invoked"
startup=["startup.o"]
link_arguments=["{startup}","{objects}","-o","{output}"]
"#;
const PURE:&str=r#"
provider Service{fn value()->i32 ens:[result>=0];}
#[target(Hosted)] impl Service{fn value()->i32{19}}
#[target(Freestanding)]{
    #[target(MockBoard)] impl Service{fn value()->i32{42}}
}
#[target(X86_64Qemu)] use unavailable_board_module;
fn main()->i32{Service::value()}
"#;

fn profile(environment:TargetKind)->ExternalTarget{
    let mut t=ExternalTarget::new(CAbi::Sysv64);
    t.name=Some("MockBoard".into());t.environment=environment;t
}

#[test]
fn exact_name_abi_os_profile_selects_environment_independently_and_rechecks_warm(){
    let f=Fixture::new(PURE);
    let mut s=Session::default();s.set_source_os(SourceOs::Other);
    s.set_external_target(profile(TargetKind::Hosted));
    let host=f.check(&mut s);assert!(host.diagnostics.is_empty(),"{:#?}",host.diagnostics);
    let h=native::emit(&host).unwrap().units.join("\n");
    assert!(h.contains("19")&&!h.contains("42"),"{h}");
    s.set_external_target(profile(TargetKind::Freestanding));
    let free=f.check(&mut s);assert!(free.diagnostics.is_empty(),"{:#?}",free.diagnostics);
    assert_eq!(free.project.target,TargetKind::Freestanding);assert_eq!(free.project.source_os,SourceOs::Other);
    assert!(native::emit(&free).is_err()); // cannot use ordinary hosted output
    let image=native::emit_c_external_freestanding(&free,native::Optimizations::default(),"board_main").unwrap();
    let text=image.units.join("\n");assert!(text.contains("42")&&!text.contains("19"),"{text}");
    assert!(text.contains("int32_t board_main(void)")&&!text.contains("int main("));
    assert!(image.c_sources.is_empty()&&image.foreign_units.is_empty()&&image.links.is_empty());
    for thing in ["#include <stdlib.h>","#include <string.h>","malloc(","realloc(","free("]{
        assert!(!image.header.contains(thing)&&!text.contains(thing),"{thing}");
    }
    s.set_external_target(profile(TargetKind::Hosted));let again=f.check(&mut s);
    assert!(again.diagnostics.is_empty(),"{:#?}",again.diagnostics);
    assert_eq!(native::emit(&again).unwrap().units.join("\n"),h);
}

#[test]
fn actual_named_cli_selects_pure_freestanding_environment_without_loading_tools(){
    let f=Fixture::new(PURE);let report=f.cli(&["verify",".","--target","MockBoard","--audit"],true);
    assert_eq!(report["status"],"CONDITIONAL");
    assert_eq!(report["audit"]["summary"]["fully_proven_functions"],2);
    assert_eq!(report["audit"]["summary"]["foreign_boundaries"],0);
    assert_eq!(report["audit"]["sites"][0]["kind"],"external_target");
    assert_eq!(report["audit"]["target"]["external"]["environment"],"freestanding");
    assert_eq!(report["audit"]["target"]["source_os"],"none");
    assert_eq!(report["audit"]["target"]["external"]["name"],"MockBoard");
    f.write("main.hue",&format!("{PURE} #[target(hosted)]"));
    let bad=f.cli(&["verify",".","--target","MockBoard"],false);
    assert!(bad["diagnostics"].to_string().contains("conflicts"),"{bad}");
}

#[test]
fn profile_rejects_incompatible_environment_entry_heap_startup_and_native_sources(){
    let f=Fixture::new(PURE);
    for (content,needle) in [
        (PROFILE.replace("os=\"none\"","os=\"linux\""),"os = 'none'"),
        (PROFILE.replace("entry=\"vendor-main\"","entry=\"vendor\""),"vendor-main"),
        (PROFILE.replace("capabilities=[]","capabilities=[\"heap\"]"),"allocation-free"),
        (PROFILE.replace("startup=[\"startup.o\"]","startup=[]"),"startup objects"),
        (PROFILE.replace("link_arguments=[\"{startup}\",\"{objects}\",\"-o\",\"{output}\"]","link_arguments=[]"),"link_arguments"),
        (format!("{PROFILE}\nsources=[\"sdk.c\"]"),"pure Hue"),
    ]{
        f.write("board.toml",&content);
        let bad=f.cli(&["check",".","--target","MockBoard"],false);
        assert!(bad["diagnostics"].to_string().contains(needle),"{needle}: {bad}");
    }
}

#[test]
fn selected_external_free_provider_cannot_grant_arbitrary_ffi_or_heap_access(){
    let f=Fixture::new("trusted ffi fn call_sdk()->i32 effects:[];fn main()->i32{call_sdk()}");
    let mut s=Session::default();s.set_source_os(SourceOs::Other);
    s.set_external_target(profile(TargetKind::Freestanding));
    let check=f.check(&mut s);assert!(!check.diagnostics.is_empty());
    assert!(native::emit_c_external_freestanding(&check,native::Optimizations::default(),"board_main").is_err());
    f.write("main.hue","@fn main(){let p=try_alloc@(42); }");
    let check=f.check(&mut s);assert!(!check.diagnostics.is_empty());
    assert!(native::emit_c_external_freestanding(&check,native::Optimizations::default(),"board_main").is_err());
}

const STARTUP:&str=r#"
.text
.global _start
.type _start,@function
_start:
  andq $-16, %rsp
  call board_main
  movl %eax, %edi
  movl $60, %eax
  syscall
"#;
const RUNTIME:&str=r#"
#include <stddef.h>
#include <stdint.h>
void *memcpy(void *to,const void *from,size_t n){unsigned char*d=to;const unsigned char*s=from;for(size_t i=0;i<n;i++)d[i]=s[i];return to;}
void *memmove(void *to,const void *from,size_t n){unsigned char*d=to;const unsigned char*s=from;if((uintptr_t)d<(uintptr_t)s){for(size_t i=0;i<n;i++)d[i]=s[i];}else{while(n){--n;d[n]=s[n];}}return to;}
void *memset(void *to,int b,size_t n){unsigned char*d=to;for(size_t i=0;i<n;i++)d[i]=(unsigned char)b;return to;}
int memcmp(const void *aa,const void *bb,size_t n){const unsigned char*a=aa,*b=bb;for(size_t i=0;i<n;i++){if(a[i]!=b[i])return (int)a[i]-(int)b[i];}return 0;}
_Noreturn void abort(void){__builtin_trap();for(;;){}}
"#;
#[test]
#[ignore="requires HUE_TEST_CUSTOM_CC and HUE_TEST_LLD for x86-64 bare ELF; optional HUE_TEST_WSL_DISTRO"]
fn pure_external_vendor_main_links_static_elf_with_real_local_startup(){
    use object::{Object,ObjectKind,ObjectSymbol};
    let f=Fixture::new(PURE);
    let cc=env::var("HUE_TEST_CUSTOM_CC").expect("installed cross-capable clang");
    let lld=env::var("HUE_TEST_LLD").expect("installed ld.lld");
    f.write("startup.S",STARTUP);f.write("runtime.c",RUNTIME);
    for (src,out) in [("startup.S","startup.o"),("runtime.c","runtime.o")]{
        let p=Command::new(&cc).current_dir(&f.0)
            .args(["--target=x86_64-unknown-none-elf","-ffreestanding","-fno-builtin","-fno-stack-protector","-fno-pic","-O2","-c",src,"-o",out]).output().unwrap();
        assert!(p.status.success(),"{p:?}");
    }
    let target=PROFILE.replace("cc=\"mock-compiler-not-invoked\"",
        &format!("cc=[{},\"--target=x86_64-unknown-none-elf\",\"-ffreestanding\",\"-fno-builtin\",\"-fno-stack-protector\",\"-fno-pic\"]",serde_json::to_string(&cc).unwrap()))
        .replace("linker=\"mock-linker-not-invoked\"",&format!("linker=[{},\"-m\",\"elf_x86_64\",\"-static\"]",serde_json::to_string(&lld).unwrap()))
        .replace("startup=[\"startup.o\"]","startup=[\"startup.o\",\"runtime.o\"]");
    f.write("board.toml",&target);
    let result=f.cli(&["build",".","--target","MockBoard","--out","board.elf","--release"],true);
    assert_eq!(result["status"],"BUILT");
    let elf=f.0.join("board.elf");
    let bytes=fs::read(&elf).unwrap();let file=object::File::parse(bytes.as_slice()).unwrap();
    assert_eq!(file.kind(),ObjectKind::Executable);
    let start=file.symbols().find(|s|s.name().ok()==Some("_start")).unwrap();
    assert_eq!(file.entry(),start.address());
    assert!(file.symbols().any(|s|s.name().ok()==Some("board_main")&&!s.is_undefined()));
    let program=fs::read_to_string(f.0.join("board.elf.hue/program.h")).unwrap();
    assert!(!program.contains("<stdlib.h>")&&!program.contains("<string.h>"));
    if cfg!(windows){
        if let Some(distro)=env::var_os("HUE_TEST_WSL_DISTRO"){
            let path=Command::new("wsl.exe").arg("-d").arg(&distro)
                .args(["--","wslpath","-a"]).arg(elf.to_string_lossy().replace('\\',"/")).output().unwrap();
            // Some WSL versions emit the path as UTF-16; modern direct wslpath uses UTF-8.
            assert!(path.status.success(),"{path:?}");
            let path=String::from_utf8(path.stdout).unwrap();
            let ran=Command::new("wsl.exe").arg("-d").arg(&distro)
                .arg("--").arg(path.trim()).status().unwrap();
            assert_eq!(ran.code(),Some(42));
        }
    }else if cfg!(all(target_os="linux",target_arch="x86_64")){
        assert_eq!(Command::new(&elf).status().unwrap().code(),Some(42));
    }
    // OS exit syscall is only the test harness in startup.S; the generated
    // pure Hue code has no host SDK dependency and is not a board boot claim.
}
