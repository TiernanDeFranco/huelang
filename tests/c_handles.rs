use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::SystemTime,
};

const INTERFACE: &str = r"
trusted ffi @fn handle_make(value: i32) -> ^mut ()
    effects: [Acquire(handle_close)];
trusted ffi fn handle_get(handle: ^mut ()) -> i32
    effects: [BorrowHandle(handle, handle_close)];
trusted ffi fn handle_set(handle:^mut (),value:i32)
    effects:[BorrowHandle(handle,handle_close)];
trusted ffi fn handle_close(handle: ^mut ())
    effects: [Release(handle)];
";

const WRAPPERS: &str = r"
struct Tag { value:i32, valid:bool }
fn read_handle(handle: ^mut ()) -> i32
    effects: [BorrowHandle(handle, handle_close)]
{
    let alias = handle;
    handle_get(alias)
}
fn read_again(handle: ^mut ()) -> i32
    effects: [BorrowHandle(handle, handle_close)]
{
    read_handle(handle)
}
fn equal_values(a:^mut (), b:^mut ())->bool
    effects:[BorrowHandle(a,handle_close),BorrowHandle(b,handle_close)]
{
    read_handle(a)==read_handle(b)
}
fn write_then_read(a:^mut (),b:^mut (),value:i32)->i32
    effects:[BorrowHandle(a,handle_close),BorrowHandle(b,handle_close)]
{
    handle_set(a,value);
    read_handle(b)
}
fn tagged<T:Copy>(handle:^mut (), value:T)->T
    effects:[BorrowHandle(handle,handle_close)]
{
    let _unused=handle_get(handle);
    value
}
";

const EXERCISE: &str = r"
@fn exercise(input: i32) -> i32 {
    let handle = handle_make@(input);
    let alias = handle;
    if alias.is_null() { return -1; }
    let result = read_again(handle);
    let second = read_handle(alias);
    let tagged_value=tagged(handle,42);
    let tagged_byte=tagged::<u8>(alias,7);
    let tagged_record=tagged(handle,Tag{value:23,valid:true});
    if result != second || !equal_values(handle,alias) || tagged_value!=42 || tagged_byte!=7
        || tagged_record.value!=23 || !tagged_record.valid {
        handle_close(alias); return -2;
    }
    let other=handle_make@(input);
    if other.is_null(){handle_close(alias);return -3;}
    let same_content=equal_values(handle,other);
    let alias_read=write_then_read(handle,alias,99);
    let distinct_read=write_then_read(handle,other,7);
    let owner_read=read_handle(alias);
    handle_close(other);
    if !same_content || alias_read!=99 || distinct_read!=input || owner_read!=7 {handle_close(alias);return -4;}
    handle_close(alias);
    result
}

@fn main() -> i32 {
    let success = exercise@(42);
    let failure = exercise@(-1);
    if success == 42 && failure == -1 { 0 } else { 1 }
}
";

const SOURCE: &str = r"
#include <stdint.h>
#include <stdlib.h>

void *handle_make(int32_t value) {
    if (value < 0) {
        return NULL;
    }
    int32_t *payload = malloc(sizeof(*payload));
    if (payload != NULL) {
        *payload = value;
    }
    return payload;
}

int32_t handle_get(void *handle) {
    return *(int32_t *)handle;
}

void handle_set(void *handle,int32_t value) {
    *(int32_t *)handle=value;
}

