//! Native Apple Silicon C allocator semantics with test-local failure injection.
#![cfg(all(target_os="macos",target_arch="aarch64"))]
use hue::{Session,Settings,native,VerificationStatus};
use std::{env,fs,path::{Path,PathBuf},process::Command,time::SystemTime};

struct Scratch(PathBuf);
impl Scratch{
    fn new()->Self{
        let stamp=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path=env::temp_dir().join(format!("hue-mac-alloc-{}-{stamp}",std::process::id()));fs::create_dir(&path).unwrap();Self(path)
    }
}
impl Drop for Scratch{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
fn run(cmd:&mut Command){let out=cmd.output().unwrap();assert!(out.status.success(),"{}\n{}",String::from_utf8_lossy(&out.stdout),String::from_utf8_lossy(&out.stderr));print!("{}",String::from_utf8_lossy(&out.stdout));}
fn clang()->Command{let mut cmd=Command::new("/usr/bin/xcrun");cmd.args(["-sdk","macosx","clang","-std=c17"]);cmd}
fn no_heap(exe:&Path){
    let result=Command::new("/usr/bin/nm").arg("-u").arg(exe).output().unwrap();assert!(result.status.success(),"{result:?}");
    let refs=String::from_utf8_lossy(&result.stdout);
    assert!(!refs.lines().any(|line|matches!(line.split_whitespace().last(),Some("_malloc"|"_calloc"|"_realloc"|"_free"))),"{}: {refs}",exe.display());
}
#[test]
#[ignore="requires Apple Silicon and installed Apple C SDK"]
fn macos_real_heap_failure_relocation_and_slot_alignment(){
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let fixture=root.join("tests/fixtures/macos");
    for (name,entry,probe,macros) in [
        ("heap",fixture.join("allocator-heap.hue"),fixture.join("allocator-heap-observe.c"),vec!["-Dmain=hue_test_program_main","-Dmalloc=hue_test_malloc","-Drealloc=hue_test_realloc","-Dfree=hue_test_free"]),
        ("slot",root.join("examples/custom_slot_provider/main.hue"),fixture.join("allocator-slot-observe.c"),vec!["-Dmain=hue_test_program_main","-Dhue_c_slot_alloc=hue_test_slot_alloc","-Dhue_c_slot_release=hue_test_slot_release"]),
    ]{
        let scratch=Scratch::new();let check=Session::one_shot().check(&entry,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        for (summary,function) in check.summaries.iter().zip(&check.project.functions){if !check.project.is_std_module(function.module){assert_eq!(summary.status,VerificationStatus::Verified);assert!(!summary.assumes_foreign_contracts&&!summary.assumes_allocation_success);}}
        let c=native::emit_with_limit(&check,1).unwrap();
        let program=scratch.0.join("emitted.c");fs::write(&program,format!("{}\n{}",c.header,c.units.join("\n"))).unwrap();
        fs::write(scratch.0.join("program.h"),&c.header).unwrap();
        let helpers:Vec<_>=c.foreign_units.iter().enumerate().map(|(i,unit)|{let path=scratch.0.join(format!("helper{i}.c"));fs::write(&path,&unit.text).unwrap();path}).collect();
        for opt in ["-O0","-O2"]{
            let program_object=scratch.0.join("program.o");let probe_object=scratch.0.join("probe.o");let exe=scratch.0.join("oracle");
            // Only the generated program is renamed. Wrapper and genuine
            // native helper translation units see the original libc names.
            run(clang().current_dir(&scratch.0).arg(opt).args(&macros).arg("-c").arg(&program).arg("-o").arg(&program_object));
            run(clang().current_dir(&scratch.0).arg(opt).args(["-Wall","-Wextra","-Werror","-c"]).arg(&probe).arg("-o").arg(&probe_object));
            run(clang().current_dir(&scratch.0).arg(opt).arg(&program_object).arg(&probe_object).args(&helpers).arg("-o").arg(&exe));
            if name=="heap"{for failure in ["0","1","2","3"]{run(Command::new(&exe).arg(failure));}}else{run(&mut Command::new(&exe));no_heap(&exe);}
        }
    }
}

#[test]
#[ignore="requires Apple Silicon and installed Apple C SDK"]
fn macos_scoped_custom_and_manual_allocators_run_source_free(){
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));let build=Scratch::new();let runtime=Scratch::new();let cache=build.0.join("cache");
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let mut artifacts=Vec::new();
    for (name,without_heap) in [("scoped_allocation",false),("owned_buffer_growth",false),("custom_slot_provider",true),("custom_slot_growth",true),("manual_storage",true),("bounded_arena",true)]{
        let source=build.0.join(name);fs::create_dir(&source).unwrap();
        if name=="bounded_arena"{
            let original=root.join("tests/pass/std_freestanding_scratch.hue");
            let checked=Session::one_shot().check(&original,Settings::default());assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
            let text=fs::read_to_string(original).unwrap();fs::write(source.join("main.hue"),text.strip_prefix("#[target(freestanding)]").unwrap()).unwrap();
        }else{
            for file in fs::read_dir(root.join("examples").join(name)).unwrap(){let path=file.unwrap().path();if path.extension().is_some_and(|e|e=="hue"){fs::copy(&path,source.join(path.file_name().unwrap())).unwrap();}}
        }
        for profile in ["dev","release"]{
            let exe=runtime.0.join(format!("{name}-{profile}"));
            let mut cmd=Command::new(&cli);cmd.env("HUE_STD_PATH",root.join("std")).arg("build").arg(source.join("main.hue"))
                .args(["--backend","c","--deny-trusted-c","--jobs","2","--json","--out"]).arg(&exe).arg("--shared-cache").arg(&cache);
            if profile=="release"{cmd.arg("--release");}
            let output=cmd.output().unwrap();assert!(output.status.success(),"{name}/{profile}: {output:?}");
            if without_heap{no_heap(&exe);}
            artifacts.push((name,profile,exe));
        }
    }
    drop(build);
    for (name,profile,exe) in artifacts{run(Command::new(&exe).env_remove("HUE_STD_PATH"));println!("PASS Apple source-free C {name}/{profile}");}
}

