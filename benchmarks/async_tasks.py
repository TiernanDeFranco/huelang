"""Compare allocation-free timer and join tasks with synchronous Hue arithmetic.

Run with a hosted native Hue compiler. Timing covers each complete callback,
including construction, scheduling, and every required poll.
"""

import argparse
import json
from pathlib import Path
import statistics
import tempfile
import time

from parallel_build import executable_image, run


HARNESS = r"""
#define _POSIX_C_SOURCE 200809L
#include <inttypes.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#include <windows.h>
#else
#include <time.h>
#endif

static double now_ns(void) {
#ifdef _WIN32
    LARGE_INTEGER ticks, frequency;
    if (!QueryPerformanceCounter(&ticks) || !QueryPerformanceFrequency(&frequency)) {
        abort();
    }
    return (double)ticks.QuadPart * 1e9 / (double)frequency.QuadPart;
#else
    struct timespec stamp;
    if (clock_gettime(CLOCK_MONOTONIC, &stamp) != 0) {
        abort();
    }
    return (double)stamp.tv_sec * 1e9 + (double)stamp.tv_nsec;
#endif
}

int32_t bench_steps(uint64_t (*step)(uint64_t), uint32_t count) {
    uint64_t checksum = 0;
    double start = now_ns();
    for (uint32_t i = 0; i < count; ++i) {
        checksum += step(i);
    }
    double elapsed = now_ns() - start;
    printf("%.3f %" PRIu64 "\n", elapsed / count, checksum);
    return 0;
}
"""

PROGRAM = """
[#allocator: { Refuse }]
use C "harness.c";

trusted ffi fn bench_steps(step: fn(u64) -> u64, count: u32) -> i32
    effects: [Call(step)];

IMPLEMENTATION

fn main() -> i32 { bench_steps(step, ITERATIONS) }
"""

DIRECT = """
fn step(input: u64) -> u64 {
    let value = input % 10007;
    value * 3 + 1
}
"""

TIMER = """
use std::task::{sleep, Poll};

async fn process(value: u64) -> u64
    req: [value < 10007]
    ens: [result == value * 3 + 1]
    inv: [value < 10007]
{
    await sleep(4);
    value * 3 + 1
}

fn step(input: u64) -> u64 {
    let value = input % 10007;
    let task = process(value);
    let mut running = task.schedule();
    if !(running.poll(value) is Poll::Pending) { return 0; }
    match running.poll(value + 4) {
        Poll::Ready(result) => result,
        _ => 0,
    }
}
"""

JOINED = TIMER.replace(
    "fn step(input: u64)", """async fn marker() -> u64 {
    await sleep(2);
    0
}

async fn joined(value: u64) -> u64 {
    let results = await std::task::join(process(value), marker());
    let (answer, _) = results;
    answer
}

fn step(input: u64)"""
).replace("let task = process(value);", "let task = joined(value);").replace(
    "    match running.poll(value + 4) {",
    "    if !(running.poll(value + 2) is Poll::Pending) { return 0; }\n"
    "    match running.poll(value + 4) {",
)

def build(hue, root, backend, output):
    start = time.perf_counter()
    report = json.loads(run([hue, "build", "main.hue", "--out", output, "--backend", backend,
                             "--release", "--clean", "--json"], root))
    return (time.perf_counter() - start) * 1000, report["native"]["c_units"]


def output_size(hue, root, output):
    size = json.loads(run([hue, "size", output, "--json"], root))["current"]
    return {
        "file_bytes": size["file_bytes"],
        "code_bytes": sum(s["virtual_bytes"] for s in size["sections"] if s["kind"] == "code"),
    }


