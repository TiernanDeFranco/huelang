#[path = "../tool_command.rs"]
mod tool_command;

use clap::{Parser, ValueEnum};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env,
    ffi::OsString,
    fs,
    path::{Component, Path, PathBuf},
    process::{ExitCode, Output},
    time::{Duration, Instant},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Scenario {
    Both,
    Unsafe,
    Wrong,
}

#[derive(Clone, Copy, ValueEnum)]
enum Backend {
    C,
    Cranelift,
}
impl Backend {
    fn name(self) -> &'static str {
        match self {
            Self::C => "c",
            Self::Cranelift => "cranelift",
        }
    }
}

#[derive(Parser)]
#[command(about = "Replay Hue regression and repair fixtures in isolated temporary projects")]
struct Args {
    #[arg(long)]
    hue: Option<OsString>,
    #[arg(long = "project")]
    projects: Vec<String>,
    #[arg(long, value_enum, default_value = "both")]
    scenario: Scenario,
    #[arg(long, value_enum, default_value = "cranelift")]
    backend: Backend,
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u32).range(1..))]
    max_repairs: u32,
    #[arg(long, default_value_t = 60, value_parser = clap::value_parser!(u64).range(1..))]
    timeout: u64,
    #[arg(long, default_value_t = 180, value_parser = clap::value_parser!(u64).range(1..))]
    repair_timeout: u64,
    #[arg(long)]
    json: bool,
    /// Optional local adapter and arguments; this option must be last.
    #[arg(long, num_args = 1.., allow_hyphen_values = true)]
    repair_command: Vec<OsString>,
}

struct Runner {
    cli: Args,
    hue: PathBuf,
    adapter: Option<PathBuf>,
}

fn read(path: &Path) -> Result<String> {
    Ok(tool_command::utf8(&fs::read(path)?).replace("\r\n", "\n"))
}

fn report(output: &Output, phase: &str) -> Result<Value> {
    if let Ok(value) = serde_json::from_str::<Value>(&tool_command::utf8(&output.stdout))
        && value.is_object()
    {
        return Ok(value);
    }
    Err(format!(
        "{phase} did not return JSON:\n{}\n{}",
        tool_command::utf8(&output.stdout),
        tool_command::utf8(&output.stderr)
    )
    .into())
}

impl Runner {
    fn run_project(
        &self,
        project: &Path,
        binary: &Path,
        checker_only: bool,
    ) -> Result<(Value, Value)> {
        let timeout = Duration::from_secs(self.cli.timeout);
        let (verified, verify_ms) = tool_command::run(
            &self.hue,
            &[
                "verify".into(),
                project.into(),
                "--memory".into(),
                "--json".into(),
            ],
            project,
            timeout,
            None,
        )?;
        let proof = report(&verified, "Hue verification")?;
        let diagnostics = proof
            .get("diagnostics")
            .cloned()
            .unwrap_or_else(|| json!([]));
        let mut evidence = json!({ "verify_ms": verify_ms, "diagnostic_codes": diagnostics.as_array().ok_or("invalid diagnostics")?
            .iter().map(|item| &item["code"]).collect::<Vec<_>>() });
        if !verified.status.success() || proof["status"] != "VERIFIED" || proof["ok"] != true {
            evidence["gate"] = json!("checker");
            return Ok((evidence, diagnostics));
        }
        // Never execute the deliberately checker-rejected fixture, even if verification regresses.
        if checker_only {
            evidence["gate"] = json!("unexpected_checker_pass");
            return Ok((evidence, json!([])));
        }
        if proof["assume_allocation_success"] != false
            || proof["assumes_foreign_contracts"] != false
            || proof["memory"]["verification_passed"] != true
            || proof["memory"]["may_allocate_heap"] != false
        {
            evidence["gate"] = json!("proof_policy");
            return Ok((
                evidence,
                json!([{"message":"Require verified, heapless code with no foreign or allocation-success assumptions."}]),
            ));
        }
        let (built, build_ms) = tool_command::run(
            &self.hue,
            &[
                "build".into(),
                project.into(),
                "--backend".into(),
                self.cli.backend.name().into(),
                "--out".into(),
                binary.into(),
                "--json".into(),
            ],
            project,
            timeout,
            None,
        )?;
        evidence["build_ms"] = json!(build_ms);
        if !built.status.success() || !binary.is_file() {
            evidence["gate"] = json!("build");
            return Ok((
                evidence,
                json!([{"message":"Native build failed", "stdout":tool_command::utf8(&built.stdout), "stderr":tool_command::utf8(&built.stderr)}]),
            ));
        }
        let (ran, run_ms) = tool_command::run(binary, &[], project, timeout, None)?;
        let stdout = tool_command::utf8(&ran.stdout);
        let stderr = tool_command::utf8(&ran.stderr);
        let exit_code = ran.status.code();
        evidence["stdout"] = json!(stdout);
        evidence["stderr"] = json!(stderr);
        evidence["exit_code"] = json!(exit_code);
        evidence["run_ms"] = json!(run_ms);
        if !ran.status.success() {
            evidence["gate"] = json!("behavior");
            return Ok((
                evidence,
                json!([{"message":"Independent behavior oracle failed", "exit_code":exit_code, "stdout":stdout, "stderr":stderr}]),
            ));
        }
        evidence["gate"] = json!("pass");
        Ok((evidence, json!([])))
    }

