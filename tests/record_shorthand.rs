use hue::{Session, Settings, native, syntax};
use std::{fs,path::PathBuf,time::SystemTime};

#[test]
fn record_shorthand_expands_to_ordinary_typed_fields() {
    let entry=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/record_shorthand/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert!(check.summaries.iter().all(|s|!s.assumes_foreign_contracts&&!s.assumes_allocation_success));
    assert!(native::emit(&check).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&check,false,false).is_ok());
    let id=SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let path=std::env::temp_dir().join(format!("hue-shorthand-{id}.hue"));
    for source in [
        "struct One{value:i32} fn main()->i32{let item=One{value};item.value}",
        "struct One{value:i32} fn main()->i32{let value=true;let item=One{value};item.value}",
        "struct One{value:i32} fn main()->i32{let value=1;let item=One{value,value:2};item.value}",
        "struct One{value:i32} fn main()->i32{let value=1;let other=2;let item=One{value,other};item.value}",
        "struct Buffer{bytes:@[u8]} @fn main()->i32{let bytes:@[u8]=@[];let moved=Buffer{bytes};if bytes.len()==0{0}else{1}}",
    ] {
        fs::write(&path,source).unwrap();
        let rejected=Session::default().check(&path,Settings::default());
        assert!(!rejected.diagnostics.is_empty(),"accepted invalid shorthand: {source}");
    }
    let _=fs::remove_file(path);
}

#[test]
fn shorthand_does_not_consume_block_header_bodies() {
    let source=r#"
        struct One{value:i32}
        fn f(flag:bool,value:i32)->i32 {if flag {value} else {0}}
        fn p(flag:bool,value:i32) {while flag {value}}
        fn q(items:&[i32]) {for value in items {value}}
        fn predicate(value:i32)->bool {value>0}
        fn r(value:i32)->i32 {if predicate((One{value}).value) {value} else {0}}
        fn s(rows:&[bool],value:usize)->i32 {if rows[One{value}.value] {1} else {0}}
    "#;
    let (_,diagnostics)=syntax::parse(0,source);
    assert!(diagnostics.is_empty(),"{diagnostics:?}");
}
