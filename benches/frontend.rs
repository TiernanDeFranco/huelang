use hue::{Session, Settings};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FUNCTIONS_PER_MODULE: usize = 16;
const SAMPLES: usize = 25;

struct Fixture {
    directory: PathBuf,
    files: Vec<PathBuf>,
}

impl Fixture {
    fn new(functions: usize) -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system time after Unix epoch")
            .as_nanos();
        let directory = std::env::temp_dir().join(format!(
            "hue-frontend-bench-{}-{functions}-{nonce}",
            std::process::id()
        ));
        fs::create_dir(&directory).expect("create temporary benchmark project");
        let mut fixture = Self {
            directory,
            files: Vec::new(),
        };
        let mut root = String::new();
        for group in 0..functions.div_ceil(FUNCTIONS_PER_MODULE) {
            let start = group * FUNCTIONS_PER_MODULE;
            let end = (start + FUNCTIONS_PER_MODULE).min(functions);
            writeln!(root, "use group_{group};").unwrap();
            fixture.write(
                &format!("group_{group}.hue"),
                &module_source(start, end, 17),
            );
        }
        fixture.write("main.hue", &root);
        fixture
    }

    fn write(&mut self, name: &str, source: &str) {
        let path = self.directory.join(name);
        self.files.push(path.clone());
        fs::write(path, source).expect("write benchmark fixture");
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for path in &self.files {
            let _ = fs::remove_file(path);
        }
        let _ = fs::remove_dir(&self.directory);
    }
}

fn module_source(start: usize, end: usize, first_constant: i32) -> String {
    let mut text = String::new();
    for index in start..end {
        if index == start + 2 {
            writeln!(
                text,
                "pkg fn case_{index}() -> i32 {{ return case_{start}(); }}"
            )
            .unwrap();
        } else if index.is_multiple_of(2) {
            let constant = if index == 0 { first_constant } else { 17 };
            writeln!(
                text,
                "pkg fn case_{index}() -> i32 {{ let n = {constant}; return n + 3; }}"
            )
            .unwrap();
        } else {
            writeln!(
                text,
                "pkg fn case_{index}(items: &[i32], i: usize) -> i32 {{ if i < items.len() {{ return items[i]; }} return 0; }}"
            )
            .unwrap();
        }
    }
    text
}

struct Measurement {
    total: Duration,
    lex: Duration,
    parse: Duration,
    resolve: Duration,
    types: Duration,
    verify: Duration,
    parse_hits: usize,
    parse_misses: usize,
    type_hits: usize,
    type_misses: usize,
    verify_hits: usize,
    verify_misses: usize,
}

fn measure(session: &mut Session, project: &Path) -> Measurement {
    let timer = Instant::now();
    let result = session.check(project, Settings::default());
    let total = timer.elapsed();
    assert!(
        result.diagnostics.is_empty(),
        "benchmark fixture must verify: {:#?}",
        result.diagnostics
    );
    Measurement {
        total,
        lex: result.timings.lex,
        parse: result.timings.parse,
        resolve: result.timings.resolve,
        types: result.timings.types,
        verify: result.timings.verify,
        parse_hits: result.project.parse_cache_hits,
        parse_misses: result.project.parse_cache_misses,
        type_hits: result.type_cache.hits,
        type_misses: result.type_cache.misses,
        verify_hits: result.cache.hits,
        verify_misses: result.cache.misses,
    }
}

fn duration_percentile(
    samples: &[Measurement],
    percent: usize,
    get: impl Fn(&Measurement) -> Duration,
) -> f64 {
    let mut ordered: Vec<_> = samples.iter().map(get).collect();
    ordered.sort_unstable();
    let rank = (ordered.len() * percent).div_ceil(100);
    ordered[rank - 1].as_secs_f64() * 1000.0
}

fn median_count(samples: &[Measurement], get: impl Fn(&Measurement) -> usize) -> usize {
    let mut ordered: Vec<_> = samples.iter().map(get).collect();
    ordered.sort_unstable();
    ordered[ordered.len() / 2]
}

fn report(functions: usize, scenario: &str, samples: &[Measurement]) {
    let total = duration_percentile(samples, 50, |m| m.total);
    let p95 = duration_percentile(samples, 95, |m| m.total);
    let lex = duration_percentile(samples, 50, |m| m.lex);
    let parse = duration_percentile(samples, 50, |m| m.parse);
    let resolve = duration_percentile(samples, 50, |m| m.resolve);
    let types = duration_percentile(samples, 50, |m| m.types);
    let verify = duration_percentile(samples, 50, |m| m.verify);
    let parse_hits = median_count(samples, |m| m.parse_hits);
    let parse_misses = median_count(samples, |m| m.parse_misses);
    let type_hits = median_count(samples, |m| m.type_hits);
    let type_misses = median_count(samples, |m| m.type_misses);
    let verify_hits = median_count(samples, |m| m.verify_hits);
    let verify_misses = median_count(samples, |m| m.verify_misses);
    println!(
        "{functions},{scenario},{SAMPLES},{total:.3},{p95:.3},{lex:.3},{parse:.3},{resolve:.3},{types:.3},{verify:.3},{parse_hits},{parse_misses},{type_hits},{type_misses},{verify_hits},{verify_misses}"
    );
}

fn main() {
    println!(
        "functions,scenario,samples,total_ms,total_p95_ms,lex_ms,parse_ms,resolve_ms,type_ms,verify_ms,parse_cache_hits,parse_cache_misses,type_cache_hits,type_cache_misses,verify_cache_hits,verify_cache_misses"
    );
    for functions in [16, 128, 512, 2048] {
        let fixture = Fixture::new(functions);
        let first_module = fixture.directory.join("group_0.hue");
        let original = module_source(0, FUNCTIONS_PER_MODULE, 17);
        let edited = module_source(0, FUNCTIONS_PER_MODULE, 18);
        let mut cold = Vec::new();
        let mut warm = Vec::new();
        let mut incremental = Vec::new();
        for _ in 0..SAMPLES {
            fs::write(&first_module, &original).expect("reset fixture");
            let mut session = Session::default();
            cold.push(measure(&mut session, &fixture.directory));
            warm.push(measure(&mut session, &fixture.directory));
            fs::write(&first_module, &edited).expect("edit one function body");
            incremental.push(measure(&mut session, &fixture.directory));
        }
        report(functions, "cold-session", &cold);
        report(functions, "warm-session", &warm);
        report(functions, "one-function-edit", &incremental);
    }
}
