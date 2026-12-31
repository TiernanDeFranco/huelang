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
    // Same real bare ELF startup, now a bounded allocating profile. No host
    // allocator symbols or atomic runtime imports may appear.
    f.write("board.toml",&target.replace("capabilities=[]","capabilities=[\"static_slots\"]"));
    for (source, expected) in [(SLOTS,0),(ALIGNED_SLOTS,0),(EMPTY_AND_STACK,42)] {
        f.write("main.hue",source);
        let report=f.cli(&["build",".","--target","MockBoard","--out","slots.elf","--release"],true);
        assert_eq!(report["status"],"BUILT");
        let elf=f.0.join("slots.elf");
        let bytes=fs::read(&elf).unwrap();let image=object::File::parse(bytes.as_slice()).unwrap();
        assert_eq!(image.kind(),ObjectKind::Executable);
        assert!(image.symbols().any(|s|s.name().ok()==Some("hue_c_slot_release")&&!s.is_undefined()));
        for sym in image.symbols() {
            let name=sym.name().unwrap_or("");
            assert!(!["malloc","calloc","realloc","free","aligned_alloc"].contains(&name)&&!name.starts_with("__atomic_"),"{name}");
            assert!(!sym.is_undefined()||name.is_empty(),"{name}");
        }
        if cfg!(windows){
            if let Some(distro)=env::var_os("HUE_TEST_WSL_DISTRO"){
                let path=Command::new("wsl.exe").arg("-d").arg(&distro)
                    .args(["--","wslpath","-a"]).arg(elf.to_string_lossy().replace('\\',"/")).output().unwrap();
                assert!(path.status.success(),"{path:?}");
                let path=String::from_utf8(path.stdout).unwrap();
                assert_eq!(Command::new("wsl.exe").arg("-d").arg(&distro).arg("--").arg(path.trim()).status().unwrap().code(),Some(expected));
            }
        }else if cfg!(all(target_os="linux",target_arch="x86_64")){
            assert_eq!(Command::new(&elf).status().unwrap().code(),Some(expected));
        }
    }

    // OS exit syscall is only the test harness in startup.S; the generated
    // pure Hue code has no host SDK dependency and is not a board boot claim.
}

const SLOTS: &str = include_str!("../examples/custom_slot_growth/main.hue");
const ALIGNED_SLOTS: &str = include_str!("../examples/custom_slot_provider/main.hue");
const EMPTY_AND_STACK: &str = r#"
#[allocator(choose)]
fn choose(bytes:u64,alignment:u64,occupied:u64)->u64 {
    if bytes==8 && alignment==8 && occupied==0 {return 0;}
    64
}
@fn main()->i32{
    let empty:@[u64]=@[];
    let inline:[u64;2]=[19,23];
    if empty.len()!=0 {return 1;}
    let allocation=try_alloc@(u64(42));
    if allocation==None {return 2;}
    let owner=allocation.inner();
    ~empty;
    if try_alloc@(u64(19))!=None {return 3;}
    ~owner;
    let next=try_alloc@(u64(42));
    if next==None {return 4;}
    let held=next.inner();
    if *held!=42 || inline[0]+inline[1]!=42 {return 5;}
    ~held;
    42
}
"#;

#[test]
fn external_static_slots_are_explicit_and_rechecked_after_target_changes() {
    let f=Fixture::new(SLOTS);
    let mut s=Session::default();s.set_source_os(SourceOs::Other);
    let mut t=profile(TargetKind::Freestanding);
    s.set_external_target(t.clone());
    let denied=f.check(&mut s);
    assert!(denied.diagnostics.iter().any(|d|d.code=="HUE-PKG002"),"{:#?}",denied.diagnostics);
    t.capabilities.insert("static_slots".into());s.set_external_target(t.clone());
    for source in [SLOTS,ALIGNED_SLOTS,EMPTY_AND_STACK] {
        f.write("main.hue",source);
        let check=f.check(&mut s);assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        let image=native::emit_c_external_freestanding(&check,native::Optimizations::default(),"board_main").unwrap();
        assert_eq!(image.foreign_units.len(),1);assert!(image.c_sources.is_empty()&&image.links.is_empty());
        let runtime=&image.foreign_units[0].text;
        assert!(runtime.contains("__atomic_always_lock_free")&&runtime.contains("hue_c_slot_release"));
        assert!(image.units.join("\n").contains("hue_c_slot_alloc("));
        for text in [runtime.as_str(),image.header.as_str(),&image.units.join("\n")] {
            for header in ["#include <stdlib.h>","#include <string.h>"] {
                assert!(!text.contains(header),"{header}");
            }
            for symbol in ["malloc(","calloc(","realloc(","free(","aligned_alloc("] {
                for (at,_) in text.match_indices(symbol) {
                    assert!(at>0 && (text.as_bytes()[at-1].is_ascii_alphanumeric() || text.as_bytes()[at-1]==b'_'),"{symbol}");
                }
            }
        }
    }
    t.capabilities.clear();s.set_external_target(t);
    assert!(!f.check(&mut s).diagnostics.is_empty());
}

