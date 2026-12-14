#[path = "../bench/mod.rs"]
mod bench;
use bench::{Metrics, Result, binary, build, elapsed_ms, merge, repo, run, summarize};
use clap::Parser;
use serde_json::json;
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

#[derive(Parser)]
#[command(about = "Compare clean and edited Hue builds across native backends")]
struct Args {
    #[arg(long)]
    hue: PathBuf,
    #[arg(
        long,
        value_delimiter = ',',
        default_value = "clamp,kernel,100,10000,100000"
    )]
    workloads: Vec<String>,
    #[arg(long,value_delimiter=',',default_value="dev,release",value_parser=["dev","release"])]
    profiles: Vec<String>,
    #[arg(long,value_delimiter=',',default_value="c,cranelift",value_parser=["c","cranelift"])]
    backends: Vec<String>,
    #[arg(long,value_delimiter=',',default_value="clean,edit",value_parser=["clean","edit"])]
    modes: Vec<String>,
    #[arg(long, default_value_t = 9)]
    samples: usize,
    #[arg(long, default_value_t = 2)]
    warmups: usize,
    #[arg(long, default_value_t = 7)]
    run_samples: usize,
    #[arg(long)]
    rss: bool,
    #[arg(long)]
    foreign_cache: bool,
}
const LANE: &str = "fn lane_ID(input: i32) -> i32\n    req: [input >= 0, input <= 250]\n    ens: [result >= 0, result <= 250]\n{\n    let shifted = input + OFFSET;\n    if shifted > 250 { return shifted - 251; }\n    shifted\n}\n\n";
fn lane(n: usize, offset: usize) -> String {
    LANE.replace("ID", &n.to_string())
        .replace("OFFSET", &offset.to_string())
}
struct Fixture {
    lines: usize,
    lanes: usize,
    expected: i32,
    file: PathBuf,
    contents: String,
    change: Box<dyn Fn(usize) -> (String, String, i32)>,
}
impl Fixture {
    fn edit(&self, i: usize) -> Result<i32> {
        let (from, to, expected) = (self.change)(i);
        let updated = self.contents.replacen(&from, &to, 1);
        fs::write(&self.file, updated)?;
        Ok(expected)
    }
}
fn fixture(root: &Path, label: &str) -> Result<Fixture> {
    match label {
        "clamp" => {
            let source = repo().join("examples/c_imports");
            let mut lines = 0;
            for file in bench::files_under(&source)? {
                let out = root.join(file.strip_prefix(&source)?);
                fs::create_dir_all(out.parent().ok_or("missing parent")?)?;
                let contents = fs::read_to_string(file)?;
                lines += contents.lines().count();
                fs::write(out, contents)?;
            }
            let file = root.join("main.hue");
            Ok(Fixture {
                lines,
                lanes: 0,
                expected: 0,
                contents: fs::read_to_string(&file)?,
                file,
                change: Box::new(|i| ("= 400;".into(), format!("= {};", 401 + i), 0)),
            })
        }
        "kernel" => {
            let mut contents = lane(0, 1);
            let mut previous = "lane_0".to_string();
            let width = 16;
            let groups = 5;
            for i in 0..groups {
                let name = format!("batch_{i}");
                contents.push_str(&format!("fn {name}(input: i32) -> i32\n    req: [input >= 0, input <= 250]\n    ens: [result >= 0, result <= 250]\n{{\n    let mut reading = input;\n    let mut index: usize = 0;\n    while index < {width} {{\n        reading = {previous}(reading);\n        index += 1;\n    }}\n    reading\n}}\n\n"));
                previous = name;
            }
            contents.push_str(&format!("fn main() -> i32 {{ {previous}(0) }}\n"));
            let file = root.join("main.hue");
            fs::write(&file, &contents)?;
            let rounds = 16usize.pow(groups as u32);
            Ok(Fixture {
                lines: contents.lines().count(),
                lanes: 1,
                expected: (rounds % 251) as i32,
                file,
                contents,
                change: Box::new(move |i| {
                    let key = 2 + i % 49;
                    (
                        "input + 1;".into(),
                        format!("input + {key};"),
                        ((rounds * key) % 251) as i32,
                    )
                }),
            })
        }
        "records" => {
            let mut contents = String::from("struct Reading {\n");
            for i in 0..48 {
                contents.push_str(&format!("    f{i}: u8,\n"));
            }
            contents.push_str("}\n");
            let mut checksum = 0;
            for lane in 0..96 {
                contents.push_str(&format!("fn lane_{lane}(reading: &Reading, seed: u8) -> u8 {{\n    let mut result = seed.bit_xor({lane});\n"));
                checksum ^= lane;
                for i in 0..48 {
                    contents.push_str(&format!("    result = result.bit_xor((*reading).f{i});\n"));
                    checksum ^= (i * 17) % 251;
                }
                contents.push_str("    result\n}\n");
            }
            contents.push_str("fn main() -> i32 {\n    let reading = Reading {\n");
            for i in 0..48 {
                contents.push_str(&format!("        f{i}: {},\n", (i * 17) % 251));
            }
            contents.push_str("    };\n    let mut result: u8 = 0;\n");
            for i in 0..96 {
                contents.push_str(&format!("    result = lane_{i}(&reading, result);\n"));
            }
            contents.push_str("    i32(result) % 251\n}\n");
            let file = root.join("main.hue");
            fs::write(&file, &contents)?;
            Ok(Fixture {
                lines: contents.lines().count(),
                lanes: 96,
                expected: checksum % 251,
                file,
                contents,
                change: Box::new(move |i| {
                    let key = (1 + i % 250) as i32;
                    (
                        "seed.bit_xor(0);".into(),
                        format!("seed.bit_xor({key});"),
                        (checksum ^ key) % 251,
                    )
                }),
            })
        }
        requested => {
            let requested: usize = requested.parse()?;
            if requested == 0 {
                return Err("requested lines must be positive".into());
            }
            let lanes = requested.div_ceil(10);
            let mut modules = vec![];
            let mut source_lines = 0;
            let mut sum = 0;
            for start in (0..lanes).step_by(64) {
                let name = format!("telemetry_{}", modules.len());
                let end = (start + 64).min(lanes);
                let mut code = String::new();
                for i in start..end {
                    let offset = i % 13 + 1;
                    sum += offset;
                    code.push_str(&lane(i, offset));
                }
                code.push_str("pkg fn run(input: i32) -> i32\n    req: [input >= 0, input <= 250]\n    ens: [result >= 0, result <= 250]\n{\n    let mut reading = input;\n");
                for i in start..end {
                    code.push_str(&format!("    reading = lane_{i}(reading);\n"));
                }
                code.push_str("    reading\n}\n");
                source_lines += code.lines().count();
                fs::write(root.join(format!("{name}.hue")), code)?;
                modules.push(name);
            }
            let mut main = String::from("fn main() -> i32 {\n    let mut reading = 0;\n");
            for name in modules {
                main.push_str(&format!("    reading = {name}::run(reading);\n"));
            }
            main.push_str("    reading\n}\n");
            fs::write(root.join("main.hue"), &main)?;
            let file = root.join("telemetry_0.hue");
            Ok(Fixture {
                lines: source_lines + main.lines().count(),
                lanes,
                expected: (sum % 251) as i32,
                contents: fs::read_to_string(&file)?,
                file,
                change: Box::new(move |i| {
                    let key = 2 + i % 49;
                    (
                        "input + 1;".into(),
                        format!("input + {key};"),
                        ((sum - 1 + key) % 251) as i32,
                    )
                }),
            })
        }
    }
}
fn main() -> Result<()> {
    let args = Args::parse();
    if args.samples == 0 {
        return Err("--samples must be positive".into());
    }
    let hue = fs::canonicalize(args.hue.clone())?;
    let restricted = bench::restricted_windows_environment()?;
    for label in &args.workloads {
        for profile in &args.profiles {
            for mode in &args.modes {
                let dir = tempfile::Builder::new()
                    .prefix("hue-native-comparison-")
                    .tempdir()?;
                let root = dir.path();
                let fx = fixture(root, label)?;
                let mut expected = fx.expected;
                let mut cases = vec![];
                for backend in &args.backends {
                    let output = root.join(backend).join(binary("app"));
                    fs::create_dir(root.join(backend))?;
                    let mut command = Command::new(&hue);
                    command
                        .current_dir(root)
                        .arg("build")
                        .arg(root.join("main.hue"))
                        .arg("--out")
                        .arg(&output)
                        .args(["--backend", backend, "--json", "--timings"]);
                    if let Some(path) = &restricted {
                        command.env("PATH", path);
                    }
                    if profile == "release" {
                        command.arg("--release");
                    }
                    if mode == "clean" {
                        command.arg("--clean");
                    } else {
                        command
                            .arg("--proof-cache")
                            .arg(root.join(backend).join("proof.cache"));
                        if args.foreign_cache && label == "clamp" {
                            command.arg("--c-cache");
                        }
                    }
                    cases.push((backend, output, command, vec![]));
                }
                let launch = |path: &Path, wanted: i32| -> Result<Metrics> {
                    let mut command = Command::new(path);
                    command.current_dir(path.parent().unwrap());
                    if let Some(path) = &restricted {
                        command.env("PATH", path);
                    }
                    let start = Instant::now();
                    run(&mut command, wanted)?;
                    Ok(Metrics::from([(
                        "executable_wall_ms".into(),
                        elapsed_ms(start),
                    )]))
                };
                for _ in 0..args.warmups {
                    for (_, _, command, _) in &mut cases {
                        build(command, args.rss)?;
                    }
                }
                for trial in 0..args.samples {
                    if mode == "edit" {
                        expected = fx.edit(trial)?;
                    }
                    for j in 0..cases.len() {
                        let index = if trial % 2 == 0 {
                            j
                        } else {
                            cases.len() - 1 - j
                        };
                        let (backend, output, command, rows) = &mut cases[index];
                        let row = build(command, args.rss)?;
                        if row.get("functions").copied().unwrap_or(0.) < fx.lanes as f64 {
                            return Err(
                                "the emitted closure must include every telemetry lane".into()
                            );
                        }
                        if backend.as_str() == "cranelift"
                            && label != "clamp"
                            && row.get("c_compile_invocations").copied().unwrap_or(0.) != 0.
                        {
                            return Err(
                                "direct native output of pure Hue must not compile C".into()
                            );
                        }
                        rows.push(row);
                        if mode == "edit" {
                            launch(output, expected)?;
                        }
                    }
                }
                for (backend, output, _, rows) in cases {
                    let mut runtime = vec![];
                    for _ in 0..args.run_samples.max(1) {
                        runtime.push(launch(&output, expected)?);
                    }
                    let mut metrics = summarize(&rows);
                    if args.run_samples != 0 {
                        metrics = merge(metrics, summarize(&runtime));
                    }
                    println!(
                        "{}",
                        json!({
                            "workload":match label.as_str(){"clamp"=>"mixed-clamp","kernel"=>"pure-loop-kernel","records"=>"wide-record-projections",_=>"pure-telemetry"},
                            "requested_lines":label.parse::<usize>().ok(),"source_lines":fx.lines,"lane_functions":fx.lanes,
                            "profile":profile,"mode":mode,"backend":backend,"samples":args.samples,"run_samples":args.run_samples,
                            "foreign_cache":mode=="edit"&&args.foreign_cache&&label=="clamp","expected_exit":expected,"metrics":metrics
                        })
                    );
                }
            }
        }
    }
    Ok(())
}
