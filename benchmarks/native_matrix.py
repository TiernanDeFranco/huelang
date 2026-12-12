"""Build and run the same integer transform with a local source edit per sample."""

import argparse
import json
import math
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import threading
import time


def source(language, keys, rounds):
    start = 305419896
    if language.startswith("Hue"):
        body = "\n".join(f"    v = lane(v, {key});" for key in keys)
        return (f"""
fn lane(v: u32, key: u32) -> u32 {{
    v.bit_and(65535).shl(7).bit_xor(v.shr(9)).bit_xor(key)
}}
fn kernel(seed: u32) -> u32 {{
    let mut v = seed;
{body}
    v
}}
trusted C {{
    uint32_t hue_bench_repeat(uint32_t (*run)(uint32_t), uint32_t n, uint32_t v) {{
        for (uint32_t i = 0; i < n; ++i) v = run(v);
        return v % 251u;
    }}
}}
trusted ffi fn hue_bench_repeat(run: fn(u32) -> u32, n: u32, v: u32) -> u32
    ens: [result < 251]
    effects: [Call(run)];
fn main() -> i32 {{ i32(hue_bench_repeat(kernel, {rounds}, {start})) }}
""", "main.hue")
    if language in {"C", "C++"}:
        body = "\n".join(f"    v = lane(v, {key}u);" for key in keys)
        return (f"""
#include <stdint.h>
static uint32_t lane(uint32_t v, uint32_t key) {{
    return ((v & 65535u) << 7) ^ (v >> 9) ^ key;
}}
__attribute__((noinline)) static uint32_t kernel(uint32_t v) {{
{body}
    return v;
}}
int main(void) {{
    uint32_t v = {start}u;
    for (uint32_t i = 0; i < {rounds}u; ++i) v = kernel(v);
    return (int)(v % 251u);
}}
""", "main.cpp" if language == "C++" else "main.c")
    if language == "Rust" or language == "Rust Cranelift":
        body = "\n".join(f"    v = lane(v, {key});" for key in keys)
        return (f"""
fn lane(v: u32, key: u32) -> u32 {{ ((v & 65535) << 7) ^ (v >> 9) ^ key }}
#[inline(never)] fn kernel(mut v: u32) -> u32 {{
{body}
    v
}}
fn main() {{
    let mut v = {start};
    for _ in 0..{rounds} {{ v = kernel(v); }}
    std::process::exit((v % 251) as i32);
}}
""", "main.rs")
    if language == "Zig":
        body = "\n".join(f"    v = lane(v, {key});" for key in keys)
        return (f"""
fn lane(v: u32, key: u32) u32 {{ return ((v & 65535) << 7) ^ (v >> 9) ^ key; }}
noinline fn kernel(seed: u32) u32 {{
    var v = seed;
{body}
    return v;
}}
pub fn main() u8 {{
    var v: u32 = {start};
    for (0..{rounds}) |_| {{ v = kernel(v); }}
    return @intCast(v % 251);
}}
""", "main.zig")
    if language == "Odin":
        body = "\n".join(f"    v = lane(v, {key})" for key in keys)
        return (f"""
package main
import "core:os"
lane :: proc(v, key: u32) -> u32 {{ return ((v & 65535) << 7) ~ (v >> 9) ~ key }}
kernel :: #force_no_inline proc(seed: u32) -> u32 {{
    v := seed
{body}
    return v
}}
main :: proc() {{
    v := u32({start})
    for _ in 0..<{rounds} {{ v = kernel(v) }}
    os.exit(int(v % 251))
}}
""", "main.odin")
    body = "\n".join(f"    v = lane(v, {key})" for key in keys)
    return (f"""
package main
import "os"
func lane(v, key uint32) uint32 {{ return ((v & 65535) << 7) ^ (v >> 9) ^ key }}
//go:noinline
func kernel(v uint32) uint32 {{
{body}
    return v
}}
func main() {{
    v := uint32({start})
    for i := 0; i < {rounds}; i++ {{ v = kernel(v) }}
    os.Exit(int(v % 251))
}}
""", "main.go")


def expected(keys, rounds):
    value = 305419896
    for _ in range(rounds):
        for key in keys:
            value = ((value & 65535) << 7) ^ (value >> 9) ^ key
    return value % 251


def build_args(language, tool, path, mode, rust_cranelift):
    if language.startswith("Hue"):
        backend = "cranelift" if language.endswith("Cranelift") else "c"
        cache = ["--proof-cache", "proofs.json"] if mode == "edit" else ["--clean"]
        return [tool, "build", path, "--backend", backend, "--release", "--out", "app.exe", *cache]
    if language in {"C", "C++"}:
        flags = ["-std=c++17"] if language == "C++" else ["-std=c11"]
        return [tool, "-O2", "-fno-inline", *flags, path, "-o", "app.exe"]
    if language in {"Rust", "Rust Cranelift"}:
        incremental = ["-C", "incremental=incremental"] if mode == "edit" else []
        backend = [f"-Zcodegen-backend={rust_cranelift}"] if language == "Rust Cranelift" else []
        nightly = ["+nightly"] if rust_cranelift else []
        return [tool, *nightly, *backend, "-C", "opt-level=2", *incremental, path, "-o", "app.exe"]
    if language == "Zig":
        return [tool, "build-exe", "-O", "ReleaseFast", "-femit-bin=app.exe", "--cache-dir", ".zig-cache", path]
    if language == "Odin":
        return [tool, "build", path, "-file", "-o:speed", "-out:app.exe"]
    return [tool, "build", "-trimpath", "-o", "app.exe", path]


