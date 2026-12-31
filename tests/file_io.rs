use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::UNIX_EPOCH,
};

// The native Apple ARM64 C backend is supported; Cranelift remains a tested
// Windows/Linux host backend. Keep every existing case on both where supported.
fn native_backends() -> impl Iterator<Item = &'static str> {
    ["c", "cranelift"].into_iter().filter(|backend| {
        !cfg!(all(target_os = "macos", target_arch = "aarch64")) || *backend == "c"
    })
}

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        Self::at(UNIX_EPOCH.elapsed().unwrap().as_nanos())
    }

    fn at(tick: u128) -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!("hue-fs-{}-{tick}-{id}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, file: &str, data: impl AsRef<[u8]>) {
        fs::write(self.0.join(file), data).unwrap();
    }

    fn cli(&self, executable: &Path, args: &[&str]) -> (Output, Value) {
        let output = Command::new(executable)
            .current_dir(&self.0)
            .args(args)
            .arg("--json")
            .output()
            .unwrap();
        let report = serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{error}\n{}\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        });
        (output, report)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn same_tick_workspaces_keep_independent_sources() {
    let tick = UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let first = Workspace::at(tick);
    let second = Workspace::at(tick);
    first.write("main.hue", "first");
    second.write("main.hue", "second");
    assert_eq!(
        fs::read_to_string(first.0.join("main.hue")).unwrap(),
        "first"
    );
    drop(first);
    assert_eq!(
        fs::read_to_string(second.0.join("main.hue")).unwrap(),
        "second"
    );
}

#[test]
fn file_handles_require_a_null_guard_and_a_close_on_each_return() {
    let workspace = Workspace::new();
    let cli = Path::new(env!("CARGO_BIN_EXE_hue"));
    for (body, code) in [
        ("File::close(file);", "HUE-F014"),
        ("if file.is_null() { return; }", "HUE-F015"),
        (
            "if file.is_null() { return; } let alias = file; File::close(file); File::close(alias);",
            "HUE-F014",
        ),
    ] {
        workspace.write(
            "main.hue",
            format!(
                r#"
            use std::fs::File;
            use std::ffi::CStr;
            @fn main() {{
                let mut status: i32 = 0;
                let file = File::open@(CStr::literal("fixture.bin"), 0, &mut status);
                {body}
            }}
        "#
            ),
        );
        let (output, report) = workspace.cli(cli, &["verify", "main.hue", "--clean"]);
        assert_eq!(output.status.code(), Some(1), "{report:#}");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["code"] == code),
            "{report:#}"
        );
    }
}

#[test]
fn file_read_count_is_a_length_bound_but_not_a_valid_index() {
    let workspace = Workspace::new();
    workspace.write(
        "main.hue",
        r#"
use std::fs::File;
use std::ffi::CStr;

@fn main() {
    let mut status: i32 = 0;
    let file = File::open@(CStr::literal("fixture.bin"), 0, &mut status);
    if file.is_null() { return; }
    let mut data: [u8; 2] = [0, 0];
    let count = File::read@(file, &mut data, &mut status);
    File::close(file);
    #[assert(count <= data.len())];
    let wrong = data[count];
}
"#,
    );
    let (output, report) = workspace.cli(
        Path::new(env!("CARGO_BIN_EXE_hue")),
        &["verify", "main.hue", "--clean"],
    );
    assert_eq!(output.status.code(), Some(1), "{report:#}");
    let errors = report["diagnostics"].as_array().unwrap();
    assert_eq!(errors.len(), 1, "{report:#}");
    assert_eq!(errors[0]["code"], "HUE-M001", "{report:#}");
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang and a host C compiler"]
fn file_io_runs_on_the_c_and_cranelift_backends() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => PathBuf::from(path),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to the packaged Windows hue.exe"),
    };
    let cli = fs::canonicalize(cli).unwrap();
    let workspace = Workspace::new();
    workspace.write("main.hue", SOURCE);
    workspace.write("empty.bin", []);
    workspace.write("large.bin", vec![0x7b; 1024 * 1024]);
    fs::create_dir(workspace.0.join("dir")).unwrap();
    workspace.write("dir/named.dat", [3]);
    for backend in native_backends() {
        for release in [false, true] {
            let name = format!("{backend}-{release}.exe");
            let mut args = vec![
                "build",
                "main.hue",
                "--backend",
                backend,
                "--out",
                &name,
                "--clean",
            ];
            if release {
                args.push("--release");
            }
            let (output, report) = workspace.cli(&cli, &args);
            assert!(
                output.status.success(),
                "{backend}, release={release}\n{report:#}"
            );
            let run = Command::new(workspace.0.join(name))
                .current_dir(&workspace.0)
                .status()
                .unwrap();
            assert_eq!(run.code(), Some(0), "{backend}, release={release}");
            assert_eq!(
                fs::read(workspace.0.join("byte data élán.bin")).unwrap(),
                [1, 2, 3, 4]
            );
        }
    }
}

#[test]
fn async_file_cancel_does_not_release_the_handle() {
    let workspace = Workspace::new();
    let cli = Path::new(env!("CARGO_BIN_EXE_hue"));
    for (body, code) in [
        ("request_cancel(read);", "HUE-F015"),
        ("close_read(read); request_cancel(read);", "HUE-F014"),
    ] {
        workspace.write(
            "main.hue",
            format!(
                r#"
                use std::ffi::CStr;
                use std::fs::async_io::{{start_read, request_cancel, close_read}};

                @fn main() {{
                    let mut status: i32 = 0;
                    let read = start_read@(CStr::literal("fixture.bin"), 4, &mut status);
                    if read.is_null() {{ return; }}
                    {body}
                }}
                "#,
            ),
        );
        let (output, report) = workspace.cli(cli, &["verify", "main.hue", "--clean"]);
        assert_eq!(output.status.code(), Some(1), "{report:#}");
        assert!(
            report["diagnostics"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["code"] == code),
            "{report:#}"
        );
    }
}