void handle_close(void *handle) {
    free(handle);
}
";

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let sequence = NEXT.fetch_add(1, Ordering::Relaxed);
        let timestamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
        let root = env::temp_dir().join(format!(
            "hue-c-handles-{}-{timestamp}-{sequence}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        Self(root)
    }

    fn write(&self, path: &str, source: &str) {
        fs::write(self.0.join(path), source).unwrap();
    }

    fn run(&self, executable: &Path, args: &[&str]) -> (Output, Value) {
        let output = Command::new(executable)
            .current_dir(&self.0)
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        let report = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{error}\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output, report)
    }

    fn verify_rejected(&self, source: &str, code: &str) -> Value {
        self.write("main.hue", source);
        let cli = Path::new(env!("CARGO_BIN_EXE_hue"));
        let (status, report) = self.run(cli, &["verify", "main.hue", "--clean"]);
        assert_eq!(status.status.code(), Some(1), "{source}\n{report:#}");
        report["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .find(|diagnostic| diagnostic["code"] == code)
            .unwrap_or_else(|| panic!("expected {code}\n{source}\n{report:#}"))
            .clone()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn guarded_handle_can_be_used_through_an_alias_and_closed() {
    let fixture = Fixture::new();
    fixture.write("main.hue", &format!("{INTERFACE}{WRAPPERS}{EXERCISE}"));
    let cli = Path::new(env!("CARGO_BIN_EXE_hue"));
    let (status, report) = fixture.run(cli, &["verify", "main.hue", "--clean"]);
    assert!(status.status.success(), "{report:#}");
    assert_eq!(report["status"], "CONDITIONAL");
    let exercise = report["verification"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["function"] == "pkg::main::exercise")
        .unwrap();
    assert_eq!(exercise["summary"]["assumes_foreign_contracts"], true);
}

#[test]
fn handle_checks_reject_nullable_stale_leaked_and_escaping_addresses() {
    let fixture = Fixture::new();
    for (body, code, explanation) in [
        (
            "let h = handle_make@(1); handle_get(h);",
            "HUE-F014",
            "return null",
        ),
        (
            "let h = handle_make@(1); if h.is_null() { handle_get(h); } else { handle_close(h); }",
            "HUE-F014",
            "null on this path",
        ),
        (
            "let h = handle_make@(1); if h.is_null() { return; } let alias = h; handle_close(h); handle_get(alias);",
            "HUE-F014",
            "released",
        ),
        (
            "let h = handle_make@(1); if h.is_null() { return; } let alias = h; handle_close(h); handle_close(alias);",
            "HUE-F014",
            "released",
        ),
        (
            "let h = handle_make@(1); if h.is_null() { return; } handle_close(h); let alias = h;",
            "HUE-F014",
            "released",
        ),
        (
            "let h = handle_make@(1); if h.is_null() { return; } handle_close(h); if h.is_null() { return; }",
            "HUE-F014",
            "released",
        ),
        (
            "let h = handle_make@(1); if h.is_null() { return; } handle_get(h);",
            "HUE-F015",
            "still live",
        ),
        (
            "let h = handle_make@(1);",
            "HUE-F015",
            "may have returned a live handle",
        ),
    ] {
        let diagnostic =
            fixture.verify_rejected(&format!("{INTERFACE}\n@fn main() {{ {body} }}"), code);
        assert!(
            diagnostic["known"][0]
                .as_str()
                .unwrap()
                .contains(explanation),
            "{diagnostic:#}"
        );
        assert!(!diagnostic["required"].as_array().unwrap().is_empty());
        assert!(!diagnostic["help"].as_array().unwrap().is_empty());
        assert!(
            diagnostic["related"]
                .as_array()
                .unwrap()
                .iter()
                .any(|related| {
                    related["location"]["source_line"]
                        .as_str()
                        .is_some_and(|line| line.contains("handle_make@(1)"))
                }),
            "{diagnostic:#}"
        );
    }

    fixture.verify_rejected(
        &format!("{INTERFACE}\n@fn leak() -> ^mut () {{ handle_make@(1) }}"),
        "HUE-F015",
    );
    for expression in ["&h", "[h]"] {
        fixture.verify_rejected(
            &format!("{INTERFACE}\n@fn escape() {{ let h = handle_make@(1); let _nested = {expression}; }}"),
            "HUE-F015",
        );
    }
    fixture.verify_rejected(
        &format!(
            "{INTERFACE}\n@fn leak(some_path: bool) {{
            let h = handle_make@(1);
            if h.is_null() {{ return; }}
            if some_path {{ handle_close(h); }}
        }}"
        ),
        "HUE-F015",
    );
}

#[test]
fn handle_annotations_require_a_matching_close_function() {
    let fixture = Fixture::new();
    fixture.verify_rejected(
        &INTERFACE.replace("Acquire(handle_close)", "Acquire(handle_get)"),
        "HUE-F013",
    );
    fixture.verify_rejected(
        &format!(
            "{INTERFACE}\ntrusted ffi fn close_other(h: ^mut ()) effects: [Release(h)];
        @fn main() {{
            let h = handle_make@(1);
            if h.is_null() {{ return; }}
            close_other(h);
        }}"
        ),
        "HUE-F014",
    );
}

