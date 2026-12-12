//! Run with `cargo test --release --bench scoped_scale -- --ignored --nocapture`.
use hue::{Check, Session, Settings};
use serde_json::json;
use std::{
    collections::BTreeMap,
    env, fs,
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const PROTOCOL: &str = r#"export trait Read<T> {
    export fn read(&self, index: usize) -> T
        req: [index < 2]
        ens: [result >= 0];
}

export fn observe<T: Read<i32>>(input: &T, index: usize) -> i32
    req: [index < 2]
    ens: [result >= 0]
{
    input.read(index)
}
"#;

const MODEL: &str = r#"export struct Sensor {
    export channels: [i32; 2],
}

export struct Counter {
    export channels: [i32; 2],
}
"#;

const ADAPTER: &str = r#"$visibilityimpl protocol::lib::Read<i32> for model::lib::$receiver {
    fn read(&self, index: usize) -> i32 {
        let sample = (*self).channels[index];
        if sample >= 0 {
            return sample;
        }
        $fallback
    }
}
"#;

const SAMPLE: &str = r#"pkg fn lane_$id(sensor: &Sensor, payload: i32) -> i32
    ens: [result >= 0]
{
    let mut scratch = payload;
    let address: ^mut i32 = ^mut scratch;
    *address = 7;
    let local_value = read_i32(&*address);
    [#assert: { *address >= 7 }]

    let calibration = [5, 10];
    let channel: usize = 0;
    let offset = get_i32(&calibration, channel);
    let measurement = protocol::lib::observe(sensor, channel);

    if local_value > offset && measurement > local_value {
        return measurement;
    }

    if measurement == 0 {
        return 1;
    }

    measurement
}

"#;

const MODULE_HEADER: &str =
    "use model::lib::Sensor;\nuse std::array::get_i32;\nuse std::memory::read_i32;\n";
const SELECTION_A: &str = "use impl adapter_a::lib::Read<i32> for model::lib::Sensor;\n";
const SELECTION_B: &str = "use impl adapter_b::lib::Read<i32> for model::lib::Sensor;\n";
const FUNCTIONS_PER_MODULE: usize = 96;

struct Fixture {
    root: PathBuf,
    entry: PathBuf,
    externs: BTreeMap<String, PathBuf>,
    lines: usize,
    functions: usize,
    files: usize,
    first_module: String,
}

impl Fixture {
    fn new(requested_lines: usize, scoped: bool) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = env::temp_dir().join(format!("hue-scale-{}-{nonce}", std::process::id()));
        for package in ["protocol", "model", "adapter_a", "adapter_b", "app"] {
            fs::create_dir_all(root.join(package)).unwrap();
        }
        let mut entry_text = String::from("use model::lib::Sensor;\n");
        let mut modules = 0;
        let mut lines = 0;
        let mut files = 0;
        let mut functions = 0;
        let mut write = |file: &str, text: &str| {
            fs::write(root.join(file), text).unwrap();
            lines += text.lines().count();
            files += 1;
        };
        write("protocol/lib.hue", PROTOCOL);
        write("model/lib.hue", MODEL);
        for (name, receiver, fallback) in [
            ("adapter_a", "Sensor", "0"),
            ("adapter_b", if scoped { "Sensor" } else { "Counter" }, "1"),
        ] {
            let text = ADAPTER
                .replace("$visibility", if scoped { "export " } else { "" })
                .replace("$receiver", receiver)
                .replace("$fallback", fallback);
            write(&format!("{name}/lib.hue"), &text);
        }
        let base_lines = lines;
        let functions_needed = requested_lines.saturating_sub(base_lines) / SAMPLE.lines().count();
        let mut first_module = String::new();
        let mut module_text = String::new();
        while functions < functions_needed.max(2) {
            module_text.clear();
            module_text.push_str(MODULE_HEADER);
            if scoped {
                module_text.push_str(SELECTION_A);
            }
            module_text.push('\n');
            let end = (functions + FUNCTIONS_PER_MODULE).min(functions_needed.max(2));
            for id in functions..end {
                module_text.push_str(&SAMPLE.replace("$id", &id.to_string()));
            }
            let name = format!("telemetry_{modules}");
            entry_text.push_str(&format!("use {name};\n"));
            fs::write(root.join(format!("app/{name}.hue")), &module_text).unwrap();
            lines += module_text.lines().count();
            files += 1;
            if modules == 0 {
                first_module.clone_from(&module_text);
            }
            modules += 1;
            functions = end;
        }
        entry_text.push_str(&format!(
            "fn main() -> i32 {{\n    let sensor = Sensor {{ channels: [2, 6] }};\n    telemetry_0::lane_0(&sensor, 1);\n    telemetry_{}::lane_{}(&sensor, 2)\n}}\n",
            modules - 1,
            functions - 1,
        ));
        let entry = root.join("app/main.hue");
        fs::write(&entry, &entry_text).unwrap();
        lines += entry_text.lines().count();
        files += 1;
        let externs = ["protocol", "model", "adapter_a", "adapter_b"]
            .into_iter()
            .map(|name| (name.to_owned(), root.join(name).join("lib.hue")))
            .collect();
        Self {
            root,
            entry,
            externs,
            lines,
            functions,
            files,
            first_module,
        }
    }

    fn reset(&self, mode: Mode) {
        if mode == Mode::Contract {
            fs::write(&self.externs["protocol"], PROTOCOL).unwrap();
        } else if matches!(mode, Mode::Local | Mode::Selection) {
            fs::write(self.root.join("app/telemetry_0.hue"), &self.first_module).unwrap();
        }
    }

    fn edit(&self, mode: Mode) {
        let first = self.root.join("app/telemetry_0.hue");
        match mode {
            Mode::Cold | Mode::Warm => {}
            Mode::Noop => fs::write(first, &self.first_module).unwrap(),
            Mode::Local => fs::write(first, self.first_module.replacen("*address = 7;", "*address = 8;", 1)).unwrap(),
            Mode::Contract => fs::write(
                &self.externs["protocol"],
                PROTOCOL.replace("export fn observe<T: Read<i32>>(input: &T, index: usize) -> i32\n    req: [index < 2]", "export fn observe<T: Read<i32>>(input: &T, index: usize) -> i32\n    req: [index < 1]"),
            ).unwrap(),
            Mode::Selection => {
                assert!(self.first_module.contains(SELECTION_A));
                fs::write(first, self.first_module.replacen(SELECTION_A, SELECTION_B, 1)).unwrap();
            }
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Cold,
    Warm,
    Noop,
    Local,
    Contract,
    Selection,
}

impl Mode {
    fn name(self) -> &'static str {
        match self {
            Self::Cold => "cold",
            Self::Warm => "warm",
            Self::Noop => "noop",
            Self::Local => "local",
            Self::Contract => "contract",
            Self::Selection => "selection",
        }
    }

    fn edit_values(self) -> bool {
        matches!(self, Self::Local | Self::Contract | Self::Selection)
    }
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.0
}

fn run(session: &mut Session, fixture: &Fixture) -> (Check, Duration) {
    let start = Instant::now();
    let result = session.check_with_externs(&fixture.entry, Settings::default(), &fixture.externs);
    let wall = start.elapsed();
    if let Some(first) = result.diagnostics.first() {
        panic!("{}", first.render(&result.sources));
    }
    assert_eq!(result.functions.len(), result.summaries.len());
    assert!(result.functions.len() >= fixture.functions);
    (result, wall)
}

fn phases(result: &Check, wall: Duration) -> BTreeMap<&'static str, f64> {
    let times = result.timings;
    let total = result.cache.hits + result.cache.misses;
    [
        ("wall_ms", ms(wall)),
        ("load_ms", ms(times.load)),
        ("lex_ms", ms(times.lex)),
        ("parse_ms", ms(times.parse)),
        ("resolve_ms", ms(times.resolve)),
        ("type_ms", ms(times.types)),
        ("verify_ms", ms(times.verify)),
        ("cache_ms", ms(times.cache)),
        ("diagnostics_ms", ms(times.diagnostics)),
        ("parse_hits", result.project.parse_cache_hits as f64),
        ("parse_misses", result.project.parse_cache_misses as f64),
        ("type_hits", result.type_cache.hits as f64),
        ("type_misses", result.type_cache.misses as f64),
        ("proof_hits", result.cache.hits as f64),
        ("proof_misses", result.cache.misses as f64),
        (
            "proof_hit_rate",
            if total > 0 {
                result.cache.hits as f64 / total as f64
            } else {
                0.0
            },
        ),
    ]
    .into_iter()
    .collect()
}

