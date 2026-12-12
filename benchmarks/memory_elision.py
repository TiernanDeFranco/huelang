"""Measure local storage promotion against the same verified program."""

import argparse
import json
import os
from pathlib import Path
import shutil
import tempfile

from cranelift_build import build, summarize
from trait_dispatch import run_executable


WIDTH = 8
SEED = 3
SOURCE = Path(__file__).resolve().parents[1] / "examples" / "memory_elision" / "main.hue"


def workload(depth):
    fixtures = SOURCE.read_text(encoding="utf-8").split("fn main() -> i32 {", 1)[0]
    previous = "step"
    pieces = [fixtures, "fn step(v: u8) -> u8 { mix(v, v.bit_and(1) == 0) }\n"]
    for level in range(depth):
        name = f"batch_{level}"
        pieces.append(f"fn {name}(seed: u8) -> u8 {{\n    let mut v = seed;\n")
        pieces.extend(f"    v = {previous}(v);\n" for _ in range(WIDTH))
        pieces.append("    v\n}\n")
        previous = name
    pieces.append(f"""fn main() -> i32 {{
    if calculate() != 15 {{ return 255; }}
    i32({previous}({SEED}))
}}
""")
    return "".join(pieces)


def expected(steps):
    bits = SEED
    for _ in range(steps):
        bits ^= 17 if bits & 1 else 90
    return bits


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hue", type=Path, required=True)
    parser.add_argument("--depth", type=int, default=7)
    parser.add_argument("--samples", type=int, default=11)
    parser.add_argument("--rss", action="store_true")
    parser.add_argument("--release", action="store_true")
    parser.add_argument("--artifacts", type=Path)
    options = parser.parse_args()
    if not 0 <= options.depth <= 8 or options.samples < 3:
        parser.error("use 0..8 levels and at least three samples")
    hue = options.hue.resolve(strict=True)
    env = os.environ.copy()
    steps = WIDTH ** options.depth
    checksum = expected(steps)
    cases = [(backend, promote) for backend in ("cranelift", "c") for promote in (False, True)]
    with tempfile.TemporaryDirectory(prefix="hue-memory-elision-") as directory:
        root = Path(directory)
        source = root / "main.hue"
        source.write_text(workload(options.depth), encoding="utf-8")
        runs = {}
        for backend, promote in cases:
            name = f"{backend}-{'promoted' if promote else 'retained'}"
            executable = root / f"{name}.exe"
            command = [
                hue, "build", source, "--backend", backend, "--clean",
                "--timings", "--json", "--out", executable,
            ]
            if options.release:
                command.append("--release")
            if not promote:
                command.append("--no-storage-elision")
            runs[(backend, promote)] = (command, executable, [], [])

        for index in range(options.samples + 1):
            offset = index % len(cases)
            for backend, promote in (*cases[offset:], *cases[:offset]):
                command, executable, builds, _ = runs[(backend, promote)]
                row = build(command, root, env, options.rss)
                if bool(row["promoted_storage"]) != promote:
                    raise RuntimeError(f"{backend} reported an unexpected promotion count")
                run_executable(executable, checksum, env)
                if index:
                    builds.append(row)
        for index in range(options.samples + 1):
            offset = index % len(cases)
            for case in (*cases[offset:], *cases[:offset]):
                _, executable, _, launches = runs[case]
                row = run_executable(executable, checksum, env)
                if index:
                    launches.append(row)

        if options.artifacts:
            options.artifacts.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(source, options.artifacts / source.name)
        for (backend, promote), (_, executable, builds, launches) in runs.items():
            if options.artifacts:
                shutil.copyfile(executable, options.artifacts / executable.name)
            print(json.dumps({
                "backend": backend, "storage_elision": promote, "samples": options.samples,
                "steps": steps, "checksum": checksum, "exe_bytes": executable.stat().st_size,
                "profile": "release" if options.release else "development",
                "metrics": {**summarize(builds), **summarize(launches)},
            }), flush=True)


if __name__ == "__main__":
    main()