    fn propose(&self, attempt: Attempt<'_>) -> Result<String> {
        let Some(adapter) = &self.adapter else {
            return Ok(attempt.reference.into());
        };
        let before = snapshot(attempt.project)?;
        let mut fixed = BTreeMap::new();
        for path in files(attempt.project, false)? {
            if path != attempt.edited && path.extension().is_some_and(|ext| ext == "hue") {
                fixed.insert(project_path(attempt.project, &path)?, read(&path)?);
            }
        }
        let payload = json!({
            "task":"Fix only the source below. Preserve the specified behavior and memory safety.",
            "response":"Print only a JSON object with a single string field named source; do not edit files.",
            "file":project_path(attempt.project, attempt.edited)?,
            "scenario":attempt.behavior,
            "attempt":attempt.number,
            "source":attempt.current,
            "fixed_context":fixed,
            "feedback":attempt.feedback,
        });
        let (result, _) = tool_command::run(
            adapter,
            &self.cli.repair_command[1..],
            attempt.project,
            Duration::from_secs(self.cli.repair_timeout),
            Some(serde_json::to_vec(&payload)?),
        )?;
        if before != snapshot(attempt.project)? {
            return Err(
                "Repair command changed staged input files instead of returning a proposal.".into(),
            );
        }
        if !result.status.success() {
            return Err(format!(
                "Repair command failed ({}): {}",
                result.status,
                tool_command::utf8(&result.stderr)
            )
            .into());
        }
        let response = report(&result, "Repair command")?;
        if response.as_object().is_none_or(|map| map.len() != 1) {
            return Err("Expected only a string source field in the repair response.".into());
        }
        Ok(response
            .get("source")
            .and_then(Value::as_str)
            .ok_or("Expected only a string source field in the repair response.")?
            .into())
    }

    fn example(&self, directory: &Path, out: &Path, name: &str) -> Result<Vec<Value>> {
        let info: Value = serde_json::from_str(&read(&directory.join("case.json"))?)?;
        let source = info["source"].as_str().ok_or("missing editable source")?;
        let relative = Path::new(source);
        if source.contains(':')
            || relative
                .components()
                .any(|part| !matches!(part, Component::Normal(_)))
            || relative.extension().is_none_or(|ext| ext != "hue")
        {
            return Err(format!("Invalid editable source in {name}: {source}").into());
        }
        let staged = files(directory, true)?;
        let original = directory.join(relative);
        if !staged.contains(&original) {
            return Err("editable Hue source is not a staged fixture file".into());
        }
        let reference = read(&original)?;
        let selected = match self.cli.scenario {
            Scenario::Both => &[Scenario::Unsafe, Scenario::Wrong][..],
            Scenario::Unsafe => &[Scenario::Unsafe],
            Scenario::Wrong => &[Scenario::Wrong],
        };
        let mut results = Vec::new();
        for &scenario in selected {
            let variant = if scenario == Scenario::Unsafe {
                "unsafe"
            } else {
                "wrong"
            };
            let workspace = out.join(format!("{name}-{variant}"));
            fs::create_dir(&workspace)?;
            let project = workspace.join("project");
            let bins = workspace.join("bin");
            fs::create_dir(&bins)?;
            for input in &staged {
                let target = project.join(input.strip_prefix(directory)?);
                fs::create_dir_all(target.parent().ok_or("invalid staged path")?)?;
                fs::copy(input, target)?;
            }
            let edited = project.join(relative);
            let label = format!("{name}/mutation/{variant}.txt");
            let initial = read(&directory.join("mutation").join(format!("{variant}.txt")))?;
            let expected = expectation(&initial, scenario, &label)?;
            let (baseline, _) = self.run_project(
                &project,
                &bins.join(format!("baseline{}", env::consts::EXE_SUFFIX)),
                false,
            )?;
            if baseline["gate"] != "pass" {
                return Err(format!("{name} baseline failed: {baseline}").into());
            }

            fs::write(&edited, &initial)?;
            let mut current = initial;
            let mut attempts = Vec::new();
            for n in 0..=self.cli.max_repairs {
                let (mut outcome, feedback) = self.run_project(
                    &project,
                    &bins.join(format!("round-{n}{}", env::consts::EXE_SUFFIX)),
                    n == 0 && scenario == Scenario::Unsafe,
                )?;
                outcome["attempt"] = json!(n);
                if n == 0 {
                    require_rejection(&expected, &outcome, &label)?;
                }
                if outcome["gate"] == "pass" || n == self.cli.max_repairs {
                    attempts.push(outcome);
                    break;
                }
                let started = Instant::now();
                let patch = self.propose(Attempt {
                    project: &project,
                    edited: &edited,
                    current: &current,
                    feedback: &feedback,
                    number: n + 1,
                    reference: &reference,
                    behavior: &info["behavior"],
                })?;
                outcome["repair_ms"] = json!(tool_command::elapsed(started));
                attempts.push(outcome);
                if patch == current {
                    return Err(format!("{name}: repair proposed exactly the same source.").into());
                }
                if has_waiver(&patch) {
                    return Err(format!(
                        "{name}: repair uses a waiver or changes the execution boundary."
                    )
                    .into());
                }
                fs::write(&edited, &patch)?;
                current = patch;
            }
            let ok = attempts.last().is_some_and(|a| a["gate"] == "pass");
            results.push(json!({"project": name, "scenario":variant, "baseline":baseline, "expected_rejection":expected, "attempts":attempts, "ok":ok}));
        }
        Ok(results)
    }
}

