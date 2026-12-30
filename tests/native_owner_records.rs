use hue::{Check, Session, Settings, native};
use std::path::Path;

fn check(source: &str) -> Check {
    let entry =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/pass/native_cranelift_scalar.hue");
    Session::one_shot().check_edited_entry(
        &entry,
        Settings::default(),
        &Default::default(),
        source.to_owned(),
    )
}

#[test]
fn nested_owners_transfer_by_value_on_both_backends() {
    let result = check(include_str!("../examples/owning_records/main.hue"));
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    native::emit(&result).unwrap();
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    native::emit_cranelift(&result, false, false).unwrap();
}

#[test]
fn nested_optional_headers_exist_without_reachable_constructors() {
    let result = check(
        r#"
use std::collections::HashMap;
use std::string::String;
struct Pending { text: Option<@String>, table: Option<HashMap<i32>>, boxed: Option<@i32> }
fn present(item: Pending) -> bool {
    item.text != None || item.table != None || item.boxed != None
}
fn main() -> i32 {
    let item = Pending { text: None, table: None, boxed: None };
    if present(item) { 1 } else { 0 }
}
"#,
    );
    assert!(result.diagnostics.is_empty(), "{:#?}", result.diagnostics);
    let c = native::emit(&result).unwrap();
    assert!(c.header.contains("hue_owned_string"));
    assert!(c.header.contains("hue_hash_map"));
    #[cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
    native::emit_cranelift(&result, false, false).unwrap();
}

#[test]
fn nested_owners_retain_move_and_lifetime_guards() {
    for (source, code) in [
        (
            r#"
struct Job { token: @i32 }
fn replace(first: Job, second: Job) {
    let mut occupied = first;
    occupied = second;
}
fn main() {}
"#,
            "HUE-M008",
        ),
        (
            r#"
struct Job { token: @i32 }
fn extract(job: Job) -> @i32 { let first=job.token; let second=job.token; ~second; first }
fn main() {}
"#,
            "HUE-M003",
        ),
        (
            r#"
use std::string::String;
struct Job { text: @String }
fn leak(job: Job) -> string { job.text.as_string() }
fn main() {}
"#,
            "HUE-M004",
        ),
    ] {
        let result = check(source);
        assert!(
            result
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == code),
            "expected {code}\n{source}\n{:#?}",
            result.diagnostics,
        );
    }
}

