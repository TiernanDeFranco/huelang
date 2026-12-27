"""Measure fresh and relocated shared Hue cache builds (x64 Cranelift)."""
import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("hue", type=Path, help="checkout's built Hue executable")
    parser.add_argument("--pairs", type=int, default=5,
                        help="independent cold/warm pairs (default 5)")
    args = parser.parse_args()
    if args.pairs < 1:
        parser.error("--pairs must be positive")
    repo = Path(__file__).resolve().parents[2]
    cli = args.hue.resolve()
    env = dict(os.environ, HUE_STD_PATH=str(repo / "std"))
    env.pop("HUE_CACHE_DIR", None)
    fixture = repo / "examples" / "inline_buffer"
    rows = []
    with tempfile.TemporaryDirectory(prefix="hue-cache-benchmark-") as directory:
        root = Path(directory)
        for pair in range(args.pairs):
            cache = root / f"cache-{pair}"
            for warm in (False, True):
                project = root / f"project-{pair}-{int(warm)}"
                shutil.copytree(fixture, project, ignore=shutil.ignore_patterns("target", ".output"))
                binary = project / ("app.exe" if os.name == "nt" else "app")
                command = [str(cli), "build", str(project), "--backend", "cranelift",
                           "--release", "--shared-cache", str(cache), "--timings",
                           "--cache-explain", "--out", str(binary), "--json"]
                started = time.perf_counter()
                result = subprocess.run(command, env=env, capture_output=True, check=True)
                wall = (time.perf_counter() - started) * 1000
                report = json.loads(result.stdout)
                native = report["native"]
                proof = report["verification_cache"]["persistent"]
                assert native["cranelift_cache_hit"] == warm
                assert proof["misses" if warm else "hits"] == 0
                subprocess.run([str(binary)], check=True, cwd=project)
                rows.append({"pair": pair, "warm": warm, "wall_ms": wall,
                             "proof_hits": proof["hits"], "proof_misses": proof["misses"],
                             "verify_ms": report["timings"][0]["verify_ms"],
                             "machine_codegen_ms": native["machine_codegen_ms"],
                             "native_hit": native["cranelift_cache_hit"],
                             "bytes": native["output_bytes"]})
    print(json.dumps(rows, indent=2))


if __name__ == "__main__":
    main()