#[test]
#[ignore = "requires packaged Windows Hue or Unix Clang and a host C compiler"]
fn async_file_reads_publish_before_copy_or_confirming_cancel() {
    let cli = match env::var_os("HUE_TEST_PORTABLE_CLI") {
        Some(path) => PathBuf::from(path),
        None if !cfg!(windows) => PathBuf::from(env!("CARGO_BIN_EXE_hue")),
        None => panic!("set HUE_TEST_PORTABLE_CLI to the packaged Windows hue.exe"),
    };
    let cli = fs::canonicalize(cli).unwrap();
    let workspace = Workspace::new();
    fs::create_dir(workspace.0.join("fs")).unwrap();
    fs::create_dir(workspace.0.join("thread")).unwrap();
    workspace.write(
        "fs/async_read.c",
        include_str!("../std/src/fs/async_read.c"),
    );
    workspace.write("thread/host.h", include_str!("../std/src/thread/host.h"));
    workspace.write("pause.c", THREAD_PAUSE);
    workspace.write("probe.c", DELAYED_READ_PROBE);
    workspace.write("fixture.bin", b"abcdef");

    for (mode, source) in [("file", ASYNC_FILE), ("cancel", DELAYED_READ)] {
        workspace.write("main.hue", source);
        for backend in native_backends() {
            let name = format!("{mode}-{backend}.exe");
            let (output, report) = workspace.cli(
                &cli,
                &[
                    "build",
                    "main.hue",
                    "--backend",
                    backend,
                    "--out",
                    &name,
                    "--release",
                    "--clean",
                ],
            );
            assert!(output.status.success(), "{mode}, {backend}\n{report:#}");
            let run = Command::new(workspace.0.join(name))
                .current_dir(&workspace.0)
                .status()
                .unwrap();
            assert_eq!(run.code(), Some(0), "{mode}, {backend}");
        }
    }
}

const ASYNC_FILE: &str = r#"
use std::ffi::CStr;
use std::fs::{capacity_exceeded, not_found};
use std::fs::async_io::{start_read, poll_read, request_cancel, close_read, pending, destination_too_small};
use C "pause.c";

trusted ffi fn test_pause() effects: [];

@fn main() -> i32 {
    let mut status: i32 = 0;
    let missing = start_read@(CStr::literal("missing.bin"), 4, &mut status);
    if !missing.is_null() {
        close_read(missing);
        return 1;
    }
    if status != not_found() { return 2; }
    let read = start_read@(CStr::literal("fixture.bin"), 4, &mut status);
    if read.is_null() { return 3; }

    let mut short: [u8; 1] = [99];
    let mut count = poll_read(read, &mut short, &mut status);
    let mut attempts = 0;
    while status == pending() && attempts < 10 {
        test_pause();
        count = poll_read(read, &mut short, &mut status);
        attempts += 1;
    }
    if count != 0 || status != destination_too_small() || short[0] != 99 {
        close_read(read);
        return 4;
    }
    let mut out: [u8; 5] = [0, 0, 0, 0, 99];
    let got = poll_read(read, &mut out, &mut status);
    #[assert(got <= out.len())];
    let requested = request_cancel(read);
    close_read(read);
    if got != 4 || status != capacity_exceeded() || requested != 0 { return 5; }
    if out[0] != 97 || out[1] != 98 || out[2] != 99 || out[3] != 100 || out[4] != 99 { return 6; }
    0
}
"#;

const THREAD_PAUSE: &str = r#"
#define _POSIX_C_SOURCE 200809L
#ifdef _WIN32
#include <windows.h>
void test_pause(void) { Sleep(20); }
#else
#include <time.h>
void test_pause(void) {
    const struct timespec wait = {0, 20000000L};
    nanosleep(&wait, 0);
}
#endif
"#;

const DELAYED_READ: &str = r#"
use C "fs/async_read.c";
use C "probe.c";
use C "pause.c";

trusted ffi @fn test_delayed_read() -> i32 effects: [Alloc, Dealloc];
@fn main() -> i32 { test_delayed_read@() }
"#;

const DELAYED_READ_PROBE: &str = r#"
#include <stdatomic.h>
#include <stdbool.h>
#include <stdint.h>

void test_pause(void);
void *hue_fs_async_start_read(const char *, uint64_t, int32_t *);
uint64_t hue_fs_async_poll_read(void *, uint8_t *, uint64_t, int32_t *);
uint8_t hue_fs_async_request_cancel(void *);
void hue_fs_async_close_read(void *);

static _Atomic bool entered, finish, wrote, closed;
static int file;

void *hue_fs_open(const char *path, int32_t buffered, int32_t *status) {
    (void)path;
    (void)buffered;
    *status = 0;
    return &file;
}

uint64_t hue_fs_read_all_into(void *handle, uint8_t *out, uint64_t capacity, int32_t *status) {
    (void)handle;
    atomic_store(&entered, true);
    while (!atomic_load(&finish)) {
        test_pause();
    }
    if (capacity != 1) {
        *status = 5;
        return 0;
    }
    out[0] = 42;
    *status = 0;
    atomic_store(&wrote, true);
    return 1;
}

void hue_fs_close(void *handle) {
    (void)handle;
    atomic_store(&closed, true);
}

int32_t test_delayed_read(void) {
    int32_t status;
    uint8_t out[] = {99};
    void *read = hue_fs_async_start_read("delayed", 1, &status);
    if (!read) {
        return 1;
    }
    for (int i = 0; i < 100 && !atomic_load(&entered); ++i) {
        test_pause();
    }
    int32_t error = 0;
    if (!atomic_load(&entered) || hue_fs_async_request_cancel(read) != 1) {
        error = 2;
    } else if (hue_fs_async_poll_read(read, out, 1, &status) != 0 || status != 8 || out[0] != 99) {
        error = 3;
    }
    atomic_store(&finish, true);
    if (!error) {
        uint64_t count = 0;
        for (int i = 0; i < 100; ++i) {
            count = hue_fs_async_poll_read(read, out, 1, &status);
            if (status != 8) break;
            test_pause();
        }
        if (count != 0 || status != 9 || out[0] != 99 || !atomic_load(&wrote) || !atomic_load(&closed)) {
            error = 4;
        }
    }
    hue_fs_async_close_read(read);
    return error;
}
"#;

