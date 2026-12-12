"""Compare matched standalone C, Rust, and optional Hue data-stack workloads."""

import argparse
import itertools
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from cranelift_build import summarize
from data_stacks import WIDTH, reference_checksum, workload_source
from trait_dispatch import run_executable

STORAGE_IDS = {"fixed": 0, "data": 1, "heap": 2}
SOURCE = Path(__file__).resolve().parent


def commands(language, storage, profile, output, clang, rustc, hue):
    c = [clang, "-std=c11"]
    c += ["-O2", "-fno-inline"] if profile == "release" else ["-O0"]
    c_source = SOURCE / "data_stack_baseline.c"
    if language == "c":
        return [[*c, f"-DSTORAGE={STORAGE_IDS[storage]}", c_source, "-o", output]]
    if language == "rust":
        object_file = output.with_suffix(".o")
        rust = [rustc, "--edition=2024", "--crate-type=lib", "--emit=obj", "--cfg", f'storage="{storage}"']
        rust += ["-C", "panic=abort", "-C", f"opt-level={2 if profile == 'release' else 0}"]
        return [
            [*rust, SOURCE / "data_stack_baseline.rs", "-o", object_file],
            [*c, "-DRUST_KERNEL", c_source, object_file, "-o", output],
        ]
    source = output.with_suffix(".hue")
    source.write_text(workload_source(storage, 5), encoding="utf-8")
    hue_command = [hue, "build", source, "--backend", language.removeprefix("hue-"), "--out", output, "--clean"]
    if profile == "release":
        hue_command.append("--release")
    return [hue_command]


def compile_workload(commands, cwd, env):
    start = time.perf_counter()
    for command in commands:
        result = subprocess.run(command, cwd=cwd, env=env, capture_output=True, timeout=90)
        if result.returncode:
            raise RuntimeError(result.stderr.decode(errors="replace") + result.stdout.decode(errors="replace"))
    return {"wall_ms": (time.perf_counter() - start) * 1000}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--clang", required=True)
    parser.add_argument("--rustc", default="rustc")
    parser.add_argument("--hue", type=Path, help="interleave both Hue backends with the baselines")
    parser.add_argument("--samples", type=int, default=11)
    parser.add_argument("--storage", choices=STORAGE_IDS, nargs="+", default=list(STORAGE_IDS))
    parser.add_argument("--profiles", choices=("dev", "release"), nargs="+", default=["dev", "release"])
    args = parser.parse_args()
    if args.samples < 7:
        parser.error("--samples must be at least 7")

    clang = Path(shutil.which(args.clang) or args.clang).resolve(strict=True)
    rustc = Path(shutil.which(args.rustc) or args.rustc).resolve(strict=True)
    hue = args.hue.resolve(strict=True) if args.hue else None
    languages = ["c", "rust"] + (["hue-c", "hue-cranelift"] if hue else [])
    cases = list(itertools.product(languages, args.storage, args.profiles))
    env = os.environ.copy()
    rounds = WIDTH ** 5
    expected = reference_checksum(rounds)

    with tempfile.TemporaryDirectory(prefix="hue-data-stack-baselines-") as directory:
        runs = {}
        for case in cases:
            cwd = Path(directory) / "-".join(case)
            cwd.mkdir()
            output = cwd / ("app.exe" if os.name == "nt" else "app")
            runs[case] = (output, commands(*case, output, clang, rustc, hue), [], [])

        for sample in range(args.samples + 1):
            offset = sample % len(cases)
            for case in cases[offset:] + cases[:offset]:
                output, build_commands, builds, _ = runs[case]
                build = compile_workload(build_commands, output.parent, env)
                run_executable(output, expected, env)
                if sample:
                    builds.append(build)

        for sample in range(args.samples + 1):
            offset = sample % len(cases)
            for case in cases[offset:] + cases[:offset]:
                output, _, _, launches = runs[case]
                launch = run_executable(output, expected, env)
                if sample:
                    launches.append(launch)

        for (language, storage, profile), (output, _, builds, launches) in runs.items():
            print(json.dumps({
                "language": language, "storage": storage, "profile": profile,
                "rounds": rounds, "checksum": expected, "samples": args.samples,
                "exe_bytes": output.stat().st_size,
                "metrics": {**summarize(builds), **summarize(launches)},
            }))


if __name__ == "__main__":
    main()
