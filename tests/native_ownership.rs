use hue::{Session, Settings, VerificationStatus, native};
use std::{env, fs, path::PathBuf, process::Command, sync::atomic::{AtomicUsize, Ordering}, time::SystemTime};

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let clock = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let path = env::temp_dir().join(format!("hue-native-owner-{}-{clock}-{sequence}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn option_owner_transfer_and_cleanup_need_no_allocation_premise() {
    let entry = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/recoverable_heap");
    let check = Session::default().check(&entry, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    assert!(check.summaries.iter().all(|summary| {
        summary.status == VerificationStatus::Verified
            && !summary.assumes_allocation_success
            && !summary.assumes_foreign_contracts
    }));
    let c = native::emit(&check).unwrap();
    let code = c.units.join("\n");
    assert!(code.contains("malloc(sizeof(int32_t))"));
    assert!(code.contains("free("));
    let clif = native::emit_cranelift(&check, false, true).unwrap();
    assert!(!clif.code.bytes.is_empty());
    assert!(clif.code.ir.unwrap().contains("brif"));
}

#[test]
fn rejected_owner_operations_explain_the_missing_evidence() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let mut session = Session::default();
    for (code, source) in [
        (
            "HUE-M006",
            "@fn main() -> i32 { let p = try_alloc@(42); let q = p.inner(); *q }",
        ),
        ("HUE-M018", "fn main() { let p = try_alloc@(42); }"),
        (
            "HUE-M013",
            "#[target(freestanding)] @fn main() { let p = try_alloc@(42); }",
        ),
        (
            "HUE-M003",
            "@fn main() -> i32 { let p = try_alloc@(3); if p == None { return 0; } let h = p.inner(); let r = &*h; ~h; *r }",
        ),
        (
            "HUE-M003",
            "fn release(h: @i32) {} @fn main() -> i32 { let p = try_alloc@(3); if p == None { return 0; } let h = p.inner(); let r = &*h; release(h); *r }",
        ),
    ] {
        fs::write(&entry, source).unwrap();
        let check = session.check(&entry, Settings::default());
        assert!(
            check
                .diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == code),
            "wanted {code} for {source}\n{:#?}",
            check.diagnostics,
        );
    }
}

#[test]
fn owner_transfer_accepts_one_independent_copy_reference() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let source = r#"
use std::string::String;
struct Context { value:u64 }
struct Data { note:@String }
@fn take(ctx:&mut Context,data:Data)->Data {
    if ctx.value<10 { ctx.value+=1; } data
}
@fn forward(ctx:&mut Context,data:Data)->Data {take@(ctx,data)}
@fn main()->i32 {
    let text=String::from@("hello"); if text==None{return 1;}
    let mut ctx=Context{value:2};
    let got=forward@(&mut ctx,Data{note:text.inner()});
    if ctx.value!=3||got.note.as_string()!="hello"{return 2;} 0
}
"#;
    fs::write(&entry,source).unwrap();
    let checked=Session::default().check(&entry,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    for bad in [
        "@fn take(view:&mut u64, owner:@u64)->u64{*view=*owner;*owner} @fn main(){let p=try_alloc@(u64(5));if p==None{return;}let mut p=p.inner();take@(&mut *p,p);}",
        "fn take(a:&mut i32,b:&mut i32,owner:@i32){} fn main(){}",
        "fn take(a:&mut [i32],owner:@i32){} fn main(){}",
    ] {
        fs::write(&entry,bad).unwrap();
        let check=Session::default().check(&entry,Settings::default());
        assert!(check.diagnostics.iter().any(|d|d.code=="HUE-M090"),"{bad}: {:#?}",check.diagnostics);
    }
}

#[test]
fn owner_effect_footprints_are_relative_but_views_cannot_escape() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let source = r#"
use std::string::String;
struct Data { note:@String }
fn inspect(data:Data)->Data {
    if data.note.as_string()=="hello" {return data;} data
}
fn forward(data:Data)->Data {inspect(data)}
trusted ffi export @fn exported()->u8{
    let r=String::from@("hello"); if r==None{return 1;}
    let got=forward(Data{note:r.inner()});
    if got.note.as_string()!="hello"{return 2;}0
}
@fn main()->i32 {if exported@()==0{0}else{1}}
"#;
    fs::write(&entry,source).unwrap();
    let checked=Session::default().check(&entry,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    for bad in [
        "use std::string::String; fn escape(value:@String)->string {value.as_string()} fn main(){}",
        "use std::string::String; struct Data{note:@String} fn escape(data:Data)->string{data.note.as_string()} fn main(){}",
    ] {
        fs::write(&entry,bad).unwrap();
        let check=Session::default().check(&entry,Settings::default());
        assert!(check.diagnostics.iter().any(|d|d.code=="HUE-M004"),"{bad}: {:#?}",check.diagnostics);
    }
}

#[test]
fn shared_owning_option_payload_requires_presence_and_remains_owned() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let source = r#"
use std::string::String;
fn length(value:&Option<@String>)->usize {
    if *value==None{return 0;}
    let inner=&(*value).inner();
    (*inner).len()
}
@fn main()->i32 {
    let made=String::from@("hello");if made==None{return 10;}
    let v:Option<@String>=Option::Some(made.inner());
    let empty:Option<@String>=None;
    if length(&v)!=5||length(&empty)!=0{return 1;}
    let owned=v.inner();if owned.as_string()!="hello"{return 2;}0
}
"#;
    fs::write(&entry,source).unwrap();
    let checked=Session::default().check(&entry,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    for bad in [
        source.replace("if *value==None{return 0;}",""),
        source.replace("(*inner).len()","let moved=*inner; moved.len()"),
        source.replace("let inner=&(*value).inner();","let inner=&mut (*value).inner();"),
        r#"use std::string::String; @fn main()->i32 {
            let made=String::from@("hello");if made==None{return 1;}
            let mut v:Option<@String>=Option::Some(made.inner());
            let p=&v; if *p==None{return 2;}let r=&(*p).inner();
            let moved=v.inner(); ~moved; v=None; if (*r).len()==5{0}else{3}
        }"#.into(),
        r#"use std::string::String; @fn main()->i32 {
            let made=String::from@("hello");if made==None{return 1;}
            let v:Option<@String>=Option::Some(made.inner());
            let p=&v;if *p==None{return 2;}let r=&(*p).inner();
            ~v; if (*r).len()==5{0}else{3}
        }"#.into(),
    ] {
        fs::write(&entry,&bad).unwrap();
        let check=Session::default().check(&entry,Settings::default());
        assert!(check.diagnostics.iter().any(|d|matches!(d.code.as_str(),"HUE-M003"|"HUE-M006"|"HUE-M090"|"HUE-T005")), "unsafe option projection accepted or unrelated rejection: {bad} {:#?}", check.diagnostics);
    }
}

