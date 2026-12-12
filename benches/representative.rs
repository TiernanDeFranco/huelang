use hue::{Check, Session, Settings};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const SETTINGS: Settings = Settings {
    assume_allocation_success: true,
};
const FILES: [(&str, &str); 3] = [
    (
        "main.hue",
        include_str!("../examples/representative/main.hue"),
    ),
    (
        "readings.hue",
        include_str!("../examples/representative/readings.hue"),
    ),
    (
        "score.hue",
        include_str!("../examples/representative/score.hue"),
    ),
];

struct Fixture(PathBuf);

impl Fixture {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock precedes epoch")
            .as_nanos();
        let dir =
            env::temp_dir().join(format!("hue-representative-{}-{nonce}", std::process::id()));
        fs::create_dir(&dir).expect("create isolated fixture");
        let fixture = Self(dir);
        fixture.reset();
        fixture
    }

    fn entry(&self) -> PathBuf {
        self.0.join("main.hue")
    }

    fn write(&self, name: &str, source: &str) {
        fs::write(self.0.join(name), source).expect("write fixture source");
    }

    fn reset(&self) {
        for (name, source) in FILES {
            self.write(name, source);
        }
    }

    fn rewrite(&self, name: &str, old: &str, new: &str) {
        assert_eq!(old.len(), new.len(), "edits must preserve source width");
        let source = FILES.iter().find(|(file, _)| *file == name).unwrap().1;
        assert_eq!(source.matches(old).count(), 1, "edit needle must be unique");
        self.write(name, &source.replacen(old, new, 1));
    }

    fn add_module(&self) {
        let entry = format!("use project_notes;\n{}", FILES[0].1);
        self.write("main.hue", &entry);
        self.write("project_notes.hue", "pkg fn revision() -> usize { 1 }\n");
    }

    fn reload_app(&self) {
        for (name, source) in FILES {
            self.write(name, &format!("// Reloaded application source.\n{source}"));
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        for (name, _) in FILES {
            let _ = fs::remove_file(self.0.join(name));
        }
        let _ = fs::remove_file(self.0.join("project_notes.hue"));
        let _ = fs::remove_dir(&self.0);
    }
}

struct Options {
    cli: PathBuf,
    label: String,
    samples: usize,
}

fn options() -> Options {
    let mut args = env::args().skip(1);
    let mut opts = Options {
        cli: PathBuf::from("target")
            .join("release")
            .join(format!("hue{}", env::consts::EXE_SUFFIX)),
        label: "current".into(),
        samples: 40,
    };
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--bench" => {}
            "--cli" => opts.cli = args.next().expect("CLI path").into(),
            "--label" => opts.label = args.next().expect("run label"),
            "--samples" => {
                opts.samples = args
                    .next()
                    .expect("sample count")
                    .parse()
                    .expect("positive integer sample count")
            }
            _ => panic!("unrecognized harness option {arg}"),
        }
    }
    assert!(opts.samples >= 2, "need at least two samples");
    assert!(
        opts.label
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_')),
        "label must use ASCII letters, digits, dashes or underscores"
    );
    opts.cli = opts
        .cli
        .canonicalize()
        .expect("build the release CLI first, or pass --cli");
    opts
}

type Sample = BTreeMap<String, f64>;

fn cold_cli(cli: &Path, entry: &Path, expected_code: Option<&str>) -> Sample {
    let start = Instant::now();
    let output = Command::new(cli)
        .arg("check")
        .arg(entry)
        .args(["--json", "--timings", "--assume-allocation-success"])
        .output()
        .expect("run release compiler CLI");
    let wall = start.elapsed();
    let result: Value = serde_json::from_slice(&output.stdout).unwrap_or_else(|_| {
        panic!(
            "invalid CLI response: {}",
            String::from_utf8_lossy(&output.stderr)
        )
    });
    assert_eq!(output.status.success(), expected_code.is_none(), "{result}");
    assert_outcome(&result, expected_code);
    let mut sample = result["timings"][0]
        .as_object()
        .expect("CLI timing object")
        .iter()
        .filter_map(|(name, value)| value.as_f64().map(|value| (name.clone(), value)))
        .collect::<Sample>();
    sample.insert("wall_ms".into(), milliseconds(wall));
    sample
}