const SOURCE: &str = r#"
use std::ffi::CStr;
use std::fs::Directory;
use std::fs::File;
use std::fs::FileMetadata;
use std::fs::capacity_exceeded;
use std::fs::end_of_file;
use std::fs::invalid_input;
use std::fs::not_found;
use std::fs::ok;

@fn bulk() -> i32 {
    let path = CStr::literal("byte data élán.bin");
    let data: [u8; 4] = [1, 2, 3, 4];
    let saved = File::write_all@(path, &data);
    if saved.status != ok() || saved.bytes != 4 { return 1; }
    let mut loaded: [u8; 4] = [0, 0, 0, 0];
    let read = File::read_all@(path, &mut loaded);
    if read.status != ok() || read.bytes != 4 || loaded[3] != 4 { return 2; }
    let mut short: [u8; 2] = [0, 0];
    let too_big = File::read_all@(path, &mut short);
    if too_big.status != capacity_exceeded() || too_big.bytes != 2 { return 3; }
    let missing = File::read_all@(CStr::literal("missing.bin"), &mut short);
    if missing.status != not_found() || missing.bytes != 0 { return 4; }
    let empty = File::read_all@(CStr::literal("empty.bin"), &mut short);
    if empty.status != ok() || empty.bytes != 0 { return 5; }
    let mut zero: [u8; 0] = [];
    let empty_into_zero = File::read_all@(CStr::literal("empty.bin"), &mut zero);
    if empty_into_zero.status != ok() || empty_into_zero.bytes != 0 { return 16; }
    let full_into_zero = File::read_all@(path, &mut zero);
    if full_into_zero.status != capacity_exceeded() || full_into_zero.bytes != 0 { return 17; }
    let empty_write = File::write_all@(CStr::literal("created-empty.bin"), &zero);
    if empty_write.status != ok() || empty_write.bytes != 0 { return 18; }
    0
}

@fn seek_and_partial_read() -> i32 {
    let mut status: i32 = 0;
    let file = File::open@(CStr::literal("large.bin"), 0, &mut status);
    if file.is_null() { return 6; }
    let length = File::size(file, &mut status);
    if length != 1048576 || status != ok() {
        File::close(file);
        return 7;
    }
    let mut info = FileMetadata { bytes: 0, modified_seconds: 0, kind: 0 };
    let metadata = File::metadata(file, &mut info);
    if metadata != ok() || info.bytes != length || info.kind != 1 {
        File::close(file);
        return 15;
    }
    let moved = File::seek@(file, -2, 2);
    if moved != ok() {
        File::close(file);
        return 8;
    }
    let position = File::position(file, &mut status);
    if position != 1048574 || status != ok() {
        File::close(file);
        return 9;
    }
    let mut data: [u8; 4] = [0, 0, 0, 0];
    let attempted = File::write@(file, &data, &mut status);
    if attempted != 0 || status != invalid_input() {
        File::close(file);
        return 19;
    }
    let count = File::read@(file, &mut data, &mut status);
    File::close(file);
    #[assert(count <= data.len())];
    if count != 2 || status != end_of_file() || data[0] != 123 || data[1] != 123 { return 10; }
    0
}

@fn directory() -> i32 {
    let mut status: i32 = 0;
    let dir = Directory::open@(CStr::literal("dir"), &mut status);
    if dir.is_null() { return 11; }
    let mut short: [u8; 1] = [0];
    let limited = Directory::next@(dir, &mut short, &mut status);
    if limited != 0 || status != capacity_exceeded() {
        Directory::close(dir);
        return 12;
    }
    let mut data: [u8; 9] = [0, 0, 0, 0, 0, 0, 0, 0, 0];
    let count = Directory::next@(dir, &mut data, &mut status);
    if status != ok() || count != 9 || data[0] != 110 || data[8] != 116 {
        Directory::close(dir);
        return 13;
    }
    let end = Directory::next@(dir, &mut data, &mut status);
    Directory::close(dir);
    if end != 0 || status != end_of_file() { return 14; }
    0
}

@fn main() -> i32 {
    let a = bulk@();
    if a != 0 { return a; }
    let b = seek_and_partial_read@();
    if b != 0 { return b; }
    directory@()
}
"#;