def timed_callbacks(hue, root, backend, samples, iterations):
    source = root / "main.hue"
    implementations = {"synchronous": DIRECT, "timer_task": TIMER, "joined_task": JOINED}
    executables = {name: root / f"{name}.exe" for name in implementations}
    builds = {name: [] for name in implementations}
    runtimes = {name: [] for name in implementations}
    full_cycles, tail = divmod(iterations, 10007)
    expected = iterations + 3 * (full_cycles * 10007 * 10006 // 2 + tail * (tail - 1) // 2)

    for sample in range(samples):
        order = list(implementations) if sample % 2 == 0 else list(reversed(implementations))
        for name in order:
            body = PROGRAM.replace("IMPLEMENTATION", implementations[name])
            source.write_text(body.replace("ITERATIONS", str(iterations)), encoding="utf-8")
            builds[name].append(build(hue, root, backend, executables[name])[0])

    for sample in range(samples + 1):
        order = list(executables) if sample % 2 == 0 else list(reversed(executables))
        for name in order:
            elapsed, checksum = run([executables[name]], root).split()
            if int(checksum) != expected:
                raise RuntimeError(f"{backend} {name}: checksum {checksum}, expected {expected}")
            if sample > 0:
                runtimes[name].append(float(elapsed))

    result = {"checksum": expected, "iterations": iterations}
    for name, output in executables.items():
        result[name] = {
            "median_clean_build_ms": round(statistics.median(builds[name]), 1),
            "median_ns_per_callback": round(statistics.median(runtimes[name]), 3),
            **output_size(hue, root, output),
        }
    return result


def ordinary_sync(hue, baseline, root, backend, samples):
    source = root / "main.hue"
    output = root / "tiny.exe"
    source.write_text("fn main() -> i32 { 0 }\n", encoding="utf-8")
    compilers = {"current": hue}
    if baseline:
        compilers = {"baseline": baseline, **compilers}
    builds = {name: [] for name in compilers}
    images = {}
    results = {}
    for sample in range(samples):
        order = list(compilers) if sample % 2 == 0 else list(reversed(compilers))
        for name in order:
            elapsed, units = build(compilers[name], root, backend, output)
            builds[name].append(elapsed)
            if sample == samples - 1:
                run([output], root)
                images[name] = executable_image(output)
                results[name] = {"foreign_c_units": units, **output_size(compilers[name], root, output)}
    for name in compilers:
        results[name]["median_clean_build_ms"] = round(statistics.median(builds[name]), 1)
    if baseline:
        results["same_image_ignoring_pe_timestamp"] = images["current"] == images["baseline"]
    source.write_text(
        "use std::task::sleep;\nuse std::fs::async_io::start_read;\nfn main() -> i32 { 0 }\n",
        encoding="utf-8",
    )
    _, units = build(hue, root, backend, output)
    results["unused_task_import"] = {
        "foreign_c_units": units,
        "same_image_ignoring_pe_timestamp": executable_image(output) == images["current"],
        **output_size(hue, root, output),
    }
    return results


def task_storage(hue, root, iterations):
    body = PROGRAM.replace("IMPLEMENTATION", TIMER).replace("ITERATIONS", str(iterations))
    (root / "main.hue").write_text(body, encoding="utf-8")
    symbols = json.loads(run([hue, "symbols", "main.hue", "--json"], root))
    memory = json.loads(run([hue, "check", "main.hue", "--memory", "--json"], root))["memory"]
    if memory["may_allocate_heap"]:
        raise RuntimeError("timer benchmark must be heap-free")
    records = {symbol["name"]: symbol["fields"] for symbol in symbols["symbols"] if symbol["kind"] == "record"}
    step = next(symbol for symbol in symbols["symbols"] if symbol["name"] == "pkg::main::step")
    local_types = {local["name"]: local["type"] for local in step["locals"]}

    def inline_bytes(name):
        # These resolved records contain naturally aligned unsigned scalars.
        offset, alignment = 0, 1
        for field in records[local_types[name]]:
            width = {"u8": 1, "u16": 2, "u32": 4, "u64": 8}[field["type"]]
            offset = (offset + width - 1) // width * width + width
            alignment = max(alignment, width)
        return (offset + alignment - 1) // alignment * alignment

    return {
        "recipes_per_callback": 1,
        "schedules_per_callback": 1,
        "polls_per_callback": 2,
        "recipe_inline_bytes": inline_bytes("task"),
        "scheduled_inline_bytes": inline_bytes("running"),
        "poll_result_stride_bytes": next(
            entry["stride"] for entry in symbols["enum_layouts"] if entry["name"] == "std::task::Poll<u64>"
        ),
        "may_allocate_hue_heap": memory["may_allocate_heap"],
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("hue", type=Path)
    parser.add_argument("--baseline", type=Path, help="Build the ordinary program with this previous compiler.")
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument("--iterations", type=int, default=500_000)
    args = parser.parse_args()
    if args.samples < 1 or not 1 <= args.iterations < 2**32:
        parser.error("samples must be positive and iterations must fit in a positive u32")

    hue = args.hue.resolve()
    baseline = args.baseline.resolve() if args.baseline else None
    with tempfile.TemporaryDirectory(prefix="hue-async-bench-") as work:
        root = Path(work)
        (root / "harness.c").write_text(HARNESS, encoding="utf-8")
        result = {}
        for backend in ("cranelift", "c"):
            result[backend] = {
                "callbacks": timed_callbacks(hue, root, backend, args.samples, args.iterations),
                "ordinary_sync": ordinary_sync(hue, baseline, root, backend, args.samples),
            }
        result["task_storage"] = task_storage(hue, root, args.iterations)
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