#[test]
fn moving_one_owned_field_out_of_a_record_preserves_ownership() {
    let result=check(r#"
struct Job { token: @i32 }
fn extract(job:Job)->@i32 { job.token }
@fn main()->i32{
    let item=try_alloc@(61);if item==None{return 1;}
    let token=extract(Job{token:item.inner()});
    if *token!=61{return 2;}
    ~token;
    0
}
"#);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    assert!(native::emit(&result).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&result,false,false).is_ok());
}

#[test]
fn shared_read_of_nested_owning_record_is_verified() {
    let result=check(r#"
use std::string::String;
struct Inner{detail:@String}
struct State{title:@String,inner:Inner}
fn total(value:&State)->usize{
    let a=(*value).title.as_string();let b=(*value).inner.detail.as_string();
    if a.len()!=5||b.len()!=2{return 0;}a.len()+b.len()
}
fn string_len(value:&@String)->usize{(*value).len()}
@fn clone_text(value:&State)->Option<@String>{let s=(*value).title.as_string();String::from@(s)}
@fn main()->i32{
    let a=String::from@("hello");if a==None{return 1;}
    let b=String::from@("OK");if b==None{return 2;}
    let state=State{title:a.inner(),inner:Inner{detail:b.inner()}};
    if total(&state)!=7||string_len(&state.title)!=5{return 3;}
    let copied=clone_text@(&state);if copied==None{return 4;}
    ~state;
    let text=copied.inner();if text.as_string()!="hello"{return 5;}
    0
}
"#);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    native::emit(&result).unwrap();
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    native::emit_cranelift(&result,false,false).unwrap();
}

#[test]
fn shared_owning_record_cannot_be_consumed_or_outlive_root() {
    for (src,code) in [
        (r#"use std::string::String; struct State{title:@String} fn bad(s:&State)->@String{(*s).title} fn main(){}"#,"HUE-M090"),
        (r#"use std::string::String; struct State{title:@String} fn bad(s:&State){~(*s).title;} fn main(){}"#,"HUE-T013"),
        (r#"use std::string::String; struct State{title:@String} fn bad(s:&State)->string{(*s).title.as_string()} @fn main()->i32{let o=String::from@("hello");if o==None{return 1;}let s=State{title:o.inner()};let view=bad(&s);~s;if view=="hello"{return 2;}0}"#,"HUE-M003"),
    ] {
        let result=check(src);
        assert!(result.diagnostics.iter().any(|d| d.code==code),"{:#?}",result.diagnostics);
    }
}
#[test]
fn shared_owner_can_feed_a_tracked_native_sink() {
    let result=check(include_str!("../examples/owner_native_sink/main.hue"));
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    native::emit(&result).unwrap();
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    native::emit_cranelift(&result,false,false).unwrap();
}

#[test]
fn native_sink_has_no_untracked_owner_write_release_or_escape_authority() {
    let src=include_str!("../examples/owner_native_sink/main.hue");
    for (source,code) in [
        (src.replace("effects:[BorrowHandle(ctx,hash_close),Read(state)]","effects:[Read(state)]"),"HUE-P001"),
        (src.replace("let text=(*state).text.as_string();","hash_close(ctx);let text=(*state).text.as_string();").replace("Read(state)]","Read(state),Dealloc]"),"HUE-F015"),
        (src.replace("state:&State)->bool","state:&State,out:&mut [u8])->bool").replace("Read(state)]","Read(state),Write(out)]").replace("let ok=hash_state@(h,&s);","let mut o:[u8;1]=[0];let ok=hash_state@(h,&s,&mut o);"),"HUE-M090"),
        (src.replace("state:&State)->bool","state:&State)->string").replace("hash_update@(ctx,text.bytes())","text").replace("!ok||!done","ok!=\"hello\"||!done"),"HUE-M090"),
        (src.replace("effects:[BorrowHandle(ctx,hash_close),Read(state)]","effects:[BorrowHandle(ctx,hash_close)]"),"HUE-M097"),
    ] {
        let result=check(&source);
        assert!(result.diagnostics.iter().any(|d|d.code==code),"{:#?}",result.diagnostics);
    }
}
#[test]
fn static_trait_native_sink_requires_its_exact_published_protocol(){
    let src=include_str!("../examples/owner_native_sink/trait.hue");
    let result=check(src);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    native::emit(&result).unwrap();
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    native::emit_cranelift(&result,false,false).unwrap();
    let src=src.replace("\r\n","\n");
    let effects="effects:[BorrowHandle(ctx,hash_close),Read(state)]\n{";
    assert!(src.contains(effects));
    for bad in [
        src.replace("effects:[BorrowHandle(ctx,hash_close),Read(state)];",";"),
        src.replace(effects,"effects:[BorrowHandle(ctx,hash_close)]\n{"),
    ] {
        let result=check(&bad);
        assert!(result.diagnostics.iter().any(|d|d.code=="HUE-F013"),"{:#?}",result.diagnostics);
    }
    for valid in [
        src.replace(effects,"{"),
        src.replace(&format!("@fn encode(self,ctx:^mut (),state:&Output)->bool\n    {effects}"),
            "@fn encode(self,handle:^mut (),record:&Output)->bool\n    effects:[BorrowHandle(handle,hash_close),Read(record)]\n{")
            .replace("(*state).text","(*record).text").replace("hash_update@(ctx","hash_update@(handle"),
    ] {
        let result=check(&valid);
        assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    }
}
#[test]
fn private_shared_native_record_export_can_allocate_only_local_verified_storage(){
    let source=r#"
use std::string::String;
struct State{note:@String}
trusted ffi export @fn read(p:^State,mode:u64)->u64 req:[Readable(p,1),Initialized(p,1)] {
    let s=p.as_ref();let text=(*s).note.as_string();
    let copy=String::from@(text);if copy==None{return 0;}
    let bytes=copy.inner();u64(bytes.len())
}
fn main()->i32{0}
"#;
    for (candidate,ok) in [
        (source.to_owned(),true),
        (source.replace("trusted ffi export","ffi export"),false),
        (source.replace("req:[Readable(p,1),Initialized(p,1)]",""),false),
        (source.replace("p:^State","p:^mut State"),false),
        (source.replace("mode:u64","mode:^i32"),false),
        (source.replace("let s=p.as_ref();","let s=p.as_ref();global=1;").replace("struct State","static mut global:u64=0;struct State"),false),
        (source.replace("let copy=String::from@(text);","let moved=(*s).note;~moved;let copy=String::from@(text);"),false),
    ] {
        let result=check(&candidate);
        assert_eq!(result.diagnostics.is_empty(),ok,"{:#?}",result.diagnostics);
        if ok {
            native::emit(&result).unwrap();
            #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
            native::emit_cranelift(&result,false,false).unwrap();
        }
    }
}
#[test]
fn explicit_replacement_of_owned_boxed_fields_drops_only_the_old_field(){
    let source=include_str!("../examples/owner_replace/main.hue");
    let result=check(source);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    native::emit(&result).unwrap();
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    native::emit_cranelift(&result,false,false).unwrap();
    for bad in [
        source.replace("replace_owned((*owner).detail,replacement);","(*owner).detail=replacement;"),
        source.replace("replace_owned((*owner).detail,replacement);","let old=(*owner).detail.note.as_string();replace_owned((*owner).detail,replacement);if old==\"old\"{return owner;}"),
        source.replace("replace_owned((*owner).detail,replacement);","replace_owned((*owner).detail,replacement);replace_owned((*owner).detail,replacement);"),
    ] {
        let result=check(&bad);
        assert!(!result.diagnostics.is_empty(),"accepted invalid replacement: {bad}");
    }
}
#[test]
fn take_owned_consumes_box_but_preserves_owned_fields() {
    let source=include_str!("../examples/owner_take/main.hue");
    let result=check(source);
    assert!(result.diagnostics.is_empty(),"{:#?}",result.diagnostics);
    native::emit(&result).unwrap();
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    native::emit_cranelift(&result,false,false).unwrap();
    for bad in [
        source.replace("take_owned(value,owner);","take_owned(value,owner);take_owned(value,owner);"),
        source.replace("take_owned(value,owner);","let stale=&(*owner).first.serial;take_owned(value,owner);if *stale!=7{return 5;}"),
        source.replace("let mut value:Outer;","let mut value:Inner;"),
        source.replace("take_owned(value,owner);","take_owned(value,owner);let a=String::from@(\"a\");if a==None{return 0;}let b=String::from@(\"b\");if b==None{return 0;}let other=try_alloc@(Outer{first:Inner{note:a.inner(),serial:1},second:b.inner()});if other==None{return 0;}let other=other.inner();take_owned(value,other);"),
    ] {
        let result=check(&bad);assert!(!result.diagnostics.is_empty(),"accepted invalid unbox: {bad}");
    }
}
