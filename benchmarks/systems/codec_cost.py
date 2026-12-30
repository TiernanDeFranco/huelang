"""Compare the same real DEFLATE fixture before, after and with trust guards."""
from hashlib import sha256
import json
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile
from time import perf_counter_ns

from read_cost import pe_text

FIXTURE = Path(__file__).resolve().parents[2] / "tests/fixtures/std_stress_ffi.hue"


def measure(folder, before, after):
    run = subprocess.check_output
    report = {
        "source_sha256": sha256(FIXTURE.read_bytes()).hexdigest(),
        "before_sha256": sha256(before.read_bytes()).hexdigest(),
        "after_sha256": sha256(after.read_bytes()).hexdigest(),
    }
    for profile in ("dev", "release"):
        controls = {}
        results = report[profile] = {}
        for label, cli in (("before", before), ("after", after), ("instrumented", after)):
            instrument = label == "instrumented"
            flags = ["--release"] if profile == "release" else []
            if instrument:
                flags.append("--instrument-trust")
            ir = run([cli, "ir", FIXTURE, "--cranelift", *flags])
            row = results[label] = {
                "ir_sha256": sha256(ir).hexdigest(),
                "ir_matches_before": ir == controls.setdefault("ir", ir),
                "traps": ir.count(b"trapz "),
            }
            if row["traps"] != (2 if instrument else 0):
                raise ValueError(f"unexpected guard count for {label} {profile}")
            for backend in ("c", "cranelift"):
                exe = folder / f"{label}-{profile}-{backend}.exe"
                build = json.loads(run([
                    cli, "build", FIXTURE, "--backend", backend, "--clean",
                    "--out", exe, "--json", *flags,
                ]))
                native = build["native"]
                guards = native["instrumented_postconditions"]
                if len(guards) != row["traps"] or native["instrument_trust"] != instrument:
                    raise ValueError(f"unexpected manifest for {label} {profile} {backend}")
                code = pe_text(exe)
                times = []
                for _ in range(5):
                    start = perf_counter_ns()
                    subprocess.run([exe], check=True, cwd=folder, timeout=30)
                    times.append((perf_counter_ns() - start) / 1e6)
                row[backend] = {
                    "guard_lines": sorted(site["line"] for site in guards),
                    "text_bytes": len(code),
                    "text_sha256": sha256(code).hexdigest(),
                    "text_matches_before": code == controls.setdefault(backend, code),
                    "file_bytes": exe.stat().st_size,
                    "startup_and_run_ms": times,
                    "median_startup_and_run_ms": median(times),
                    "exit": 0,
                }
    return report


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="hue-codec-cost-") as tmp:
        result = measure(Path(tmp), *(Path(p).resolve(strict=True) for p in sys.argv[1:]))
    print(json.dumps(result, indent=2))
    for mode in ("dev", "release"):
        row = result[mode]["after"]
        if not row["ir_matches_before"] or not all(
            row[b]["text_matches_before"] for b in ("c", "cranelift")
        ):
            raise SystemExit(f"Inspect production code differences in {mode}")