const STREAM_IO_SOURCE:&str=r#"
use std::fs::File;
use std::fs;
use std::ffi::CStr;
@fn main()->i32 {
    let mut status:i32=0;
    let input=File::open@(CStr::literal("stream.bin"),fs::buffered(),&mut status);
    if input.is_null(){return 1;}
    let mut out:[u8;4]=[99,99,99,99];
    let count=File::read_until@(input,10,out[0..0],&mut status);
    if count!=0 || status!=fs::capacity_exceeded(){File::close(input);return 2;}
    let count=File::read_until@(input,10,out[0..2],&mut status);
    if count!=2 || status!=fs::ok() || out[0]!=65 || out[1]!=10 || out[2]!=99 || out[3]!=99{File::close(input);return 3;}
    let count=File::read_until@(input,10,out[0..2],&mut status);
    if count!=2 || status!=fs::capacity_exceeded() || out[0]!=66 || out[1]!=67{File::close(input);return 4;}
    let count=File::read_until@(input,10,&mut out,&mut status);
    if count!=2 || status!=fs::ok() || out[0]!=68 || out[1]!=10{File::close(input);return 5;}
    let count=File::read_exact@(input,out[0..2],&mut status);
    if count!=2 || status!=fs::ok() || out[0]!=0 || out[1]!=255{File::close(input);return 6;}
    let count=File::read_exact@(input,&mut out,&mut status);
    if count!=1 || status!=fs::end_of_file() || out[0]!=90 || out[1]!=255 || out[2]!=99{File::close(input);return 7;}
    let count=File::read_exact@(input,out[0..0],&mut status);
    if count!=0 || status!=fs::ok(){File::close(input);return 8;}
    let count=File::write_all_bytes@(input,&out,&mut status);
    if count!=0 || status!=fs::invalid_input(){File::close(input);return 9;}
    if File::seek@(input,0,fs::from_start())!=fs::ok(){File::close(input);return 16;}
    let count=File::read_until@(input,0,&mut out,&mut status);
    if count!=4 || status!=fs::capacity_exceeded() || out[0]!=65 || out[1]!=10 || out[2]!=66 || out[3]!=67{File::close(input);return 17;}
    let count=File::read_until@(input,0,&mut out,&mut status);
    if count!=3 || status!=fs::ok() || out[0]!=68 || out[1]!=10 || out[2]!=0 || out[3]!=67{File::close(input);return 18;}
    let count=File::read_until@(input,0,&mut out,&mut status);
    if count!=2 || status!=fs::end_of_file() || out[0]!=255 || out[1]!=90 || out[2]!=0{File::close(input);return 19;}
    File::close(input);
    let output=File::create@(CStr::literal("output.bin"),fs::unbuffered(),&mut status);
    if output.is_null(){return 10;}
    let count=File::read_exact@(output,&mut out,&mut status);
    if count!=0 || status!=fs::invalid_input(){File::close(output);return 11;}
    let count=File::read_until@(output,10,&mut out,&mut status);
    if count!=0 || status!=fs::invalid_input(){File::close(output);return 12;}
    let data:[u8;4]=[1,2,0,255];
    let count=File::write_all_bytes@(output,&data,&mut status);
    if count!=4 || status!=fs::ok(){File::close(output);return 13;}
    let count=File::write_all_bytes@(output,data[1..3],&mut status);
    if count!=2 || status!=fs::ok(){File::close(output);return 14;}
    if File::flush@(output)!=fs::ok(){File::close(output);return 15;}
    File::close(output);0
}
"#;
#[test]
fn stream_io_bounds_and_handle_lifetimes_are_checked(){
    let w=Workspace::new();let cli=Path::new(env!("CARGO_BIN_EXE_hue"));w.write("main.hue",STREAM_IO_SOURCE);
    let (out,report)=w.cli(cli,&["verify","main.hue","--clean"]);assert!(out.status.success(),"{report:#}");
    for body in ["let n=File::read_exact@(file,&mut data,&mut status);", "if file.is_null(){return;} File::close(file); let n=File::read_until@(file,10,&mut data,&mut status);"]{
        w.write("main.hue",format!("use std::fs::File; use std::ffi::CStr; @fn main(){{let mut status:i32=0;let file=File::open@(CStr::literal(\"stream.bin\"),0,&mut status);let mut data:[u8;2]=[0,0];{body}}}"));let (out,report)=w.cli(cli,&["verify","main.hue","--clean"]);assert!(!out.status.success(),"{report:#}");assert!(report["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-F014"),"{report:#}");
    }
}
#[test]
#[ignore="requires packaged Windows Hue or Unix Clang and a host C compiler"]
fn streaming_file_io_runs_on_both_native_backends(){
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));let cli=fs::canonicalize(cli).unwrap();let w=Workspace::new();w.write("main.hue",STREAM_IO_SOURCE);w.write("stream.bin",[65,10,66,67,68,10,0,255,90]);
    for backend in native_backends() {for release in [false,true]{let name=format!("{backend}-{release}.exe");let mut args=vec!["build","main.hue","--backend",backend,"--out",name.as_str(),"--clean"];if release{args.push("--release");}let (out,report)=w.cli(&cli,&args);assert!(out.status.success(),"{report:#}");let run=Command::new(w.0.join(name)).current_dir(&w.0).status().unwrap();assert_eq!(run.code(),Some(0),"{backend} {release}");assert_eq!(fs::read(w.0.join("output.bin")).unwrap(),[1,2,0,255,2,0]);}}
}

const RENAME_SOURCE:&str=r#"
use std::fs;
use std::ffi::CStr;
@fn main()->i32{
    if fs::rename_no_replace@(CStr::literal("sourcé.bin"),CStr::literal("dest.bin"))!=fs::already_exists(){return 1;}
    let mut out:[u8;4]=[0,0,0,0];
    let a=fs::read_all@(CStr::literal("sourcé.bin"),&mut out);if a.status!=fs::ok()||a.bytes!=2||out[0]!=1||out[1]!=2{return 2;}
    let b=fs::read_all@(CStr::literal("dest.bin"),&mut out);if b.status!=fs::ok()||b.bytes!=3||out[0]!=7||out[2]!=9{return 3;}
    if fs::rename_no_replace@(CStr::literal("sourcé.bin"),CStr::literal("new.bin"))!=fs::ok(){return 4;}
    let mut info=fs::FileMetadata{bytes:0,modified_seconds:0,kind:0};
    if fs::path_metadata@(CStr::literal("sourcé.bin"),&mut info)!=fs::not_found(){return 5;}
    if fs::rename_replace@(CStr::literal("new.bin"),CStr::literal("dest.bin"))!=fs::ok(){return 6;}
    let b=fs::read_all@(CStr::literal("dest.bin"),&mut out);if b.status!=fs::ok()||b.bytes!=2||out[0]!=1||out[1]!=2{return 7;}
    if fs::path_metadata@(CStr::literal("new.bin"),&mut info)!=fs::not_found(){return 8;}
    if fs::rename_no_replace@(CStr::literal("old_dir"),CStr::literal("new_dir"))!=fs::ok(){return 9;}
    if fs::path_metadata@(CStr::literal("new_dir"),&mut info)!=fs::ok(){return 10;}
    if info.kind!=2{return 11;}
    if fs::rename_replace@(CStr::literal(""),CStr::literal("dest.bin"))!=fs::invalid_input(){return 12;}
    if fs::rename_no_replace@(CStr::literal("absent.bin"),CStr::literal("other.bin"))!=fs::not_found(){return 13;}
    0
}
"#;
#[test]
fn native_rename_policy_declarations_verify(){let w=Workspace::new();w.write("main.hue",RENAME_SOURCE);let (out,report)=w.cli(Path::new(env!("CARGO_BIN_EXE_hue")),&["verify","main.hue","--clean"]);assert!(out.status.success(),"{report:#}");}
#[test]
#[ignore="requires packaged Windows Hue or Unix Clang and a host C compiler"]
fn native_rename_policies_preserve_or_replace_named_paths(){
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));let cli=fs::canonicalize(cli).unwrap();
    for backend in native_backends(){for release in [false,true]{let w=Workspace::new();w.write("main.hue",RENAME_SOURCE);w.write("sourcé.bin",[1,2]);w.write("dest.bin",[7,8,9]);fs::create_dir(w.0.join("old_dir")).unwrap();w.write("old_dir/child.bin",[4,5]);let name=format!("{backend}-{release}.exe");let mut args=vec!["build","main.hue","--backend",backend,"--out",name.as_str(),"--clean"];if release{args.push("--release");}let (out,report)=w.cli(&cli,&args);assert!(out.status.success(),"{report:#}");let run=Command::new(w.0.join(name)).current_dir(&w.0).status().unwrap();assert_eq!(run.code(),Some(0),"{backend} {release}");assert_eq!(fs::read(w.0.join("dest.bin")).unwrap(),[1,2]);assert_eq!(fs::read(w.0.join("new_dir/child.bin")).unwrap(),[4,5]);assert!(!w.0.join("sourcé.bin").exists()&&!w.0.join("new.bin").exists()&&!w.0.join("old_dir").exists()&&!w.0.join("other.bin").exists());}}
}

