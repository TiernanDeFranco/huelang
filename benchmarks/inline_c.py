"""Compare Hue's Windows inline C example with an equivalent Clang build."""

import argparse
from concurrent.futures import ThreadPoolExecutor
import json
import math
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time


def run(command, *, cwd, expected=0, env=None):
    completed = subprocess.run(command, cwd=cwd, capture_output=True, text=True, env=env)
    if completed.returncode != expected:
        raise RuntimeError(f"{command!r} returned {completed.returncode}\n{completed.stdout}\n{completed.stderr}")
    return completed.stdout


def series(samples):
    ordered = sorted(samples)
    return {"median": statistics.median(ordered), "p95": ordered[math.ceil(0.95 * len(ordered)) - 1]}


def measure(hue, root, flags, runs):
    timings = []
    for _ in range(runs):
        start = time.perf_counter()
        output = run([hue, "build", "main.hue", "--out", "app.exe", "--json", "--timings", *flags], cwd=root)
        elapsed = time.perf_counter() - start
        report = json.loads(output)
        native = report["native"]
        phases = report["timings"][0]
        timings.append({
            "elapsed_ms": elapsed * 1000,
            "codegen_ms": native["codegen_ms"],
            "link_ms": native["link_ms"],
            "c_header_ms": phases.get("c_header_ms", 0),
            "resolve_ms": phases["resolve_ms"],
            "verify_ms": phases["verify_ms"],
            "cache_hits": native["c_cache_hits"],
            "c_units": native["c_units"],
        })
    return timings


def standalone_c(hue, root, release, clean):
    start = time.perf_counter()
    bin_dir = hue.parent / "libexec" / "llvm-mingw" / "bin"
    env = {name: os.environ[name] for name in ("SystemRoot", "WINDIR", "TEMP", "TMP") if name in os.environ}
    env["PATH"] = str(bin_dir)
    clang = [
        bin_dir / "clang.exe", "--target=x86_64-w64-windows-gnu",
        f"--sysroot={bin_dir.parent}", f"--config-user-dir={bin_dir}", f"--config-system-dir={bin_dir}",
    ]
    profile = ["-O2", "-fno-inline"] if release else ["-O0"]
    units = {
        "main.c": ("bridge.h",),
        "bridge.c": ("bridge.h", "vendor/image.h"),
        "vendor/image.c": ("vendor/image.h",),
    }
    objects = {name: Path(name).with_suffix(".o").name for name in units}
    dirty = []
    for name, headers in units.items():
        output = root / objects[name]
        if clean or not output.exists():
            dirty.append(name)
            continue
        object_time = output.stat().st_mtime_ns
        if any((root / dep).stat().st_mtime_ns >= object_time for dep in (name, *headers)):
            dirty.append(name)

    def compile_unit(name):
        run([*clang, "-std=c11", *profile, "-c", name, "-o", objects[name]], cwd=root, env=env)

    with ThreadPoolExecutor(max_workers=len(units)) as pool:
        list(pool.map(compile_unit, dirty))
    link_start = time.perf_counter()
    if dirty:
        run([*clang, "-static", "-fuse-ld=lld", f"--ld-path={bin_dir / 'ld.lld.exe'}",
             *objects.values(), "-o", "app.exe"], cwd=root, env=env)
    end = time.perf_counter()
    return {"elapsed_ms": (end - start) * 1000, "codegen_ms": (link_start - start) * 1000,
            "link_ms": (end - link_start) * 1000, "recompiled_c_units": len(dirty)}


def summarize(measurements):
    return {key: series([record[key] for record in measurements]) for key in measurements[0]}


def main():
    repo = Path(__file__).resolve().parent.parent
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hue", type=Path, required=True, help="hue.exe beside the bundled Windows toolchain")
    parser.add_argument("--runs", type=int, default=9)
    parser.add_argument("--release", action="store_true", help="benchmark release-mode Hue builds")
    args = parser.parse_args()
    if os.name != "nt":
        parser.error("this comparison uses the bundled Windows toolchain")
    if args.runs < 1:
        parser.error("--runs needs a positive integer")
    hue = args.hue.resolve(strict=True)
    profile = ["--release"] if args.release else []
    with tempfile.TemporaryDirectory(prefix="hue-inline-c-benchmark-") as temp:
        root = Path(temp) / "project"
        shutil.copytree(repo / "examples" / "inline_c", root)
        c_root = Path(temp) / "standalone"
        shutil.copytree(repo / "benchmarks" / "inline_c", c_root)
        shutil.copytree(root / "vendor", c_root / "vendor")
        app = root / "app.exe"
        first_clean = measure(hue, root, [*profile, "--clean"], 1)[0]
        first_c = standalone_c(hue, c_root, args.release, clean=True)
        clean, c_clean = [], []
        for _ in range(args.runs):
            clean.extend(measure(hue, root, [*profile, "--clean"], 1))
            c_clean.append(standalone_c(hue, c_root, args.release, clean=True))
        run([app], cwd=root)
        run([c_root / "app.exe"], cwd=c_root)
        cold = measure(hue, root, [*profile, "--c-cache"], 1)[0]
        warm_runs = measure(hue, root, [*profile, "--c-cache"], args.runs)
        warm = summarize(warm_runs)
        if not cold["c_units"] or cold["cache_hits"] or any(
            run["cache_hits"] != cold["c_units"] for run in warm_runs
        ):
            raise RuntimeError("object cache failed cold-build or unchanged-rebuild expectations")
        header = root / "vendor" / "image.h"
        source = header.read_text()
        define = "#define HUE_IMAGE_BIAS 5u"
        if define not in source:
            raise RuntimeError("benchmark header no longer contains the expected bias")
        hue_edit, hue_edit_clean, c_edit = [], [], []
        for value in range(6, 6 + args.runs):
            changed = source.replace(define, f"#define HUE_IMAGE_BIAS {value}u")
            header.write_text(changed)
            (c_root / "vendor" / "image.h").write_text(changed)
            cached = measure(hue, root, [*profile, "--c-cache"], 1)[0]
            if cached["cache_hits"] != cold["c_units"] - 1:
                raise RuntimeError("header edit should invalidate exactly one Hue C object")
            hue_edit.append(cached)
            run([app], cwd=root, expected=1)
            hue_edit_clean.extend(measure(hue, root, [*profile, "--clean"], 1))
            run([app], cwd=root, expected=1)
            c_incremental = standalone_c(hue, c_root, args.release, clean=False)
            if c_incremental["recompiled_c_units"] != 2:
                raise RuntimeError("the dependency must trigger exactly two standalone C recompilations")
            c_edit.append(c_incremental)
            run([c_root / "app.exe"], cwd=c_root, expected=1)
        cached_objects = list((root / ".hue-native" / "c-objects").glob("*.cobj"))
        print(json.dumps({
            "profile": "release" if profile else "development", "first_clean": first_clean,
            "clean": summarize(clean), "cold_cache": cold, "warm_cache": warm,
            "changed_header": summarize(hue_edit), "changed_header_clean": summarize(hue_edit_clean),
            "c_object_cache": {"entries": len(cached_objects),
                               "bytes": sum(path.stat().st_size for path in cached_objects)},
            "standalone_c": {"first_clean": first_c, "clean": summarize(c_clean),
                             "changed_header": summarize(c_edit)},
        }, indent=2))


if __name__ == "__main__":
    main()
