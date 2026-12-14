#[path = "../standalone_bench.rs"]
mod bench;

use bench::{
    Result, checked, executable, median_sorted, p95_sorted, positive, repo, require_windows_x64,
    rotate_indices, sorted,
};
use clap::Parser;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

#[derive(Parser)]
#[command(about = "Measure verified Windows FFI builds before and after the syntax change")]
struct Args {
    /// Old portable Hue compiler.
    #[arg(
        long,
        required_unless_present = "after_only",
        conflicts_with = "after_only"
    )]
    before: Option<PathBuf>,
    /// Run just the current compiler cases, without comparing to a historical binary.
    #[arg(long)]
    after_only: bool,
    /// New portable Hue compiler.
    #[arg(long)]
    after: PathBuf,
    #[arg(long, default_value = "11", value_parser = positive)]
    runs: usize,
    /// Use Hue's release build profile.
    #[arg(long)]
    release: bool,
}

type Metrics = BTreeMap<&'static str, f64>;

fn measure(compiler: &Path, root: &Path, backend: &str, release: bool) -> Result<Metrics> {
    let app = root.join("app.exe");
    let mut build = Command::new(compiler);
    build
        .current_dir(root)
        .args(["build", "main.hue", "--backend", backend, "--out"])
        .arg(&app)
        .args(["--clean", "--json", "--timings"]);
    if release {
        build.arg("--release");
    }
    let start = Instant::now();
    let output = checked(&mut build)?;
    let wall_ms = start.elapsed().as_secs_f64() * 1000.0;
    // Check that the generated application works, but don't include launch in the build timing.
    checked(Command::new(&app).current_dir(root))?;

    let report: Value = serde_json::from_slice(&output.stdout)?;
    let mut metrics = BTreeMap::from([
        ("wall_ms", wall_ms),
        ("exe_bytes", fs::metadata(app)?.len() as f64),
    ]);
    for (section, keys) in [
        (
            &report["timings"][0],
            &["c_header_ms", "resolve_ms", "type_ms", "verify_ms"][..],
        ),
        (
            &report["native"],
            &[
                "emit_ms",
                "lower_ms",
                "machine_codegen_ms",
                "c_compile_ms",
                "codegen_ms",
                "link_ms",
            ][..],
        ),
    ] {
        for &key in keys {
            let value = section[key]
                .as_f64()
                .ok_or_else(|| format!("missing timed metric {key}"))?;
            metrics.insert(key, value);
        }
    }
    Ok(metrics)
}

fn copy_tree(source: &Path, destination: &Path) -> Result<()> {
    fs::create_dir(destination)?;
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &destination.join(entry.file_name()))?;
        } else if kind.is_file() {
            fs::copy(entry.path(), destination.join(entry.file_name()))?;
        } else {
            return Err(format!("unexpected fixture file: {}", entry.path().display()).into());
        }
    }
    Ok(())
}

fn fixtures(
    root: &Path,
    before: Option<&Path>,
    after: &Path,
) -> Result<Vec<(&'static str, PathBuf, PathBuf)>> {
    let pure = root.join("pure");
    fs::create_dir(&pure)?;
    fs::write(pure.join("main.hue"), "fn main() -> i32 { 0 }\n")?;
    let copy = |source: &str, name: &str| -> Result<PathBuf> {
        let destination = root.join(name);
        copy_tree(&repo().join("examples").join(source), &destination)?;
        Ok(destination)
    };
    let mut cases = Vec::new();
    if let Some(before) = before {
        let original = copy("c_imports", "legacy_import")?;
        let file = original.join("main.hue");
        let source = fs::read_to_string(&file)?;
        if source.matches("trusted ffi fn ").count() != 1 {
            return Err("expected one FFI declaration in the C import fixture".into());
        }
        fs::write(
            file,
            source.replace("trusted ffi fn ", "trusted extern C fn "),
        )?;
        cases.push(("pure-before", before.into(), pure.clone()));
        cases.push(("c-import-before", before.into(), original));
    }
    cases.push(("pure-after", after.into(), pure));
    cases.push((
        "c-import-after",
        after.into(),
        copy("c_imports", "ffi_import")?,
    ));
    cases.push(("windows-dll", after.into(), copy("ffi_windows", "dll")?));
    cases.push((
        "c-callback-export",
        after.into(),
        copy("ffi_round_trip", "round_trip")?,
    ));
    if before.is_some() {
        cases.swap(1, 2);
    }
    Ok(cases)
}

fn main() -> Result<()> {
    let args = Args::parse();
    require_windows_x64()?;
    let before = args.before.as_deref().map(executable).transpose()?;
    let after = executable(&args.after)?;
    let temp = tempfile::Builder::new()
        .prefix("hue-ffi-bench-")
        .tempdir()?;
    let cases: Vec<_> = fixtures(temp.path(), before.as_deref(), &after)?
        .into_iter()
        .flat_map(|(name, compiler, root)| {
            ["c", "cranelift"]
                .into_iter()
                .map(move |backend| (name, compiler.clone(), root.clone(), backend))
        })
        .collect();
    let mut rows = vec![Vec::with_capacity(args.runs); cases.len()];
    for (_, compiler, root, backend) in &cases {
        measure(compiler, root, backend, args.release)?;
    }
    for iteration in 0..args.runs {
        for i in rotate_indices(cases.len(), iteration) {
            let (_, compiler, root, backend) = &cases[i];
            rows[i].push(measure(compiler, root, backend, args.release)?);
        }
    }
    for ((name, _, _, backend), samples) in cases.iter().zip(&rows) {
        let metrics: BTreeMap<_, _> = samples[0]
            .keys()
            .map(|&key| {
                let values = sorted(samples.iter().map(|row| row[key]).collect());
                (
                    key,
                    json!({"median":median_sorted(&values), "p95":p95_sorted(&values)}),
                )
            })
            .collect();
        println!(
            "{}",
            json!({"case":name, "backend":backend, "runs":args.runs,
            "profile":if args.release {"release"} else {"dev"}, "metrics":metrics})
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn historical_ffi_fixture_changes_only_the_declaration_spelling() {
        let temp = tempfile::tempdir().unwrap();
        let before = Path::new("legacy-hue");
        let after = Path::new("current-hue");
        let cases = fixtures(temp.path(), Some(before), after).unwrap();
        let old = cases
            .iter()
            .find(|(name, _, _)| *name == "c-import-before")
            .unwrap();
        let new = cases
            .iter()
            .find(|(name, _, _)| *name == "c-import-after")
            .unwrap();
        let older = fs::read_to_string(old.2.join("main.hue")).unwrap();
        let newer = fs::read_to_string(new.2.join("main.hue")).unwrap();
        assert_eq!(old.1, before);
        assert_eq!(new.1, after);
        assert_eq!(older.matches("trusted extern C fn ").count(), 1);
        assert_eq!(
            older.replace("trusted extern C fn ", "trusted ffi fn "),
            newer
        );
    }
}