fn assert_outcome(json: &Value, expected: Option<&str>) {
    let diagnostics = json["diagnostics"].as_array().expect("diagnostics array");
    match expected {
        None => assert!(diagnostics.is_empty(), "{json}"),
        Some(code) => {
            assert_eq!(diagnostics.len(), 1, "{json}");
            assert_eq!(diagnostics[0]["code"], code);
            assert_eq!(diagnostics[0]["status"], "VIOLATION");
        }
    }
}

fn milliseconds(value: Duration) -> f64 {
    value.as_secs_f64() * 1000.0
}

fn check(session: &mut Session, path: &Path) -> (Check, Sample) {
    let start = Instant::now();
    let result = session.check(path, SETTINGS);
    let wall = start.elapsed();
    let sample = session_sample(&result, wall);
    (result, sample)
}

fn session_sample(result: &Check, wall: Duration) -> Sample {
    let t = result.timings;
    [
        ("wall_ms", milliseconds(wall)),
        ("load_ms", milliseconds(t.load)),
        ("std_discovery_ms", milliseconds(t.std_discovery)),
        ("diagnostics_ms", milliseconds(t.diagnostics)),
        ("cache_ms", milliseconds(t.cache)),
        ("lex_ms", milliseconds(t.lex)),
        ("parse_ms", milliseconds(t.parse)),
        ("resolve_ms", milliseconds(t.resolve)),
        ("type_ms", milliseconds(t.types)),
        ("verify_ms", milliseconds(t.verify)),
        ("parse_cache_hits", result.project.parse_cache_hits as f64),
        (
            "parse_cache_misses",
            result.project.parse_cache_misses as f64,
        ),
        ("type_cache_hits", result.type_cache.hits as f64),
        ("type_cache_misses", result.type_cache.misses as f64),
        ("cache_hits", result.cache.hits as f64),
        ("cache_misses", result.cache.misses as f64),
        ("std_verify_hits", result.std_cache.hits as f64),
        ("std_verify_misses", result.std_cache.misses as f64),
        ("std_portable_hits", result.std_portable_hits as f64),
    ]
    .into_iter()
    .map(|(name, number)| (name.to_owned(), number))
    .collect()
}

fn assert_clean(expected: &Check, path: &Path) {
    let clean = Session::default().check(path, SETTINGS);
    assert_eq!(
        expected.diagnostics, clean.diagnostics,
        "incremental diagnostics"
    );
    assert_eq!(expected.summaries, clean.summaries, "incremental summaries");
    assert_eq!(
        expected.inferred_contracts, clean.inferred_contracts,
        "inferred contracts"
    );
    assert_eq!(
        expected.verification_layers, clean.verification_layers,
        "call layers"
    );
    assert_eq!(expected.reports.len(), clean.reports.len());
    for (incremental, fresh) in expected.reports.iter().zip(clean.reports.iter()) {
        assert_eq!(incremental.diagnostics, fresh.diagnostics);
        assert_eq!(incremental.proven_sites, fresh.proven_sites);
        assert_eq!(incremental.reached_calls, fresh.reached_calls);
    }
}

fn rehearse(session: &mut Session, fixture: &Fixture, entry: &Path) {
    fixture.reset();
    let check = session.check(entry, SETTINGS);
    assert!(check.diagnostics.is_empty(), "{:#?}", check.diagnostics);
}

fn report(label: &str, all: BTreeMap<&str, Vec<Sample>>) {
    println!("label,scenario,metric,samples,median,p95");
    for (scenario, samples) in all {
        for metric in samples[0].keys() {
            let mut values = samples
                .iter()
                .map(|sample| sample[metric])
                .collect::<Vec<_>>();
            values.sort_unstable_by(f64::total_cmp);
            let n = values.len();
            let median = (values[(n - 1) / 2] + values[n / 2]) / 2.0;
            let p95 = values[(n * 95).div_ceil(100) - 1];
            println!("{label},{scenario},{metric},{n},{median:.6},{p95:.6}");
        }
    }
}

