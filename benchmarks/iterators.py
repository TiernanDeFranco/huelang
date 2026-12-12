"""Compare native counted loops and lazy Range traversal over a particle update."""

import argparse
import json
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


HARNESS = r"""
#define _POSIX_C_SOURCE 200809L
#include <stdio.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <time.h>
#endif

static double now_ns(void) {
#ifdef _WIN32
    LARGE_INTEGER ticks, frequency;
    QueryPerformanceCounter(&ticks);
    QueryPerformanceFrequency(&frequency);
    return (double)ticks.QuadPart * 1e9 / (double)frequency.QuadPart;
#else
    struct timespec time;
    clock_gettime(CLOCK_MONOTONIC, &time);
    return (double)time.tv_sec * 1e9 + (double)time.tv_nsec;
#endif
}

int run_steps(double (*update)(double, double, double)) {
    const int count = 1000000;
    double checksum = 0.0;
    double start = now_ns();
    for (int i = 0; i < count; ++i) {
        double velocity = 0.125 * (i % 32);
        double damping = 0.98 - 0.001 * (i % 4);
        checksum += update(0.0, velocity, damping);
    }
    printf("%.3f %.17g\n", (now_ns() - start) / count, checksum);
    return 0;
}
"""

PROGRAM = """
use std::iter::range;
use C "harness.c";

trusted ffi fn run_steps(update: fn(f64, f64, f64) -> f64) -> i32
    effects: [Call(update)];

fn integrate(initial: f64, moving: f64, damping: f64) -> f64 {
    let mut position = initial;
    let mut velocity = moving;
    for i in ITERATION {
        if i % 2 == 0 { velocity = velocity * damping; }
        position = position + velocity * 0.015625;
    }
    position
}

fn main() -> i32 { run_steps(integrate) }
"""


def run(command, root):
    process = subprocess.run(command, cwd=root, capture_output=True, text=True)
    if process.returncode:
        raise RuntimeError(f"{command}: {process.stdout}\n{process.stderr}")
    return process.stdout


def build(hue, root, backend, output):
    start = time.perf_counter()
    run([hue, "build", "main.hue", "--out", output, "--backend", backend,
         "--release", "--clean", "--json"], root)
    return (time.perf_counter() - start) * 1000


def measure(hue, root, backend, samples):
    source = root / "main.hue"
    variations = {"direct": "0..16", "cursor": "range(0, 32).take(16)"}
    executables = {name: root / f"{name}.exe" for name in variations}
    builds = {name: [] for name in variations}
    runtimes = {name: [] for name in variations}
    checksums = set()

    for index in range(samples):
        order = list(variations) if index % 2 == 0 else list(reversed(variations))
        for name in order:
            source.write_text(PROGRAM.replace("ITERATION", variations[name]), encoding="utf-8")
            builds[name].append(build(hue, root, backend, executables[name]))

    for index in range(samples + 1):
        order = list(variations) if index % 2 == 0 else list(reversed(variations))
        for name in order:
            nanoseconds, checksum = run([executables[name]], root).split()
            checksums.add(checksum)
            if index != 0:
                runtimes[name].append(float(nanoseconds))
    if len(checksums) != 1:
        raise RuntimeError(f"Particle checksums differ: {checksums}")

    result = {"checksum": checksums.pop(), "paths": {}}
    for name, output in executables.items():
        size = json.loads(run([hue, "size", output, "--json"], root))["current"]
        result["paths"][name] = {
            "median_clean_build_ms": statistics.median(builds[name]),
            "median_ns_per_particle": statistics.median(runtimes[name]),
            "file_bytes": size["file_bytes"],
            "code_bytes": sum(s["virtual_bytes"] for s in size["sections"] if s["kind"] == "code"),
        }

    output = root / "tiny.exe"
    images = []
    for imports in ["", "use std::iter::range;\n"]:
        source.write_text(imports + "fn main() -> i32 { 0 }\n", encoding="utf-8")
        build(hue, root, backend, output)
        images.append(output.read_bytes())
    result["unused_iterator_import_bytes"] = len(images[1]) - len(images[0])
    result["unused_iterator_import_image_equal"] = images[0] == images[1]
    return result


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("hue", type=Path)
    parser.add_argument("--samples", type=int, default=9)
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")
    with tempfile.TemporaryDirectory(prefix="hue-iterator-bench-") as work:
        root = Path(work)
        (root / "harness.c").write_text(HARNESS, encoding="utf-8")
        result = {
            backend: measure(args.hue.resolve(), root, backend, args.samples)
            for backend in ("cranelift", "c")
        }
    print(json.dumps(result, indent=2))
