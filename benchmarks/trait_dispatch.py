"""Measure matched Hue and Rust trait dispatch on ordered borrowed slices."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from cranelift_build import build, summarize
from native_matrix import compiler


VALUES = (4, 22, 7, 18, 1, 5, 31, 26)
SEED = 0x31415927
WIDTH = len(VALUES)


def expected(depth, values=VALUES):
    value = SEED
    for _ in range(WIDTH ** depth):
        for lane in values:
            value = ((value << 5) & 0xffff_ffff) ^ (value >> 3) ^ (lane << 1)
    return value % 251


def hue_source(descriptor, depth):
    code = """trait Score { fn score(&self) -> u32; }
struct Circle { value: u32 }
impl Score for Circle { fn score(&self) -> u32 { (*self).value } }
"""
    if descriptor:
        code += """struct Block { padding: u32, value: u32 }
impl Score for Block { fn score(&self) -> u32 { (*self).value } }
"""
    parameter_element = "&Score" if descriptor else "Circle"
    signature = "fn walk(items: &[&Score], seed: u32)" if descriptor else "fn walk<T: Score>(items: &[T], seed: u32)"
    code += f"{signature} -> u32 req: [items.len() == {WIDTH}] {{\n    let mut reading = seed;\n"
    for lane in range(WIDTH):
        item = f"items[{lane}]" if descriptor else f"(&items[{lane}])"
        code += (
            "    reading = reading.bit_and(134217727).shl(5).bit_xor(reading.shr(3))"
            f".bit_xor({item}.score().bit_and(2147483647).shl(1));\n"
        )
    code += "    reading\n}\n"
    previous = "walk"
    for layer in range(depth):
        name = f"batch_{layer}"
        code += f"fn {name}(items: &[{parameter_element}], seed: u32) -> u32 req: [items.len() == {WIDTH}] {{\n"
        code += "    let mut reading = seed;\n"
        code += f"    reading = {previous}(items, reading);\n" * WIDTH
        code += "    reading\n}\n"
        previous = name
    code += "fn main() -> i32 {\n"
    if descriptor:
        for lane, value in enumerate(VALUES):
            item = f"Circle {{ value: {value} }}" if lane % 2 == 0 else f"Block {{ padding: 0, value: {value} }}"
            code += f"    let item_{lane} = {item};\n"
        references = ", ".join(f"&item_{lane}" for lane in range(WIDTH))
        code += f"    let items: [&Score; {WIDTH}] = [{references}];\n"
    else:
        records = ", ".join(f"Circle {{ value: {value} }}" for value in VALUES)
        code += f"    let items = [{records}];\n"
    return code + f"    i32({previous}(&items, {SEED}) % 251)\n}}\n"


def rust_source(descriptor, depth):
    code = """use std::hint::black_box;