fn main() {
    if cfg!(debug_assertions) {
        eprintln!("representative benchmark requires the Cargo bench profile");
        return;
    }
    let opts = options();
    let fixture = Fixture::new();
    let entry = fixture.entry();
    let second_fixture = Fixture::new();
    second_fixture.add_module();
    let second_entry = second_fixture.entry();
    let mut all = BTreeMap::<&str, Vec<Sample>>::new();
    let mut push = |name, sample| all.entry(name).or_default().push(sample);
    let source_lines = FILES
        .iter()
        .map(|(_, source)| source.lines().count())
        .sum::<usize>();
    eprintln!(
        "Representative fixture: {source_lines} application lines in {} files",
        FILES.len()
    );

    // Warm up executable and OS file caches. A cold CLI sample means fresh
    // process and compiler caches, so it still uses ordinary OS caching.
    cold_cli(&opts.cli, &entry, None);

    for _ in 0..opts.samples {
        fixture.reset();
        push("cli-cold", cold_cli(&opts.cli, &entry, None));
        let mut session = Session::default();
        let (baseline, initial) = check(&mut session, &entry);
        assert!(
            baseline.diagnostics.is_empty(),
            "{:#?}",
            baseline.diagnostics
        );
        push("session-cold", initial);

        let (warm, unchanged) = check(&mut session, &entry);
        assert_eq!(warm.cache.misses, 0);
        push("session-warm", unchanged);

        let (different_project, reusable_std) = check(&mut session, &second_entry);
        assert!(
            different_project.diagnostics.is_empty(),
            "{:#?}",
            different_project.diagnostics
        );
        assert_clean(&different_project, &second_entry);
        push("std-cached-fresh-project", reusable_std);
        rehearse(&mut session, &fixture, &entry);

        fixture.reload_app();
        let (reload, user_reload) = check(&mut session, &entry);
        assert!(reload.diagnostics.is_empty(), "{:#?}", reload.diagnostics);
        assert_clean(&reload, &entry);
        push("std-cached-user-reload", user_reload);
        rehearse(&mut session, &fixture, &entry);

        fixture.rewrite("readings.hue", "    6", "    7");
        let (body, local) = check(&mut session, &entry);
        assert!(body.diagnostics.is_empty(), "{:#?}", body.diagnostics);
        assert_eq!(
            body.cache.misses, 1,
            "an unchanged contract keeps caller proofs"
        );
        assert_clean(&body, &entry);
        push("session-edit-local-body", local);
        rehearse(&mut session, &fixture, &entry);

        fixture.rewrite("readings.hue", "    1", "    2");
        let (inferred, changed) = check(&mut session, &entry);
        assert!(
            inferred.diagnostics.is_empty(),
            "{:#?}",
            inferred.diagnostics
        );
        assert_ne!(inferred.inferred_contracts, baseline.inferred_contracts);
        assert!(
            inferred.cache.misses >= 2,
            "a changed inferred contract rechecks callers"
        );
        assert_clean(&inferred, &entry);
        push("session-edit-inferred-contract", changed);
        rehearse(&mut session, &fixture, &entry);

        fixture.rewrite("main.hue", "[$first, $second]", "[$second, $first]");
        let (expanded, macro_edit) = check(&mut session, &entry);
        assert!(
            expanded.diagnostics.is_empty(),
            "{:#?}",
            expanded.diagnostics
        );
        assert_eq!(expanded.project.expansion_cache_misses, 1);
        assert_eq!(expanded.cache.misses, 1);
        assert_clean(&expanded, &entry);
        let site = &expanded.project.expansions[0];
        let before = &baseline.project.expansions[0];
        assert_ne!(
            expanded.sources.files[site.generated_file].text,
            baseline.sources.files[before.generated_file].text
        );
        push("session-edit-macro", macro_edit);
        rehearse(&mut session, &fixture, &entry);

        fixture.rewrite("readings.hue", "export fn ready()", "export@fn ready()");
        let (effect, effect_edit) = check(&mut session, &entry);
        assert_eq!(effect.diagnostics.len(), 1, "{:#?}", effect.diagnostics);
        assert_eq!(effect.diagnostics[0].code, "HUE-T018");
        assert_eq!(effect.type_cache.misses, 2);
        assert_clean(&effect, &entry);
        push("session-edit-allocation-effect", effect_edit);
        rehearse(&mut session, &fixture, &entry);

        fixture.rewrite("main.hue", "get_i32(&values, 1)", "get_i32(&values, 9)");
        let (bad, invalid) = check(&mut session, &entry);
        assert_eq!(bad.diagnostics.len(), 1, "{:#?}", bad.diagnostics);
        assert_eq!(bad.diagnostics[0].code, "HUE-M009");
        assert_eq!(bad.diagnostics[0].status.as_deref(), Some("VIOLATION"));
        assert_clean(&bad, &entry);
        push("session-edit-invalid-call", invalid);
        push(
            "cli-cold-invalid",
            cold_cli(&opts.cli, &entry, Some("HUE-M009")),
        );
    }

    report(&opts.label, all);
}
