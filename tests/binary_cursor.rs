#![cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
use hue::{Session,Settings,native};
use std::{env,fs,path::Path,time::SystemTime};

#[test]
fn binary_cursor_is_verified_without_native_assumptions_or_allocation() {
    // The verifier and two native emitters occupy more than the small
    // Windows Rust test-harness stack on this multi-operation fixture.
    std::thread::Builder::new().stack_size(16*1024*1024).spawn(check_cursor).unwrap().join().unwrap();
}

fn check_cursor() {
    let path=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/binary_cursor/main.hue");
    let checked=Session::default().check(&path,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(checked.summaries.iter().all(|s|!s.assumes_foreign_contracts&&!s.effects.may_allocate));
    let c=native::emit(&checked).unwrap().units.join("\n");
    assert!(!c.contains("malloc("));
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    let dir=env::temp_dir().join(format!("hue-binary-cursor-{}-{}",std::process::id(),SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    fs::create_dir(&dir).unwrap();
    let file=dir.join("main.hue");
    let source=fs::read_to_string(path).unwrap();
    fs::write(&file,format!("#[target(freestanding)]\n{}",source.trim_start_matches('\u{feff}'))).unwrap();
    let free=Session::default().check(&file,Settings::default());
    assert!(free.diagnostics.is_empty(),"{:#?}",free.diagnostics);
    fs::write(&file,"use std::io::cursor::ByteCursor; fn main(){let forged=ByteCursor{offset:99};}").unwrap();
    assert!(!Session::default().check(&file,Settings::default()).diagnostics.is_empty());
    let _=fs::remove_file(&file);let _=fs::remove_dir(&dir);
}

#[test]
fn mutable_binary_cursor_uses_verified_full_extent_separation() {
    std::thread::Builder::new().stack_size(16*1024*1024).spawn(||{
        let path=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/mutable_binary_cursor/main.hue");
        let checked=Session::default().check(&path,Settings::default());
        assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
        assert!(checked.summaries.iter().all(|s|!s.assumes_foreign_contracts&&!s.effects.may_allocate));
        let c=native::emit(&checked).unwrap().units.join("\n");
        assert!(!c.contains("malloc("));
        assert!(native::emit_cranelift(&checked,true,false).is_ok());
        let dir=env::temp_dir().join(format!("hue-mutable-cursor-{}-{}",std::process::id(),SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
        fs::create_dir(&dir).unwrap();
        let file=dir.join("main.hue");
        let source=fs::read_to_string(path).unwrap();
        fs::write(&file,format!("#[target(freestanding)]\n{}",source.trim_start_matches('\u{feff}'))).unwrap();
        assert!(Session::default().check(&file,Settings::default()).diagnostics.is_empty());
        let _=fs::remove_file(&file);let _=fs::remove_dir(&dir);
    }).unwrap().join().unwrap();
}
