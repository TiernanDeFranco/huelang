use hue::{Session, Settings};
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const MAIN: &str = r#"
fn forward(items: &mut [i32], i: usize) {
    worker::set(items, i, 42);
}
fn checked() {
    let mut items = [10, 20, 30];
    forward(&mut items, 1);
}
"#;
const WORKER: &str = "pkg fn set(items: &mut [i32], i: usize, value: i32) { items[i] = value; }\n";

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "hue-obligation-bench-{}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }

    fn write(&self, name: &str, content: &str) {
        fs::write(self.0.join(name), content).unwrap();
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn summarize(samples: &mut [Duration]) -> (f64, f64) {
    samples.sort_unstable();
    let n = samples.len();
    let median = (samples[(n - 1) / 2].as_secs_f64() + samples[n / 2].as_secs_f64()) * 500.0;
    let p95 = samples[(95 * n).div_ceil(100) - 1].as_secs_f64() * 1_000.0;
    (median, p95)
}

fn main() {
    const SAMPLES: usize = 40;
    let fixture = Fixture::new();
    let entry = fixture.0.join("main.hue");
    let settings = Settings::default();
    let local_edit = WORKER.replace("= value;", "=    42;");
    let inferred_edit = WORKER.replace("items[i]", "items[2]");
    let invalid_call = MAIN.replace("items, 1", "items, 5");

    println!("scenario,samples,wall_median_ms,wall_p95_ms,proof_median_ms,proof_p95_ms,rechecked");
    for (label, main, worker, warm, misses, invalid) in [
        ("clean", MAIN, WORKER, false, 3, false),
        ("warm", MAIN, WORKER, true, 0, false),
        ("local-edit", MAIN, local_edit.as_str(), true, 1, false),
        (
            "inferred-requirement-edit",
            MAIN,
            inferred_edit.as_str(),
            true,
            3,
            false,
        ),
        (
            "invalid-call-edit",
            invalid_call.as_str(),
            WORKER,
            true,
            1,
            true,
        ),
    ] {
        let mut walls = Vec::with_capacity(SAMPLES);
        let mut proofs = Vec::with_capacity(SAMPLES);
        for sample in 0..=SAMPLES {
            fixture.write("main.hue", MAIN);
            fixture.write("worker.hue", WORKER);
            let mut session = Session::default();
            if warm {
                let primed = session.check(&entry, settings);
                assert!(primed.diagnostics.is_empty(), "{:#?}", primed.diagnostics);
                assert_eq!(primed.inferred_requirements.iter().flatten().count(), 2);
            }
            if main != MAIN {
                fixture.write("main.hue", main);
            }
            if worker != WORKER {
                fixture.write("worker.hue", worker);
            }
            let start = Instant::now();
            let checked = session.check(&entry, settings);
            let wall = start.elapsed();
            assert_eq!(checked.cache.misses, misses, "{label}");
            assert_eq!(
                !checked.diagnostics.is_empty(),
                invalid,
                "{label}: {:#?}",
                checked.diagnostics
            );
            if invalid {
                assert_eq!(checked.diagnostics[0].code, "HUE-M009");
            }
            if warm {
                let clean = Session::default().check(&entry, settings);
                assert_eq!(checked.diagnostics, clean.diagnostics, "{label}");
                assert_eq!(checked.inferred_requirements, clean.inferred_requirements);
                assert_eq!(checked.summaries, clean.summaries);
            }
            if sample != 0 {
                walls.push(wall);
                proofs.push(checked.timings.verify);
            }
        }
        let (wall, wall_p95) = summarize(&mut walls);
        let (proof, proof_p95) = summarize(&mut proofs);
        println!("{label},{SAMPLES},{wall:.6},{wall_p95:.6},{proof:.6},{proof_p95:.6},{misses}");
    }
}