const CREATE_NEW_SOURCE:&str=r#"
use std::fs;
use std::fs::File;
use std::ffi::CStr;
@fn main()->i32 {
    let mut status:i32=0;
    let file=File::create_new@(CStr::literal("existing.bin"),fs::buffered(),&mut status);
    if !file.is_null(){File::close(file);return 1;}
    if status!=fs::already_exists(){return 2;}
    let file=File::create_new@(CStr::literal(""),fs::buffered(),&mut status);
    if !file.is_null(){File::close(file);return 3;}
    if status!=fs::invalid_input(){return 4;}
    let file=File::create_new@(CStr::literal("invalid.bin"),2,&mut status);
    if !file.is_null(){File::close(file);return 5;}
    if status!=fs::invalid_input(){return 6;}
    let file=File::create_new@(CStr::literal("new_é.bin"),fs::unbuffered(),&mut status);
    if file.is_null(){return 7;}
    let data:[u8;3]=[12,0,255];
    let count=File::write_all_bytes@(file,&data,&mut status);
    if count!=3||status!=fs::ok(){File::close(file);return 8;}
    if File::flush@(file)!=fs::ok(){File::close(file);return 9;}
    File::close(file);
    let file=File::create_new@(CStr::literal("new_é.bin"),fs::buffered(),&mut status);
    if !file.is_null(){File::close(file);return 10;}
    if status!=fs::already_exists(){return 11;}
    0
}
"#;
#[test]
fn exclusive_file_creation_declarations_verify(){
    let w=Workspace::new();w.write("main.hue",CREATE_NEW_SOURCE);
    let (out,report)=w.cli(Path::new(env!("CARGO_BIN_EXE_hue")),&["verify","main.hue","--clean"]);
    assert!(out.status.success(),"{report:#}");
}
#[test]
#[ignore="requires packaged Windows Hue or Unix Clang and a host C compiler"]
fn exclusive_file_creation_never_truncates(){
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));let cli=fs::canonicalize(cli).unwrap();
    for backend in native_backends(){for release in [false,true]{
        let w=Workspace::new();w.write("main.hue",CREATE_NEW_SOURCE);w.write("existing.bin",[1,2,3,4]);
        let name=format!("{backend}-{release}.exe");let mut args=vec!["build","main.hue","--backend",backend,"--out",name.as_str(),"--clean"];if release{args.push("--release");}
        let (out,report)=w.cli(&cli,&args);assert!(out.status.success(),"{report:#}");
        let run=Command::new(w.0.join(&name)).current_dir(&w.0).status().unwrap();assert_eq!(run.code(),Some(0),"{backend} {release}");
        assert_eq!(fs::read(w.0.join("existing.bin")).unwrap(),[1,2,3,4]);
        assert_eq!(fs::read(w.0.join("new_é.bin")).unwrap(),[12,0,255]);
        assert!(!w.0.join("invalid.bin").exists());
        w.write("main.hue",r#"
use std::fs; use std::fs::File; use std::ffi::CStr;
@fn main()->i32 {
    let mut status:i32=0;
    let file=File::create_new@(CStr::literal("race.bin"),fs::buffered(),&mut status);
    if file.is_null(){if status==fs::already_exists(){return 1;}return 2;}
    let data:[u8;2]=[42,99];
    let n=File::write_all_bytes@(file,&data,&mut status);
    if n!=2||status!=fs::ok(){File::close(file);return 3;}
    if File::flush@(file)!=fs::ok(){File::close(file);return 4;}
    File::close(file);0
}
"#);
        let (out,report)=w.cli(&cli,&args);assert!(out.status.success(),"{report:#}");
        let mut children:Vec<_>=(0..8).map(|_|Command::new(w.0.join(format!("{backend}-{release}.exe"))).current_dir(&w.0).spawn().unwrap()).collect();
        let codes:Vec<_>=children.iter_mut().map(|child|child.wait().unwrap().code().unwrap()).collect();
        assert_eq!(codes.iter().filter(|&&c|c==0).count(),1,"{codes:?}");
        assert_eq!(codes.iter().filter(|&&c|c==1).count(),7,"{codes:?}");
        assert_eq!(fs::read(w.0.join("race.bin")).unwrap(),[42,99]);
    }}
}

