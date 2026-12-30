#![cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
use hue::{Session,Settings,native};
use std::{env,fs,path::Path,time::SystemTime};

#[test]
fn ring_deque_is_verified_and_native() {
    let path=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/ring_deque/main.hue");
    let checked=Session::default().check(&path,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    let dir=env::temp_dir().join(format!("hue-ring-deque-{}-{}",std::process::id(),SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    fs::create_dir(&dir).unwrap();
    let file=dir.join("main.hue");
    fs::write(&file,format!("#[target(freestanding)]\n{}",fs::read_to_string(path).unwrap().trim_start_matches('\u{feff}'))).unwrap();
    let free=Session::default().check(&file,Settings::default());
    assert!(free.diagnostics.is_empty(),"{:#?}",free.diagnostics);
    // Cursors are private metadata. Caller cannot forge arbitrary head/length.
    fs::write(&file,"use std::collections::ring::RingCursor; fn main(){let forged=RingCursor{head:100,len:9,capacity:1};}").unwrap();
    let rejected=Session::default().check(&file,Settings::default());
    assert!(!rejected.diagnostics.is_empty());
    let _=fs::remove_file(&file);let _=fs::remove_dir(&dir);
}