trait Score { fn score(&self) -> u32; }
#[repr(C)]
struct Circle { value: u32 }
impl Score for Circle { #[inline(never)] fn score(&self) -> u32 { self.value } }
"""
    if descriptor:
        code += """#[repr(C)]
struct Block { padding: u32, value: u32 }
impl Score for Block { #[inline(never)] fn score(&self) -> u32 { self.value } }
"""
    parameter_element = "&dyn Score" if descriptor else "Circle"
    signature = "fn walk(items: &[&dyn Score], seed: u32)" if descriptor else "fn walk<T: Score>(items: &[T], seed: u32)"
    code += f"#[inline(never)] {signature} -> u32 {{\n    let mut reading = seed;\n"
    for lane in range(WIDTH):
        code += f"    reading = ((reading & 134217727) << 5) ^ (reading >> 3) ^ ((items[{lane}].score() & 2147483647) << 1);\n"
    code += "    reading\n}\n"
    previous = "walk"
    for layer in range(depth):
        name = f"batch_{layer}"
        code += f"#[inline(never)] fn {name}(items: &[{parameter_element}], seed: u32) -> u32 {{\n"
        code += "    let mut reading = seed;\n"
        code += f"    reading = {previous}(items, reading);\n" * WIDTH
        code += "    reading\n}\n"
        previous = name
    code += "fn main() {\n"
    if descriptor:
        for lane, value in enumerate(VALUES):
            item = f"Circle {{ value: {value} }}" if lane % 2 == 0 else f"Block {{ padding: 0, value: {value} }}"
            code += f"    let item_{lane} = {item};\n"
        references = ", ".join(f"&item_{lane}" for lane in range(WIDTH))
        code += f"    let items: [&dyn Score; {WIDTH}] = [{references}];\n"
    else:
        records = ", ".join(f"Circle {{ value: {value} }}" for value in VALUES)
        code += f"    let items = [{records}];\n"
    return code + f"    std::process::exit(({previous}(black_box(&items), black_box({SEED})) % 251) as i32);\n}}\n"


def executable_evidence(hue, source_path, path, env):
    result = subprocess.run(
        [hue, "ir", source_path, "--cranelift", "--release"], cwd=path, env=env,
        text=True, capture_output=True, check=True, timeout=30,
    )
    return result.stdout


def run_executable(path, expected_status, env):
    start = time.perf_counter()
    with subprocess.Popen([path], cwd=path.parent, env=env) as process:
        try:
            status = process.wait(timeout=60)
        except subprocess.TimeoutExpired:
            process.kill()
            process.wait()
            raise
        metrics = {"executable_wall_ms": (time.perf_counter() - start) * 1000}
        if status != expected_status:
            raise RuntimeError(f"{path} returned {status}, expected {expected_status}")
        if os.name == "nt":
            # The handle stays usable after wait. Read CPU work for this process
            # separately from wall time spent launching and waiting on it.
            import ctypes
            from ctypes import wintypes

            kernel = ctypes.WinDLL("kernel32", use_last_error=True)
            query = kernel.QueryProcessCycleTime
            query.argtypes = (wintypes.HANDLE, ctypes.POINTER(ctypes.c_ulonglong))
            query.restype = wintypes.BOOL
            cycles = ctypes.c_ulonglong()
            if not query(int(process._handle), ctypes.byref(cycles)):
                raise ctypes.WinError(ctypes.get_last_error())
            metrics["windows_process_cycles"] = cycles.value
    return metrics


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hue", type=Path, required=True)
    parser.add_argument("--rustc", default="rustc")
    parser.add_argument("--depth", type=int, default=6)
    parser.add_argument("--samples", type=int, default=7)
    parser.add_argument("--assembly-input", type=Path, help="keep executable, source and Cranelift IR")
    parser.add_argument("--rss", action="store_true", help="sample compiler peak resident memory")
    options = parser.parse_args()
    if not 0 <= options.depth <= 7 or options.samples < 3:
        parser.error("--depth must be 0..7 and --samples must be at least 3")
    if options.rss:
        try:
            import psutil  # noqa: F401
        except ImportError:
            parser.error("--rss requires psutil")
    if options.assembly_input:
        options.assembly_input.mkdir(parents=True, exist_ok=True)
    hue = options.hue.resolve(strict=True)
    rustc = Path(shutil.which(options.rustc) or options.rustc).resolve(strict=True)
    result = expected(options.depth)
    if result == expected(options.depth, tuple(reversed(VALUES))):
        raise RuntimeError("the order-sensitive checksum must differ on reversed input")
    env = os.environ.copy()
    for descriptor in (False, True):
        mode = "borrowed-descriptors" if descriptor else "concrete-slice"
        for language, backend in (("Hue", "c"), ("Hue", "cranelift"), ("Rust", "llvm")):
            with tempfile.TemporaryDirectory(prefix="hue-dispatch-bench-") as directory:
                path = Path(directory)
                executable = path / "app.exe"
                if language == "Hue":
                    source_path = path / "main.hue"
                    source = hue_source(descriptor, options.depth)
                    command = [
                        hue, "build", source_path, "--backend", backend, "--release", "--clean",
                        "--timings", "--json", "--out", executable,
                    ]
                else:
                    source_path = path / "main.rs"
                    source = rust_source(descriptor, options.depth)
                    command = [rustc, "--edition=2024", "-C", "opt-level=2", "-o", executable, source_path]
                source_path.write_text(source, encoding="utf-8")
                rows = []
                for sample in range(options.samples + 1):
                    if language == "Hue":
                        row = build(command, path, env, options.rss)
                    else:
                        elapsed, peak = compiler(command, path)
                        row = {"wall_ms": elapsed}
                        if peak is not None and options.rss:
                            row["sampled_process_tree_rss_bytes"] = peak
                    row.update(run_executable(executable, result, env))
                    if sample:
                        rows.append(row)
                indirect = None
                if backend == "cranelift":
                    ir = executable_evidence(hue, source_path, path, env)
                    indirect = ir.count("call_indirect")
                    if bool(indirect) != descriptor:
                        raise RuntimeError(f"unexpected Cranelift dispatch in {mode}: {indirect} indirect instructions")
                if options.assembly_input:
                    name = f"{mode}-{language.lower()}-{backend}"
                    shutil.copyfile(executable, options.assembly_input / f"{name}.exe")
                    shutil.copyfile(source_path, options.assembly_input / f"{name}{source_path.suffix}")
                    if backend == "cranelift":
                        (options.assembly_input / f"{name}.clif").write_text(ir, encoding="utf-8")
                print(json.dumps({
                    "mode": mode, "language": language, "backend": backend, "samples": options.samples,
                    "visits": WIDTH ** (options.depth + 1), "expected_status": result,
                    "source_lines": len(source.splitlines()),
                    "exe_bytes": executable.stat().st_size, "clif_indirect_calls": indirect,
                    "metrics": summarize(rows),
                }), flush=True)


if __name__ == "__main__":
    main()
