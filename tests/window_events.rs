#[cfg(windows)]
use hue::{Session, Settings, native};
#[cfg(windows)]
use std::path::{Path, PathBuf};
use std::{env, fs, process::Command, time::SystemTime};
#[cfg(windows)]
use std::{
    thread,
    time::{Duration, Instant},
};

#[cfg(windows)]
const NATIVE_HARNESS_SOURCE: &str = r#"
use std::ffi::CStr;
use std::window::{WindowEvent, close, create, key_down, resized, set_title, wait_event};

@fn main() -> i32 {
    let mut status: i32 = 0;
    let window = create@(CStr::literal("Hue window events test"), 640, 360, &mut status);
    if window.is_null() { return 2; }
    let mut event = WindowEvent { kind: 0, key: 0, width: 0, height: 0 };
    let mut running = true;
    let mut saw_escape = false;
    let mut resized_width: u32 = 0;
    let mut resized_height: u32 = 0;
    while running {
        if wait_event(window, &mut event) == 0 {
            close(window);
            return 3;
        }
        if event.kind == resized() {
            resized_width = event.width;
            resized_height = event.height;
            let title = if event.width < 400 {
                CStr::literal("Hue window events test - narrow")
            } else {
                CStr::literal("Hue window events test - regular")
            };
            if set_title(window, title) == 0 {
                close(window);
                return 3;
            }
        }
        if event.kind == key_down() && event.key == 27 {
            saw_escape = true;
            running = false;
        }
    }
    close(window);
    if saw_escape && resized_width == 777 && resized_height == 333 { 0 } else { 1 }
}
"#;

#[test]
#[cfg(windows)]
fn window_example_checks_on_the_host_target() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/window_events/src/main.hue");
    let check = Session::one_shot().check(&root, Settings::default());
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
    let emitted = native::emit(&check).unwrap();
    assert!(
        emitted
            .c_sources
            .iter()
            .any(|source| source.0.ends_with("window/native.c"))
    );
}

#[test]
fn freestanding_core_does_not_pull_the_window_backend() {
    let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let dir = env::temp_dir().join(format!(
        "hue-window-capability-{}-{stamp}",
        std::process::id()
    ));
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("hue.toml"),
        "name = \"window_capability\"\n[build]\npreset = \"embedded\"\ntarget = \"x86_64-qemu\"\n",
    )
    .unwrap();
    let dependency = r#"
use std::ffi::CStr;
use std::window::{create, close};
@fn open_window() -> i32 {
    let mut status: i32 = 0;
    let window = create@(CStr::literal("x"), 1, 1, &mut status);
    if window.is_null() { return 1; }
    close(window);
    0
}
"#;
    fs::write(
        dir.join("src/main.hue"),
        format!("{dependency} fn main() -> i32 {{ 0 }}"),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .current_dir(&dir)
        .args(["check", "--json"])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    let core = serde_json::from_slice::<serde_json::Value>(&output.stdout).unwrap();
    assert_eq!(core["configuration"]["target"], "freestanding");
    assert_eq!(core["c_modules"].as_array().unwrap().len(), 0);
    fs::write(
        dir.join("src/main.hue"),
        format!("{dependency} @fn main() -> i32 {{ open_window@() }}"),
    )
    .unwrap();
    let rejected = Command::new(env!("CARGO_BIN_EXE_hue"))
        .current_dir(&dir)
        .args(["check", "--json"])
        .output()
        .unwrap();
    assert!(!rejected.status.success());
    let rejected = serde_json::from_slice::<serde_json::Value>(&rejected.stdout).unwrap();
    assert!(
        rejected["diagnostics"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["code"] == "HUE-PKG004"
                && item["message"]
                    .as_str()
                    .is_some_and(|s| s.contains("std::window::create") && s.contains("Windows"))
                && item["related"]
                    .as_array()
                    .is_some_and(|trace| trace.len() == 2)),
        "{rejected:#}"
    );
    let _ = fs::remove_dir_all(dir);
}

