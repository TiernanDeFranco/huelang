#![cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
use hue::{Session,Settings,native};
use std::{env,fs,path::Path,time::SystemTime};
#[test]
fn hash_set_preserves_map_storage_and_rejects_mapped_value_api() {
    let path=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/hash_set/main.hue");
    let checked=Session::default().check(&path,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    let dir=env::temp_dir().join(format!("hue-hashset-{}-{}",std::process::id(),SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    fs::create_dir(&dir).unwrap(); let file=dir.join("main.hue");
    for bad in [
        "use std::collections::HashSet; fn main(){let set=HashSet::new(); let x=set.get(\"a\");}",
        "use std::collections::HashSet; @fn main(){let mut set=HashSet::new();let x=set.try_insert@(\"a\",false);}",
        "use std::collections::{HashSet,HashMap}; fn main(){let set:HashMap<bool>=HashSet::new();}",
        "use std::collections::HashMap; fn main(){let set:HashMap<()>=HashMap::new();}",
    ] {
        fs::write(&file,bad).unwrap(); let result=Session::default().check(&file,Settings::default());
        assert!(!result.diagnostics.is_empty(),"unexpected success: {bad}");
    }
    let _=fs::remove_file(&file);let _=fs::remove_dir(&dir);
}
