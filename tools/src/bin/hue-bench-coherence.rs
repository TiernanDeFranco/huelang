#[path = "../bench/mod.rs"]
mod bench;
use bench::{Metrics, Result, elapsed_ms, repo, run, summarize};
use clap::Parser;
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

#[derive(Parser)]
#[command(about = "Measure cross-package coherence checks")]
struct Args {
    #[arg(long, required = true)]
    cli: Vec<PathBuf>,
    #[arg(long, default_value_t = 25)]
    samples: usize,
    #[arg(long, default_value_t = 256)]
    implementations: usize,
}
const PACKAGES: [&str; 4] = ["protocol", "model", "adapter_a", "adapter_b"];

fn fixture(root: &Path, count: usize) -> Result<()> {
    for pkg in PACKAGES.into_iter().chain(["app"]) {
        fs::create_dir_all(root.join(pkg))?;
    }
    fs::write(
        root.join("protocol/lib.hue"),
        "export trait ReadAs<T> { export fn read(&self) -> T; }\n",
    )?;
    fs::write(
        root.join("model/lib.hue"),
        (0..count)
            .map(|i| format!("export struct R{i} {{ export value: i32 }}\n"))
            .collect::<String>(),
    )?;
    for (name, start) in [("adapter_a", 0), ("adapter_b", 1)] {
        let body = (start..count).step_by(2).map(|i|
            format!("impl protocol::lib::ReadAs<i32> for model::lib::R{i} {{\n    fn read(&self) -> i32 {{ (*self).value }}\n}}\n"))
            .collect::<String>();
        fs::write(root.join(name).join("lib.hue"), body)?;
    }
    fs::write(
        root.join("app/main.hue"),
        "use model::lib::{R0, R1};\nfn main() {\n    let a = R0 { value: 2 };\n    let b = R1 { value: 3 };\n    protocol::lib::ReadAs::<i32>::R0::read(&a);\n    protocol::lib::ReadAs::<i32>::R1::read(&b);\n}\n",
    )?;
    Ok(())
}
fn measure(cli: &Path, project: &Path, valid: bool) -> Result<(Metrics, Value)> {
    let mut cmd = Command::new(cli);
    cmd.current_dir(repo())
        .arg("verify")
        .arg(project.join("app/main.hue"));
    for package in PACKAGES {
        cmd.arg("--extern").arg(format!(
            "{package}={}",
            project.join(package).join("lib.hue").display()
        ));
    }
    cmd.args(["--json", "--timings", "--clean"]);
    let start = Instant::now();
    let out = run(&mut cmd, i32::from(!valid))?;
    let wall = elapsed_ms(start);
    let out: Value = serde_json::from_slice(&out.stdout)?;
    if out["ok"] != valid
        || (!valid
            && out["diagnostics"]
                .as_array()
                .map(|ds| ds.iter().map(|d| d["code"].as_str()).collect::<Vec<_>>())
                != Some(vec![Some("HUE-R009")]))
    {
        return Err(format!(
            "{cli:?}: unexpected verification diagnostics {}",
            out["diagnostics"]
        )
        .into());
    }
    let [timing] = out["timings"]
        .as_array()
        .ok_or("expected timing array")?
        .as_slice()
    else {
        return Err("expected one timing report".into());
    };
    let row = Metrics::from([
        ("wall_ms".into(), wall),
        (
            "resolve_ms".into(),
            timing["resolve_ms"].as_f64().ok_or("missing resolve_ms")?,
        ),
        (
            "verify_ms".into(),
            timing["verify_ms"].as_f64().ok_or("missing verify_ms")?,
        ),
    ]);
    Ok((row, json!([out["status"], out["verification"]])))
}
fn main() -> Result<()> {
    let args = Args::parse();
    if args.samples == 0 || args.implementations < 2 {
        return Err("use at least one sample and two implementations".into());
    }
    let clis: Vec<_> = args
        .cli
        .iter()
        .map(fs::canonicalize)
        .collect::<std::io::Result<_>>()?;
    if clis.iter().collect::<std::collections::BTreeSet<_>>().len() != clis.len() {
        return Err("duplicate --cli".into());
    }
    let dir = tempfile::Builder::new()
        .prefix("hue-coherence-")
        .tempdir()?;
    let original = repo().join("tests/fixtures/coherence");
    let good = dir.path().join("valid");
    for source in bench::files_under(&original)? {
        let output = good.join(source.strip_prefix(&original)?);
        fs::create_dir_all(output.parent().ok_or("missing parent")?)?;
        fs::copy(source, output)?;
    }
    fs::copy(
        good.join("adapter_b/lib_bool.hue"),
        good.join("adapter_b/lib.hue"),
    )?;
    let large = dir.path().join("scaled");
    fixture(&large, args.implementations)?;
    for (label, source, valid) in [
        ("five-package-valid".into(), good, true),
        ("five-package-conflict".into(), original, false),
        (
            format!("{}-implementations", args.implementations),
            large,
            true,
        ),
    ] {
        let reference = measure(&clis[0], &source, valid)?.1;
        for cli in &clis[1..] {
            measure(cli, &source, valid)?;
        }
        let mut rows = vec![vec![]; clis.len()];
        for sample in 0..args.samples {
            for j in 0..clis.len() {
                let i = if sample % 2 == 0 {
                    j
                } else {
                    clis.len() - 1 - j
                };
                let (row, result) = measure(&clis[i], &source, valid)?;
                if result != reference {
                    return Err(format!("{label}: verification differs for {:?}", clis[i]).into());
                }
                rows[i].push(row);
            }
        }
        for (cli, samples) in clis.iter().zip(rows) {
            println!(
                "{}",
                bench::merge(
                    json!({"cli":cli,"workload":label,"samples":args.samples}),
                    summarize(&samples)
                )
            );
        }
    }
    Ok(())
}
