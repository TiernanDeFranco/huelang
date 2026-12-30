#![cfg(all(target_arch = "x86_64", any(windows, target_os = "linux")))]
use hue::{Session, Settings, native};
use std::{env, fs, path::Path, process::Command};
fn check() -> hue::Check {
    Session::default().check(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/compact_string/main.hue"),
        Settings::default(),
    )
}
#[test]
fn compact_append_is_a_verified_owner_transaction() {
    let checked = Session::default().check(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/compact_string/append.hue"),
        Settings::default(),
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked, true, false).is_ok());
}
#[test]
fn compact_string_verifies_and_lowers() {
    let checked = check();
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked, true, false).is_ok());
}

#[test]
fn owner_transfer_rejects_aliasing_text_and_stranded_owner_fields() {
    let dir = env::temp_dir().join(format!("hue-compact-transfer-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.hue");
    for (source, expected) in [
        (
            "use std::string::String; fn take(value:@String, text:string)->@String {value} @fn main(){let made=String::from@(\"abc\"); if made==None{return;} let value=made.inner(); let alias=value.as_string(); let moved=take(value,alias);}",
            "HUE-M090",
        ),
        (
            "struct Pair{a:@i32,b:@i32} @fn main(){let a=try_alloc@(1); let b=try_alloc@(2); if a==None||b==None{return;} let pair=Pair{a:a.inner(),b:b.inner()}; let moved=pair.a;}",
            "HUE-M090",
        ),
    ] {
        fs::write(&path, source).unwrap();
        let rejected = Session::default().check(&path, Settings::default());
        assert!(
            rejected.diagnostics.iter().any(|d| d.code == expected),
            "{:#?}",
            rejected.diagnostics
        );
    }
    fs::write(&path,"use std::string::String; fn take(value:@String,text:string)->@String {if text.len()==0 {return value;} value} @fn main(){let a=String::from@(\"abc\"); if a==None{return;} let b=String::from@(\"xyz\"); if b==None{return;} let a=a.inner(); let b=b.inner(); let suffix=b.as_string(); let owner=take(a,suffix); ~owner; ~b;}").unwrap();
    let accepted = Session::default().check(&path, Settings::default());
    assert!(
        accepted.diagnostics.is_empty(),
        "{:#?}",
        accepted.diagnostics
    );
    let _ = fs::remove_file(&path);
    let _ = fs::remove_dir(&dir);
}
#[test]
fn compact_view_keeps_the_caller_owner_live() {
    let dir = env::temp_dir().join(format!("hue-compact-view-{}", std::process::id()));
    fs::create_dir_all(&dir).unwrap();
    let path = dir.join("main.hue");
    let prefix = "use std::string::compact::{CompactString,compact_empty,compact_string}; fn relay(value:&CompactString)->string {value.as_string()}";
    for (index,tail) in [
        "@fn main(){let made=compact_string@(\"abc\"); if made==None{return;} let value=made.inner(); let view=relay(&value); ~value; let n=view.len();}",
        "@fn main(){let made=compact_string@(\"123456789012345678901234\"); if made==None{return;} let mut value=made.inner(); let view=relay(&value); let replacement=compact_empty(); let old=value; value=replacement; ~old; let n=view.len();}",
        "fn bad()->string {let v=compact_empty(); v.as_string()} fn main(){}",
        "@fn main(){let made=compact_string@(\"abc\"); if made==None{return;} let value=made.inner(); let a=value.as_string(); let b=value.as_string(); let a_bytes=a.bytes(); let b_bytes=b.bytes(); #[assert(Disjoint(a_bytes,1,b_bytes,1))];}",
    ].into_iter().enumerate() {
        fs::write(&path, format!("{prefix}\n{tail}")).unwrap();
        let rejected = Session::default().check(&path, Settings::default());
        let codes:Vec<_>=rejected.diagnostics.iter().map(|d|d.code.as_str()).collect();
        assert!(codes.contains(&["HUE-M003","HUE-M003","HUE-M004","HUE-M009"][index]), "{tail}: {:#?}", rejected.diagnostics);
    }
    fs::write(&path,format!("{prefix}\n@fn main()->i32 {{let made=compact_string@(\"abc\"); if made==None{{return 1;}} let value=made.inner(); let text=relay(&value); let mut x=0; x+=1; if text.len()==3 && x==1{{0}}else{{2}}}}")).unwrap();
    let accepted = Session::default().check(&path, Settings::default());
    assert!(
        accepted.diagnostics.is_empty(),
        "{:#?}",
        accepted.diagnostics
    );
    let _ = fs::remove_file(&path);
    let _ = fs::remove_dir(&dir);
}
#[test]
#[ignore = "requires packaged clang"]
fn inline_bytes_never_allocate_and_heap_refusal_is_exact() {
    let checked = check();
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    native_allocation_oracle(
        checked,
        r#"
#include <assert.h>
#include <stdlib.h>
int __real_main(void);
void *__real_malloc(size_t);
void __real_free(void *);
static int active, requests, allocations, frees, refusal;
static void *payload;
void *__wrap_malloc(size_t bytes) {
    if(!active) return __real_malloc(bytes);
    assert(++requests == 1 && bytes == 24 && !payload);
    if(refusal) return NULL;
    payload=__real_malloc(bytes); assert(payload); ++allocations; return payload;
}
void __wrap_free(void *p) {
    if(active){assert(p && p==payload);payload=NULL;++frees;}
    __real_free(p);
}
int __wrap_main(void) {
    refusal=getenv("HUE_COMPACT_REFUSE")[0]=='1';
    active=1; int result=__real_main(); active=0;
    assert(requests==1 && allocations==!refusal && frees==!refusal && !payload);
    return result==(refusal?11:0)?0:90;
}
"#,
        &["0", "1"],
    );
}

fn native_allocation_oracle(checked: hue::Check, probe: &str, cases: &[&str]) {
    let cli = std::path::PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").unwrap());
    let clang = cli
        .parent()
        .unwrap()
        .join("libexec/llvm-mingw/bin/clang.exe");
    let dir = env::temp_dir().join(format!(
        "hue-compact-string-{}-{}",
        std::process::id(),
        std::time::SystemTime::UNIX_EPOCH
            .elapsed()
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&dir).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(dir.clone());
    let observer = dir.join("observer.c");
    fs::write(&observer, probe).unwrap();
    let c = native::emit_with_limit(&checked, 1).unwrap();
    fs::write(dir.join("program.h"), &c.header).unwrap();
    let source = dir.join("compact.c");
    fs::write(&source, format!("{}\n{}", c.header, c.units[0])).unwrap();
    let support: Vec<_> = c
        .foreign_units
        .iter()
        .enumerate()
        .map(|(i, unit)| {
            let path = dir.join(format!("support{i}.c"));
            fs::write(&path, &unit.text).unwrap();
            path
        })
        .collect();
    let object = dir.join("compact.o");
    let out = dir.join("compact.exe");
    for (profile, release) in [("-O0", false), ("-O2", true)] {
        fs::write(
            &object,
            native::emit_cranelift(&checked, release, false)
                .unwrap()
                .code
                .bytes,
        )
        .unwrap();
        for input in [&source, &object] {
            let linked = Command::new(&clang)
                .args([profile, "-fno-builtin-malloc", "-fno-builtin-free"])
                .arg(input)
                .arg(&observer)
                .args(&support)
                .arg("-Wl,--wrap=main,--wrap=malloc,--wrap=free")
                .arg("-o")
                .arg(&out)
                .output()
                .unwrap();
            assert!(
                linked.status.success(),
                "{}",
                String::from_utf8_lossy(&linked.stderr)
            );
            for refusal in cases {
                assert_eq!(
                    Command::new(&out)
                        .env("HUE_COMPACT_REFUSE", *refusal)
                        .status()
                        .unwrap()
                        .code(),
                    Some(0),
                    "{input:?}, {profile}, refusal={refusal}"
                );
            }
        }
    }
}

#[test]
#[ignore = "requires packaged clang"]
fn append_allocation_and_refusal_are_exact() {
    let checked = Session::default().check(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/compact_string/append.hue"),
        Settings::default(),
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    native_allocation_oracle(
        checked,
        r#"
#include <assert.h>
#include <stdlib.h>
int __real_main(void);
void *__real_malloc(size_t);
void __real_free(void *);
static int active, requests, allocations, frees, refusal;
static void *payload[2];
void *__wrap_malloc(size_t bytes) {
    if(!active) return __real_malloc(bytes);
    ++requests;
    assert(requests<=2 && bytes==(requests==1?24:48));
    if(requests==refusal) return NULL;
    void *p=__real_malloc(bytes); assert(p); payload[allocations++]=p;return p;
}
void __wrap_free(void *p) {
    if(active){assert(p);int i=payload[0]==p?0:1;assert(payload[i]==p);payload[i]=NULL;++frees;}
    __real_free(p);
}
int __wrap_main(void) {
    refusal=getenv("HUE_COMPACT_REFUSE")[0]-'0';
    active=1; int result=__real_main(); active=0;
    assert(requests==(refusal?refusal:2));
    assert(allocations==(refusal?refusal-1:2));
    assert(frees==allocations && !payload[0] && !payload[1]);
    return result==(refusal?10+refusal:0)?0:90;
}
"#,
        &["0", "1", "2"],
    );
}

#[test]
fn text_equality_verifies_and_lowers_without_allocating_or_trusting_comparison() {
    let checked = Session::default().check(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/text_equality/main.hue"),
        Settings::default(),
    );
    assert!(checked.diagnostics.is_empty(), "{:#?}", checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked, true, false).is_ok());
    let dir=env::temp_dir().join(format!("hue-text-eq-invalid-{}-{}",std::process::id(),std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    fs::create_dir(&dir).unwrap();
    let source=dir.join("main.hue");
    fs::write(&source,"use std::string::String; @fn main()->bool {let made=String::from@(\"abc\"); if made==None{return false;} let value=made.inner(); let view=value.as_string(); ~value; view==\"abc\"}").unwrap();
    let rejected=Session::default().check(&source,Settings::default());
    assert!(rejected.diagnostics.iter().any(|d| d.code=="HUE-M003"),"{:#?}",rejected.diagnostics);
    fs::write(&source,"fn main(){let same=\"abc\"==\"abd\"; #[assert(same)];}").unwrap();
    let rejected=Session::default().check(&source,Settings::default());
    assert!(!rejected.diagnostics.is_empty());
    // Different shared parameters may name the same owner. An artificial
    // nonalias fact or a returned view from a multi-owner interface is rejected.
    for bad in [
        "use std::string::compact::CompactString; fn bad(a:&CompactString,b:&CompactString){#[assert(Disjoint(a,1,b,1))];}",
        "use std::string::compact::CompactString; fn bad(a:&CompactString,b:&CompactString)->string{a.as_string()}",
        "use std::string::compact::CompactString; fn bad(a:&CompactString,b:&mut i32){*b=3;}",
    ] {
        fs::write(&source,bad).unwrap();
        let rejected=Session::default().check(&source,Settings::default());
        assert!(!rejected.diagnostics.is_empty(),"unexpectedly verified: {bad}");
    }
    let _=fs::remove_file(&source);let _=fs::remove_dir(&dir);
}

/// An independent Rust oracle checks every byte offset, all Unicode scalar
/// boundaries (including embedded NUL), end, and invalid mid-scalar offsets.
fn compact_iter_source() -> String {
    use std::fmt::Write as _;
    let cases = ["", "a\0z", "12345678901234567890123", "a\u{e9}\u{20ac}\u{1d11e}",
        "123456789012345678901234", "hello\u{1f642}\u{e9}\0world1234567890"];
    let mut source = String::from("use std::string::compact::{compact_empty,compact_string_from_bytes}; use std::string::utf8::DecodeKind;\n");
    for (i, text) in cases.iter().enumerate() {
        writeln!(source, "@fn case_{i}()->bool {{").unwrap();
        if text.is_empty() {
            source.push_str("let v=compact_empty();\n");
        } else {
            writeln!(source, "let raw:[u8;{}]={:?}; let made=compact_string_from_bytes@(&raw); if made==None {{return false;}} let v=made.inner();", text.len(), text.as_bytes()).unwrap();
        }
        writeln!(source, "if v.len()!={} || v.is_inline()!={} {{return false;}}", text.len(), text.len() <= 23).unwrap();
        for offset in 0..=text.len()+2 {
            writeln!(source, "let byte=v.next_byte({offset}); let scalar=v.next_scalar({offset});").unwrap();
            if let Some(&value) = text.as_bytes().get(offset) {
                writeln!(source, "if byte.byte==None || (byte.byte??0)!={value} || byte.next!={} {{return false;}}", offset+1).unwrap();
            } else {
                writeln!(source, "if byte.byte!=None || byte.next!={} {{return false;}}", text.len()).unwrap();
            }
            if offset == text.len() {
                writeln!(source, "if scalar.kind!=DecodeKind::End || scalar.next!={offset} {{return false;}}").unwrap();
            } else if let Some(c) = text.get(offset..).and_then(|tail|tail.chars().next()) {
                writeln!(source, "if scalar.kind!=DecodeKind::Scalar || scalar.scalar!={} || scalar.next!={} {{return false;}}", c as u32, offset+c.len_utf8()).unwrap();
            } else {
                writeln!(source, "if scalar.kind!=DecodeKind::Invalid || scalar.next!={} {{return false;}}", offset.min(text.len())).unwrap();
            }
        }
        source.push_str("true }\n");
    }
    source.push_str("@fn main()->i32 {\n");
    for i in 0..cases.len() {
        writeln!(source, "if !case_{i}@() {{return {};}}", i+1).unwrap();
    }
    source.push_str("0 }\n");
    source
}

fn compact_iter_check() -> hue::Check {
    let dir=env::temp_dir().join(format!("hue-compact-iter-{}-{}",std::process::id(), std::time::SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos()));
    fs::create_dir_all(&dir).unwrap();
    let path=dir.join("main.hue");
    fs::write(&path, compact_iter_source()).unwrap();
    let checked=Session::one_shot().check(&path, Settings::default());
    let _=fs::remove_file(&path);
    let _=fs::remove_dir(&dir);
    checked
}

#[test]
fn compact_iteration_checks_all_offsets_and_lowers() {
    let checked=compact_iter_check();
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
}

#[test]
#[ignore="requires packaged clang"]
fn compact_iteration_matches_rust_and_allocates_only_long_storage() {
    let checked=compact_iter_check();
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    native_allocation_oracle(checked,r#"
#include <assert.h>
#include <stdlib.h>
int __real_main(void);
void *__real_malloc(size_t);
void __real_free(void *);
static int active, requests, frees;
void *__wrap_malloc(size_t n) {
    if(active) { assert(n>23); ++requests; }
    return __real_malloc(n);
}
void __wrap_free(void *p) {
    if(active && p) ++frees;
    __real_free(p);
}
int __wrap_main(void) {
    active=1; int result=__real_main(); active=0;
    assert(requests==2 && frees==2);
    return result;
}
"#,&["0"]);
}