const DYNAMIC_PATH_SOURCE:&str=r#"
use std::fs; use std::fs::File;
@fn main()->i32{
    let path:string="dynamic name é.bin";
    let data:[u8;4]=[42,0,255,3];
    let saved=File::write_all_path@(path.bytes(),&data);
    if saved.status!=fs::ok()||saved.bytes!=4{return 1;}
    let mut out:[u8;5]=[99,99,99,99,99];
    let read=File::read_all_path@(path.bytes(),&mut out);
    if read.status!=fs::ok()||read.bytes!=4||out[0]!=42||out[1]!=0||out[2]!=255||out[4]!=99{return 2;}
    let mut status:i32=0;
    let file=File::create_new_path@(path.bytes(),fs::buffered(),&mut status);
    if !file.is_null(){File::close(file);return 3;}
    if status!=fs::already_exists(){return 4;}
    let bad:[u8;5]=[97,46,0,98,99];
    let rejected=File::write_all_path@(&bad,&data);
    if rejected.status!=fs::invalid_input()||rejected.bytes!=0{return 5;}
    let rejected=File::read_all_path@(bad[0..0],&mut out);
    if rejected.status!=fs::invalid_input()||rejected.bytes!=0{return 6;}
    let missing:string="missing path.bin";
    let rejected=File::read_all_path@(missing.bytes(),&mut out);
    if rejected.status!=fs::not_found()||rejected.bytes!=0{return 7;}
    let new_path:string="exclusive dynamic.bin";
    let file=File::create_new_path@(new_path.bytes(),fs::buffered(),&mut status);
    if file.is_null(){return 8;}
    let count=File::write_all_bytes@(file,&data,&mut status);
    if count!=4||status!=fs::ok(){File::close(file);return 9;}
    if File::flush@(file)!=fs::ok(){File::close(file);return 10;}
    File::close(file);
    0
}
"#;
#[test]
fn dynamic_paths_and_json_cli_verify(){
    let w=Workspace::new();w.write("main.hue",DYNAMIC_PATH_SOURCE);
    let cli=Path::new(env!("CARGO_BIN_EXE_hue"));
    let (out,report)=w.cli(cli,&["verify","main.hue","--clean"]);assert!(out.status.success(),"{}",report["diagnostics"]);
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/json_validate_cli/main.hue");
    let (out,report)=w.cli(cli,&["verify",source.to_str().unwrap(),"--deny-unchecked","--clean"]);assert!(out.status.success(),"{}",report["diagnostics"]);
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn dynamic_paths_and_json_cli_run_on_both_backends(){
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));let cli=fs::canonicalize(cli).unwrap();
    let source=Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/json_validate_cli/main.hue");
    for backend in native_backends(){for release in [false,true]{
        let w=Workspace::new();w.write("main.hue",DYNAMIC_PATH_SOURCE);
        let mut args=vec!["build","main.hue","--backend",backend,"--out","dynamic.exe","--clean"];if release{args.push("--release");}
        let (out,report)=w.cli(&cli,&args);assert!(out.status.success(),"{}",report["diagnostics"]);
        assert_eq!(Command::new(w.0.join("dynamic.exe")).current_dir(&w.0).status().unwrap().code(),Some(0));
        assert_eq!(fs::read(w.0.join("dynamic name é.bin")).unwrap(),[42,0,255,3]);assert!(!w.0.join("a.").exists());assert_eq!(fs::read(w.0.join("exclusive dynamic.bin")).unwrap(),[42,0,255,3]);
        let mut args=vec!["build",source.to_str().unwrap(),"--backend",backend,"--out","validate.exe","--clean"];if release{args.push("--release");}
        let (out,report)=w.cli(&cli,&args);assert!(out.status.success(),"{}",report["diagnostics"]);
        w.write("valid é path.json",br#"{"a":[1,true,null],"b":"ok"}"#);
        w.write("invalid.json",b"[1,]");w.write("invalid-utf8.json",[0xff]);
        w.write("oversized.json",vec![b' ';4097]);w.write("depth.json",format!("{}0{}","[".repeat(65),"]".repeat(65)));
        w.write("boundary.json",format!("{}0"," ".repeat(4095)));
        let exe=w.0.join("validate.exe");
        for (path,expected) in [("valid é path.json",0),("boundary.json",0),("missing.json",3),("oversized.json",4),("invalid-utf8.json",5),("invalid.json",6),("depth.json",7)]{
            let run=Command::new(&exe).current_dir(&w.0).arg(path).output().unwrap();
            assert_eq!(run.status.code(),Some(expected),"{backend} {release} {path}");
            if expected==0{assert_eq!(run.stdout,b"valid JSON\n");assert!(run.stderr.is_empty());}
            else{
                assert!(run.stdout.is_empty());assert!(!run.stderr.is_empty());
                if expected==6{assert_eq!(run.stderr,b"invalid JSON at byte 3\n");}
                if expected==7{assert_eq!(run.stderr,b"JSON nesting exceeds limit at byte 64\n");}
            }
        }
        assert_eq!(Command::new(&exe).current_dir(&w.0).status().unwrap().code(),Some(2));
    }}
}

