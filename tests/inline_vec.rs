#![cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
use hue::{Session,Settings,native};
use std::{env,fs,path::Path,time::SystemTime};

#[test]
fn inline_vec_initializes_only_live_prefix() {
    let path=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/inline_vec/main.hue");
    let checked=Session::default().check(&path,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    let dir=env::temp_dir().join(format!("hue-inline-vec-{}-{}",std::process::id(),SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    fs::create_dir(&dir).unwrap();
    let file=dir.join("main.hue");
    let source=fs::read_to_string(path).unwrap();
    fs::write(&file,format!("#[target(freestanding)]\n{}",source.trim_start_matches('\u{feff}'))).unwrap();
    let free=Session::default().check(&file,Settings::default());
    assert!(free.diagnostics.is_empty(),"{:#?}",free.diagnostics);
    for cap in [1,128] {
        fs::write(&file,format!("use std::collections::inline_vec::InlineVec; fn main()->i32{{let mut v:InlineVec<i32;{cap}>;v.len=0;let empty=v.pop();if empty!=None{{return 1;}}0}}")).unwrap();
        let checked=Session::default().check(&file,Settings::default());
        assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
        let clif=native::emit_cranelift(&checked,false,true).unwrap().code.ir.unwrap();
        let before_call=clif.split("call fn").next().unwrap();
        assert_eq!(before_call.lines().filter(|line|line.trim_start().starts_with("store ")).count(),1,"{clif}");
        assert!(!clif.contains("memset"),"{clif}");
        let c=native::emit(&checked).unwrap().units.join("\n");
        assert!(!c.contains("memset("),"{c}");
    }
    for bad in [
        "use std::collections::inline_vec::InlineVec; fn main()->i32{let mut x:InlineVec<i32;4>;x.len=0;x.data[0]}",
        "use std::collections::inline_vec::InlineVec; fn main(){let mut x:InlineVec<i32;4>;x.len=0;x.len=2;}",
        "use std::collections::inline_vec::InlineVec; fn main(){let mut x:InlineVec<i32;4>;x.len=0;x.data[1]=3;x.len=2;}",
        "use std::collections::inline_vec::InlineVec; fn main(){let mut x:InlineVec<i32;1>;x.len=0;x.push(3);x.push(4);}",
        "use std::collections::inline_vec::InlineVec; fn main()->i32{let mut x:InlineVec<i32;2>;x.len=0;x.at(0)}",
        "use std::collections::inline_vec::InlineVec; fn main()->i32{let x:InlineVec<i32;4>;x.data[0]}",
    ] {
        fs::write(&file,bad).unwrap();
        let checked=Session::default().check(&file,Settings::default());
        assert!(!checked.diagnostics.is_empty(),"{bad}");
    }
    let _=fs::remove_file(&file);let _=fs::remove_dir(&dir);
}
