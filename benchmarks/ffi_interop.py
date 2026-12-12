"""Measure verified Windows FFI builds before and after the syntax change."""

import argparse
import json
import math
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time


def summarize(rows):
    def distribution(key):
        ordered = sorted(row[key] for row in rows)
        return {
            "median": statistics.median(ordered),
            "p95": ordered[math.ceil(0.95 * len(ordered)) - 1],
        }

    return {key: distribution(key) for key in rows[0]}


def run(command, root):
    result = subprocess.run(command, cwd=root, capture_output=True, text=True, timeout=90)
    if result.returncode:
        raise RuntimeError(
            f"{command!r} returned {result.returncode}\n{result.stdout}\n{result.stderr}"
        )
    return result.stdout


def measure(compiler, root, backend, release):
    app = root / "app.exe"
    command = [
        compiler, "build", "main.hue", "--backend", backend, "--out", app,
        "--clean", "--json", "--timings",
    ]
    if release:
        command.append("--release")
    start = time.perf_counter()
    output = run(command, root)
    wall_ms = (time.perf_counter() - start) * 1000
    # Each build must produce a working executable. Exclude launch from timing.
    run([app], root)
    report = json.loads(output)
    native, front = report["native"], report["timings"][0]
    return {
        "wall_ms": wall_ms,
        **{key: front[key] for key in (
            "c_header_ms", "resolve_ms", "type_ms", "verify_ms",
        )},
        **{key: native[key] for key in (
            "emit_ms", "lower_ms", "machine_codegen_ms", "c_compile_ms", "codegen_ms",
            "link_ms",
        )},
        "exe_bytes": app.stat().st_size,
    }


def fixtures(repo, root, before, after):
    pure = root / "pure"
    pure.mkdir()
    (pure / "main.hue").write_text("fn main() -> i32 { 0 }\n", encoding="utf-8")
    original = shutil.copytree(repo / "examples" / "c_imports", root / "legacy_import")
    imported = shutil.copytree(repo / "examples" / "c_imports", root / "ffi_import")
    source_file = original / "main.hue"
    source = source_file.read_text(encoding="utf-8")
    if source.count("trusted ffi fn ") != 1:
        raise ValueError("expected one FFI declaration in the C import fixture")
    source_file.write_text(
        source.replace("trusted ffi fn ", "trusted extern C fn "), encoding="utf-8"
    )
    dll = shutil.copytree(repo / "examples" / "ffi_windows", root / "dll")
    callback = shutil.copytree(repo / "examples" / "ffi_round_trip", root / "round_trip")
    return [
        ("pure-before", before, pure),
        ("pure-after", after, pure),
        ("c-import-before", before, original),
        ("c-import-after", after, imported),
        ("windows-dll", after, dll),
        ("c-callback-export", after, callback),
    ]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--before", required=True, type=Path, help="old portable hue.exe")
    parser.add_argument("--after", required=True, type=Path, help="new portable hue.exe")
    parser.add_argument("--runs", type=int, default=11)
    parser.add_argument("--release", action="store_true", help="use the optimized build profile")
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("this benchmark requires Windows x64")
    if args.runs < 1:
        parser.error("--runs must be positive")
    repo = Path(__file__).resolve().parent.parent
    before = args.before.resolve(strict=True)
    after = args.after.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="hue-ffi-bench-") as temp:
        cases = [
            (name, compiler, root, backend)
            for name, compiler, root in fixtures(repo, Path(temp), before, after)
            for backend in ("c", "cranelift")
        ]
        rows = {(name, backend): [] for name, _, _, backend in cases}
        for name, compiler, root, backend in cases:
            measure(compiler, root, backend, args.release)
        for iteration in range(args.runs):
            offset = iteration % len(cases)
            for name, compiler, root, backend in cases[offset:] + cases[:offset]:
                rows[name, backend].append(measure(compiler, root, backend, args.release))
        for (name, backend), samples in rows.items():
            print(json.dumps({
                "case": name, "backend": backend, "runs": args.runs,
                "profile": "release" if args.release else "dev",
                "metrics": summarize(samples),
            }))


if __name__ == "__main__":
    main()