#[test]
#[ignore = "requires the packaged Windows CLI or host C compiler"]
fn native_owner_examples_execute_on_both_backends() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to packaged hue.exe"),
    };
    let fixture = Fixture::new();
    let source = fixture.0.join("main.hue");
    fs::write(
        &source,
        include_str!("../examples/recoverable_heap/main.hue"),
    )
    .unwrap();
    let executable = fixture.0.join("owner.exe");
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let mut build = Command::new(&cli);
            build.current_dir(&fixture.0).arg("build").arg(&source);
            build.args(["--backend", backend, "--out"]).arg(&executable);
            if release {
                build.arg("--release");
            }
            let output = build.output().unwrap();
            assert!(
                output.status.success(),
                "{backend}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(Command::new(&executable).status().unwrap().code(), Some(0));
        }
    }
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn native_allocator_refusal_and_unique_cleanup_are_observable() {
    let source = r#"
@fn create(value: i32) -> Option<@i32> { try_alloc@(value) }
fn consume(owner: @i32) -> i32 { *owner }
@fn main() -> i32 {
    let declined = {
        #[allocator(std::alloc::Refuse)]
        create@(99)
    };
    if declined != None { return 107; }

    let failed = create@(16);
    if failed != None { return 101; }

    let present = create@(23);
    if present == None { return 102; }
    let owner = present.inner();
    let moved = owner;
    {
        #[allocator(std::alloc::Refuse)]
        if consume(moved) != 23 { return 103; }
    }

    let early = try_alloc@(7);
    if early == None { return 104; }
    ~early;
    let scoped = try_alloc@(5);
    if scoped == None { return 105; }
    return 0;
}
"#;
    observe_allocator(source, 4, 3, true);
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn cancelled_and_restored_slots_release_each_allocation_once() {
    // Cancellation must release before the second allocation. Restoration
    // must move the same allocation, never duplicate or lose it.
    observe_allocator(
        include_str!("../examples/memory_relationships/owner_slot.hue"),
        2,
        2,
        false,
    );
}

fn observe_allocator(source: &str, requests: usize, releases: usize, fail_first: bool) {
    observe_native(
        source,
        requests,
        releases,
        fail_first,
        r#"
#include <assert.h>
#include <stddef.h>
int __real_main(void);
void *__real_malloc(size_t);
void __real_free(void *);
static int active, requests, releases;
static void *live;
void *__wrap_malloc(size_t bytes) {
    if (!active) return __real_malloc(bytes);
    assert(bytes == 4 && !live);
    if (++requests == 1 && FAIL_FIRST) return NULL;
    live = __real_malloc(bytes);
    assert(live);
    return live;
}
void __wrap_free(void *value) {
    if (active) {
        assert(value && value == live);
        ++releases;
        live = NULL;
    }
    __real_free(value);
}
int __wrap_main(void) {
    active = 1;
    int status = __real_main();
    active = 0;
    if (status != 0) return status;
    return requests == EXPECT_REQUESTS && releases == EXPECT_RELEASES && live == NULL ? 0 : 106;
}
"#,
    );
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn text_growth_and_partial_table_failures_release_each_allocation_once() {
    let source = r#"
use std::string::String;
#[static_map(i32, ("a", 1), ("b", 2))]
struct Codes { marker: bool }

@fn main() -> i32 {
    let made = String::from@("ab");
    if made == None { return 1; }
    let mut owner = made.inner();
    let view = owner.as_string();
    if owner.try_append@(view) { return 2; }
    if owner.capacity() != 2 || owner.len() != 2 || view.bytes()[1] != 98 { return 3; }
    if !owner.try_append@(view) { return 4; }
    if owner.as_string().bytes()[3] != 98 { return 5; }
    ~owner;
    let codes = Codes { marker: false };
    if codes.to_hash_map@() != None { return 6; }
    if codes.to_hash_map@() != None { return 7; }
    let ok = codes.to_hash_map@();
    if ok == None { return 8; }
    let mut table = ok.inner();
    if !table.try_insert@("c", 3) { return 9; }
    if (table.remove("b") ?? 0) != 2 { return 10; }
    if (table.get("a") ?? 0) != 1 { return 11; }
    0
}
"#;
    // Decline growth, the first bucket array (after key copy), and the
    // second key of a conversion that already owns one complete entry.
    observe_tracked(
        source,
        12,
        9,
        "requests == 2 || requests == 5 || requests == 8",
    );
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn slot_backed_maps_do_not_fall_back_to_the_host_allocator() {
    observe_tracked(
        include_str!("../examples/hash_map/custom_allocator.hue"),
        0,
        0,
        "1",
    );
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn owned_entries_and_nested_records_release_exactly_once() {
    let source = r#"
use std::collections::HashMap;
use std::string::String;
struct Leaf { number: @i32, name: @String }
struct Root { leaf: Leaf, entries: HashMap<@String> }
fn transfer(root: Root) -> Root { root }

@fn main() -> i32 {
    let mut entries: HashMap<@String> = HashMap::new();
    let a = String::from@("first");
    if a == None { return 1; }
    // Third request fails after a key copy. Both the key and incoming owner die.
    if entries.try_insert@("k", a.inner()) { return 2; }
    if entries.len() != 0 { return 3; }
    let b = String::from@("second");
    if b == None { return 4; }
    if !entries.try_insert@("k", b.inner()) { return 5; }
    let c = String::from@("third");
    if c == None { return 6; }
    if !entries.try_insert@("k", c.inner()) { return 7; }
    let d = String::from@("fourth");
    if d == None { return 8; }
    if !entries.try_insert@("j", d.inner()) { return 9; }
    let name = entries.remove("k");
    if name == None { return 10; }
    let number = try_alloc@(123);
    if number == None { return 11; }
    let leaf = Leaf { number: number.inner(), name: name.inner() };
    let root = Root { leaf: leaf, entries: entries };
    let moved = transfer(root);
    ~moved;
    0
}
"#;
    observe_tracked(source, 10, 9, "requests == 3");
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn rehash_moves_owned_values_and_rolls_back_failed_growth() {
    let mut source = String::from(
        r#"
use std::collections::HashMap;
use std::string::String;
@fn main() -> i32 {
    let mut map: HashMap<@String> = HashMap::new();
"#,
    );
    for i in 0..8 {
        if i == 6 {
            // Six entries fill the first table to its growth threshold.
            source.push_str(
                r#"
    let failed = String::from@("discard");
    if failed == None { return 70; }
    if map.try_insert@("seventh", failed.inner()) { return 71; }
    if map.len() != 6 || map.contains_key("seventh") { return 72; }
"#,
            );
        }
        source.push_str(&format!(
            r#"
    let name{i} = String::from@("text{i}");
    if name{i} == None {{ return 1; }}
    if !map.try_insert@("key{i}", name{i}.inner()) {{ return 2; }}
"#
        ));
    }
    for i in 0..8 {
        source.push_str(&format!(
            r#"
    let view{i} = map.get("key{i}") ?? "";
    if view{i}.len() != 5 || view{i}.bytes()[4] != {} {{ return 3; }}
"#,
            48 + i
        ));
    }
    source.push_str("0 }");
    // Fail only the first replacement bucket array. The next growth succeeds.
    observe_tracked(&source, 21, 20, "requests == 16");
}

fn observe_tracked(source: &str, requests: usize, releases: usize, failure: &str) {
    observe_tracked_with_c(source, requests, releases, failure, "");
}
fn observe_tracked_with_c(source: &str, requests: usize, releases: usize, failure: &str, extra: &str) {
    let wrapper = r#"
#include <assert.h>
#include <stddef.h>
int __real_main(void);
void *__real_malloc(size_t);
void *__real_calloc(size_t, size_t);
void __real_free(void *);
static int active, requests, releases, count;
static void *live[32];
static int refuse(void) {
    ++requests;
    return FAIL_REQUEST;
}
static void *remember(void *p) {
    assert(p && count < 32);
    live[count++] = p;
    return p;
}
void *__wrap_malloc(size_t n) {
    if (!active) return __real_malloc(n);
    return refuse() ? NULL : remember(__real_malloc(n));
}
void *__wrap_calloc(size_t n, size_t size) {
    if (!active) return __real_calloc(n, size);
    return refuse() ? NULL : remember(__real_calloc(n, size));
}
void __wrap_free(void *p) {
    if (active && p) {
        int i = 0;
        while (i < count && live[i] != p) ++i;
        assert(i < count);
        live[i] = live[--count];
        ++releases;
    }
    __real_free(p);
}
int __wrap_main(void) {
    active = 1;
    int status = __real_main();
    active = 0;
    if (status) return status;
    return requests == EXPECT_REQUESTS && releases == EXPECT_RELEASES && !count ? 0 : 106;
}"#
    .replace("FAIL_REQUEST", failure);
    observe_native(source, requests, releases, false, &(wrapper + extra));
}

fn observe_native(
    source: &str,
    requests: usize,
    releases: usize,
    fail_first: bool,
    wrapper_source: &str,
) {
    let clang = if let Some(path) = env::var_os("HUE_TEST_PORTABLE_CLI") {
        PathBuf::from(path)
            .parent()
            .unwrap()
            .join("libexec/llvm-mingw/bin/clang.exe")
    } else {
        PathBuf::from("clang")
    };
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    fs::write(&entry, source).unwrap();
    let check = Session::default().check(&entry, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);

    // Interpose only this test executable's linked allocator calls. Observe
    // real backend cleanup while keeping the production ABI and API intact.
    let wrapper = fixture.0.join("observe.c");
    fs::write(&wrapper, wrapper_source).unwrap();

    let c = native::emit(&check).unwrap();
    let unit = fixture.0.join("emitted.c");
    fs::write(&unit, format!("{}\n{}", c.header, c.units.join("\n"))).unwrap();
    let executable = fixture.0.join("owner.exe");
    for (profile, release) in [("-O0", false), ("-O2", true)] {
        let cranelift = native::emit_cranelift(&check, release, false).unwrap();
        let object = fixture.0.join("emitted.o");
        fs::write(&object, cranelift.code.bytes).unwrap();
        for (input, program) in [(&unit, &c), (&object, &cranelift.foreign)] {
            fs::write(fixture.0.join("program.h"), &program.header).unwrap();
            let helpers: Vec<_> = program
                .foreign_units
                .iter()
                .enumerate()
                .map(|(id, unit)| {
                    let path = fixture.0.join(format!("helper{id}.c"));
                    fs::write(&path, &unit.text).unwrap();
                    path
                })
                .collect();
            let wrap = if wrapper_source.contains("__wrap_calloc") {
                "-Wl,--wrap=main,--wrap=malloc,--wrap=calloc,--wrap=free"
            } else {
                "-Wl,--wrap=main,--wrap=malloc,--wrap=free"
            };
            let output = Command::new(&clang)
                .arg(profile)
                .args([
                    "-fno-builtin-malloc",
                    "-fno-builtin-calloc",
                    "-fno-builtin-free",
                ])
                .arg(format!("-DEXPECT_REQUESTS={requests}"))
                .arg(format!("-DEXPECT_RELEASES={releases}"))
                .arg(format!("-DFAIL_FIRST={}", u8::from(fail_first)))
                .arg(input)
                .args(&helpers)
                .arg(&wrapper)
                .arg(wrap)
                .arg("-o")
                .arg(&executable)
                .output()
                .unwrap();
            assert!(
                output.status.success(),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                Command::new(&executable).status().unwrap().code(),
                Some(0),
                "{input:?} {profile}",
            );
        }
    }
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn nested_unique_boxed_record_cleans_up_initializer_on_allocation_refusal() {
    let source=r#"
use std::string::String;
struct Details { note:@String, count:i32 }
struct State { details:Details, other:@String, hits:i32 }
@fn main()->i32 {
    let first=String::from@("hello");
    if first==None {return 0;}
    let first=first.inner();
    let second=String::from@("world!");
    if second==None {return 0;}
    let second=second.inner();
    if first.len()!=5 || second.len()!=6 {return 2;}
    let state=try_alloc@(State {details:Details{note:first,count:1},other:second,hits:5});
    if state==None {return 0;}
    let state=state.inner();
    if (*state).details.count!=1 || (*state).hits!=5 || (*state).details.note.len()!=5 || (*state).other.len()!=6 {return 2;}
    ~state;
    0
}
"#;
    observe_tracked(source,3,3,"0");
    observe_tracked(source,1,0,"requests == 1");
    observe_tracked(source,2,1,"requests == 2");
    // Both initialized strings must be destroyed if allocating the enclosing
    // ordinary record fails. No record or string may be freed twice.
    observe_tracked(source,3,2,"requests == 3");
}
const PROJECTED_STRING: &str=r#"
use std::string::String;
struct Details { note:@String, count:i32 }
struct State { details:Details }
@fn main()->i32 {
    let first=String::from@("hello");
    if first==None {return 0;}
    let state=try_alloc@(State {details:Details{note:first.inner(),count:1}});
    if state==None {return 0;}
    let mut state=state.inner();
    let before=(*state).details.note.len();
    if (*state).details.note.try_append@(" much longer string") {
        if (*state).details.note.len()!=24 {return 3;}
    } else {
        if (*state).details.note.len()!=before {return 4;}
    };
    ~state;
    0
}
"#;

#[test]
fn projected_string_view_cannot_outlive_unique_owner() {
    let fixture=Fixture::new();
    let entry=fixture.0.join("main.hue");
    fs::write(&entry,PROJECTED_STRING).unwrap();
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    fs::write(&entry,PROJECTED_STRING.replace("    ~state;\n    0","    let view=(*state).details.note.as_string();\n    ~state;\n    if view.len()>0 {0}else{1}")).unwrap();
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.iter().any(|d|d.code=="HUE-M003"),"stale string view must be rejected: {:#?}",check.diagnostics);
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn projected_owned_string_grows_or_preserves_value_on_refusal() {
    observe_tracked(PROJECTED_STRING,3,3,"0");
    observe_tracked(PROJECTED_STRING,3,2,"requests == 3");
}
const OPAQUE_EXPORT: &str = r#"
use std::string::String;
struct Details { note:@String, count:i32 }
struct State { detail:Details, hits:i32 }
trusted ffi export @fn new_state(seed:i32)->Option<@State> {
    let note=String::from@("hello");
    if note==None {return None;}
    try_alloc@(State {detail:Details{note:note.inner(),count:1},hits:seed})
}
trusted ffi export @fn append_state(mut_owner:@State, amount:i32)->@State {
    let mut state=mut_owner;
    let hits=(*state).hits;
    if amount==1 && hits<100 {(*state).hits=hits+1;}
    if (*state).detail.note.try_append@("!") {};
    state
}
trusted ffi export fn destroy_state(state:@State) { ~state; }
trusted ffi export fn read_destroy(state:@State)->i32 {
    let count=(*state).detail.note.len();
    let value=(*state).hits;
    ~state;
    if count==6 {value}else{-1}
}
trusted ffi @fn native_handoff()->i32 effects:[Alloc,Dealloc];
@fn main()->i32 {native_handoff@()}

"#;
const OPAQUE_C_HARNESS: &str = r#"
#include <stdint.h>
#include <stddef.h>
extern void *new_state(int32_t seed);
extern void *append_state(void *owner, int32_t amount);
extern void destroy_state(void *owner);
extern int32_t read_destroy(void *owner);
int32_t native_handoff(void){
  void *a = new_state(10), *b = new_state(20);
  if(!a || !b){if(a)destroy_state(a);if(b)destroy_state(b);return 1;}
  a=append_state(a,1);
  b=append_state(b,0);
  int av=read_destroy(a), bv=read_destroy(b);
  return av==11 && bv==20 ? 0 : 2;
}

"#;

#[test]
fn opaque_owner_native_boundary_is_explicit_and_not_a_public_c_layout() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    for (source, code) in [
        (OPAQUE_EXPORT.to_owned(), None),
        (OPAQUE_EXPORT.replace("trusted ffi export", "ffi export"), Some("HUE-R009")),
        (OPAQUE_EXPORT.replace("~state; }", "~state; global = 7; }").replace("struct Details", "static mut global:i32=0;
struct Details"), Some("HUE-F020")),
        (OPAQUE_EXPORT.replace("    ~state;
    if count", "    ~state;
    let bad=(*state).hits;
    if count"), Some("HUE-M003")),
    ] {
        fs::write(&entry, source).unwrap();
        let check = Session::default().check(&entry, Settings::default());
        if let Some(code) = code {
            assert!(check.diagnostics.iter().any(|d| d.code == code), "{code}: {:#?}", check.diagnostics);
        } else {
            assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
            assert!(native::emit(&check).is_ok());
            assert!(native::emit_cranelift(&check, false, false).is_ok());
        }
    }
}

#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn opaque_native_owner_transfer_cleans_independent_graphs_even_on_refusal() {
    // C may store and move each opaque owner exactly once, but does not read
    // or write its native layout. A refused creation or growth must not leak.
    observe_tracked_with_c(OPAQUE_EXPORT, 6, 6, "0", OPAQUE_C_HARNESS);
    let recover = OPAQUE_C_HARNESS.replace("return 1;", "return 0;")
        .replace("return av==11 && bv==20 ? 0 : 2;", "return (av==11 || av==-1) && (bv==20 || bv==-1) ? 0 : 2;");
    for (fail, requests, releases) in [(1,3,2),(2,4,3),(3,3,2),(4,4,3),(5,6,5),(6,6,5)] {
        observe_tracked_with_c(OPAQUE_EXPORT, requests, releases, &format!("requests == {fail}"), &recover);
    }
}

#[test]
fn private_native_owning_record_read_is_nonconsuming_and_explicit() {
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let source = r#"
use std::string::String;
struct Detail { note:@String }
struct State { detail:Detail, count:i32 }
trusted ffi export fn count(p:^State)->i32 req:[Readable(p,1),Initialized(p,1)] {
    let s=p.as_ref(); (*s).count
}
trusted ffi export fn length(p:^State)->u64 req:[Readable(p,1),Initialized(p,1)] {
    let s=p.as_ref(); (*s).detail.note.len()
}
fn main()->i32 {0}
"#;
    for (candidate, ok) in [
        (source.to_owned(), true),
        (source.replace("trusted ffi export", "ffi export"), false),
        (source.replace("req:[Readable(p,1),Initialized(p,1)]", ""), false),
        (source.replace("p:^State", "p:^mut State"), false),
        (source.replace("(*s).count", "let moved=(*s).detail.note; ~moved; 0"), false),
        (source.replace("p:^State)->i32", "p:^State,other:^i32)->i32"), false),
        (source.replace("fn main()->i32 {0}", "fn main()->i32 {0}").replace("(*s).count", "global=1; (*s).count").replace("struct Detail", "static mut global:i32=0;
struct Detail"), false),
    ] {
        fs::write(&entry, candidate).unwrap();
        let check = Session::default().check(&entry, Settings::default());
        assert_eq!(check.diagnostics.is_empty(), ok, "{:#?}", check.diagnostics);
        if ok {
            assert!(native::emit(&check).is_ok());
            assert!(native::emit_cranelift(&check, false, false).is_ok());
        }
    }
}

const PRIVATE_LOAN: &str = r#"
use std::string::String;
struct Details { note:@String }
struct State { detail:Details,hits:i32 }
trusted ffi export @fn hue_native_make_owner()->Option<@State> {
    let note=String::from@("hello");
    if note==None{return None;}
    try_alloc@(State{detail:Details{note:note.inner()},hits:10})
}
trusted ffi export fn hue_native_read_owner(p:^State)->i32 req:[Readable(p,1),Initialized(p,1)] {
    let s=p.as_ref(); (*s).hits
}
trusted ffi export fn hue_native_destroy_owner(owner:@State){~owner;}
trusted ffi fn hue_native_loan_open(token:u64)->^mut State effects:[Loan(hue_native_loan_close)];
trusted ffi fn hue_native_loan_close(state:^mut State) effects:[EndLoan(state)];
ffi export fn hue_native_update_owner(token:u64)->i32 {
    let loan=hue_native_loan_open(token);
    if loan.is_null(){return -1;}
    let state=loan.as_mut();
    let n=(*state).hits;
    if n<100 {(*state).hits=n+1;}
    let length=(*state).detail.note.len();
    let value=(*state).hits;
    hue_native_loan_close(loan);
    if length==5 {value}else{-2}
}
trusted ffi @fn hue_native_test()->i32 effects:[Alloc,Dealloc];
@fn main()->i32 {hue_native_test@()}

"#;
const PRIVATE_LOAN_C: &str = r#"
#include <stdint.h>
#include <stddef.h>
#include <assert.h>
extern void *hue_native_make_owner(void);
extern int32_t hue_native_read_owner(const void*);
extern void hue_native_destroy_owner(void*);
extern int32_t hue_native_update_owner(uint64_t);
static void *owner;
static unsigned opened,closed,active;
void *hue_native_loan_open(uint64_t token){
    if(token!=1||active||!owner)return NULL;
    active=1;++opened;return owner;
}
void hue_native_loan_close(void*p){assert(active&&p==owner);active=0;++closed;}
int32_t hue_native_test(void){
    owner=hue_native_make_owner();if(!owner)return 1;
    assert(hue_native_read_owner(owner)==10&&hue_native_update_owner(0)==-1);
    assert(hue_native_update_owner(1)==11&&hue_native_read_owner(owner)==11);
    assert(hue_native_update_owner(1)==12&&hue_native_read_owner(owner)==12);
    assert(!active&&opened==2&&closed==2);
    hue_native_destroy_owner(owner);owner=NULL;return 0;
}

"#;

#[test]
fn private_native_loan_tracks_nested_owner_liveness_and_disjoint_scalar_writes() {
    let fixture=Fixture::new();
    let entry=fixture.0.join("main.hue");
    let optional_loan = PRIVATE_LOAN.replace("struct State { detail:Details,hits:i32 }","struct State { detail:Details,hits:i32, optional:Option<@String> }")
        .replace("hits:10})","hits:10,optional:Option::Some(String::new())})")
        .replace("let length=(*state).detail.note.len();","let optional=&(*state).optional; let length:usize=if *optional==None {0}else{let note=&(*optional).inner(); (*note).len()};");
    let cases=[
        (PRIVATE_LOAN.to_owned(),None),
        (optional_loan.clone(),None),
        (optional_loan.replace("if length==5 {value}else{-2}","if *optional==None {value}else{-2}"),Some("HUE-M003")),
        (PRIVATE_LOAN.replace("struct State { detail:Details,hits:i32 }","struct State { detail:Details,hits:i32, optional:Option<@String> }").replace("hits:10})","hits:10,optional:None})"),None),
        (PRIVATE_LOAN.replace("struct State { detail:Details,hits:i32 }","struct State { detail:Details,hits:i32, optional:Option<@String> }").replace("hits:10})","hits:10,optional:Option::Some(String::new())})"),None),

        (PRIVATE_LOAN.replace("let value=(*state).hits;","let view=(*state).detail.note.as_string(); let value=(*state).hits;").replace("if length==5 {value}else{-2}","if view.len()==5 {value}else{-2}"),Some("HUE-M003")),
        (PRIVATE_LOAN.replace("let length=(*state).detail.note.len();","let owner=(*state).detail.note; ~owner; let length=5;"),Some("HUE-M090")),
        (PRIVATE_LOAN.replace("ffi export fn hue_native_update_owner","@fn hue_native_update_owner").replace("let length=(*state).detail.note.len();",r#"if (*state).detail.note.try_append@("!") {}; let length=(*state).detail.note.len();"#),None),
        (PRIVATE_LOAN.replace("ffi export fn hue_native_update_owner","@fn hue_native_update_owner").replace("let length=(*state).detail.note.len();",r#"let old=(*state).detail.note.as_string(); if (*state).detail.note.try_append@("!") {let n=old.len();}; let length=(*state).detail.note.len();"#),Some("HUE-M003")),
        (PRIVATE_LOAN.replace("ffi export fn hue_native_update_owner","@fn hue_native_update_owner").replace("let value=(*state).hits;",r#"if (*state).detail.note.try_append@("!") {}; let fresh=(*state).detail.note.as_string(); let value=(*state).hits;"#).replace("if length==5 {value}else{-2}","if fresh.len()==5 {value}else{-2}"),Some("HUE-M003")),
        (PRIVATE_LOAN.replace("effects:[EndLoan(state)];","effects:[EndLoan(state)];
trusted ffi fn invalid_use(state:^mut State) effects:[];"),Some("HUE-F013")),
        (PRIVATE_LOAN.replace("ffi export fn hue_native_update_owner(token:u64)->i32","fn hue_native_update_owner(token:u64)->string").replace("if loan.is_null(){return -1;}",r#"if loan.is_null(){return "";}"#).replace("let value=(*state).hits;","let value=(*state).detail.note.as_string();").replace("if length==5 {value}else{-2}","value"),Some("HUE-F024"))
    ];
    for (source, expected) in cases {
        fs::write(&entry,source).unwrap();
        let check=Session::default().check(&entry,Settings::default());
        if let Some(code)=expected {
            assert!(check.diagnostics.iter().any(|d|d.code==code),"{code}: {:#?}",check.diagnostics);
        } else {
            assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
            assert!(native::emit(&check).is_ok());
            assert!(native::emit_cranelift(&check,false,false).is_ok());
        }
    }
}
#[test]
#[ignore = "requires packaged Windows CLI or host C compiler"]
fn private_native_loan_executes_in_all_native_profiles() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI"),
    };
    let fixture=Fixture::new();
    let entry=fixture.0.join("main.hue");
    fs::write(&entry,format!(r#"use C "harness.c";
{PRIVATE_LOAN}"#)).unwrap();
    fs::write(fixture.0.join("harness.c"),PRIVATE_LOAN_C).unwrap();
    let exe=fixture.0.join("loan.exe");
    for backend in ["c","cranelift"] {
        for release in [false,true] {
            let mut build=Command::new(&cli);
            build.current_dir(&fixture.0).arg("build").arg(&entry)
                .args(["--backend",backend,"--out"]).arg(&exe);
            if release {build.arg("--release");}
            let output=build.output().unwrap();
            assert!(output.status.success(),"{backend}: {}",String::from_utf8_lossy(&output.stderr));
            assert_eq!(Command::new(&exe).status().unwrap().code(),Some(0));
        }
    }
}

const PRIVATE_LOAN_GROW: &str = r#"
use std::string::String;
struct Details { note:@String, sibling:@String }
struct State { detail:Details,hits:i32 }
trusted ffi export @fn hue_native_make_owner()->Option<@State> {
    let note=String::from@("hello");
    if note==None{return None;}
    let sibling=String::from@("safe");
    if sibling==None{return None;}
    try_alloc@(State{detail:Details{note:note.inner(),sibling:sibling.inner()},hits:10})
}
trusted ffi export fn hue_native_read_owner(p:^State)->i32 req:[Readable(p,1),Initialized(p,1)] {
    let s=p.as_ref(); (*s).hits
}
trusted ffi export fn hue_native_destroy_owner(owner:@State){~owner;}
trusted ffi fn hue_native_loan_open(token:u64)->^mut State effects:[Loan(hue_native_loan_close)];
trusted ffi fn hue_native_loan_close(state:^mut State) effects:[EndLoan(state)];
@fn hue_native_update_owner(token:u64)->i32 {
    let loan=hue_native_loan_open(token);
    if loan.is_null(){return -1;}
    let state=loan.as_mut();
    let old=(*state).detail.note.as_string();
    let sibling=(*state).detail.sibling.as_string();
    if !(*state).detail.note.try_append@(old) {
        hue_native_loan_close(loan); return -3;
    }
    let fresh=(*state).detail.note.as_string();
    let n=(*state).hits;
    let valid=sibling=="safe" &&
        ((n==10 && fresh=="hellohello") || (n==11 && fresh=="hellohellohellohello"));
    if n<100 {(*state).hits=n+1;}
    let value=(*state).hits;
    hue_native_loan_close(loan);
    if valid {value}else{-2}
}
trusted ffi @fn native_prepare()->u8 effects:[Alloc,Dealloc];
trusted ffi fn native_read()->i32 effects:[];
trusted ffi @fn native_finish()->u8 effects:[Dealloc];
@fn main()->i32 {
    if native_prepare@()==0{return 1;}
    let invalid=hue_native_update_owner@(0);
    let a=hue_native_update_owner@(1);
    let observed_a=native_read();
    let b=hue_native_update_owner@(1);
    let observed_b=native_read();
    let closed=native_finish@();
    if invalid == -1 && a==11 && observed_a==11 && b==12 && observed_b==12 && closed==1 {0}else{2}
}
"#;

#[test]
#[ignore = "requires packaged Windows CLI or host C compiler"]
fn private_native_loan_grows_string_and_preserves_sibling_in_all_native_profiles() {
    let cli=match env::var_os("HUE_TEST_PORTABLE_CLI"){
        Some(path)=>fs::canonicalize(path).unwrap(),
        None if !cfg!(windows)=>PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None=>panic!("set HUE_TEST_PORTABLE_CLI"),
    };
    let fixture=Fixture::new();
    let entry=fixture.0.join("main.hue");
    fs::write(&entry,format!(r#"use C "harness.c";
{PRIVATE_LOAN_GROW}"#)).unwrap();
    let harness=PRIVATE_LOAN_C.split("int32_t hue_native_test(void)").next().unwrap();
    let harness=format!("{}{}",harness,r#"
#include <stdbool.h>
uint8_t native_prepare(void){owner=hue_native_make_owner();return owner!=NULL;}
int32_t native_read(void){assert(owner&&!active);return hue_native_read_owner(owner);}
uint8_t native_finish(void){assert(!active&&opened==2&&closed==2);hue_native_destroy_owner(owner);owner=NULL;return true;}
"#);
    fs::write(fixture.0.join("harness.c"),harness).unwrap();
    let exe=fixture.0.join("growth.exe");
    for backend in ["c","cranelift"] {
        for release in [false,true]{
            let mut build=Command::new(&cli);
            build.current_dir(&fixture.0).arg("build").arg(&entry)
                .args(["--backend",backend,"--out"]).arg(&exe);
            if release{build.arg("--release");}
            let output=build.output().unwrap();
            assert!(output.status.success(),"{backend}: {}\n{}",String::from_utf8_lossy(&output.stdout),String::from_utf8_lossy(&output.stderr));
            assert_eq!(Command::new(&exe).status().unwrap().code(),Some(0));
        }
    }
}

#[test]
fn private_native_copy_record_read_does_not_require_c_layout(){
    let fixture=Fixture::new();
    let entry=fixture.0.join("main.hue");
    let source=r#"
struct Detail { count:u32, ratio:f64 }
struct State { detail:Detail, hits:i32 }
trusted ffi export fn count(p:^State)->u32 req:[Readable(p,1),Initialized(p,1)] {
    let s=p.as_ref(); (*s).detail.count
}
trusted ffi export fn ratio(p:^State)->f64 req:[Readable(p,1),Initialized(p,1)] {
    let s=p.as_ref(); (*s).detail.ratio
}
fn main()->i32{0}
"#;
    for (candidate,ok) in [
        (source.to_owned(),true),
        (source.replace("trusted ffi export","ffi export"),false),
        (source.replace("req:[Readable(p,1),Initialized(p,1)]",""),false),
        (source.replace("p:^State","p:^mut State"),false),
        (source.replace("p:^State)->u32","p:^State,other:^i32)->u32"),false),
        (source.replace("(*s).detail.count","(*s).detail.count=1;1"),false),
    ]{
        fs::write(&entry,candidate).unwrap();
        let check=Session::default().check(&entry,Settings::default());
        assert_eq!(check.diagnostics.is_empty(),ok,"{:#?}",check.diagnostics);
        if ok{
            assert!(native::emit(&check).is_ok());
            assert!(native::emit_cranelift(&check,false,false).is_ok());
        }
    }
}

#[test]
fn private_allocating_scalar_export_remains_local_and_verified() {
    let fixture=Fixture::new();let entry=fixture.0.join("main.hue");
    let source=r#"
use std::string::String;
trusted ffi export @fn scalar_callback(input:i32)->i32 {
    let value=String::from@("hello");
    if value==None{return -1;}
    let owned=value.inner();
    let result=if owned.len()==5{input}else{-2};
    ~owned;result
}
fn main()->i32{0}
"#;
    for (candidate,ok) in [
        (source.to_owned(),true),
        (source.replace("trusted ffi export","ffi export"),false),
        (source.replace("input:i32)->i32 {","input:i32)->i32 req:[input>=0] {"),false),
        (source.replace("input:i32)->i32 {","input:i32,p:^i32)->i32 {"),false),
        (source.replace("use std::string::String;","use std::string::String;static mut global:i32=0;").replace("~owned;result","global=1;~owned;result"),false),
    ]{
        fs::write(&entry,candidate).unwrap();
        let check=Session::default().check(&entry,Settings::default());
        assert_eq!(check.diagnostics.is_empty(),ok,"{:#?}",check.diagnostics);
        if ok{
            assert!(native::emit(&check).is_ok());
            assert!(native::emit_cranelift(&check,false,false).is_ok());
            assert!(native::c_bridge_header(&check).is_err());
        }
    }
}

#[test]
fn copy_element_growable_array_owner_crosses_private_native_boundaries() {
    let entry=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/owned_array_transfer/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert!(check.summaries.iter().all(|s|!s.assumes_allocation_success&&!s.assumes_foreign_contracts));
    assert!(native::emit(&check).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&check,false,false).is_ok());
    let f=Fixture::new(); let entry=f.0.join("main.hue");
    for source in [
        "fn pass(a:@[u8])->@[u8]{a} @fn main()->i32{let mut a:@[u8]=@[];if !a.try_push@(42){return 0;}let r=&a[0];let moved=pass(a);i32(*r)}",
        "fn pass(a:@[u8])->@[u8]{a} @fn main()->i32{let a:@[u8]=@[];let moved=pass(a);if a.len()==0{0}else{1}}",
        "use std::string::String; fn pass(a:@[@String])->@[@String]{a} fn main(){}",
    ]{fs::write(&entry,source).unwrap();let bad=Session::default().check(&entry,Settings::default());assert!(!bad.diagnostics.is_empty(),"accepted {source}");}
}

#[test]
fn incoming_copy_array_growth_tracks_success_and_preserves_failure_view() {
    let entry=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/owned_array_growth/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert!(check.summaries.iter().all(|s|!s.assumes_allocation_success&&!s.assumes_foreign_contracts));
    assert!(native::emit(&check).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&check,false,false).is_ok());
    let f=Fixture::new();let file=f.0.join("main.hue");let mut session=Session::default();
    let source="@fn read(mut data:@[u8])->u8 req:[data.len()>0]{let view=&data[0];if data.try_push@(9){return 0;};*view} fn main(){}";
    fs::write(&file,source).unwrap();let good=session.check(&file,Settings::default());assert!(good.diagnostics.is_empty(),"{:#?}",good.diagnostics);
    fs::write(&file,source.replace("return 0;","return *view;")).unwrap();let bad=session.check(&file,Settings::default());assert!(bad.diagnostics.iter().any(|d|d.code=="HUE-M003"),"{:#?}",bad.diagnostics);
}

#[test]
fn projected_array_growth_preserves_siblings_and_invalidates_only_grown_backing() {
    let entry=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/projected_array_growth/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert!(check.summaries.iter().all(|s|!s.assumes_allocation_success&&!s.assumes_foreign_contracts));
    assert!(native::emit(&check).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&check,false,false).is_ok());
    let f=Fixture::new();let file=f.0.join("main.hue");let mut session=Session::default();
    let source="struct Columns{a:@[u8],b:@[u8]} @fn read(mut c:Columns)->u8 req:[c.a.len()>0,c.b.len()>0]{let first=&c.a[0];let sibling=&c.b[0];if c.a.try_push@(9){return *sibling;};*first} fn main(){}";
    fs::write(&file,source).unwrap();let good=session.check(&file,Settings::default());assert!(good.diagnostics.is_empty(),"{:#?}",good.diagnostics);
    fs::write(&file,source.replace("return *sibling;","return *first;")).unwrap();let bad=session.check(&file,Settings::default());assert!(bad.diagnostics.iter().any(|d|d.code=="HUE-M003"),"{:#?}",bad.diagnostics);
}

#[test]
fn executable_trusted_byte_span_export_is_readonly_and_not_public_c_abi() {
    let example=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/native_byte_span/main.hue");
    let example_check=Session::default().check(&example,Settings::default());
    assert!(example_check.diagnostics.is_empty(),"{:#?}",example_check.diagnostics);
    assert!(native::emit(&example_check).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&example_check,false,false).is_ok());
    let fixture=Fixture::new();let entry=fixture.0.join("main.hue");
    let source=r#"
use std::string::String;
trusted ffi export @fn inspect_bytes(data:&[u8])->i32 {
    let value=String::from_bytes@(data);
    if value==None{return -1;}
    let owned=value.inner();let result=if owned.len()==data.len(){1}else{2};~owned;result
}
fn main()->i32{0}
"#;
    for (candidate,ok) in [
        (source.to_owned(),true),
        (source.replace("trusted ffi export","ffi export"),false),
        (source.replace("data:&[u8]","data:&mut [u8]"),false),
        (source.replace("data:&[u8]","data:&[u8],other:&[u8]"),false),
        (source.replace("data:&[u8]","data:&[u8],other:^u8"),false),
        (source.replace("->i32 {","->i32 req:[data.len()>0] {"),false),
        (source.replace("use std::string::String;","use std::string::String;static mut global:i32=0;").replace("~owned;result","~owned;global=1;result"),false),
    ]{
        fs::write(&entry,candidate).unwrap();let check=Session::default().check(&entry,Settings::default());
        assert_eq!(check.diagnostics.is_empty(),ok,"{:#?}",check.diagnostics);
        if ok {
            assert!(native::emit(&check).is_ok());
            #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
            assert!(native::emit_cranelift(&check,false,false).is_ok());
            assert!(native::c_bridge_header(&check).is_err());
        }
    }
}

#[test]
fn heap_array_pop_returns_copy_value_preserves_capacity_and_invalidates_old_views() {
    let entry=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/owned_array_pop/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert!(check.summaries.iter().all(|s|!s.assumes_foreign_contracts&&!s.assumes_allocation_success));
    assert!(native::emit(&check).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&check,false,false).is_ok());
    let f=Fixture::new();let file=f.0.join("main.hue");
    for (source,ok) in [
        ("struct Cols{a:@[u8],b:@[u8]} fn valid(mut c:Cols)->u8 req:[c.a.len()>0,c.b.len()>0]{let sibling=&c.b[0];let result=c.a.pop();#[assert(result!=None)];*sibling} fn main(){}",true),
        ("fn invalid(mut a:@[u8])->u8 req:[a.len()>0]{let first=&a[0];let popped=a.pop();*first} fn main(){}",false),
        ("fn wrong(a:@[u8])->Option<u8>{a.pop()} fn main(){}",false),
        ("use std::string::String; fn wrong(mut a:@[@String])->Option<@String>{a.pop()} fn main(){}",false),
    ] {
        fs::write(&file,source).unwrap();let check=Session::default().check(&file,Settings::default());
        assert_eq!(check.diagnostics.is_empty(),ok,"{source}: {:#?}",check.diagnostics);
    }
}

#[test]
fn destructure_single_owner_product_consumes_once_and_copies_siblings_first() {
    let entry=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/owning_destructure/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert!(check.summaries.iter().all(|s|!s.assumes_foreign_contracts&&!s.assumes_allocation_success));
    assert!(native::emit(&check).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&check,false,false).is_ok());
    let f=Fixture::new();let file=f.0.join("main.hue");
    for source in [
        "struct Read{data:@[u8],at:usize} @fn main()->i32{let data:@[u8]=@[];let r=Read{data,at:0};let Read{data,at}=r;if r.at==at{0}else{1}}",
        "struct Read{a:@[u8],b:@[u8]} @fn main(){let a:@[u8]=@[];let b:@[u8]=@[];let Read{a,b}=Read{a,b};}",
    ]{
        fs::write(&file,source).unwrap();
        let check=Session::default().check(&file,Settings::default());
        assert!(!check.diagnostics.is_empty(),"invalid destructure accepted: {source}");
    }
}

#[test]
fn direct_generic_record_fields_can_specialize_to_closed_owners() {
    let entry=PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("examples/generic_owned_record/main.hue");
    let check=Session::default().check(&entry,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert!(check.summaries.iter().all(|s|!s.assumes_foreign_contracts&&!s.assumes_allocation_success));
    assert!(native::emit(&check).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&check,false,false).is_ok());
    let f=Fixture::new(); let entry=f.0.join("main.hue");
    for source in [
        "use std::string::String;struct Bad<T>{value:[T;2]} fn f(a:Bad<@String>){} fn main(){}",
        "use std::string::String;struct Bad<T>{value:T} fn f(a:Bad<&u8>){} fn main(){}",
        "use std::string::String;fn pass<T>(v:T)->T{v} @fn main(){let v=String::from@(\"a\");if v!=None{pass::<@String>(v.inner());}}",
    ]{
        fs::write(&entry,source).unwrap();let bad=Session::default().check(&entry,Settings::default());assert!(!bad.diagnostics.is_empty(),"unexpectedly accepted {source}");
    }
}
#[test]
#[ignore = "requires MinGW LLD or a GNU-compatible host linker with --wrap"]
fn explicit_boxed_field_replacement_releases_each_allocation_once() {
    observe_tracked_with_c(include_str!("../examples/owner_replace/main.hue"),4,4,"0","");
}
#[test]
#[ignore = "requires MinGW LLD or GNU-compatible linker with --wrap"]
fn boxed_payload_extraction_frees_only_outer_and_later_drops_graph_once() {
    observe_tracked_with_c(include_str!("../examples/owner_take/main.hue"),3,3,"0","");
}

#[test]
fn slice_copy_rejects_hidden_allocation_and_non_copy_elements() {
    let f=Fixture::new();let entry=f.0.join("main.hue");
    for source in [
        "fn f(s:&[u8])->Option<@[u8]>{try_copy_slice@(s)} fn main(){}",
        "@fn f(s:&[u8])->Option<@[u8]>{try_copy_slice(s)} fn main(){}",
        "@fn f(s:&[&u8]){let a=try_copy_slice@(s);} fn main(){}",
    ] {
        fs::write(&entry,source).unwrap();
        let check=Session::default().check(&entry,Settings::default());
        assert!(!check.diagnostics.is_empty(),"unexpectedly accepted {source}");
    }
}

#[test]
#[ignore = "requires the portable native toolchain"]
fn slice_copy_is_one_exact_allocation_and_failure_is_recoverable() {
    let source=r#"
       @fn copy(src:&[u32])->Option<@[u32]>{try_copy_slice@(src)}
       @fn main()->i32 {
          let mut src:[u32;4]=[0,127000,700,19];
          let empty=copy@(src[1..1]);if empty==None{return 1;}
          let e=empty.inner();if e.len()!=0{return 2;}
          let result=copy@(src[1..3]);if result==None{return 3;}
          let arr=result.inner();if arr.len()!=2{return 4;}
          src[1]=0;
          if arr[0]!=127000||arr[1]!=700{return 5;}
          0
       }
    "#;
    observe_tracked(source,1,1,"0");
    let rejected=r#"
       @fn main()->i32 {
          let src:[u8;3]=[0,255,19];
          let r=try_copy_slice@(src[0..3]);if r!=None{return 1;}
          if src[0]!=0||src[1]!=255||src[2]!=19{return 2;}
          0
       }
    "#;
    observe_tracked(rejected,1,0,"1");
}

#[test]
fn shared_closed_record_with_copy_array_is_read_only() {
    let f=Fixture::new();let entry=f.0.join("main.hue");
    for (source,ok) in [
        ("struct Raw{bytes:@[u8]} fn read(r:&Raw)->usize{r.bytes.len()} @fn main()->i32{let v:[u8;2]=[5,9];let p=try_copy_slice@(v[0..2]);if p==None{return 1;}let r=Raw{bytes:p.inner()};if read(&r)!=2{return 2;}0}",true),
        ("struct Raw{bytes:@[u8]} fn consume(r:&Raw)->@[u8]{r.bytes} fn main(){}",false),
        ("struct Raw{bytes:@[u8]} @fn mutate(r:&Raw){r.bytes.try_push@(6);} fn main(){}",false),
    ]{
        fs::write(&entry,source).unwrap();
        let check=Session::default().check(&entry,Settings::default());
        assert_eq!(check.diagnostics.is_empty(),ok,"{source}: {:#?}",check.diagnostics);
    }
}

#[test]
fn unique_box_accepts_closed_copy_option_without_erasing_tag(){
    let f=Fixture::new();let file=f.0.join("main.hue");
    fs::write(&file,r#"
       @fn main()->i32{
          let x:Option<u64> = Option::Some(7);
          let p=try_alloc@(x);if p==None{return 1;}
          let owner=p.inner();let copy=*owner;
          if copy==None{return 2;}if copy.inner()!=7{return 3;}
          let empty:Option<u64> = None;
          let p=try_alloc@(empty);if p==None{return 4;}
          let owner=p.inner();
          if *owner!=None{return 5;}
          0
       }
    "#).unwrap();
    let check=Session::default().check(&file,Settings::default());
    assert!(check.diagnostics.is_empty(),"{:#?}",check.diagnostics);
    assert!(native::emit(&check).is_ok());
    #[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))]
    assert!(native::emit_cranelift(&check,false,false).is_ok());
}

#[test]
#[ignore = "requires portable native toolchain"]
fn boxed_copy_array_record_replaces_and_drops_owning_graph_once(){
 observe_tracked(r#"
struct State{values:@[u64],count:u32}
fn length(v:&@[u64])->usize{v.len()}
@fn main()->i32{
    let src:[u64;3]=[1,2,3];
    let copied=try_copy_slice@(src[0..3]);if copied==None{return 1;}
    let values=copied.inner();
    if length(&values)!=3{return 2;}
    let boxed=try_alloc@(State{values,count:4});if boxed==None{return 3;}
    let mut owner=boxed.inner();
    let replacement=try_copy_slice@(src[1..3]);if replacement==None{return 4;}
    let replacement=replacement.inner();
    replace_owned((*owner).values,replacement);
    if (*owner).values.len()!=2{return 5;}
    if (*owner).values[0]!=2||(*owner).count!=4{return 6;}
    0
}
"#,3,3,"0");
}

#[test]
fn shared_copy_array_owner_cannot_be_consumed_or_grown(){
    let f=Fixture::new();let entry=f.0.join("main.hue");
    for(source,ok) in [
        ("fn f(a:&@[u64])->usize{a.len()} fn main(){}",true),
        ("fn f(a:&@[u64])->@[u64]{*a} fn main(){}",false),
        ("@fn f(a:&@[u64]){(*a).try_push@(7);} fn main(){}",false),
    ]{
        fs::write(&entry,source).unwrap();let check=Session::default().check(&entry,Settings::default());
        assert_eq!(check.diagnostics.is_empty(),ok,"{source}: {:#?}",check.diagnostics);
    }
}

#[test]
#[ignore = "requires portable native toolchain"]
fn filled_copy_array_exact_allocation_and_refusal(){
 observe_tracked(r#"
struct Pair{a:u64,b:i32}
@fn fill(n:usize,value:Pair)->Option<@[Pair]>{try_filled_array@(n,value)}
@fn main()->i32{
    let p=Pair{a:5000,b:-7};
    let r=fill@(10,p);if r==None{return 1;}
    let mut a=r.inner();if a.len()!=10{return 2;}
    if a[0].a!=5000||a[9].b!=-7{return 3;}
    a[2]=Pair{a:1,b:2};
    if a[3].a!=5000||a[2].b!=2{return 4;}
    let e=fill@(0,p);if e==None{return 5;}let e=e.inner();if e.len()!=0{return 6;}
    let r=try_filled_array@(3,u8(9));if r==None{return 7;}let r=r.inner();
    if r.len()!=3{return 8;}if r[0]!=9||r[2]!=9{return 9;}
    0
}
"#,2,2,"0");
 observe_tracked(r#"@fn main()->i32{let a=try_filled_array@(5,u64(7));if a!=None{return 1;}0}"#,1,0,"1");
}

#[test]
#[ignore = "requires portable native toolchain"]
fn boxed_owning_option_replacement_releases_only_active_payloads() {
    let source=r#"
use std::string::String;
struct State {note:Option<@String>,count:u32}
fn len(value:&Option<@String>)->usize {
    if *value==None{return 0;}
    let inner=&(*value).inner();(*inner).len()
}
@fn main()->i32 {
    let a=String::from@("hello");if a==None{return 0;}
    let o:Option<@String>=Option::Some(a.inner());
    let boxed=try_alloc@(State{note:o,count:4});if boxed==None{return 0;}
    let mut owner=boxed.inner();if len(&(*owner).note)!=5{return 3;}
    let b=String::from@("bye");if b==None{return 0;}
    let replacement:Option<@String>=Option::Some(b.inner());
    replace_owned((*owner).note,replacement);
    if len(&(*owner).note)!=3{return 5;}
    let empty:Option<@String>=None;
    replace_owned((*owner).note,empty);
    if len(&(*owner).note)!=0||(*owner).count!=4{return 6;}0
}
"#;
    observe_tracked(source,3,3,"0");
    observe_tracked(source,1,0,"requests == 1");
    observe_tracked(source,2,1,"requests == 2");
    observe_tracked(source,3,2,"requests == 3");
}

const GENERIC_OWNED_COLUMNS:&str=r#"
struct Columns<K,V>{keys:@[K],values:@[V],count:usize}
@fn main()->i32 {
    let keys=try_filled_array@(3,u64(7));if keys==None{return 1;}
    let values=try_filled_array@(3,i32(9));if values==None{return 2;}
    let mut columns:Columns<u64,i32>=Columns{keys:keys.inner(),values:values.inner(),count:3};
    if columns.keys.len()!=3||columns.values.len()!=3{return 3;}
    columns.keys[1]=8;columns.values[1]=42;
    if columns.keys[1]!=8||columns.values[1]!=42{return 4;}
    0
}
"#;
#[test]
fn generic_record_can_hold_closed_copy_element_owned_arrays(){
    let f=Fixture::new();let entry=f.0.join("main.hue");
    fs::write(&entry,GENERIC_OWNED_COLUMNS).unwrap();
    let checked=Session::default().check(&entry,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    for bad in [
        "struct Bad<T>{values:@[T]} fn main(){let b:Bad<()>=Bad{values:@[]};}",
        "struct Bad<T>{values:@[T]} fn main(){let b:Bad<&u64>=Bad{values:@[]};}",
        "use std::string::String; struct Bad<T>{values:@[T]} @fn main(){let b:Bad<@String>=Bad{values:@[]};}",
    ]{
        fs::write(&entry,bad).unwrap();let check=Session::default().check(&entry,Settings::default());
        assert!(!check.diagnostics.is_empty(),"unsupported owner element accepted: {bad}");
    }
}
#[test]
#[ignore="requires portable native toolchain"]
fn generic_owned_columns_exact_native_allocation(){
    let source=GENERIC_OWNED_COLUMNS.replace("if keys==None{return 1;}","if keys==None{return 0;}").replace("if values==None{return 2;}","if values==None{return 0;}");
    observe_tracked(&source,2,2,"0");
    observe_tracked(&source,1,0,"requests == 1");
    observe_tracked(&source,2,1,"requests == 2");
}

const GENERIC_OWNER_METHODS: &str = r#"
struct Columns<K,V>{keys:@[K],values:@[V],count:usize}
struct Update<K,V>{map:Columns<K,V>,ok:bool}
impl<K,V> Columns<K,V>{
 pub fn empty()->Self {Columns{keys:@[],values:@[],count:0}}
 pub fn len(&self)->usize{self.count}
 pub @fn reserve(self,n:usize,key:K,fill:V)->Update<K,V>{
   if self.count!=0||n>1024{return Update{map:self,ok:false};}
   let keys=try_filled_array@(n,key);if keys==None{return Update{map:self,ok:false};}
   let values=try_filled_array@(n,fill);if values==None{return Update{map:self,ok:false};}
   Update{map:Columns{keys:keys.inner(),values:values.inner(),count:0},ok:true}
 }
 pub fn push(mut self,key:K,value:V)->Update<K,V>{
    let i=self.count;if i>=self.keys.len()||i>=self.values.len(){return Update{map:self,ok:false};}
    self.keys[i]=key;self.values[i]=value;self.count+=1;Update{map:self,ok:true}
 }
 pub fn get(&self,index:usize)->Option<V>{if index>=self.count||index>=self.values.len(){return None;}Option::Some(self.values[index])}
}
fn forward<K:Copy,V:Copy>(c:&Columns<K,V>)->usize{c.len()}
@fn main()->i32 {
 let m=Columns::<u64,i32>::empty();if forward(&m)!=0{return 1;}
 let u=m.reserve@(8,0,0);let Update{map:m,ok}=u;if !ok {if m.len()!=0{return 2;}return 0;}
 let u=m.push(7,42);let Update{map:m,ok}=u;if !ok{return 3;}
 let v=m.get(0);if v==None||v.inner()!=42||forward(&m)!=1{return 4;}0
}
"#;

#[test]
fn generic_owner_functions_and_methods_are_verified_on_demand(){
    let f=Fixture::new();let entry=f.0.join("main.hue");
    fs::write(&entry,GENERIC_OWNER_METHODS).unwrap();
    let checked=Session::default().check(&entry,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    for bad in [
        GENERIC_OWNER_METHODS.replace("self.values[index]","self.values[9999]"),
        "struct Bad<T>{values:@[T]} type Empty=(); fn empty<T:Copy>()->Bad<T>{Bad{values:@[]}} fn main(){let x=empty::<Empty>();}".to_owned(),
        "struct Bad<T>{values:@[T]} fn empty<T:Copy>()->Bad<T>{Bad{values:@[]}} fn main(){let x=empty::<&u64>();}".to_owned(),
        "struct Bad<T>{values:@[T]} fn empty<T:Copy>()->Bad<T>{Bad{values:@[]}} fn main(){let x=empty::<u64>();let y=x;let z=x;}".to_owned(),
    ]{
        fs::write(&entry,&bad).unwrap();let check=Session::default().check(&entry,Settings::default());
        assert!(!check.diagnostics.is_empty(),"invalid concrete owner specialization accepted: {bad}");
    }
}
#[test]
#[ignore="requires portable native toolchain"]
fn generic_owner_methods_exact_native_allocation(){
    observe_tracked(GENERIC_OWNER_METHODS,2,2,"0");
    observe_tracked(GENERIC_OWNER_METHODS,1,0,"requests == 1");
    observe_tracked(GENERIC_OWNER_METHODS,2,1,"requests == 2");
}

const FILLED_ARRAY_DISJOINT: &str = r#"
@fn test(n:usize)->bool {
 if n==0||n>1024{return false;}
 let a=try_filled_array@(n,u64(0));if a==None{return false;}
 let b=try_filled_array@(n*2,usize(0));if b==None{return false;}
 let a=a.inner();let mut b=b.inner();let src:&[u64]=&a;let dst:&mut [usize]=&mut b;
 #[assert(Disjoint(src,src.len(),dst,dst.len()))];true
}
@fn main()->i32{if test@(8){0}else{1}}
"#;

#[test]
fn dynamic_filled_array_lengths_retain_distinct_backing_proofs(){
    let f=Fixture::new();let entry=f.0.join("main.hue");
    fs::write(&entry,FILLED_ARRAY_DISJOINT).unwrap();
    let checked=Session::default().check(&entry,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    let bad=FILLED_ARRAY_DISJOINT.replace("Disjoint(src,src.len(),dst,dst.len())","Disjoint(dst,dst.len(),dst,dst.len())");
    fs::write(&entry,bad).unwrap();let rejected=Session::default().check(&entry,Settings::default());
    assert!(!rejected.diagnostics.is_empty(),"overlapping full views must not be accepted");
}

const OWNED_PREFIX_VIEW: &str = r#"
struct R{values:@[u64],count:usize}
fn values_view(r:&R)->&[u64]{let n=if r.count<=r.values.len(){r.count}else{r.values.len()};r.values[0..n]}
@fn main()->i32 {let a=try_filled_array@(3,u64(42));if a==None{return 0;}let r=R{values:a.inner(),count:2};let view=values_view(&r);if view.len()!=2{return 2;}if view[1]!=42{return 3;}0}
"#;

#[test]
fn shared_owned_array_prefix_returns_exact_storage_and_preserves_lifetime(){
    let f=Fixture::new();let entry=f.0.join("main.hue");
    fs::write(&entry,OWNED_PREFIX_VIEW).unwrap();
    let checked=Session::default().check(&entry,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    for bad in [
        OWNED_PREFIX_VIEW.replace("if view[1]!=42","~r;if view[1]!=42"),
        OWNED_PREFIX_VIEW.replace("@fn main()", "fn consume(r:R){~r;} @fn main()").replace("if view[1]!=42","consume(r);if view[1]!=42"),
        OWNED_PREFIX_VIEW.replace("if view.len()!=2{return 2;}",""),
        "struct R{values:@[u64]} fn escape(r:&R)->&[u64] req:[r.values.len()>=1]{r.values[1..r.values.len()]} fn main(){}".to_owned(),
        "struct R{a:@[u64],b:@[u64],pick:bool} fn escape(r:&R)->&[u64]{if r.pick {r.a[0..0]}else{r.b[0..0]}} fn main(){}".to_owned(),
        "@fn escape()->&[u64]{let a=try_filled_array@(2,u64(1));if a==None{let empty:[u64;0]=[];return &empty;}let a=a.inner();a[0..1]} fn main(){}".to_owned(),
    ]{
        fs::write(&entry,&bad).unwrap();let check=Session::default().check(&entry,Settings::default());
        assert!(!check.diagnostics.is_empty(),"invalid owner view accepted: {bad}");
    }
}
#[test]
#[ignore="requires portable native toolchain"]
fn shared_owned_prefix_view_is_allocation_free(){
    observe_tracked(OWNED_PREFIX_VIEW,1,1,"0");
    observe_tracked(OWNED_PREFIX_VIEW,1,0,"requests == 1");
}

#[test]
#[ignore="requires portable native toolchain"]
fn columnar_map_collision_and_transactional_growth_oracle(){
    let source=include_str!("fixtures/columnar_map_audit.hue");
    let wrapper=r#"
#include <assert.h>
#include <stddef.h>
#include <stdio.h>
int __real_main(void);
void *__real_malloc(size_t);
void *__real_calloc(size_t, size_t);
void __real_free(void *);
static int active, requests, releases, count, fail_at;
static void *live[32];
static int refuse(void){return ++requests == fail_at;}
static void *remember(void *p){assert(p && count<32);live[count++]=p;return p;}
void *__wrap_malloc(size_t n){if(!active)return __real_malloc(n);return refuse()?NULL:remember(__real_malloc(n));}
void *__wrap_calloc(size_t n,size_t size){if(!active)return __real_calloc(n,size);return refuse()?NULL:remember(__real_calloc(n,size));}
void __wrap_free(void *p){if(active&&p){int i=0;while(i<count&&live[i]!=p)++i;assert(i<count);live[i]=live[--count];++releases;}__real_free(p);}
int __wrap_main(void){
 for(fail_at=0;fail_at<=6;++fail_at){
  requests=releases=count=0;active=1;int status=__real_main();active=0;
  int expected=fail_at?fail_at:6, freed=fail_at?fail_at-1:6;
  if(status||requests!=expected||releases!=freed||count){fprintf(stderr,"fail at %d: status %d requests %d releases %d live %d\n",fail_at,status,requests,releases,count);return 106;}
 }
 return 0;
}"#;
    observe_native(source,0,0,false,wrapper);
}

const OWNER_LOOP_INDUCTION: &str = r#"
struct R { values:@[u64], count:usize }
fn step(mut r:R,i:usize)->R {if i<r.values.len(){r.values[i]=u64(i);r.count=i+1;}r}
@fn fill(n:usize)->R {
 if n>1024{return R{values:@[],count:0};}
 let a=try_filled_array@(n,u64(0));if a==None{return R{values:@[],count:0};}
 let mut r=R{values:a.inner(),count:0};let mut i:usize=0;
 while i<n inv:[i<=n,n<=1024]{let next=step(r,i);r=next;i+=1;}
 r
}
@fn main()->i32{let m=fill@(1024);if m.values.len()==0{return 0;}if m.values.len()!=1024||m.count!=1024{return 1;}if m.values[0]!=0||m.values[1023]!=1023{return 2;}0}
"#;

#[test]
fn local_unique_owner_loop_proof_is_bounded_and_checks_every_edge(){
    let f=Fixture::new();let entry=f.0.join("main.hue");
    fs::write(&entry,OWNER_LOOP_INDUCTION).unwrap();
    let checked=Session::default().check(&entry,Settings::default());
    assert!(checked.diagnostics.is_empty(),"{:#?}",checked.diagnostics);
    let fill=checked.functions.iter().position(|f|f.signature.name.ends_with("fill")).unwrap();
    assert!(checked.reports[fill].states<=32,"{} states",checked.reports[fill].states);
    assert!(checked.proven_branches(fill).is_empty(),"dynamic loop must not disappear");
    assert!(native::emit(&checked).is_ok());
    assert!(native::emit_cranelift(&checked,true,false).is_ok());
    for bad in [
        OWNER_LOOP_INDUCTION.replace("i<=n,n<=1024","i==0,n<=1024"),
        OWNER_LOOP_INDUCTION.replace("let next=step(r,i);r=next;i+=1;","~r;i+=1;"),
        OWNER_LOOP_INDUCTION.replace("let next=step(r,i);r=next;i+=1;","let v:&[u64]=&r.values;let next=step(r,i);r=next;if v.len()>0{let x=v[0];}i+=1;"),
        OWNER_LOOP_INDUCTION.replace("let next=step(r,i);r=next;i+=1;","#[assert(i==0)];let next=step(r,i);r=next;i+=1;"),
    ]{
        fs::write(&entry,&bad).unwrap();let check=Session::default().check(&entry,Settings::default());
        assert!(!check.diagnostics.is_empty(),"invalid loop accepted: {bad}");
    }
}
#[test]
#[ignore="requires portable native toolchain"]
fn local_unique_owner_loop_does_not_allocate_per_iteration(){
    observe_tracked(OWNER_LOOP_INDUCTION,1,1,"0");
    observe_tracked(OWNER_LOOP_INDUCTION,1,0,"requests == 1");
}


#[test]
#[ignore="requires portable native toolchain"]
fn columnar_map_long_collision_chain_wraps_and_reuses_tombstones() {
    observe_tracked(include_str!("fixtures/columnar_map_long_collision.hue"),18,18,"0");
}

#[test]
#[ignore="requires portable native toolchain"]
fn exact_medium_aggregate_snapshot_preserves_neighbors_and_source() {
    observe_tracked(include_str!("fixtures/aggregate_exact_snapshot.hue"),0,0,"0");
}

#[test]
#[ignore="requires portable native toolchain"]
fn columnar_set_collision_and_transactional_growth_oracle(){
    let source=include_str!("fixtures/columnar_set_transactional.hue");
    let wrapper=r#"
#include <assert.h>
#include <stddef.h>
#include <stdio.h>
int __real_main(void);
void *__real_malloc(size_t);
void *__real_calloc(size_t, size_t);
void __real_free(void *);
static int active, requests, releases, count, fail_at;
static void *live[32];
static int refuse(void){return ++requests == fail_at;}
static void *remember(void *p){assert(p && count<32);live[count++]=p;return p;}
void *__wrap_malloc(size_t n){if(!active)return __real_malloc(n);return refuse()?NULL:remember(__real_malloc(n));}
void *__wrap_calloc(size_t n,size_t size){if(!active)return __real_calloc(n,size);return refuse()?NULL:remember(__real_calloc(n,size));}
void __wrap_free(void *p){if(active&&p){int i=0;while(i<count&&live[i]!=p)++i;assert(i<count);live[i]=live[--count];++releases;}__real_free(p);}
int __wrap_main(void){
 for(fail_at=0;fail_at<=4;++fail_at){
  requests=releases=count=0;active=1;int status=__real_main();active=0;
  int expected=fail_at?fail_at:4, freed=fail_at?fail_at-1:4;
  if(status||requests!=expected||releases!=freed||count){fprintf(stderr,"fail at %d: status %d requests %d releases %d live %d\n",fail_at,status,requests,releases,count);return 106;}
 }
 return 0;
}"#;
    observe_native(source,0,0,false,wrapper);
}


#[test]
#[ignore="requires portable native toolchain"]
fn fixed_set_does_not_allocate(){
    observe_tracked(include_str!("fixtures/fixed_set_audit.hue"),0,0,"0");
}

#[test]
#[ignore="requires portable native toolchain"]
fn inline_arena_does_not_allocate(){
    observe_tracked(include_str!("fixtures/inline_arena_audit.hue"),0,0,"0");
}

// Exact native lender graph, with ordinary owned arrays represented by
// private Hue descriptors. The C harness never manufactures the layout.
const PRIVATE_LOAN_ARRAY: &str = r#"
struct Detail { bytes:@[u8], sibling:@[u8] }
struct State { detail:Detail, hits:i32 }
trusted ffi export @fn make_owner()->Option<@State>{
    let a=try_filled_array@(2,u8(65));if a==None{return None;}
    let b=try_filled_array@(2,u8(66));if b==None{return None;}
    try_alloc@(State{detail:Detail{bytes:a.inner(),sibling:b.inner()},hits:10})
}
trusted ffi export fn read_owner(p:^State,expected:u8)->i32 req:[Readable(p,1),Initialized(p,1)] {
    let s=p.as_ref();
    if s.detail.bytes.len()!=2||s.detail.sibling.len()!=2{return -1;}
    if s.detail.bytes[0]!=expected||s.detail.bytes[1]!=65||s.detail.sibling[0]!=66||s.detail.sibling[1]!=66{return -2;}
    s.hits
}
trusted ffi export fn destroy_owner(owner:@State){~owner;}
trusted ffi fn open_state(token:u64)->^mut State effects:[Loan(close_state)];
trusted ffi fn close_state(s:^mut State) effects:[EndLoan(s)];
ffi export fn update_owner(token:u64,next:u8)->i32{
    let loan=open_state(token);if loan.is_null(){return -3;}
    let s=loan.as_mut();
    if s.detail.bytes.len()!=2||s.detail.sibling.len()!=2{close_state(loan);return -4;}
    let sibling=s.detail.sibling[0..1].to_string();if sibling==None{close_state(loan);return -5;}
    let sibling=sibling.inner();
    s.detail.bytes[0]=next;
    // Repeated access through the same exact lender field is legal.
    let observed=s.detail.bytes[0];
    s.detail.bytes[0]=observed;
    if sibling.bytes()[0]!=66||observed!=next{close_state(loan);return -6;}
    let h=s.hits;if h<100{s.hits=h+1;}
    let result=s.hits;close_state(loan);result
}
trusted ffi @fn native_test()->i32 effects:[Alloc,Dealloc];
@fn main()->i32{native_test@()}
"#;
const PRIVATE_LOAN_ARRAY_C: &str = r#"
#include <stdint.h>
#include <stdlib.h>
#include <stdio.h>
extern void *make_owner(void);
extern void destroy_owner(void*);
extern int32_t read_owner(const void*,uint8_t);
extern int32_t update_owner(uint64_t,uint8_t);
static void*ptr;static unsigned active,opened,closed;
void *open_state(uint64_t token){if(token!=1||active||!ptr)return NULL;active=1;opened++;return ptr;}
void close_state(void*s){if(!active||s!=ptr)abort();active=0;closed++;}
int32_t native_test(void){
 ptr=make_owner();if(!ptr)return 1;
 if(read_owner(ptr,65)!=10||update_owner(0,255)!=-3||update_owner(1,255)!=11||read_owner(ptr,255)!=11||
    update_owner(1,9)!=12||read_owner(ptr,9)!=12||active||opened!=2||closed!=2)return 2;
 destroy_owner(ptr);ptr=NULL;puts("two balanced loan mutations preserve exact owned descriptors and sibling UTF8");return 0;
}
"#;

#[test]
fn private_native_loan_array_element_write_provenance_and_negatives() {
    let fixture=Fixture::new();let entry=fixture.0.join("main.hue");
    let prefix="struct State{bytes:@[u8],sibling:@[u8]} trusted ffi fn open_state(token:u64)->^mut State effects:[Loan(close_state)]; trusted ffi fn close_state(s:^mut State) effects:[EndLoan(s)];";
    let make=|body:&str|format!("{prefix} fn run(token:u64,index:usize)->u8{{let loan=open_state(token);if loan.is_null(){{return 0;}}let s=loan.as_mut();\n{body}\nclose_state(loan);0}} fn main()->i32{{i32(run(1,0))}}");
    for (body,expect) in [
        ("if s.bytes.len()>0{s.bytes[0]=9;s.bytes[0]=s.bytes[0];}",None),
        ("if index<s.bytes.len(){s.bytes[index]=9;let fresh=s.bytes[index];}",None),
        ("if s.bytes.len()>0&&s.sibling.len()>0{let text=s.sibling[0..1].to_string();if text!=None{let t=text.inner();s.bytes[0]=255;let len=t.len();}}",None),
        ("if s.bytes.len()>0{let text=s.bytes[0..1].to_string();if text!=None{let t=text.inner();s.bytes[0]=255;\nlet len=t.len();}}",Some("HUE-M003")),
        ("if s.bytes.len()>0{let old=s.bytes[0];s.bytes[0]=9;#[assert(s.bytes[0]==old)];}",Some("HUE-M009")),
        ("s.bytes[0]=9;",Some("HUE-M001")),
        ("if s.bytes.len()>0{close_state(loan);return s.bytes[0];}",Some("HUE-M003")),
        ("if s.bytes.len()>0{let p=&s.bytes[0];close_state(loan);return *p;}",Some("HUE-M003")),
        ("let b=s.bytes;",Some("HUE-M090")),
        ("let second=open_state(2);if !second.is_null(){close_state(second);}",Some("HUE-M090")),
        ("let shared=&*s;if shared.bytes.len()>0{shared.bytes[0]=9;}",Some("HUE-T005")),
    ]{
        fs::write(&entry,make(body)).unwrap();let check=Session::default().check(&entry,Settings::default());
        if let Some(code)=expect{
            assert!(check.diagnostics.iter().any(|d|d.code==code),"{body}: {:#?}",check.diagnostics);
            if body.contains("let len=t.len()") && code=="HUE-M003" {
                assert!(check.diagnostics.iter().any(|d|d.code=="HUE-M003" &&
                    d.related.iter().any(|r|r.message=="Writing the backing bytes invalidated this UTF-8 view")),"{:#?}",check.diagnostics);
            }
        }
        else {assert!(check.diagnostics.is_empty(),"{body}: {:#?}",check.diagnostics);assert!(native::emit(&check).is_ok());#[cfg(all(target_arch="x86_64",any(windows,target_os="linux")))] assert!(native::emit_cranelift(&check,false,false).is_ok());}
    }
    // Closing the lender during RHS evaluation cannot authorize the captured
    // destination after the close, even though the index was in bounds.
    fs::write(&entry,format!("{prefix} fn rhs(x:())->u8{{9}} fn run(token:u64)->u8{{let loan=open_state(token);if loan.is_null(){{return 0;}}let s=loan.as_mut();if s.bytes.len()>0{{s.bytes[0]=rhs(close_state(loan));return 0;}}close_state(loan);0}} fn main()->i32{{i32(run(1))}}")).unwrap();
    let check=Session::default().check(&entry,Settings::default());assert!(check.diagnostics.iter().any(|d|d.code=="HUE-M003" &&
        d.related.iter().any(|r|r.message=="Scoped native loan ended")),"{:#?}",check.diagnostics);
    fs::write(&entry,format!("{prefix} fn leak(token:u64)->&u8{{let loan=open_state(token);if loan.is_null(){{let x:u8=0;return &x;}}let s=loan.as_mut();if s.bytes.len()>0{{let p=&s.bytes[0];close_state(loan);return p;}}close_state(loan);let x:u8=0;&x}} fn main(){{}}")).unwrap();
    let check=Session::default().check(&entry,Settings::default());assert!(check.diagnostics.iter().any(|d|d.code=="HUE-F024"),"{:#?}",check.diagnostics);
    fs::write(&entry,format!("{prefix} @fn run(token:u64)->u8{{let loan=open_state(token);if loan.is_null(){{return 0;}}let s=loan.as_mut();if s.bytes.len()>0{{let p=&s.bytes[0];if s.bytes.try_push@(9){{let x=*p;}}}}close_state(loan);0}} fn main(){{}}")).unwrap();
    let check=Session::default().check(&entry,Settings::default());assert!(check.diagnostics.iter().any(|d|d.code=="HUE-T005"),"{:#?}",check.diagnostics);
}

#[test]
#[ignore="requires native host C compiler and supported Cranelift backend"]
fn private_native_loan_array_executes_native_profiles(){
    let cli=match env::var_os("HUE_TEST_PORTABLE_CLI"){
        Some(path)=>fs::canonicalize(path).unwrap(),None if !cfg!(windows)=>PathBuf::from(env!("CARGO_BIN_EXE_hue")),None=>panic!("set HUE_TEST_PORTABLE_CLI"),
    };
    let fixture=Fixture::new();let entry=fixture.0.join("main.hue");fs::write(&entry,format!("use C \"harness.c\";\n{PRIVATE_LOAN_ARRAY}")).unwrap();fs::write(fixture.0.join("harness.c"),PRIVATE_LOAN_ARRAY_C).unwrap();
    // Cranelift executable linking is tested where the existing host supports
    // it; C remains the production Mac Perro backend.
    let backends=if cfg!(all(target_arch="x86_64",any(windows,target_os="linux"))){&["c","cranelift"][..]}else{&["c"][..]};
    for backend in backends {
        for release in [false,true]{
            let exe=fixture.0.join(if release{"release.exe"}else{"dev.exe"});
            let mut cmd=Command::new(&cli);cmd.arg("build").arg(&entry).args(["--clean","--backend",backend,"--out"]).arg(&exe);
            if release{cmd.arg("--release");}
            let out=cmd.output().unwrap();assert!(out.status.success(),"{backend}: {} {}",String::from_utf8_lossy(&out.stdout),String::from_utf8_lossy(&out.stderr));
            let run=Command::new(&exe).current_dir(&fixture.0).output().unwrap();assert_eq!(run.status.code(),Some(0),"{backend}: {} {}",String::from_utf8_lossy(&run.stdout),String::from_utf8_lossy(&run.stderr));
            assert!(String::from_utf8_lossy(&run.stdout).contains("two balanced loan mutations"));
        }
    }
}
