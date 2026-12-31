#!/usr/bin/env python3
"""Native Apple Silicon 10K-instance benchmark, no screen capture.

Run with a compiler built from this checkout. Each serialized iteration uses
the ordinary std::render command path and waits for its exact producing frame
via the existing target readback. Raw captures are checked then discarded.
"""
import argparse
import csv
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import statistics
import subprocess
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
HERE = Path(__file__).resolve().parent
WIDTH, HEIGHT = 1920, 1080
FRAMES, WARMUP = 150, 30
CASES = [(mode, force) for mode in ("static", "dynamic", "texture") for force in (0, 1)]


def expected(changed):
    result = bytearray(b"\x00\x00\x00\xff" * (WIDTH * HEIGHT))
    palette = (b"\xff\x00\x00\xff", b"\x00\xff\x00\xff",
               b"\x00\x00\xff\xff", b"\x00\xff\xff\xff")
    for i in range(10000):
        x = 160 + (i % 100) * 16 + (1 if changed and i == 0 else 0)
        y = 40 + (i // 100) * 10
        row = palette[i % 4] * 12
        for offset in range(8):
            start = ((y + offset) * WIDTH + x) * 4
            result[start:start + len(row)] = row
    return bytes(result)


def percentile(values, p):
    sorted_values = sorted(values)
    return sorted_values[max(0, math.ceil(p * len(values)) - 1)]


def distribution(values):
    return {"n": len(values), "median_ms": statistics.median(values) / 1e6,
            "p95_ms": percentile(values, .95) / 1e6,
            "p99_ms": percentile(values, .99) / 1e6,
            "min_ms": min(values) / 1e6, "max_ms": max(values) / 1e6}


def command(*args):
    return subprocess.check_output(args, cwd=ROOT, text=True).strip()


def read_capture(path, want):
    got = path.read_bytes()
    if got != want:
        for i in range(0, min(len(got), len(want)), 4):
            if got[i:i+4] != want[i:i+4]:
                x, y = i // 4 % WIDTH, i // (WIDTH * 4)
                raise RuntimeError(f"{path.name} pixel {x},{y}: {list(got[i:i+4])} != {list(want[i:i+4])}")
        raise RuntimeError(f"{path.name} capture length {len(got)} != {len(want)}")
    return hashlib.sha256(got).hexdigest()


def run_case(exe, directory, mode, force, want, changed):
    directory.mkdir()
    environment = dict(os.environ, HUE_BENCH_MODE=mode, HUE_BENCH_FORCE=str(force))
    begin = time.perf_counter_ns()
    result = subprocess.run([str(exe)], cwd=directory, env=environment,
                            capture_output=True, text=True, check=True)
    wall_ns = time.perf_counter_ns() - begin
    lines = result.stdout.strip().splitlines()
    meta = lines[0].split(",")
    assert meta[0] == "meta" and int(meta[2]) == force and int(meta[5]) == FRAMES, meta
    mode_num, tier2, native_words, actual_native = map(int, [meta[1], meta[3], meta[4], meta[6]])
    assert mode_num == {"static": 0, "dynamic": 1, "texture": 2}[mode]
    assert not force or tier2 == 0
    # All three canonical shaders now compile guarded native storage or
    # texture tables. Confirm the actual selected pipeline, not device alone.
    assert native_words>0
    assert actual_native == (1 if tier2 else 0)
    updates = lines[-1].split(",")
    assert updates[0] == "updates"
    direct_bytes, ordered_bytes = map(int, updates[1:])
    assert direct_bytes == (FRAMES * 16 if mode == "dynamic" else 0)
    assert ordered_bytes == 0
    samples = [{k: int(v) for k, v in row.items()} for row in csv.DictReader(lines[1:-1])]
    assert len(samples) == FRAMES - WARMUP
    for i, row in enumerate(samples, WARMUP):
        assert row["frame"] == i and row["draws"] == 1 and row["triangles"] == 20000
        assert row["uploaded_bytes"] == (16 if mode == "dynamic" else 0)
        assert row["cpu_ns"] > 0 and row["gpu_ns"] > 0 and row["readback_ns"] > 0
    checks = {"static": read_capture(directory / "static.rgba", want)}
    if mode == "dynamic":
        checks["changed"] = read_capture(directory / "changed.rgba", changed)
    return {
        "mode": mode, "force": force, "tier2_device": tier2,
        "native_shader_words": native_words, "actual_native_pipeline": actual_native,
        "direct_update_bytes_including_warmup": direct_bytes,
        "ordered_update_bytes_including_warmup": ordered_bytes,
        "capture_sha256": checks, "wall_ms_including_setup": wall_ns / 1e6,
        "samples": samples,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hue", type=Path, default=ROOT / "target/debug/hue")
    parser.add_argument("--runs", type=int, default=3)
    parser.add_argument("--out", type=Path, required=True, help="JSON results, including raw timing rows")
    arguments = parser.parse_args()
    if platform.system() != "Darwin" or platform.machine() != "arm64":
        parser.error("native Apple Silicon macOS required")
    if arguments.runs < 1:
        parser.error("at least one run required")
    hue = arguments.hue.resolve()
    want, changed = expected(False), expected(True)
    records = []
    with tempfile.TemporaryDirectory(prefix="hue-metal-bench-") as tmp:
        work = Path(tmp)
        exe = work / "scene-bench"
        build = subprocess.run(
            [str(hue), "build", str(HERE), "--shader-backend", "metal", "--backend", "c",
             "--release", "--jobs", "2", "--json", "--out", str(exe)],
            cwd=ROOT, env=dict(os.environ, HUE_STD_PATH=str(ROOT / "std")),
            capture_output=True, text=True, check=True)
        receipt = json.loads(build.stdout)
        assert receipt["ok"] and not receipt["diagnostics"]
        binary_hash = hashlib.sha256(exe.read_bytes()).hexdigest()
        for round_index in range(arguments.runs):
            order = list(reversed(CASES)) if round_index % 2 else CASES
            for mode, force in order:
                record = run_case(exe, work / f"{round_index}-{mode}-{force}", mode, force, want, changed)
                record["round"] = round_index
                records.append(record)
                print(f"round {round_index+1}: {mode} force={force} "
                      f"native_pipeline={record['actual_native_pipeline']}: exact captures", flush=True)
    grouped = {}
    for mode, force in CASES:
        group = [r for r in records if r["mode"] == mode and r["force"] == force]
        key = f"{mode}_{'forced' if force else 'auto'}"
        grouped[key] = {
            name: distribution([row[field] for r in group for row in r["samples"]])
            for name, field in (("cpu_submit", "cpu_ns"), ("gpu", "gpu_ns"),
                                ("readback_wait", "readback_ns"))
        }
        grouped[key]["run_medians_ms"] = [
            {field: statistics.median(row[field] for row in r["samples"]) / 1e6
             for field in ("cpu_ns", "gpu_ns", "readback_ns")} for r in group]
    files = sorted([p for p in HERE.rglob("*") if p.is_file() and "target" not in p.relative_to(HERE).parts
                    and p.suffix in (".hue", ".huesl", ".c", ".toml", ".py")] +
                   [ROOT / "std/src/render/native/rhi_metal.m", ROOT / "std/src/render/native/rhi_metal.h"])
    result = {
        "host": {"model": command("sysctl", "-n", "hw.model"),
                 "cpu": command("sysctl", "-n", "machdep.cpu.brand_string"),
                 "macos": command("sw_vers", "-productVersion"),
                 "arch": platform.machine()},
        "head": command("git", "rev-parse", "HEAD"),
        "sources_sha256": {str(p.relative_to(ROOT)): hashlib.sha256(p.read_bytes()).hexdigest() for p in files},
        "executable_sha256": binary_hash, "build": "Hue C backend --release --shader-backend metal",
        "workload": {"size": [WIDTH, HEIGHT], "instances": 10000, "triangles": 20000,
                     "draws": 1, "persistent_record_bytes": 160000,
                     "changed_record_bytes": 16, "frames_per_run": FRAMES,
                     "warmup": WARMUP, "runs": arguments.runs},
        "method": "serialized: CPU submit excludes exact frame readback; GPUStartTime to GPUEndTime "
                  "cross-checked for exact last submission; full readback wait separately measured; "
                  "nearest-rank p95/p99; report actual native/direct pipeline selection",
        "expected_capture_sha256": {"static": hashlib.sha256(want).hexdigest(),
                                    "changed": hashlib.sha256(changed).hexdigest()},
        "summary": grouped, "runs": records,
    }
    arguments.out.parent.mkdir(parents=True, exist_ok=True)
    arguments.out.write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(grouped, indent=2))


if __name__ == "__main__":
    main()
