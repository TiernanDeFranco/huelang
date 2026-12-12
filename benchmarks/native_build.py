"""Release huec process benchmark. Requires Python, psutil and a host C toolchain."""

import argparse
import json
import math
import statistics
import subprocess
import tempfile
import time
from pathlib import Path

import psutil


PROTOCOL = """export trait Read<T> {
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
"""
MODEL = "export struct Sensor { export channels: [i32; 2], }\n"
ADAPTER = """export impl protocol::lib::Read<i32> for model::lib::Sensor {
    fn read(&self, index: usize) -> i32 {
        let sample = (*self).channels[index];
        if sample >= 0 {
            return sample;
        }
        FALLBACK
    }
}
"""
HEADER = """use model::lib::Sensor;
use std::array::get_i32;
use std::memory::read_i32;
use impl adapter_a::lib::Read<i32> for Sensor;

"""
LANE = """fn lane_NUM(sensor: &Sensor, payload: i32) -> i32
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

"""


def generate(root, target_lines):
    libraries = dict(
        protocol=PROTOCOL,
        model=MODEL,
        adapter_a=ADAPTER.replace("FALLBACK", "0"),
        adapter_b=ADAPTER.replace("FALLBACK", "1"),
    )
    externs = []
    lines = 0
    for name, source in libraries.items():
        package = root / "deps" / name
        package.mkdir(parents=True)
        entry = package / "lib.hue"
        entry.write_text(source, encoding="utf-8")
        externs.extend(("--extern", f"{name}={entry}"))
        lines += len(source.splitlines())
    modules = []
    lanes = 0
    while lines < target_lines:
        name = f"telemetry_{len(modules)}"
        modules.append(name)
        count = min(80, max(1, (target_lines - lines) // (len(LANE.splitlines()) + 1)))
        source = HEADER + "".join(LANE.replace("NUM", str(i)) for i in range(count))
        source += "pkg fn run(sensor: &Sensor) -> i32 {\n"
        source += "".join(f"    lane_{i}(sensor, 1);\n" for i in range(count - 1))
        source += f"    lane_{count - 1}(sensor, 2)\n}}\n"
        (root / f"{name}.hue").write_text(source, encoding="utf-8")
        lines += len(source.splitlines())
        lanes += count
    main = "use model::lib::Sensor;\n"
    main += "fn main() -> i32 {\n    let sensor = Sensor { channels: [2, 6] };\n"
    main += "".join(f"    {module}::run(&sensor);\n" for module in modules[:-1])
    main += f"    {modules[-1]}::run(&sensor)\n}}\n"
    (root / "main.hue").write_text(main, encoding="utf-8")
    return externs, lines + len(main.splitlines()), lanes


def build(command):
    start = time.perf_counter()
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        process = subprocess.Popen(command, stdout=out, stderr=err)
        owner = psutil.Process(process.pid)
        peak = 0
        while process.poll() is None:
            try:
                processes = [owner, *owner.children(recursive=True)]
                live_bytes = 0
                for child in processes:
                    try:
                        live_bytes += child.memory_info().rss
                    except psutil.NoSuchProcess:
                        pass
                peak = max(peak, live_bytes)
            except psutil.NoSuchProcess:
                pass
            time.sleep(0.002)
        wall_ms = (time.perf_counter() - start) * 1000
        out.seek(0)
        err.seek(0)
        stdout, stderr = out.read(), err.read()
    if process.returncode:
        raise RuntimeError(f"build failed ({process.returncode})\n{stdout.decode()}\n{stderr.decode()}")
    payload = json.loads(stdout)
    phases = payload["timings"][0]
    native = payload["native"]
    persistent = phases.pop("persistent_cache")
    return {
        **{key: val for key, val in phases.items() if isinstance(val, (float, int))},
        **{key: val for key, val in native.items() if isinstance(val, (float, int))},
        "wall_ms": wall_ms,
        "sampled_tree_rss_bytes": peak,
        "proof_hits": 0 if persistent is None else persistent["hits"],
        "proof_bytes": 0 if persistent is None else persistent["bytes_after"],
    }


def summarize(samples):
    return {
        key: {
            "median": statistics.median(sample[key] for sample in samples),
            "p95": sorted(sample[key] for sample in samples)[math.ceil(.95 * len(samples)) - 1],
        }
        for key in samples[0]
    }


def execute(output):
    start = time.perf_counter()
    process = subprocess.run([output], check=False, timeout=60)
    assert process.returncode == 2
    return {"executable_wall_ms": (time.perf_counter() - start) * 1000}


def run(args, root, target):
    externs, lines, lanes = generate(root, target)
    output = root / "app.exe"
    cache_file = root / "proof.hue-cache"
    command = [args.hue, "build", str(root / "main.hue"), "--out", str(output),
               "--timings", "--json", *externs]
    if args.cc:
        command.extend(("--cc", args.cc))
    if args.jobs:
        command.extend(("--jobs", str(args.jobs)))
    cached = ["--proof-cache", str(cache_file), "--proof-cache-budget", str(args.budget)]
    for profile in args.profiles.split(","):
        profile_args = ["--release"] if profile == "release" else []
        for cache in args.modes.split(","):
            current = [*command, *profile_args, *(cached if cache == "proof" else ["--clean"])]
            if cache == "proof":
                build(current)
            samples = [build(current) for _ in range(args.samples)]
            assert samples[-1]["functions"] >= lanes
            runtimes = [execute(output) for _ in range(max(1, args.run_samples))]
            metrics = summarize(samples)
            if args.run_samples:
                metrics.update(summarize(runtimes))
            print(json.dumps({"target_lines": target, "lines": lines, "lanes": lanes,
                              "profile": profile, "mode": cache, "samples": args.samples,
                              "run_samples": args.run_samples, "metrics": metrics}), flush=True)
    if args.edits:
        source = root / "telemetry_0.hue"
        original = source.read_text(encoding="utf-8")
        peak_disk = 0
        plateau = []
        samples = []
        for edit in range(args.edits):
            source.write_text(original.replace("*address = 7;", f"*address = {edit + 7};", 1),
                              encoding="utf-8")
            sample = build([*command, *cached])
            retained = cache_file.stat().st_size if cache_file.exists() else 0
            assert retained == sample["proof_bytes"]
            assert retained <= args.budget
            assert sorted(path.name for path in (root / ".hue-native").iterdir()) == ["owner"]
            assert not list(root.glob(".hue-proof-*.tmp"))
            peak_disk = max(peak_disk, retained + output.stat().st_size)
            plateau.append(retained)
            samples.append(sample)
        execute(output)
        print(json.dumps({"target_lines": target, "mode": "edits", "cycles": args.edits,
                          "peak_retained_executable_and_proof_bytes": peak_disk,
                          "last_20_proof_bytes": plateau[-20:],
                          "metrics": summarize(samples)}), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hue", default="target/release/hue.exe")
    parser.add_argument("--cc")
    parser.add_argument("--jobs", type=int)
    parser.add_argument("--lines", default="10000,100000,300000,1000000")
    parser.add_argument("--profiles", default="dev,release")
    parser.add_argument("--modes", default="clean,proof")
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument("--budget", type=int, default=16 * 1024 * 1024)
    parser.add_argument("--edits", type=int, default=0)
    parser.add_argument("--run-samples", type=int, default=0,
                        help="optional executable wall samples, including process startup")
    args = parser.parse_args()
    args.hue = str(Path(args.hue).resolve(strict=True))
    for target in map(int, args.lines.split(",")):
        with tempfile.TemporaryDirectory(prefix="hue-native-bench-") as path:
            run(args, Path(path), target)


if __name__ == "__main__":
    main()