def compiler(command, directory):
    try:
        import psutil
    except ImportError:
        psutil = None
    start = time.perf_counter_ns()
    peak = []
    stop = threading.Event()
    with subprocess.Popen(command, cwd=directory, stdout=subprocess.PIPE, stderr=subprocess.STDOUT) as process:
        def sample():
            if psutil is None:
                return
            try:
                root = psutil.Process(process.pid)
                while not stop.is_set():
                    resident = 0
                    for child in [root, *root.children(recursive=True)]:
                        try:
                            resident += child.memory_info().rss
                        except (psutil.NoSuchProcess, psutil.AccessDenied):
                            pass
                    peak.append(resident)
                    stop.wait(.005)
            except (psutil.NoSuchProcess, psutil.AccessDenied):
                pass

        monitor = threading.Thread(target=sample)
        monitor.start()
        try:
            output = process.communicate(timeout=180)[0]
        except subprocess.TimeoutExpired:
            process.kill()
            process.communicate()
            raise
        finally:
            stop.set()
            monitor.join()
        if process.returncode:
            raise RuntimeError(output.decode(errors="replace"))
    return (time.perf_counter_ns() - start) / 1e6, max(peak, default=None)


def artifacts(root, source_path):
    return sum(path.stat().st_size for path in root.rglob("*") if path.is_file() and path != source_path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for tool in ("hue", "cc", "rustc", "zig", "odin", "go"):
        parser.add_argument("--" + tool)
    parser.add_argument("--rust-cranelift", nargs="?", const="cranelift", metavar="BACKEND_DLL")
    parser.add_argument("--steps", type=int, default=64)
    parser.add_argument("--rounds", type=int, default=150000)
    parser.add_argument("--runs", type=int, default=5)
    opts = parser.parse_args()
    if not opts.hue or min(opts.steps, opts.rounds, opts.runs) < 1 or opts.steps > 200:
        parser.error("supply --hue, positive rounds/runs and 1..200 steps")
    if opts.rust_cranelift and not opts.rustc:
        parser.error("--rust-cranelift requires --rustc")
    if opts.rust_cranelift and opts.rust_cranelift != "cranelift":
        opts.rust_cranelift = str(Path(opts.rust_cranelift).resolve(strict=True))
    tools = {
        "Hue C": opts.hue, "Hue Cranelift": opts.hue, "C": opts.cc, "C++": opts.cc,
        "Rust": opts.rustc, "Zig": opts.zig, "Odin": opts.odin, "Go": opts.go,
    }
    if opts.rust_cranelift:
        tools["Rust Cranelift"] = opts.rustc
    modes = ("clean", "edit")
    keys = [(i * 4099 + 7001) % 65536 for i in range(opts.steps)]
    variants = [[keys[0] + 100 * (index + 1), *keys[1:]] for index in range(opts.runs + 1)]
    checksums = [expected(values, opts.rounds) for values in variants]
    print(json.dumps({"steps":opts.steps, "rounds":opts.rounds, "work":opts.steps * opts.rounds, "samples":opts.runs}))
    failed = False
    for language, tool in tools.items():
        if not tool:
            continue
        tool = str(Path(shutil.which(tool) or tool).resolve(strict=True))
        with tempfile.TemporaryDirectory(prefix="hue-native-bench-") as temporary:
            root = Path(temporary)
            for mode in modes:
                workspace = root / mode
                workspace.mkdir()
                rows = []
                for index, values in enumerate(variants):
                    contents, filename = source(language, values, opts.rounds)
                    current = workspace if mode == "edit" else workspace / str(index)
                    current.mkdir(exist_ok=True)
                    source_path = current / filename
                    source_path.write_text(contents, encoding="utf-8")
                    try:
                        command = build_args(language, tool, filename, mode, opts.rust_cranelift)
                        compile_ms, peak = compiler(command, current)
                        executable = current / "app.exe"
                        start = time.perf_counter_ns()
                        outcome = subprocess.run([executable], cwd=current, timeout=30)
                        run_ms = (time.perf_counter_ns() - start) / 1e6
                        if outcome.returncode != checksums[index]:
                            raise RuntimeError(f"exit {outcome.returncode}, expected {checksums[index]}")
                    except (OSError, RuntimeError, subprocess.TimeoutExpired) as error:
                        failed = True
                        print(json.dumps({"language":language, "mode":mode, "error":str(error)}), flush=True)
                        break
                    if index:
                        rows.append((compile_ms, peak, run_ms, executable.stat().st_size, artifacts(current, source_path)))
                if len(rows) == opts.runs:
                    col = list(zip(*rows))
                    print(json.dumps({
                        "language": language, "mode": mode,
                        "build_median_ms": statistics.median(col[0]),
                        "build_p95_ms": sorted(col[0])[math.ceil(.95 * opts.runs)-1],
                        "peak_compiler_tree_bytes": max((p for p in col[1] if p is not None),default=None),
                        "run_process_median_ms": statistics.median(col[2]),
                        "exe_bytes": int(statistics.median(col[3])),
                        "project_output_bytes": int(statistics.median(col[4])),
                    }), flush=True)
    return int(failed)


if __name__ == "__main__":
    raise SystemExit(main())
