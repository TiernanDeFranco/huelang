use serde_json::Value;
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::atomic::{AtomicUsize, Ordering},
    time::UNIX_EPOCH,
};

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
    #assert count <= data.len();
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
    for backend in ["c", "cranelift"] {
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
        for backend in ["c", "cranelift"] {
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
    #assert got <= out.len();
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
    #assert count <= data.len();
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
