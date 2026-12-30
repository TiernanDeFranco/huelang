"""Measure sparse-store verification with and without unrelated retained proofs."""
import argparse
import json
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time


def windows_peak(process):
    # CPython keeps the process handle open through the Popen context.
    # Query the OS high-water mark after exit, outside the wall timer.
    import ctypes
    from ctypes import wintypes

    class Counters(ctypes.Structure):
        _fields_ = [("cb", wintypes.DWORD), ("faults", wintypes.DWORD),
                    ("peak_working_set", ctypes.c_size_t),
                    ("remaining", ctypes.c_size_t * 7)]

    counters = Counters()
    counters.cb = ctypes.sizeof(counters)
    handle = wintypes.HANDLE(int(process._handle))
    if not ctypes.windll.psapi.GetProcessMemoryInfo(handle, ctypes.byref(counters), counters.cb):
        raise ctypes.WinError()
    return counters.peak_working_set


def measure(cli, source, cache, env):
    command = [cli, "verify", source, "--shared-cache", cache, "--timings",
               "--audit", "--deny-trust", "--deny-unchecked", "--json"]
    start = time.perf_counter()
    with subprocess.Popen(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env) as process:
        stdout, stderr = process.communicate()
        wall = (time.perf_counter() - start) * 1000
        if process.returncode:
            raise subprocess.CalledProcessError(process.returncode, command, stdout, stderr)
        memory = {}
        if os.name == "nt" and hasattr(process, "_handle"):
            memory["peak_working_set_bytes"] = windows_peak(process)
    report = json.loads(stdout)
    assert report["status"] == "VERIFIED" and not report["diagnostics"]
    timing = report["timings"][0]
    stats = timing["persistent_cache"]
    assert not stats["write_failed"] and not stats["skipped_for_budget"]
    return dict(wall_ms=wall, verify_ms=timing["verify_ms"], cache_ms=timing["cache_ms"],
                hits=stats["hits"], misses=stats["misses"], retained=stats["retained"],
                stored=stats["stored"], size=stats["bytes_after"],
                obligations=report["audit"]["summary"]["proven_obligations"], **memory)


def trial(cli, project, cache, env, main):
    path = project / "main.hue"
    path.write_text(main, encoding="utf-8")
    cold = measure(cli, path, cache, env)
    snapshot = cache / "proofs-v1.json"
    original = snapshot.read_bytes()
    warm = measure(cli, path, cache, env)
    assert snapshot.read_bytes() == original
    path.write_text(main.replace("return 16;", "return 26;", 1), encoding="utf-8")
    edit = measure(cli, path, cache, env)
    path.write_text(main, encoding="utf-8")
    undo = measure(cli, path, cache, env)
    assert cold["hits"] == 0 and cold["misses"] > 1
    assert edit["misses"] == 1 and edit["retained"] == cold["retained"] + 1
    assert edit["hits"] == cold["misses"] - 1
    for row in [warm, undo]:
        assert row["hits"] == cold["misses"] and row["misses"] == row["stored"] == 0
    assert undo["retained"] == edit["retained"]
    assert all(row["obligations"] == cold["obligations"] for row in [warm, edit, undo])
    return dict(first=cold, warm=warm, edit=edit, undo=undo)


def compare(args, root, repo, env, count):
    project = root / "project"
    project.mkdir(parents=True)
    example = repo / "examples/sparse_store"
    for name in ["model.hue", "ops.hue"]:
        shutil.copyfile(example / name, project / name)
    main = (example / "main.hue").read_text(encoding="utf-8")
    modes = [("baseline", args.baseline), ("shared", args.hue)]
    if count:
        model = (repo / "tests/fixtures/std_stress_sparse_keyed.hue").read_text(encoding="utf-8")
        function = model[model.index("fn row_after_remove"):model.index("fn check_survivors")]
        seed = root / "seed.hue"
        seed.write_text("".join(function.replace("row_after_remove", f"row_{i}")
                                for i in range(count)) + "fn main() -> i32 { 0 }", encoding="utf-8")
        for mode, cli in modes:
            assert measure(cli, seed, root / mode, env)["retained"] == count + 1
    samples = []
    for index in range(args.pairs):
        row = {}
        for mode, cli in modes[::1 if index % 2 == 0 else -1]:
            cache = root / f"{index}-{mode}"
            cache.mkdir()
            if count:
                shutil.copyfile(root / mode / "proofs-v1.json", cache / "proofs-v1.json")
            row[mode] = trial(cli, project, cache, env, main)
        for stage in row["shared"]:
            for key in ["hits", "misses", "retained", "stored", "obligations"]:
                assert row["baseline"][stage][key] == row["shared"][stage][key]
        samples.append(row)
    medians = {
        name: {stage: {key: statistics.median(s[name][stage][key] for s in samples)
                       for key in samples[0][name][stage]} for stage in samples[0][name]}
        for name, _ in modes
    }
    return dict(medians=medians, samples=samples)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("hue", type=Path)
    parser.add_argument("--baseline", required=True, type=Path)
    parser.add_argument("--pairs", type=int, default=11)
    args = parser.parse_args()
    if args.pairs < 1:
        parser.error("--pairs must be positive")
    repo = Path(__file__).resolve().parents[2]
    env = dict(os.environ, HUE_STD_PATH=str(repo / "std"))
    env.pop("HUE_CACHE_DIR", None)
    with tempfile.TemporaryDirectory(prefix="hue-publication-") as directory:
        root = Path(directory)
        print(json.dumps({str(count): compare(args, root / str(count), repo, env, count)
                          for count in (0, 1024)}, indent=2))


if __name__ == "__main__":
    main()
