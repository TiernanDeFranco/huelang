// Native Apple ABI smoke tests exercise actual emitted C and system providers.
#![cfg(all(target_os = "macos", target_arch = "aarch64"))]

use std::{env, fs, path::Path, process::Command, thread, time::{Duration, Instant, SystemTime}};

#[test]
#[ignore = "requires Apple's installed C SDK and native socket/window access"]
fn apple_arm64_native_examples() {
    let stamp = SystemTime::UNIX_EPOCH.elapsed().unwrap().as_nanos();
    let scratch = env::temp_dir().join(format!("hue-apple-native-{}-{stamp}", std::process::id()));
    fs::create_dir_all(&scratch).unwrap();
    let cli = env::var_os("HUE_TEST_PORTABLE_CLI")
        .unwrap_or_else(|| env!("CARGO_BIN_EXE_hue").into());
    for example in ["ffi_round_trip", "ffi_crepr", "net_loopback", "net_ipv6_loopback",
        "net_buffered", "net_buffered_ipv6", "net_readiness", "net_timeouts", "net_resolver",
        "window_input"] {
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("examples").join(example);
        let exe = scratch.join(example);
        let built = Command::new(&cli).arg("build").arg(source)
            .args(["--backend", "c", "--out"]).arg(&exe).output().unwrap();
        assert!(built.status.success(), "{example}: {}", String::from_utf8_lossy(&built.stderr));
        let mut child = Command::new(&exe).spawn().unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success(), "{example}: {status}");
                break;
            }
            if Instant::now() >= deadline {
                let _ = child.kill(); let _ = child.wait();
                panic!("{example} timed out");
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
    fs::remove_dir_all(scratch).unwrap();
}
