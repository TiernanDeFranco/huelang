"""Verify hosted worker executables and measure build times and native output."""

import argparse
import json
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def run(command, directory):
    result = subprocess.run(command, cwd=directory, capture_output=True, text=True, timeout=60)
    if result.returncode:
        raise RuntimeError(f"{command}: {result.stdout}\n{result.stderr}")
    return result.stdout


def executable_image(path):
    image = path.read_bytes()
    if image[:2] == b"MZ":
        timestamp = int.from_bytes(image[0x3c:0x40], "little") + 8
        image = image[:timestamp] + bytes(4) + image[timestamp + 4:]
    return image


def measure(hue, directory, backend, samples):
    out = directory / "main.exe"
    proof_cache = directory / "build.proofs"
    command = [hue, "build", "main.hue", "--backend", backend, "--release",
               "--out", out, "--timings", "--json"]

    def sample(options):
        begin = time.perf_counter()
        report = json.loads(run(command + options, directory))
        elapsed = (time.perf_counter() - begin) * 1000
        return elapsed, report

    cold = [sample(["--clean"])[0] for _ in range(samples)]
    cached_options = ["--proof-cache", proof_cache]
    sample(cached_options)
    warm = [sample(cached_options) for _ in range(samples)]
    run([out], directory)
    report = warm[-1][1]
    sections = json.loads(run([hue, "size", out, "--json"], directory))
    code_bytes = sum(
        section["virtual_bytes"]
        for section in sections["current"]["sections"] if section["kind"] == "code"
    )
    return {
        "clean_ms": round(statistics.median(cold), 1),
        "warm_ms": round(statistics.median(ms for ms, _ in warm), 1),
        "reused_proofs": report["verification_cache"]["persistent"]["hits"],
        "c_units": report["native"]["c_units"],
        "file_bytes": out.stat().st_size,
        "code_bytes": code_bytes,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("hue", type=Path)
    parser.add_argument("--samples", type=int, default=5)
    args = parser.parse_args()
    if args.samples < 1:
        parser.error("--samples must be positive")
    repo = Path(__file__).resolve().parent.parent
    tiny = "fn main() -> i32 { 0 }\n"
    cases = {
        "tiny": tiny,
        "unused_imports": "use std::parallel::pool_open; use std::thread::start_u64;\n" + tiny,
    }
    for name in ("parallel_pool", "parallel_particles", "thread", "worker_channel"):
        cases[name] = (repo / "examples" / name / "main.hue").read_text(encoding="utf-8")
    results = {}
    with tempfile.TemporaryDirectory(prefix="hue-parallel-build-") as temp:
        for backend in ("cranelift", "c"):
            results[backend] = {}
            for name, source in cases.items():
                case = Path(temp) / backend / name
                case.mkdir(parents=True)
                (case / "main.hue").write_text(source, encoding="utf-8")
                results[backend][name] = measure(args.hue.resolve(), case, backend, args.samples)
            case = Path(temp) / backend / "tiny"
            out = case / "main.exe"
            tiny_image = executable_image(out)
            (case / "main.hue").write_text(cases["unused_imports"], encoding="utf-8")
            run([args.hue.resolve(), "build", "main.hue", "--backend", backend,
                 "--release", "--out", out, "--clean", "--json"], case)
            results[backend]["unused_imports_image_equal_ignoring_pe_timestamp"] = (
                tiny_image == executable_image(out)
            )
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
