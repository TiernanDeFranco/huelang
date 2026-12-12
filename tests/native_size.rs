use serde_json::Value;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

struct FixtureDir(PathBuf);

impl FixtureDir {
    fn new() -> Self {
        let serial = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path = std::env::temp_dir().join(format!("hue-size-{}-{serial}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn write(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for FixtureDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn sum_bytes(report: &Value) -> u64 {
    report["breakdown"]
        .as_object()
        .unwrap()
        .values()
        .map(|size| size.as_u64().unwrap())
        .sum()
}

fn size_json(path: &Path, options: &[&Path]) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("size")
        .arg(path)
        .args(options)
        .arg("--json")
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).unwrap()
}

#[test]
fn size_reconciles_a_native_executable_and_reports_zero_for_same_file() {
    if !cfg!(any(target_os = "windows", target_os = "linux")) {
        return;
    }
    let binary = Path::new(env!("CARGO_BIN_EXE_hue"));
    let output = size_json(
        binary,
        &[
            Path::new("--compare"),
            binary,
            Path::new("--top"),
            Path::new("0"),
        ],
    );
    let report = &output["current"];
    assert_eq!(report["format"], if cfg!(windows) { "PE" } else { "ELF" });
    assert_eq!(report["file_bytes"], fs::metadata(binary).unwrap().len());
    assert_eq!(report["file_bytes"], sum_bytes(report));
    assert!(report["breakdown"]["code"].as_u64().unwrap() > 0);
    assert_eq!(output["comparison"]["file_bytes_delta"], 0);
    assert_eq!(report["contributors"]["functions"], serde_json::json!([]));
}

fn place_u64(bytes: &mut [u8], offset: usize, value: u64) {
    bytes[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

fn small_elf() -> Vec<u8> {
    // ELF64, little-endian, x86-64. Only sections needed by this inspection test.
    let mut bytes = vec![0; 128 + 4 * 64];
    bytes[..7].copy_from_slice(&[0x7f, b'E', b'L', b'F', 2, 1, 1]);
    bytes[16] = 2;
    bytes[18] = 62;
    bytes[20] = 1;
    bytes[52] = 64;
    bytes[58] = 64;
    bytes[60] = 4;
    bytes[62] = 3;
    place_u64(&mut bytes, 40, 128);
    bytes[64..72].copy_from_slice(&[0x90; 8]);
    bytes[72..75].copy_from_slice(b"ok\0");
    let names = b"\0.text\0.rodata\0.shstrtab\0";
    bytes[75..75 + names.len()].copy_from_slice(names);
    for (index, (name, kind, flags, address, offset, size)) in [
        (1, 1, 6, 0x401000, 64, 8),
        (7, 1, 2, 0x402000, 72, 3),
        (15, 3, 0, 0, 75, names.len() as u64),
    ]
    .into_iter()
    .enumerate()
    {
        let entry = 128 + (index + 1) * 64;
        bytes[entry] = name;
        bytes[entry + 4] = kind;
        place_u64(&mut bytes, entry + 8, flags);
        place_u64(&mut bytes, entry + 16, address);
        place_u64(&mut bytes, entry + 24, offset);
        place_u64(&mut bytes, entry + 32, size);
        place_u64(&mut bytes, entry + 48, 1);
    }
    bytes
}

#[test]
fn size_uses_linker_maps_and_distinguishes_new_overlay_bytes() {
    let fixtures = FixtureDir::new();
    let mut elf = small_elf();
    let baseline = fixtures.write("baseline", &elf);
    elf.extend_from_slice(b"OVERLAY");
    let executable = fixtures.write("current", &elf);
    let lld_map = fixtures.write(
        "current.map",
        concat!(
            "             VMA              LMA     Size Align Out     In      Symbol\n",
            "          401000           401000        8     1 .text\n",
            "          401000           401000        8     1         example.o:(.text.demo)\n",
            "          401000           401000        8     1                 demo\n",
            "          402000           402000        3     1 .rodata\n",
            "          402000           402000        3     1         example.o:(.rodata.message)\n",
            "          402000           402000        3     1                 message\n",
        ),
    );
    let gnu_map = fixtures.write(
        "baseline.map",
        concat!(
            "Linker script and memory map\n",
            ".text           0x401000  0x8\n",
            " .text.demo\n",
            "                0x401000  0x8 example.o\n",
            "                0x401000  demo\n",
            ".rodata         0x402000  0x3\n",
            " .rodata.message 0x402000 0x3 example.o\n",
            "                0x402000  message\n",
        ),
    );
    let output = size_json(
        &executable,
        &[
            Path::new("--map"),
            &lld_map,
            Path::new("--compare"),
            &baseline,
            Path::new("--compare-map"),
            &gnu_map,
        ],
    );
    let report = &output["current"];
    assert_eq!(report["format"], "ELF");
    assert_eq!(report["file_bytes"], sum_bytes(report));
    assert_eq!(report["breakdown"]["code"], 8);
    assert_eq!(report["breakdown"]["data"], 3);
    assert_eq!(report["breakdown"]["overlay"], 7);
    assert_eq!(output["comparison"]["file_bytes_delta"], 7);
    assert_eq!(output["comparison"]["breakdown_delta"]["overlay"], 7);
    assert_eq!(output["comparison"]["sections_delta"][".text"], 0);
    assert_eq!(report["contributors"]["functions"][0]["name"], "demo");
    assert_eq!(report["contributors"]["functions"][0]["bytes"], 8);
    assert_eq!(report["contributors"]["functions"][0]["extent"], "exact");
    assert_eq!(report["contributors"]["constants"][0]["name"], "message");
    assert_eq!(report["contributors"]["constants"][0]["bytes"], 3);
    assert_eq!(
        report["contributors"]["input_objects"][0]["name"],
        "example.o"
    );
    assert_eq!(report["contributors"]["input_objects"][0]["bytes"], 11);
    let gnu_functions = &output["comparison"]["baseline"]["contributors"]["functions"];
    assert_eq!(gnu_functions[0]["name"], "demo");
    assert_eq!(gnu_functions[0]["bytes"], 8);
    assert_eq!(gnu_functions[0]["extent"], "estimated");
    assert_eq!(
        output["comparison"]["baseline"]["contributors"]["input_objects"][0]["bytes"],
        11
    );
}

#[test]
fn size_rejects_unrelated_map() {
    let fixtures = FixtureDir::new();
    let path = fixtures.write("app", small_elf());
    let map = fixtures.write(
        "unrelated.map",
        "             VMA              LMA     Size Align Out     In      Symbol\n          402000           402000        8     1 .text\n",
    );
    let output = Command::new(env!("CARGO_BIN_EXE_hue"))
        .arg("size")
        .arg(path)
        .arg("--map")
        .arg(map)
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("map output sections do not match"));
}