#[test]
fn macos_allocator_constraints_remain_explicit(){
    let dir=Scratch::new();let entry=dir.0.join("main.hue");
    for (code,source) in [
        ("HUE-P001","#[align(32)] struct Wide{value:u64} @fn main(){let value=try_alloc@(Wide{value:42});}"),
        ("HUE-M013","#[target(freestanding)] #[allocator(std::alloc::Heap)] fn main(){}"),
        ("HUE-M003","@fn main()->i32{let a=try_alloc@([1,2]);if a==None{return 0;}let owner=a.inner();let old=&(*owner)[0];~owner;*old}"),
    ]{
        fs::write(&entry,source).unwrap();let check=Session::one_shot().check(&entry,Settings::default());assert!(check.diagnostics.iter().any(|d|d.code==code),"{source}: {:#?}",check.diagnostics);assert!(native::emit(&check).is_err());
    }
}

#[test]
#[ignore="requires Apple SDK Clang with x86_64 ELF cross-object support"]
fn macos_freestanding_custom_allocator_objects_import_no_host_heap(){
    // Cross-compile the actual stock firmware C output, do not pretend the
    // resulting ELF objects were linked or executed as Apple-native code.
    let root=Path::new(env!("CARGO_MANIFEST_DIR"));
    for name in ["custom_slot_provider","custom_slot_growth"]{
        let scratch=Scratch::new();let entry=scratch.0.join("main.hue");
        let body=fs::read_to_string(root.join("examples").join(name).join("main.hue")).unwrap();
        fs::write(&entry,format!("#[target(freestanding)]\n{body}")).unwrap();
        let mut session=Session::one_shot();session.set_firmware_target(Some(hue::target::FirmwareTarget::X86_64Qemu));
        let check=session.check(&entry,Settings::default());assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
        let c=native::emit_firmware_c(&check,native::Optimizations::default()).unwrap();
        fs::write(scratch.0.join("program.h"),&c.header).unwrap();
        // Same bounded memory primitive declarations the firmware driver
        // provides without importing a hosted C string header.
        fs::write(scratch.0.join("string.h"),"#include <stddef.h>\nvoid *memcpy(void *,const void *,size_t);\nvoid *memmove(void *,const void *,size_t);\nvoid *memset(void *,int,size_t);\nint memcmp(const void *,const void *,size_t);\n").unwrap();
        let sources:Vec<_>=c.units.iter().map(|u|format!("#include \"program.h\"\n{u}"))
            .chain(c.foreign_units.iter().map(|u|u.text.clone())).collect();
        for profile in ["-O1","-O2"]{
            let mut all_refs=Vec::new();
            for (n,text) in sources.iter().enumerate(){
                let source=scratch.0.join(format!("unit{n}.c"));let object=scratch.0.join(format!("unit{n}.o"));fs::write(&source,text).unwrap();
                run(clang().current_dir(&scratch.0).args(["--target=x86_64-unknown-none-elf","-ffreestanding","-fno-builtin","-fno-stack-protector","-fno-pic","-fno-asynchronous-unwind-tables","-mno-red-zone","-I","."]).arg(profile).arg("-c").arg(&source).arg("-o").arg(&object));
                let result=Command::new("/usr/bin/xcrun").args(["llvm-nm","-u"]).arg(&object).output().unwrap();assert!(result.status.success(),"{result:?}");
                let refs=String::from_utf8_lossy(&result.stdout);
                for name in refs.lines().filter_map(|line|line.split_whitespace().last()){
                    assert!(!matches!(name,"malloc"|"calloc"|"realloc"|"free"|"mmap"|"munmap"|"mprotect"|"sysconf"),"host dependency: {name}");
                    all_refs.push(name.to_owned());
                }
            }
            all_refs.sort();all_refs.dedup();println!("PASS freestanding x86_64 ELF cross-objects {name}/{profile} undefined symbols: {all_refs:?}");
        }
    }
}
