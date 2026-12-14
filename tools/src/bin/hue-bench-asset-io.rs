#[path = "../standalone_bench.rs"]
mod bench;

use bench::{Result, checked, executable, median, positive, repo, text};
use clap::Parser;
use flate2::{Compression, write::DeflateEncoder};
use std::{
    env, fs,
    io::Write,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

#[derive(Parser)]
#[command(about = "Compare complete file load and random-access animation reads")]
struct Args {
    #[arg(long)]
    hue: PathBuf,
    #[arg(long, default_value = "clang")]
    cc: PathBuf,
    #[arg(long, default_value = "rustc")]
    rustc: PathBuf,
    #[arg(long, default_value = "21", value_parser = positive)]
    runs: usize,
    /// Also time direct-to-buffer raw DEFLATE.
    #[arg(long)]
    deflate: bool,
}

fn lookups() -> impl Iterator<Item = usize> {
    (0..32).map(|i| i * 3571 % 2040)
}

fn sum_expression(names: &[String]) -> String {
    if let [name] = names {
        return name.clone();
    }
    let (left, right) = names.split_at(names.len() / 2);
    format!("({} + {})", sum_expression(left), sum_expression(right))
}

// Matching MT19937 one-word seeding and rejection sampling keeps the published track identical.
struct TrackRng {
    state: [u32; 624],
    cursor: usize,
}
impl TrackRng {
    fn new(seed: u32) -> Self {
        let mut state: [u32; 624] = [0; 624];
        state[0] = 19650218;
        for i in 1..624 {
            let prev = state[i - 1];
            state[i] = 1812433253u32
                .wrapping_mul(prev ^ (prev >> 30))
                .wrapping_add(i as u32);
        }
        let mut i = 1;
        for _ in 0..624 {
            let prev = state[i - 1];
            state[i] = (state[i] ^ 1664525u32.wrapping_mul(prev ^ (prev >> 30))).wrapping_add(seed);
            i += 1;
            if i == 624 {
                state[0] = state[623];
                i = 1;
            }
        }
        for _ in 0..623 {
            let prev = state[i - 1];
            state[i] =
                (state[i] ^ 1566083941u32.wrapping_mul(prev ^ (prev >> 30))).wrapping_sub(i as u32);
            i += 1;
            if i == 624 {
                state[0] = state[623];
                i = 1;
            }
        }
        state[0] = 0x8000_0000;
        Self { state, cursor: 624 }
    }

    fn bits(&mut self, bits: u32) -> u32 {
        if self.cursor == 624 {
            for j in 0..624 {
                let x = (self.state[j] & 0x8000_0000) | (self.state[(j + 1) % 624] & 0x7fff_ffff);
                self.state[j] = self.state[(j + 397) % 624]
                    ^ (x >> 1)
                    ^ if x & 1 != 0 { 0x9908_b0df } else { 0 };
            }
            self.cursor = 0;
        }
        let mut y = self.state[self.cursor];
        self.cursor += 1;
        y ^= y >> 11;
        y ^= (y << 7) & 0x9d2c_5680;
        y ^= (y << 15) & 0xefc6_0000;
        y ^= y >> 18;
        y >> (32 - bits)
    }

    fn below(&mut self, limit: u32) -> u32 {
        loop {
            let value = self.bits(32 - limit.leading_zeros());
            if value < limit {
                return value;
            }
        }
    }
}

fn animation() -> (Vec<u8>, i64) {
    let mut rng = TrackRng::new(23);
    let mut table = Vec::from([255u8]);
    let mut payload: Vec<u8> = Vec::new();
    let mut values = Vec::with_capacity(2040);
    for block in 0..255 {
        let lanes: [u32; 8] = std::array::from_fn(|_| rng.below(1 << (block % 13)));
        values.extend(lanes);
        let width = 32 - lanes.iter().max().expect("eight lanes").leading_zeros();
        table.extend(
            u16::try_from(766 + payload.len())
                .expect("fixture fits u16")
                .to_le_bytes(),
        );
        table.push(width as u8);
        let packed = lanes
            .iter()
            .enumerate()
            .fold(0u128, |word, (lane, &value)| {
                word | (u128::from(value) << (lane * width as usize))
            });
        payload.extend_from_slice(&packed.to_le_bytes()[..width as usize]);
    }
    table.extend(payload);
    (table, lookups().map(|i| i64::from(values[i])).sum())
}

fn hue_source(dir: &Path, compressed: bool) -> Result<String> {
    let clock = fs::read_to_string(dir.join("clock.h"))?;
    let zeros = ["0"; 4096].join(", ");
    let reads = lookups()
        .enumerate()
        .map(|(i, index)| format!("let v{i} = u64(track::sample(data, {index}) ?? 0);"))
        .collect::<Vec<_>>()
        .join("\n");
    let total = sum_expression(&(0..32).map(|i| format!("v{i}")).collect::<Vec<_>>());
    let codec = if compressed {
        "use std::compress::deflate;"
    } else {
        ""
    };
    let output = if compressed {
        format!("let mut output: [u8; 4096] = [{zeros}];")
    } else {
        String::new()
    };
    let path = if compressed {
        "track.deflate"
    } else {
        "track.bin"
    };
    let prepare = if compressed {
        r#"let packed = storage[0..result.bytes];
    let report = deflate::decode_into@(packed, &mut output, 4096);
    if report.status != 0 || report.written > output.len() { return 1; }
    let data = output[0..report.written];
    let decoded = time_now();"#
    } else {
        "let data = storage[0..result.bytes]; let decoded = mid;"
    };
    Ok(format!(
        r#"use std::fs::File;
use std::ffi::CStr;
{codec}
trusted C {{
{clock}
#include <stdio.h>
}}
fn time_now() -> u64 {{
    trusted C() -> u64 effects: [] {{ return ticks(); }}
}}
@fn main() -> i32 {{
    let mut storage: [u8; 4096] = [{zeros}];
    {output}
    let begin = time_now();
    let result = File::read_all@(CStr::literal("{path}"), &mut storage);
    let mid = time_now();
    if result.status != 0 || result.bytes > storage.len() {{ return 1; }}
    {prepare}
    {reads}
    let checksum = {total};
    let end = time_now();
    trusted C(begin, mid, decoded, end, checksum) -> i32 effects: [Alloc] {{
        if (end < decoded || decoded < mid || mid < begin) return 1;
        printf("%llu %llu %llu %llu %llu -1\n", (unsigned long long)(mid-begin),
            (unsigned long long)(decoded-mid), (unsigned long long)(end-decoded),
            (unsigned long long)checksum, (unsigned long long)peak_kib());
        return 0;
    }}
}}
"#
    ))
}

fn measure(
    work: &Path,
    builds: &mut [(&str, Command)],
    expected: i64,
    runs: usize,
    decoded_bytes: usize,
) -> Result<()> {
    for (name, build) in builds {
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        let exe = work.join(name.replace(' ', "_") + suffix);
        checked(build.current_dir(work))?;
        let mut samples: [Vec<f64>; 6] = std::array::from_fn(|_| Vec::with_capacity(runs));
        for index in 0..=runs {
            let start = Instant::now();
            let stdout = text(Command::new(&exe).current_dir(work))?;
            let elapsed = start.elapsed().as_secs_f64() * 1000.0;
            let values = stdout
                .split_whitespace()
                .map(str::parse::<i64>)
                .collect::<std::result::Result<Vec<_>, _>>()?;
            let [loaded, decoded, looked_up, checksum, peak, allocations] = values.as_slice()
            else {
                return Err(format!("{name} gave invalid timing output: {stdout:?}").into());
            };
            if *checksum != expected {
                return Err(format!("{name} gave {checksum}, expected {expected}").into());
            }
            if index > 0 {
                for (samples, measurement) in samples.iter_mut().zip([
                    *loaded as f64 / 1000.0,
                    *decoded as f64 / 1000.0,
                    *looked_up as f64 / 32.0,
                    elapsed,
                    *peak as f64,
                    *allocations as f64,
                ]) {
                    samples.push(measurement);
                }
            }
        }
        let [load, decode, lookup, wall, peak, allocations] = samples.map(median);
        let decoding = if decode > 0.0 {
            format!(
                " | decode {decode:.2} us ({:.1} MB/s)",
                decoded_bytes as f64 / decode
            )
        } else {
            String::new()
        };
        let counted = if allocations >= 0.0 {
            format!(" | codec allocations {allocations}")
        } else {
            String::new()
        };
        println!(
            "{name:14} load {load:8.2} us{decoding} | lookup {lookup:8.2} ns/sample | process {wall:8.2} ms | peak {peak:.0} KiB{counted}"
        );
    }
    Ok(())
}

fn command_path(tool: PathBuf) -> Result<PathBuf> {
    if tool.components().count() > 1 {
        Ok(env::current_dir()?.join(tool))
    } else {
        Ok(tool)
    }
}

fn main() -> Result<()> {
    let args = Args::parse();
    let hue = executable(&args.hue)?;
    let cc = command_path(args.cc)?;
    let rustc = command_path(args.rustc)?;
    let dir = repo().join("benchmarks/asset_io");

    let (data, expected) = animation();
    let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&data)?;
    let deflated = encoder.finish()?;
    println!(
        "Track {} bytes for 2,040 samples. Raw DEFLATE {} bytes ({:.1}%).",
        data.len(),
        deflated.len(),
        100.0 * deflated.len() as f64 / data.len() as f64
    );

    let tmp = tempfile::Builder::new()
        .prefix("Hue asset io bench ")
        .tempdir()?;
    let work = tmp.path();
    fs::write(work.join("track.bin"), &data)?;
    fs::copy(
        repo().join("examples/packed_animation/track.hue"),
        work.join("track.hue"),
    )?;

    for compressed in [false, true] {
        if compressed && !args.deflate {
            break;
        }
        println!(
            "{}",
            if compressed {
                "Raw DEFLATE file"
            } else {
                "Uncompressed file"
            }
        );
        fs::write(work.join("main.hue"), hue_source(&dir, compressed)?)?;
        let mut hue_c = Command::new(&hue);
        hue_c.args(["build", "main.hue", "--release", "--backend", "c"]);
        let mut hue_cl = Command::new(&hue);
        hue_cl.args(["build", "main.hue", "--release", "--backend", "cranelift"]);
        let mut c = Command::new(&cc);
        c.arg("-O3").arg(dir.join("read.c"));
        let mut rust = Command::new(&rustc);
        rust.args(["-C", "opt-level=3"]).arg(dir.join("read.rs"));
        if compressed {
            fs::write(work.join("track.deflate"), &deflated)?;
            let codec = work.join("codec.o");
            checked(
                Command::new(&cc)
                    .current_dir(work)
                    .args(["-O2", "-c"])
                    .arg(dir.join("counted_deflate.c"))
                    .arg("-o")
                    .arg(&codec),
            )?;
            c.arg("-DBENCH_DEFLATE").arg(&codec);
            let link_arg = format!("link-arg={}", codec.display());
            rust.args(["--cfg", "bench_deflate", "-C"]).arg(link_arg);
        }
        let mut builds = [
            ("Hue C", hue_c),
            ("Hue Cranelift", hue_cl),
            ("C", c),
            ("Rust", rust),
        ];
        let suffix = if cfg!(windows) { ".exe" } else { "" };
        for (name, cmd) in &mut builds {
            cmd.arg(if name.starts_with("Hue") {
                "--out"
            } else {
                "-o"
            })
            .arg(work.join(name.replace(' ', "_") + suffix));
        }
        measure(
            work,
            &mut builds,
            expected,
            args.runs,
            if compressed { data.len() } else { 0 },
        )?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::animation;

    #[test]
    fn fixture_is_stable() {
        let (data, expected) = animation();
        let fingerprint = data.iter().fold(0xcbf2_9ce4_8422_2325u64, |hash, &byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x0000_0100_0000_01b3)
        });
        assert_eq!(
            (data.len(), expected, fingerprint),
            (2275, 20379, 0x5005_7883_7c34_17d2)
        );
    }
}