#[test]
fn native_backends_cannot_emit_invalid_handle_use() {
    let fixture = Fixture::new();
    fixture.write("handles.c", SOURCE);
    fixture.write("result.exe", "previous executable");
    fixture.write(
        "main.hue",
        &format!(
            "use C \"handles.c\";\n{INTERFACE}\n@fn main() -> i32 {{ let handle = handle_make@(1); handle_get(handle) }}"
        ),
    );
    let cli = Path::new(env!("CARGO_BIN_EXE_hue"));
    for backend in ["c", "cranelift"] {
        let (status, report) = fixture.run(
            cli,
            &[
                "build",
                "main.hue",
                "--out",
                "result.exe",
                "--backend",
                backend,
            ],
        );
        assert_eq!(status.status.code(), Some(1), "{report:#}");
        assert_eq!(report["diagnostics"][0]["code"], "HUE-F014", "{report:#}");
        assert!(report["native"].is_null());
        assert_eq!(
            fs::read_to_string(fixture.0.join("result.exe")).unwrap(),
            "previous executable"
        );
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang and a host C compiler"]
fn native_handles_support_success_and_null_paths_in_both_backends() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => fs::canonicalize(path).unwrap(),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to the packaged Windows hue.exe"),
    };
    let fixture = Fixture::new();
    fixture.write("handles.c", SOURCE);
    fixture.write(
        "main.hue",
        &format!("use C \"handles.c\";\n{INTERFACE}{WRAPPERS}{EXERCISE}"),
    );
    for backend in ["c", "cranelift"] {
        for release in [false, true] {
            let mut args = vec![
                "build",
                "main.hue",
                "--out",
                "result.exe",
                "--backend",
                backend,
            ];
            if release {
                args.push("--release");
            }
            let (status, report) = fixture.run(&cli, &args);
            assert!(
                status.status.success(),
                "{backend} release={release}\n{report:#}"
            );
            assert_eq!(
                Command::new(fixture.0.join("result.exe"))
                    .current_dir(&fixture.0)
                    .status()
                    .unwrap()
                    .code(),
                Some(0),
                "{backend} release={release}"
            );
        }
    }
}