struct Attempt<'a> {
    project: &'a Path,
    edited: &'a Path,
    current: &'a str,
    feedback: &'a Value,
    number: u32,
    reference: &'a str,
    behavior: &'a Value,
}

fn project_path(root: &Path, path: &Path) -> Result<String> {
    Ok(path
        .strip_prefix(root)?
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/"))
}

fn files(root: &Path, stage: bool) -> Result<Vec<PathBuf>> {
    fn visit(root: &Path, stage: bool, out: &mut Vec<PathBuf>) -> Result<()> {
        for entry in fs::read_dir(root)? {
            let entry = entry?;
            if entry.file_name() == "target"
                || (stage && (entry.file_name() == "mutation" || entry.file_name() == "case.json"))
            {
                continue;
            }
            let kind = entry.file_type()?;
            if kind.is_symlink() {
                return Err(format!(
                    "Symbolic links are not allowed in staged inputs: {}",
                    entry.path().display()
                )
                .into());
            }
            if kind.is_dir() {
                visit(&entry.path(), stage, out)?;
            }
            if kind.is_file() {
                out.push(entry.path());
            }
        }
        Ok(())
    }
    if !fs::symlink_metadata(root)?.file_type().is_dir() {
        return Err("staged project root is not a directory".into());
    }
    let mut output = Vec::new();
    visit(root, stage, &mut output)?;
    output.sort();
    Ok(output)
}

fn snapshot(project: &Path) -> Result<BTreeMap<String, [u8; 32]>> {
    files(project, false)?
        .into_iter()
        .map(|path| {
            Ok((
                project_path(project, &path)?,
                Sha256::digest(fs::read(path)?).into(),
            ))
        })
        .collect()
}

fn annotation(record: &str) -> Option<&str> {
    let record = record.trim().strip_prefix("//")?.trim_start();
    for prefix in ["assert-fail", "assert-exit"] {
        if let Some(rest) = record.strip_prefix(prefix)
            && !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_')
        {
            return Some(record);
        }
    }
    None
}

fn diagnostic(code: &str) -> bool {
    let Some(code) = code.strip_prefix("HUE-") else {
        return false;
    };
    let n = code.bytes().take_while(u8::is_ascii_uppercase).count();
    n > 0 && code.len() == n + 3 && code.as_bytes()[n..].iter().all(u8::is_ascii_digit)
}

fn expectation(source: &str, scenario: Scenario, label: &str) -> Result<Value> {
    let directives: Vec<_> = source.lines().filter_map(annotation).collect();
    let unsafe_case = scenario == Scenario::Unsafe;
    let (prefix, hint) = if unsafe_case {
        ("assert-fail:", "// assert-fail: HUE-M001")
    } else {
        ("assert-exit:", "// assert-exit: 3")
    };
    if directives.len() != 1 {
        return Err(format!("{label}: expected exactly one annotation such as {hint}.").into());
    }
    if let Some(value) = directives[0].strip_prefix(prefix).map(str::trim_start) {
        if unsafe_case && diagnostic(value) {
            return Ok(json!({"gate":"checker","diagnostic":value}));
        }
        if !unsafe_case
            && !value.starts_with('0')
            && value.bytes().all(|b| b.is_ascii_digit())
            && let Ok(exit) = value.parse::<u8>()
            && exit != 0
        {
            return Ok(json!({"gate":"behavior","exit_code":exit}));
        }
    }
    Err(format!("{label}: malformed or misplaced annotation; expected {hint}.").into())
}

fn require_rejection(expected: &Value, actual: &Value, label: &str) -> Result<()> {
    let matched = actual["gate"] == expected["gate"]
        && if expected["gate"] == "checker" {
            actual["diagnostic_codes"]
                .as_array()
                .is_some_and(|codes| codes.contains(&expected["diagnostic"]))
        } else {
            actual["exit_code"] == expected["exit_code"]
        };
    if matched {
        return Ok(());
    }
    let wanted = expected.get("diagnostic").unwrap_or(&expected["exit_code"]);
    Err(format!(
        "{label}: expected {} rejection ({wanted}); got {actual}.",
        expected["gate"]
    )
    .into())
}

fn has_waiver(source: &str) -> bool {
    if source
        .split(|c: char| !c.is_alphanumeric() && c != '_')
        .any(|word| matches!(word, "unsafe" | "trusted" | "ffi"))
    {
        return true;
    }
    source.match_indices('[').any(|(i, _)| {
        source[i + 1..]
            .trim_start()
            .strip_prefix('#')
            .map(str::trim_start)
            .is_some_and(|tail| {
                ["target", "allocator", "link"]
                    .iter()
                    .any(|p| tail.starts_with(p))
            })
    })
}

fn entry() -> Result<bool> {
    let cli = Args::parse();
    let name = cli
        .hue
        .clone()
        .or_else(|| env::var_os("HUE_CLI"))
        .unwrap_or_else(|| "hue".into());
    let hue = tool_command::locate(&name)
        .ok_or_else(|| format!("Hue executable not found: {}", name.to_string_lossy()))?;
    let adapter = cli
        .repair_command
        .first()
        .map(|name| tool_command::locate(name).ok_or("Repair adapter executable not found."))
        .transpose()?;
    let runner = Runner { cli, hue, adapter };
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../examples/failure_types");
    let mut available = BTreeMap::new();
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry.file_type()?.is_dir() && entry.path().join("case.json").is_file() {
            available.insert(
                entry.file_name().to_string_lossy().into_owned(),
                entry.path(),
            );
        }
    }
    let names: Vec<_> = if runner.cli.projects.is_empty() {
        available.keys().cloned().collect()
    } else {
        runner.cli.projects.clone()
    };
    if names.is_empty() || names.iter().any(|name| !available.contains_key(name)) {
        return Err(format!(
            "Choose an example from: {}",
            available.keys().cloned().collect::<Vec<_>>().join(", ")
        )
        .into());
    }
    let mode = if runner.adapter.is_some() {
        "external_repair_command"
    } else {
        "deterministic_reference_replay"
    };
    let started = Instant::now();
    let out = tempfile::Builder::new()
        .prefix("hue-failure-types-")
        .tempdir()?;
    let mut cases = Vec::new();
    let mut error = None;
    for name in names {
        match runner.example(&available[&name], out.path(), &name) {
            Ok(results) => cases.extend(results),
            Err(failure) => {
                error = Some(failure.to_string());
                break;
            }
        }
    }
    let ok = error.is_none() && !cases.is_empty() && cases.iter().all(|case| case["ok"] == true);
    let elapsed = tool_command::elapsed(started);
    if runner.cli.json {
        let mut summary = json!({"ok":ok,"repair_mode":mode,"backend":runner.cli.backend.name(),"elapsed_ms":elapsed,"cases":cases});
        if let Some(error) = error {
            summary["error"] = json!(error);
        }
        println!("{}", serde_json::to_string_pretty(&summary)?);
    } else {
        println!("Hue failure types ({mode}, {})", runner.cli.backend.name());
        for case in cases {
            let mut labels = Vec::new();
            for attempt in case["attempts"].as_array().ok_or("missing attempts")? {
                let gate = attempt["gate"].as_str().ok_or("missing gate")?;
                labels.push(match gate {
                    "checker" => format!(
                        "checker rejected ({})",
                        attempt["diagnostic_codes"]
                            .as_array()
                            .ok_or("invalid diagnostic list")?
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    "behavior" => format!("oracle rejected (exit {})", attempt["exit_code"]),
                    "pass" => "verified + ran".into(),
                    other => other.into(),
                });
            }
            println!(
                "  {}/{}: {}",
                case["project"].as_str().unwrap_or(""),
                case["scenario"].as_str().unwrap_or(""),
                labels.join(" -> ")
            );
        }
        if let Some(error) = error {
            eprintln!("{error}");
        }
        println!("{} in {elapsed:.0} ms", if ok { "PASS" } else { "FAIL" });
    }
    Ok(ok)
}

fn main() -> ExitCode {
    match entry() {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("{error}");
            ExitCode::from(2)
        }
    }
}