#[test]
#[ignore = "requires packaged Windows Hue and bundled native tools"]
#[cfg(windows)]
fn window_example_runs_in_both_native_backends() {
    let cli =
        PathBuf::from(env::var_os("HUE_TEST_PORTABLE_CLI").expect("set HUE_TEST_PORTABLE_CLI"));
    let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let root = env::temp_dir().join(format!("hue-window-native-{}-{stamp}", std::process::id()));
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("hue.toml"), "name = \"window_native_harness\"\n").unwrap();
    fs::write(root.join("src/main.hue"), NATIVE_HARNESS_SOURCE).unwrap();
    for backend in ["c", "cranelift"] {
        let output = root.join(format!("window-{backend}.exe"));
        let result = Command::new(&cli)
            .current_dir(&root)
            .args(["build", "--backend", backend, "--clean", "--out"])
            .arg(&output)
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{backend}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        let mut child = Command::new(&output).spawn().unwrap();
        let script = r#"
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class HueWindowHarness {
    [StructLayout(LayoutKind.Sequential)]
    public struct Rect { public int left, top, right, bottom; }
    public delegate bool EnumProc(IntPtr hwnd, IntPtr param);
    [DllImport("user32.dll")]
    public static extern bool EnumWindows(EnumProc callback, IntPtr param);
    [DllImport("user32.dll")]
    public static extern uint GetWindowThreadProcessId(IntPtr hwnd, out uint processId);
    public static IntPtr FindOwned(string prefix, uint processId) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hwnd, param) => {
            var text = new System.Text.StringBuilder(256);
            GetWindowText(hwnd, text, text.Capacity);
            uint owner;
            GetWindowThreadProcessId(hwnd, out owner);
            if (owner == processId && text.ToString().StartsWith(prefix)) { found = hwnd; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    [DllImport("user32.dll", CharSet = CharSet.Unicode)]
    public static extern int GetWindowText(IntPtr hwnd, System.Text.StringBuilder text, int length);
    public static IntPtr FindTitle(string wanted, uint processId) {
        IntPtr found = IntPtr.Zero;
        EnumWindows((hwnd, param) => {
            var text = new System.Text.StringBuilder(256);
            GetWindowText(hwnd, text, text.Capacity);
            uint owner;
            GetWindowThreadProcessId(hwnd, out owner);
            if (owner == processId && text.ToString() == wanted) { found = hwnd; return false; }
            return true;
        }, IntPtr.Zero);
        return found;
    }
    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool SetWindowPos(IntPtr hwnd, IntPtr after, int x, int y, int width, int height, uint flags);
    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool GetClientRect(IntPtr hwnd, out Rect rect);
    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool GetWindowRect(IntPtr hwnd, out Rect rect);
    public static bool ResizeClient(IntPtr hwnd, int width, int height) {
        Rect client, outer;
        if (!GetClientRect(hwnd, out client) || !GetWindowRect(hwnd, out outer)) return false;
        int frameWidth = (outer.right - outer.left) - (client.right - client.left);
        int frameHeight = (outer.bottom - outer.top) - (client.bottom - client.top);
        return SetWindowPos(hwnd, IntPtr.Zero, 0, 0, width + frameWidth, height + frameHeight, 0x16);
    }
    [DllImport("user32.dll", SetLastError = true)]
    [return: MarshalAs(UnmanagedType.Bool)]
    public static extern bool PostMessage(IntPtr hwnd, uint message, UIntPtr wParam, IntPtr lParam);
}
'@
$hwnd = [IntPtr]::Zero
$targetPid = [uint32]$env:HUE_WINDOW_PID
for ($i = 0; $i -lt 80; $i++) {
    $hwnd = [HueWindowHarness]::FindOwned('Hue window events test', $targetPid)
    if ($hwnd -ne [IntPtr]::Zero) { break }
    Start-Sleep -Milliseconds 25
}
if ($hwnd -eq [IntPtr]::Zero) { exit 2 }
if (![HueWindowHarness]::ResizeClient($hwnd, 320, 333)) { exit 3 }
$narrow = [IntPtr]::Zero
for ($i = 0; $i -lt 80; $i++) {
    $narrow = [HueWindowHarness]::FindTitle('Hue window events test - narrow', $targetPid)
    if ($narrow -ne [IntPtr]::Zero) { break }
    Start-Sleep -Milliseconds 25
}
if ($narrow -eq [IntPtr]::Zero) { exit 4 }
if (![HueWindowHarness]::ResizeClient($hwnd, 777, 333)) { exit 5 }
$regular = [IntPtr]::Zero
for ($i = 0; $i -lt 80; $i++) {
    $regular = [HueWindowHarness]::FindTitle('Hue window events test - regular', $targetPid)
    if ($regular -ne [IntPtr]::Zero) { break }
    Start-Sleep -Milliseconds 25
}
if ($regular -eq [IntPtr]::Zero) { exit 6 }
if (![HueWindowHarness]::PostMessage($hwnd, [uint32]0x0100, [UIntPtr]::new([uint64]0x1b), [IntPtr]::Zero)) { exit 7 }
exit 0
"#;
        let harness = Command::new("powershell")
            .env("HUE_WINDOW_PID", child.id().to_string())
            .args(["-NoProfile", "-NonInteractive", "-Command", script])
            .output()
            .unwrap();
        if !harness.status.success() {
            let _ = child.kill();
            let _ = child.wait();
            panic!(
                "{backend} harness failed: {}",
                String::from_utf8_lossy(&harness.stderr)
            );
        }
        let deadline = Instant::now() + Duration::from_secs(5);
        let status = loop {
            if let Some(status) = child.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                panic!("{backend} window app did not stop after targeted Escape");
            }
            thread::sleep(Duration::from_millis(25));
        };
        assert_eq!(status.code(), Some(0), "{backend}");
        let _ = fs::remove_file(output);
    }
    let _ = fs::remove_dir_all(root);
}

#[test]
fn window_provider_projection_is_platform_specific() {
    use hue::{Session, Settings, native, target::SourceOs};
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/window_input/main.hue");
    for (os, provider, dependency) in [
        (SourceOs::Windows, "window/native.c", None),
        (SourceOs::Linux, "window/x11.c", Some("X11")),
        (SourceOs::Macos, "window/cocoa.m", Some("Cocoa.framework")),
    ] {
        let mut session = Session::one_shot();
        session.set_source_os(os);
        let checked = session.check(&root, Settings::default());
        assert!(checked.diagnostics.is_empty(), "{os:?}: {:#?}", checked.diagnostics);
        let emitted = native::emit(&checked).unwrap();
        let sources=emitted.c_sources.iter().filter(|(p,_)|p.components().any(|c| c.as_os_str()=="window")).collect::<Vec<_>>();
        assert_eq!(sources.len(),1,"{os:?}: {sources:?}");
        assert!(sources[0].0.ends_with(provider),"{os:?}: {sources:?}");
        if let Some(dep)=dependency {assert!(emitted.links.iter().any(|l|l.name==dep),"{os:?}");}
    }
}