#[test]
fn ordinary_handle_wrappers_require_live_protocol_and_preserve_ownership() {
    let fixture = Fixture::new();
    for body in [
        "let h = handle_make@(1); read_handle(h);",
        "let h = handle_make@(1); if h.is_null() { read_handle(h); } else { handle_close(h); }",
        "let h = handle_make@(1); if h.is_null() { return; } let alias = h; handle_close(h); read_again(alias);",
        "let h = other_make@(1); if h.is_null() { return; } read_handle(h); other_close(h);",
    ] {
        fixture.verify_rejected(&format!("{INTERFACE}{WRAPPERS} trusted ffi @fn other_make(x:i32)->^mut () effects:[Alloc, Acquire(other_close)]; trusted ffi fn other_close(h:^mut ()) effects:[Release(h)]; @fn main() {{ {body} }}"), "HUE-F014");
    }
    for body in [
        "let a=handle_make@(1);if a.is_null(){return;}let b=handle_make@(2);equal_values(a,b);",
        "let a=handle_make@(1);if a.is_null(){return;}let b=handle_make@(2);if b.is_null(){handle_close(a);return;}handle_close(b);equal_values(a,b);",
        "let a=handle_make@(1);if a.is_null(){return;}let b=other_make@(2);if b.is_null(){handle_close(a);return;}equal_values(a,b);",
        "let h=handle_make@(1);if h.is_null(){return;}different_protocols(h,h);",
        "let h=handle_make@(1);tagged(h,42);",
    ] {
        fixture.verify_rejected(&format!("{INTERFACE}{WRAPPERS} trusted ffi @fn other_make(x:i32)->^mut () effects:[Alloc, Acquire(other_close)]; trusted ffi fn other_close(h:^mut ()) effects:[Release(h)]; fn different_protocols(a:^mut (),b:^mut ()) effects:[BorrowHandle(a,handle_close),BorrowHandle(b,other_close)] {{}} @fn main() {{ {body} }}"), "HUE-F014");
    }
    for body in ["handle_close(a);", "let alias=b;handle_close(alias);", "let _escape=[a,b];"]{
        fixture.verify_rejected(&format!("{INTERFACE} fn bad(a:^mut (),b:^mut ()) effects:[BorrowHandle(a,handle_close),BorrowHandle(b,handle_close),Dealloc]{{{body}}}"),"HUE-F015");
    }
    for body in ["handle_close(h);", "let alias = h; handle_close(alias);", "let _escape = &h;", "let _escape = [h];"] {
        fixture.verify_rejected(&format!("{INTERFACE} fn bad(h:^mut ()) effects:[BorrowHandle(h, handle_close), Dealloc] {{ {body} }}"), "HUE-F015");
    }
    fixture.verify_rejected(&format!("{INTERFACE} fn bad(h:^mut ()) -> ^mut () effects:[BorrowHandle(h, handle_close)] {{ h }}"), "HUE-F013");
    fixture.verify_rejected(&format!("{INTERFACE} fn bad(h:^mut ()) -> i32 {{ handle_get(h) }}"), "HUE-F014");
    fixture.verify_rejected(&format!("{INTERFACE} fn bad(h:^mut (), other:^mut ()) effects:[BorrowHandle(h, handle_close)] {{}}"), "HUE-F013");
    fixture.verify_rejected(&format!("{INTERFACE} fn bad(h:^mut ()) effects:[BorrowHandle(h, handle_get)] {{}}"), "HUE-F013");
    fixture.verify_rejected(&format!("{INTERFACE}{WRAPPERS} @fn main() {{ let h = handle_make@(1); if h.is_null() {{ return; }} read_handle(h); }}"), "HUE-F015");
    // No-op wrappers are independently checked but still have a caller
    // obligation; they must not become arbitrary native callback targets.
    fixture.verify_rejected(&format!("{INTERFACE} trusted ffi fn invoke(cb:fn(^mut ())->i32)->i32 effects:[Call(cb)]; fn noop(h:^mut ())->i32 effects:[BorrowHandle(h,handle_close)] {{0}} fn main()->i32 {{invoke(noop)}}"), "HUE-F012");
}

#[test]
fn edited_wrapper_cannot_reuse_stale_verification() {
    let fixture = Fixture::new();
    let cli = Path::new(env!("CARGO_BIN_EXE_hue"));
    fixture.write("main.hue", &format!("{INTERFACE}{WRAPPERS}{EXERCISE}"));
    let (status, report) = fixture.run(cli, &["verify", "main.hue", "--audit"]);
    assert!(status.status.success(), "{report:#}");
    let wrapper = report["audit"]["functions"].as_array().unwrap().iter()
        .find(|f| f["function"].as_str().unwrap().ends_with("::read_handle")).unwrap();
    assert_eq!(wrapper["checked_effects"]["handle_borrows"][0]["closer_name"], "pkg::main::handle_close");
    let (status, report) = fixture.run(cli, &["verify", "main.hue"]);
    assert!(status.status.success(), "{report:#}");
    fixture.write("main.hue", &format!("{INTERFACE}{}{EXERCISE}", WRAPPERS.replace("handle_get(alias)", "handle_close(alias); 0")));
    let (status, report) = fixture.run(cli, &["verify", "main.hue"]);
    assert_eq!(status.status.code(), Some(1), "{report:#}");
    assert!(report["diagnostics"].as_array().unwrap().iter().any(|d| d["code"] == "HUE-F015"), "{report:#}");
}