#[test]
fn static_slots_preserve_strict_forbid_and_reject_missing_or_unsupported_policies() {
    let f=Fixture::new(SLOTS);
    f.write("board.toml",&PROFILE.replace("capabilities=[]","capabilities=[\"static_slots\"]"));
    f.cli(&["verify",".","--target","MockBoard"],true);
    f.write("hue.toml","name=\"external_free\"\n[build]\nheap=\"forbid\"\n[targets]\nMockBoard=\"board.toml\"\n");
    let bad=f.cli(&["verify",".","--target","MockBoard"],false);
    assert!(bad["diagnostics"].to_string().contains("HUE-PKG002"),"{bad}");
    f.write("hue.toml","name=\"external_free\"\n[targets]\nMockBoard=\"board.toml\"\n");
    f.write("main.hue","fn main()->i32{42}");
    let bad=f.cli(&["verify",".","--target","MockBoard"],false);
    assert!(bad["diagnostics"].to_string().contains("static_slots requires a root"),"{bad}");
    for source in [
        "#[allocator(select)] fn select(a:u64,b:u64,c:u64)->u64 {0} @fn main(){let p = @1;}",
        "#[allocator(select)] fn select(a:u64,b:u64,c:u64)->u64 {0} @fn main(){#[allocator(std::alloc::Heap)] let p=try_alloc@(1);}",
        "#[allocator(select)] fn select(a:u64,b:u64,c:u64)->u64 {0} @fn main(){let data:[u64;9]=[0,0,0,0,0,0,0,0,0];let p=try_alloc@(data);}",
        "#[allocator(select)] fn select(a:u64,b:u64,c:u64)->u64 {0} trusted ffi fn external()->i32 effects:[]; fn main()->i32{external()}",
    ] {
        f.write("main.hue",source);f.cli(&["verify",".","--target","MockBoard"],false);
    }
}

#[test]
fn native_slots_gate_rechecks_strict_and_opaque_or_unsupported_paths() {
    use hue::resolve::{PackageGraph,PackageKind,SourcePackage};
    const ROOT: &str = "#[allocator(select)] fn select(a:u64,b:u64,c:u64)->u64 {0}";
    let f=Fixture::new(SLOTS);
    let mut t=profile(TargetKind::Freestanding);t.capabilities.insert("static_slots".into());
    let mut s=Session::default();s.set_source_os(SourceOs::Other);s.set_external_target(t);
    let graph=PackageGraph{name:"strict_slots".into(),root:SourcePackage{
        entry:f.0.join("main.hue"),source_root:f.0.clone(),kind:PackageKind::Exe,dependencies:Default::default()},
        dependencies:Default::default(),target:Some(TargetKind::Freestanding),firmware:None,ape:false,
        forbid_heap:true, asset_limits: Default::default(),native_interfaces:Default::default(),package_dirs:[f.0.clone()].into()};
    let mut strict=s.check_package(&graph,Settings::default());
    assert!(strict.diagnostics.iter().any(|d|d.code=="HUE-PKG002"),"{:#?}",strict.diagnostics);
    strict.diagnostics.clear();
    assert!(native::emit_c_external_freestanding(&strict,native::Optimizations::default(),"board_main").is_err());
    for (label,body) in [
        ("explicit heap override","@fn main(){#[allocator(std::alloc::Heap)] let p=try_alloc@(1);}"),
        ("foreign contract","trusted ffi fn external()->i32 effects:[]; fn main()->i32{external()}"),
        ("conditional foreign allocation","trusted ffi fn external()->i32 effects:[]; @fn main(){let n=external();let p=try_alloc@(n);}"),
        ("unverified allocator path","@fn allocate(n:i32)->i32{let p=try_alloc@(n);100/n} @fn main()->i32{allocate@(0)}"),
        ("indirect allocation","@fn allocate()->Option<@u64>{try_alloc@(u64(1))} @fn main(){let cb=allocate;let p=cb@();}"),
        ("owned string","use std::string::String; @fn main(){let s=String::from@(\"abc\");}"),
        ("owning map","use std::collections::HashMap; @fn main(){let mut map: HashMap<i32> = HashMap::new(); map.try_insert@(\"key\",4);}"),
    ] {
        let source=format!("{ROOT} {body}");
        f.write("main.hue",&source);let mut c=f.check(&mut s);
        // Some unsupported container bodies are valid Hue, but not admitted
        // into the limited external runtime. Regardless of diagnostics,
        // emission must fail with no fallback.
        c.diagnostics.clear();
        assert!(native::emit_c_external_freestanding(&c,native::Optimizations::default(),"board_main").is_err(),"{label}: {source}");
    }
    // A real independently verified bounded source is still admitted.
    f.write("main.hue",SLOTS);
    let c=f.check(&mut s);assert!(c.diagnostics.is_empty(),"{:#?}",c.diagnostics);
    assert!(native::emit_c_external_freestanding(&c,native::Optimizations::default(),"board_main").is_ok());
}

#[test]
fn static_slots_reject_incompatible_direct_session_and_cli_profiles() {
    let f=Fixture::new(SLOTS);
    let mut s=Session::default();s.set_source_os(SourceOs::Other);
    for (environment,abi,extra) in [
        (TargetKind::Freestanding,CAbi::Sysv64,Some("heap")),
        (TargetKind::Freestanding,CAbi::Sysv64,Some("virtual_data_stack")),
        (TargetKind::Freestanding,CAbi::Win64,None),
        (TargetKind::Hosted,CAbi::Sysv64,None),
    ] {
        let mut t=ExternalTarget::new(abi);t.environment=environment;t.name=Some("MockBoard".into());
        t.capabilities.insert("static_slots".into());if let Some(extra)=extra {t.capabilities.insert(extra.into());}
        s.set_external_target(t);let mut c=f.check(&mut s);
        assert!(c.diagnostics.iter().any(|d|d.message.contains("static_slots")),"{:#?}",c.diagnostics);
        c.diagnostics.clear();
        assert!(native::emit_c_external_freestanding(&c,native::Optimizations::default(),"board_main").is_err());
    }
    for caps in ["[\"heap\",\"static_slots\"]","[\"virtual_data_stack\",\"static_slots\"]"] {
        let manifest=PROFILE.replace("capabilities=[]",&format!("capabilities={caps}"));
        f.write("board.toml",&manifest);f.cli(&["verify",".","--target","MockBoard"],false);
    }
}
