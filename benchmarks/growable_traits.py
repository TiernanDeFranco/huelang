"""Build and run matched growable trait workloads on Hue and Rust."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from cranelift_build import build, summarize
from native_matrix import compiler
from trait_dispatch import run_executable


WIDTH = 8
ROOT = Path(__file__).resolve().parents[1]


def hue_source(depth):
    source = (ROOT / "examples" / "growable_shapes" / "main.hue").read_text(encoding="utf-8")
    entry = "@fn main() -> i32 {"
    if source.count(entry) != 1:
        raise RuntimeError("update the harness for the changed example entry point")
    source = source.replace(entry, "@fn workload() -> i32 {")
    previous = "workload"
    for level in range(depth):
        name = f"batch_{level}"
        source += f"\n@fn {name}() -> i32 {{\n"
        for _ in range(WIDTH):
            source += f"    let status = {previous}@();\n    if status != 0 {{ return status; }}\n"
        source += "    0\n}\n"
        previous = name
    return source + f"\n@fn main() -> i32 {{ {previous}@() }}\n"


def rust_source(depth, mode):
    source = Path(__file__).with_suffix(".rs").read_text(encoding="utf-8")
    for level in range(depth):
        previous = "workload" if level == 0 else f"batch_{level - 1}"
        source += f"\n#[inline(never)]\nfn batch_{level}() -> i32 {{\n"
        for _ in range(WIDTH):
            source += f"    let status = {previous}();\n    if status != 0 {{ return status; }}\n"
        source += "    0\n}\n"
    previous = f"batch_{depth - 1}" if depth else "workload"
    source += f"\nfn main() {{ std::process::exit({previous}()); }}\n"
    return source, ["--cfg", f"growable_{mode}"]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hue", type=Path, required=True)
    parser.add_argument("--rustc", default="rustc")
    parser.add_argument("--depth", type=int, default=5)
    parser.add_argument("--samples", type=int, default=11)
    parser.add_argument("--rss", action="store_true", help="sample compiler process tree RSS")
    options = parser.parse_args()
    if not 0 <= options.depth <= 6 or options.samples < 3:
        parser.error("--depth must be 0..6 and --samples must be at least 3")
    if options.rss:
        try:
            import psutil  # noqa: F401
        except ImportError:
            parser.error("--rss requires psutil")

    hue = options.hue.resolve(strict=True)
    rustc = Path(shutil.which(options.rustc) or options.rustc).resolve(strict=True)
    env = os.environ.copy()
    cases = (("Hue", "c"), ("Hue", "cranelift"), ("Rust", "enum"), ("Rust", "boxed"))
    with tempfile.TemporaryDirectory(prefix="hue-growable-bench-") as directory:
        root = Path(directory)
        runs = {}
        for language, backend in cases:
            cwd = root / f"{language.lower()}-{backend}"
            cwd.mkdir()
            executable = cwd / ("app.exe" if os.name == "nt" else "app")
            if language == "Hue":
                path = cwd / "main.hue"
                source = hue_source(options.depth)
                command = [
                    hue, "build", path, "--backend", backend, "--release", "--clean",
                    "--timings", "--json", "--out", executable,
                ]
            else:
                path = cwd / "main.rs"
                source, flags = rust_source(options.depth, backend)
                command = [
                    rustc, "--edition=2024", "-C", "opt-level=2", *flags, "-o", executable, path,
                ]
            path.write_text(source, encoding="utf-8")
            runs[(language, backend)] = (command, executable, [], [])

        for index in range(options.samples + 1):
            # Interleave release builds and runs so each configuration sees the same host.
            offset = index % len(cases)
            for language, backend in (*cases[offset:], *cases[:offset]):
                command, executable, builds, _ = runs[(language, backend)]
                if language == "Hue":
                    row = build(command, executable.parent, env, options.rss)
                else:
                    elapsed, peak = compiler(command, executable.parent)
                    row = {"wall_ms": elapsed}
                    if peak is not None and options.rss:
                        row["sampled_process_tree_rss_bytes"] = peak
                subprocess.run([executable], cwd=executable.parent, env=env, check=True, timeout=60)
                if index:
                    builds.append(row)

        # Measure unchanged executables separately from first launch after linking.
        for index in range(options.samples + 1):
            offset = index % len(cases)
            for case in (*cases[offset:], *cases[:offset]):
                _, executable, _, launches = runs[case]
                row = run_executable(executable, 0, env)
                if index:
                    launches.append(row)

        for (language, backend), (_, executable, builds, launches) in runs.items():
            print(json.dumps({
                "language": language,
                "backend": backend,
                "samples": options.samples,
                "workloads": WIDTH ** options.depth,
                "exe_bytes": executable.stat().st_size,
                "metrics": {**summarize(builds), **summarize(launches)},
            }))


if __name__ == "__main__":
    main()