#[test]
fn edited_generic_handle_contract_rejects_old_caller_even_when_body_unchanged() {
    use hue::{Session,Settings};
    let fixture=Fixture::new();
    let source=format!("{INTERFACE} trusted ffi fn other_close(h:^mut ()) effects:[Release(h)]; fn tagged_pair<T:Copy>(a:^mut (),b:^mut (),value:T)->T effects:[BorrowHandle(a,handle_close),BorrowHandle(b,handle_close)] {{value}} @fn main()->i32{{let h=handle_make@(1);if h.is_null(){{return 1;}}let result=tagged_pair(h,h,42);handle_close(h);if result==42{{0}}else{{2}}}}");
    let path=fixture.0.join("main.hue");
    fixture.write("main.hue",&source);
    let mut session=Session::default();
    let first=session.check(&path,Settings::default());
    assert!(first.diagnostics.is_empty(),"{:?}",first.diagnostics);
    let repeat=session.check(&path,Settings::default());
    assert!(repeat.diagnostics.is_empty(),"{:?}",repeat.diagnostics);
    // The types, body, caller and closer definitions are identical.
    fixture.write("main.hue",&source.replace("BorrowHandle(b,handle_close)","BorrowHandle(b,other_close)"));
    let warm=session.check(&path,Settings::default());
    let cold=Session::one_shot().check(&path,Settings::default());
    assert_eq!(warm.diagnostics,cold.diagnostics);
    assert!(cold.diagnostics.iter().any(|d|d.code=="HUE-F014"),"{:?}",cold.diagnostics);
}

#[test]
fn potential_native_handle_aliases_do_not_supply_distinct_address_proofs(){
    let fixture=Fixture::new();
    let cli=Path::new(env!("CARGO_BIN_EXE_hue"));
    for assertion in ["a!=b", "Disjoint(a,1,b,1)"] {
        fixture.write("main.hue",&format!("{INTERFACE} fn bad(a:^mut (),b:^mut ()) effects:[BorrowHandle(a,handle_close),BorrowHandle(b,handle_close)]{{ #[assert({assertion})]; }}"));
        let (status,report)=fixture.run(cli,&["verify","main.hue","--clean"]);
        assert_eq!(status.status.code(),Some(1),"{assertion}: {report:#}");
    }
}

#[test]
fn allocation_marker_is_the_single_permission_on_native_signatures() {
    let fixture=Fixture::new();
    let cli=Path::new(env!("CARGO_BIN_EXE_hue"));
    let source=r#"
        trusted ffi @fn handle_make(value:i32)->^mut ()
            effects:[Acquire(handle_close)];
        trusted ffi @fn handle_get(handle:^mut ())->i32
            effects:[BorrowHandle(handle,handle_close)];
        trusted ffi fn handle_close(handle:^mut ())
            effects:[Release(handle)];
        @fn read(handle:^mut ())->i32
            effects:[BorrowHandle(handle,handle_close)] {
            handle_get@(handle)
        }
        @fn main()->i32 {
            let h=handle_make@(42);
            if h.is_null(){return 1;}
            let n=read@(h);
            handle_close(h);
            if n==42 {0} else {2}
        }
    "#;
    fixture.write("main.hue",source);
    let (status, report)=fixture.run(cli,&["verify","main.hue","--clean","--audit"]);
    assert!(status.status.success(),"{report:#}");
    assert_eq!(report["status"],"CONDITIONAL");
    let audit=report["audit"]["functions"].as_array().unwrap();
    let read=audit.iter().find(|row| row["function"]=="pkg::main::read" || row["name"]=="pkg::main::read").unwrap();
    assert_eq!(read["checked_effects"]["allocates"],true,"{read:#}");
    let legacy=source.replace("effects:[Acquire","effects:[Alloc,Acquire").replace("effects:[BorrowHandle","effects:[Alloc,BorrowHandle");
    fixture.write("main.hue",&legacy);
    let (status, report)=fixture.run(cli,&["verify","main.hue","--audit"]);
    assert!(status.status.success(),"{report:#}");
    for wrong in [
        source.replace("trusted ffi @fn handle_get","trusted ffi fn handle_get").replace("effects:[BorrowHandle(handle,handle_close)];","effects:[Alloc,BorrowHandle(handle,handle_close)];"),
        source.replace("@fn read(handle","fn read(handle").replace("effects:[BorrowHandle(handle,handle_close)] {","effects:[Alloc,BorrowHandle(handle,handle_close)] {"),
    ] {
        fixture.verify_rejected(&wrong,"HUE-F008");
    }
    fixture.verify_rejected(&source.replace("let n=read@(h)","let n=read(h)"),"HUE-T018");
    fixture.verify_rejected(&source.replace("handle_close(h);",""),"HUE-F015");
}
