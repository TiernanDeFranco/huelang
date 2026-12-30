#![cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
use hue::{Session,Settings,native};
use std::{env,fs,path::Path,time::SystemTime};

#[test]
fn fixed_capacity_vec_is_verified_and_native() {
    let path=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/fixed_vec/main.hue");
    let checked=Session::default().check(&path,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    let dir=env::temp_dir().join(format!("hue-fixed-vec-{}-{}",std::process::id(),SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    fs::create_dir(&dir).unwrap();
    let file=dir.join("main.hue");
    let source=fs::read_to_string(path).unwrap();
    fs::write(&file,format!("#[target(freestanding)]\n{}",source.trim_start_matches('\u{feff}'))).unwrap();
    let free=Session::default().check(&file,Settings::default());
    assert!(free.diagnostics.is_empty(),"{:#?}",free.diagnostics);
    for bad in [
        "use std::collections::fixed_vec::empty; fn main(){let mut v=empty::<i32;1>(0);v.push(1);v.push(2);}",
        "use std::collections::fixed_vec::empty; fn main()->i32{let v=empty::<i32;1>(0);v.at(0)}",
        "use std::collections::fixed_vec::FixedVec; fn main(){let forged:FixedVec<i32;2>=FixedVec{data:[0,0],len:3};}",
        "use std::collections::fixed_vec::from_array; fn main(){let a=from_array([1,2],3);}",
    ] {
        fs::write(&file,bad).unwrap();
        let checked=Session::default().check(&file,Settings::default());
        assert!(!checked.diagnostics.is_empty(),"{bad}");
    }
    let _=fs::remove_file(&file);let _=fs::remove_dir(&dir);
}