fn summarize(samples: &[BTreeMap<&'static str, f64>]) -> BTreeMap<&'static str, serde_json::Value> {
    samples[0]
        .keys()
        .map(|&key| {
            let mut values = samples.iter().map(|sample| sample[key]).collect::<Vec<_>>();
            values.sort_unstable_by(f64::total_cmp);
            let count = values.len();
            let median = (values[(count - 1) / 2] + values[count / 2]) / 2.0;
            let p95 = values[(count * 95).div_ceil(100) - 1];
            (key, json!({"median": median, "p95": p95}))
        })
        .collect()
}

#[cfg(windows)]
fn peak_rss_bytes() -> Option<u64> {
    use std::{ffi::c_void, mem::size_of};
    #[repr(C)]
    struct ProcessMemoryCounters {
        size: u32,
        page_faults: u32,
        peak_working_set: usize,
        other_counters: [usize; 7],
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn K32GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut ProcessMemoryCounters,
            size: u32,
        ) -> i32;
    }
    let size = size_of::<ProcessMemoryCounters>() as u32;
    let mut counters = ProcessMemoryCounters {
        size,
        page_faults: 0,
        peak_working_set: 0,
        other_counters: [0; 7],
    };
    // The pseudo-handle represents this process. The initialized C-layout buffer has the declared size.
    let ok = unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, size) };
    (ok != 0).then_some(counters.peak_working_set as u64)
}

