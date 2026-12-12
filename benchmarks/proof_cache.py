"""Measure clean and persistent-warm release CLI checks on the representative app."""

import argparse
import json
import math
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


ROOT = Path(__file__).resolve().parents[1]
PROJECT = ROOT / "examples" / "representative"
MODES = ("clean", "persistent-warm")
PROOF_FIELDS = ("ok", "status", "diagnostics", "verification")


def verify(cli, project, cache, mode):
    command = [
        str(cli),
        "verify",
        str(project),
        "--assume-allocation-success",
        "--timings",
        "--json",
        "--proof-cache",
        str(cache),
    ]
    if mode == "clean":
        command.append("--clean")
    started = time.perf_counter_ns()
    process = subprocess.run(command, cwd=ROOT, capture_output=True, timeout=60)
    wall_ms = (time.perf_counter_ns() - started) / 1_000_000
    stderr = process.stderr.decode(errors="replace").strip()
    try:
        result = json.loads(process.stdout)
    except ValueError as error:
        raise ValueError(f"{cli} {mode} did not emit JSON: {stderr or error}") from error
    if process.returncode != 0 or not result["ok"]:
        detail = stderr or result["diagnostics"]
        raise ValueError(f"{cli} {mode} failed ({process.returncode}): {detail}")

    timing, = result["timings"]
    disk = timing["persistent_cache"]
    if mode == "clean" and disk is not None:
        raise ValueError(f"{cli}: clean check used persistent cache ({disk})")
    if mode == "persistent-warm" and (not disk or disk["status"] != "loaded"):
        raise ValueError(f"{cli}: cache did not load ({disk})")
    return {
        "wall_ms": wall_ms,
        "verify_ms": timing["verify_ms"],
        "cache_ms": timing["cache_ms"],
        "proof_hits": timing["cache_hits"],
        "proof_misses": timing["cache_misses"],
    }, {field: result[field] for field in PROOF_FIELDS}


def compare(actual, expected, label):
    for field in PROOF_FIELDS:
        if actual[field] != expected[field]:
            raise ValueError(f"{label}: clean result differs in {field!r}")


def summarize(samples):
    result = {}
    for key in samples[0]:
        values = sorted(sample[key] for sample in samples)
        result[key] = {
            "median": round(statistics.median(values), 4),
            "p95": round(values[math.ceil(0.95 * len(values)) - 1], 4),
        }
    return result


def run(clis, project, count):
    with tempfile.TemporaryDirectory(prefix="hue-proof-bench-") as directory:
        caches = [Path(directory) / f"proofs-{i}.json" for i in range(len(clis))]
        samples = {}
        reference = None
        for cli, cache in zip(clis, caches):
            _, clean = verify(cli, project, cache, "clean")
            _, primed = verify(cli, project, cache, "prime")
            compare(primed, clean, f"{cli} prime")
            if reference is None:
                reference = clean
            else:
                compare(clean, reference, cli)
            for mode in MODES:
                samples[cli, mode] = []

        order = [(cli, cache, mode) for cli, cache in zip(clis, caches) for mode in MODES]
        for sample in range(count):
            for cli, cache, mode in order if sample % 2 == 0 else reversed(order):
                measurement, proof = verify(cli, project, cache, mode)
                compare(proof, reference, f"{cli} {mode}, sample {sample + 1}")
                samples[cli, mode].append(measurement)

        for (cli, mode), measurements in samples.items():
            print(json.dumps({
                "cli": str(cli), "mode": mode, "samples": count,
                **summarize(measurements),
            }))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--cli", type=Path, action="append",
        help="Release Hue binary. Repeat to compare builds.",
    )
    parser.add_argument(
        "--samples", type=int, default=25, help="Measured pairs per binary (default: 25).",
    )
    parser.add_argument(
        "--project", type=Path, default=PROJECT,
        help="Hue source file or project directory (default: examples/representative).",
    )
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")
    binary = "hue.exe" if os.name == "nt" else "hue"
    clis = [cli.resolve() for cli in args.cli or [ROOT / "target" / "release" / binary]]
    if len(clis) != len(set(clis)):
        parser.error("each --cli must resolve to a different file")
    try:
        run(clis, args.project.resolve(), args.samples)
    except (OSError, ValueError, subprocess.TimeoutExpired) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