const DYNAMIC_PATH_OPERATIONS:&str=r#"
use std::fs;
use std::fs::Directory;
@fn main()->i32{
    let dir:[u8;4]=[100,45,195,169];
    let src:[u8;6]=[100,45,195,169,47,97];
    let dst:[u8;6]=[100,45,195,169,47,98];
    let bad:[u8;7]=[100,45,195,169,47,98,0];
    let empty:[u8;0]=[];
    if fs::create_directory_path@(&dir)!=fs::ok(){return 1;}
    if fs::create_directory_path@(&dir)!=fs::already_exists(){return 2;}
    let a:[u8;2]=[4,5];let b:[u8;1]=[9];
    let w=fs::write_all_path@(&src,&a);if w.status!=fs::ok()||w.bytes!=2{return 3;}
    let w=fs::write_all_path@(&dst,&b);if w.status!=fs::ok()||w.bytes!=1{return 4;}
    if fs::rename_no_replace_path@(&src,&dst)!=fs::already_exists(){return 5;}
    if fs::rename_replace_path@(&src,&bad)!=fs::invalid_input(){return 6;}
    let mut meta=fs::FileMetadata{bytes:0,modified_seconds:0,kind:0};
    if fs::path_metadata_bytes@(&src,&mut meta)!=fs::ok()||meta.bytes!=2||meta.kind!=1{return 7;}
    if fs::path_metadata_bytes@(&dst,&mut meta)!=fs::ok()||meta.bytes!=1{return 8;}
    if fs::path_metadata_bytes@(&bad,&mut meta)!=fs::invalid_input()||meta.kind!=0||meta.bytes!=0{return 9;}
    if fs::remove_empty_directory_path@(&dir)!=fs::directory_not_empty(){return 10;}
    let mut status:i32=0;let d=Directory::open_path@(&dir,&mut status);
    if d.is_null(){return 11;}
    let mut name:[u8;4]=[0,0,0,0];let n=Directory::next@(d,&mut name,&mut status);
    if n!=1||status!=fs::ok(){Directory::close(d);return 12;}
    Directory::close(d);
    let d=Directory::open_path@(&empty,&mut status);if !d.is_null(){Directory::close(d);return 13;}
    if status!=fs::invalid_input(){return 14;}
    if fs::rename_replace_path@(&src,&dst)!=fs::ok(){return 15;}
    if fs::path_metadata_bytes@(&src,&mut meta)!=fs::not_found(){return 16;}
    let mut out:[u8;4]=[0,0,0,0];
    let r=fs::read_all_path@(&dst,&mut out);if r.status!=fs::ok()||r.bytes!=2||out[0]!=4||out[1]!=5{return 17;}
    if fs::remove_file_path@(&bad)!=fs::invalid_input(){return 18;}
    if fs::remove_file_path@(&dst)!=fs::ok(){return 19;}
    if fs::remove_empty_directory_path@(&dir)!=fs::ok(){return 20;}
    if fs::remove_file_path@(&dst)!=fs::not_found(){return 21;}
    0
}
"#;
#[test]
fn dynamic_path_operations_verify(){
    let w=Workspace::new();w.write("main.hue",DYNAMIC_PATH_OPERATIONS);
    let (out,report)=w.cli(Path::new(env!("CARGO_BIN_EXE_hue")),&["verify","main.hue","--clean","--deny-unchecked"]);
    assert!(out.status.success(),"{report:#}");
    assert_eq!(report["assumes_local_trust"],false);
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn dynamic_path_operations_run_native(){
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let cli=fs::canonicalize(cli).unwrap();
    for backend in native_backends(){for release in [false,true]{
        let w=Workspace::new();w.write("main.hue",DYNAMIC_PATH_OPERATIONS);
        let name=format!("{backend}-{release}.exe");let mut args=vec!["build","main.hue","--backend",backend,"--out",&name,"--clean"];if release{args.push("--release");}
        let (out,report)=w.cli(&cli,&args);assert!(out.status.success(),"{report:#}");
        let run=Command::new(w.0.join(&name)).current_dir(&w.0).status().unwrap();assert_eq!(run.code(),Some(0),"{backend} {release}");assert!(!w.0.join("d-é").exists());
    }}
}
const BUFFERED_FILE_SOURCE:&str=include_str!("../examples/buffered_file/main.hue");
#[test]
fn buffered_file_macro_preserves_handle_lifetime(){
    let w=Workspace::new();let cli=Path::new(env!("CARGO_BIN_EXE_hue"));
    w.write("main.hue",BUFFERED_FILE_SOURCE);
    let (out,r)=w.cli(cli,&["verify","main.hue","--clean","--deny-unchecked"]);assert!(out.status.success(),"{r:#}");assert_eq!(r["assumes_local_trust"],false);
    let prefix=r#"use std::io::buffer::empty;use std::io::buffered_file::refill;use std::fs::File;use std::ffi::CStr;@fn main(){let mut status:i32=0;let f=File::open@(CStr::literal("input.bin"),0,&mut status);let mut data:[u8;2]=[0,0];let mut c=empty(2);"#;
    for (suffix,code) in [
        ("let read=#refill[f,c,data];","HUE-F014"),
        ("if f.is_null(){return;} File::close(f);let read=#refill[f,c,data];","HUE-F014"),
        ("if f.is_null(){return;}let read=#refill[f,c,data];","HUE-F015"),
    ]{
        w.write("main.hue",format!("{prefix}{suffix}}}"));
        let(out,r)=w.cli(cli,&["verify","main.hue","--clean","--deny-unchecked"]);
        assert!(!out.status.success(),"{r:#}");
        assert!(r["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]==code),"{r:#}");
    }
}
#[test]
#[ignore="requires packaged Hue native tools"]
fn buffered_file_macro_native_partial_eof_and_wrong_mode(){
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));let cli=fs::canonicalize(cli).unwrap();
    for backend in native_backends(){for release in [false,true]{for buffered in [false,true]{
        let w=Workspace::new();
        let source=if buffered{BUFFERED_FILE_SOURCE.to_owned()}else{BUFFERED_FILE_SOURCE.replace("fs::buffered()","fs::unbuffered()")};
        w.write("main.hue",source);
        let input=[65,0,10,13,255,2,3,4,5,6,7];
        w.write("input.bin",input);
        let name=format!("{backend}-{release}.exe");let mut args=vec!["build","main.hue","--backend",backend,"--out",&name,"--clean"];if release{args.push("--release");}
        let (out,r)=w.cli(&cli,&args);assert!(out.status.success(),"{r:#}");
        let run=Command::new(w.0.join(&name)).current_dir(&w.0).output().unwrap();
        assert_eq!(run.status.code(),Some(0),"{backend} {release} {buffered}: {run:?}");
        assert_eq!(fs::read(w.0.join("output.bin")).unwrap(),input[3..]);
        assert_eq!(fs::read(w.0.join("input.bin")).unwrap(),input);
    }}}
}

const BORROWED_FILE_WRAPPERS:&str=r#"
use std::fs;
use std::fs::File;
use std::ffi::CStr;

@fn nested_read(file:^mut (), out:&mut [u8])->fs::Transfer
    ens:[result.bytes<=out.len()]
    effects:[Alloc,BorrowHandle(file,fs::hue_fs_close),Write(out)]
{
    fs::read_into@(file,out)
}

@fn main()->i32{
    let mut status:i32=0;
    let file=File::open@(CStr::literal("stream.bin"),0,&mut status);
    if file.is_null(){return 1;}
    let mut data:[u8;4]=[99,99,99,99];
    let first=nested_read@(file,data[0..2]);
    #[assert(first.bytes<=2)];
    if first.bytes!=2||first.status!=fs::ok()||data[0]!=1||data[1]!=0{File::close(file);return 2;}
    let second=fs::read_into@(file,data[2..4]);
    #[assert(second.bytes<=2)];
    if second.bytes!=1||data[2]!=255||data[3]!=99{File::close(file);return 3;}
    let again=fs::read_into@(file,&mut data);
    if again.bytes!=0{File::close(file);return 4;}
    File::close(file);
    let output=File::create@(CStr::literal("output.bin"),0,&mut status);
    if output.is_null(){return 5;}
    let wrote=fs::write_from@(output,data[0..3]);
    #[assert(wrote.bytes<=3)];
    if wrote.bytes!=3||wrote.status!=fs::ok(){File::close(output);return 6;}
    File::close(output);
    0
}
"#;
#[test]
fn borrowed_file_wrappers_preserve_transfer_bounds(){
    let w=Workspace::new();w.write("main.hue",BORROWED_FILE_WRAPPERS);
    let cli=Path::new(env!("CARGO_BIN_EXE_hue"));
    let (out,report)=w.cli(cli,&["verify","main.hue","--clean"]);
    assert!(out.status.success(),"{report:#}");
    let bad=BORROWED_FILE_WRAPPERS.replace("Write(out)]","Read(out)]");
    w.write("main.hue",bad);
    let (out,report)=w.cli(cli,&["verify","main.hue","--clean"]);
    assert!(!out.status.success(),"{report:#}");
    assert!(report["diagnostics"].as_array().unwrap().iter().any(|d|d["code"]=="HUE-M097"),"{report:#}");
}
#[test]
#[ignore="requires packaged Windows Hue or Unix Clang and a host C compiler"]
fn borrowed_file_wrappers_native_preserve_handle_and_transfer(){
    let cli=env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from).unwrap_or_else(||PathBuf::from(env!("CARGO_BIN_EXE_hue")));let cli=fs::canonicalize(cli).unwrap();
    let w=Workspace::new();w.write("main.hue",BORROWED_FILE_WRAPPERS);w.write("stream.bin",[1,0,255]);
    for backend in native_backends(){for release in [false,true]{
        let name=format!("{backend}-{release}.exe");let mut args=vec!["build","main.hue","--backend",backend,"--out",name.as_str(),"--clean"];if release{args.push("--release");}
        let (out,report)=w.cli(&cli,&args);assert!(out.status.success(),"{report:#}");
        let run=Command::new(w.0.join(name)).current_dir(&w.0).status().unwrap();assert_eq!(run.code(),Some(0),"{backend} {release}");
        assert_eq!(fs::read(w.0.join("output.bin")).unwrap(),[1,0,255]);
    }}
}

#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
#[test]
#[ignore = "requires Apple Silicon and installed Apple C SDK"]
fn macos_scoped_file_and_directory_io_is_source_free() {
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI").map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_hue")));
    let cli = fs::canonicalize(cli).unwrap();
    let build = Workspace::new();
    let runtime = Workspace::new();
    build.write("main.hue", SOURCE);
    runtime.write("empty.bin", []);
    runtime.write("large.bin", vec![0x7b; 1024 * 1024]);
    fs::create_dir(runtime.0.join("dir")).unwrap();
    runtime.write("dir/named.dat", [3]);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let strict = Command::new("/usr/bin/xcrun").args(["-sdk", "macosx", "clang", "-std=c17", "-Wall", "-Wextra", "-Werror", "-fsyntax-only"])
        .arg(root.join("std/src/fs/native.c")).arg(root.join("std/src/fs/async_read.c")).output().unwrap();
    assert!(strict.status.success(), "{strict:?}");
    let cache = build.0.join("cache");
    for profile in ["dev", "release"] {
        let exe = runtime.0.join(profile);
        let mut cmd = Command::new(&cli);
        cmd.current_dir(&build.0).env("HUE_STD_PATH", root.join("std")).arg("build").arg("main.hue")
            .args(["--backend", "c", "--jobs", "2", "--json", "--out"]).arg(&exe).arg("--shared-cache").arg(&cache);
        if profile == "release" { cmd.arg("--release"); }
        let result = cmd.output().unwrap();
        assert!(result.status.success(), "{profile}: {result:?}");
    }
    // Entire isolated build workspace gone, including source and cache.
    drop(build);
    for profile in ["dev", "release"] {
        let output = Command::new(runtime.0.join(profile)).current_dir(&runtime.0).env_remove("HUE_STD_PATH").output().unwrap();
        assert!(output.status.success(), "source-free {profile}: {output:?}");
        assert_eq!(fs::read(runtime.0.join("byte data élán.bin")).unwrap(), [1, 2, 3, 4]);
        assert_eq!(fs::metadata(runtime.0.join("created-empty.bin")).unwrap().len(), 0);
        assert_eq!(fs::read(runtime.0.join("dir/named.dat")).unwrap(), [3]);
        println!("PASS Mac source-free C {profile}: scoped file/directory and exact byte output");
    }
}