#[cfg(target_os = "linux")]
fn peak_rss_bytes() -> Option<u64> {
    let raw = fs::read_to_string("/proc/self/status").ok()?;
    raw.lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))?
        .split_whitespace()
        .next()?
        .parse::<u64>()
        .ok()
        .map(|kb| kb * 1024)
}

#[cfg(not(any(windows, target_os = "linux")))]
fn peak_rss_bytes() -> Option<u64> {
    None
}

#[test]
#[ignore = "manual release benchmark"]
fn check_generated_workloads() {
    let requested = env::var("HUE_SCALE_LINES").unwrap_or_else(|_| "10000,100000,1000000".into());
    let count = env::var("HUE_SCALE_SAMPLES").map_or(5, |n| n.parse().unwrap());
    assert!(count > 0);
    let profile = env::var("HUE_SCALE_PROFILE").unwrap_or_else(|_| "unscoped".into());
    assert!(matches!(profile.as_str(), "unscoped" | "scoped"));
    let selected_modes = env::var("HUE_SCALE_MODE").ok();
    let modes = [
        Mode::Cold,
        Mode::Warm,
        Mode::Noop,
        Mode::Local,
        Mode::Contract,
        Mode::Selection,
    ];
    for line_count in requested.split(',').map(|n| n.parse().unwrap()) {
        let fixture = Fixture::new(line_count, profile == "scoped");
        for mode in modes {
            if mode == Mode::Selection && profile != "scoped"
                || selected_modes
                    .as_ref()
                    .is_some_and(|names| !names.split(',').any(|name| name == mode.name()))
            {
                continue;
            }
            let mut session = Session::default();
            if mode != Mode::Cold {
                drop(run(&mut session, &fixture));
            }
            let mut samples = Vec::new();
            for sample in 0..count {
                if mode.edit_values() && sample != 0 {
                    fixture.reset(mode);
                    drop(run(&mut session, &fixture));
                }
                fixture.edit(mode);
                if mode == Mode::Cold {
                    session = Session::one_shot();
                }
                let (check, wall) = run(&mut session, &fixture);
                samples.push(phases(&check, wall));
            }
            fixture.reset(mode);
            println!(
                "{}",
                json!({"profile": profile, "target_lines": line_count, "lines": fixture.lines,
                "generated_functions": fixture.functions, "project_files": fixture.files, "mode": mode.name(),
                "samples": count, "cumulative_process_peak_bytes": peak_rss_bytes(), "metrics": summarize(&samples)})
            );
        }
    }
}
