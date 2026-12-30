"""Compare shared std proof reuse across different application layouts."""
import argparse
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def measure(cli, project, cache, env):
    command = [cli, "verify", project / "main.hue", "--shared-cache", cache,
               "--timings", "--audit", "--deny-trust", "--deny-unchecked", "--json"]
    start = time.perf_counter()
    out = subprocess.run(command, env=env, capture_output=True, check=True)
    wall = (time.perf_counter() - start) * 1000
    report = json.loads(out.stdout)
    assert report["status"] == "VERIFIED" and not report["diagnostics"]
    t = report["timings"][0]
    return dict(wall_ms=wall, verify_ms=t["verify_ms"], cache_ms=t["cache_ms"],
                std_hits=t["std_verify_hits"], std_misses=t["std_verify_misses"],
                proof_hits=t["persistent_cache"]["hits"],
                proof_misses=t["persistent_cache"]["misses"],
                obligations=report["audit"]["summary"]["proven_obligations"])


def compare(root, args, extra):
    a, b = root / "a", root / "b"
    for path in (a, b):
        path.mkdir(parents=True)
    imports = "use std::array::get_i32;\n" + extra
    def program(rows, index, prefix=""):
        body = f"let rows = {rows}; get_i32(&rows, {index})"
        if extra:
            body = f"""
    let mut rows = {rows};
    let removed = swap_remove(rows[0..2], 0);
    let selected = get_i32(&rows, {index});
    let width = bytes_for_bits(9);
    if width == 2 {{ min_i32(removed, selected) }} else {{ 0 }}
"""
        return imports + prefix + "fn main() -> i32 { " + body + " }"

    (a / "main.hue").write_text(program("[1, 2]", "1"), encoding="utf-8")
    (b / "main.hue").write_text(
        program("[10, 20, 30]", "helper::index()", "fn extra() -> i32 { 3 }\n"),
        encoding="utf-8")
    (b / "helper.hue").write_text("pub fn index() -> usize { 2 }", encoding="utf-8")
    env = dict(os.environ, HUE_STD_PATH=str(Path(__file__).resolve().parents[2] / "std"))
    env.pop("HUE_CACHE_DIR", None)
    samples = []
    modes = [("baseline", args.baseline), ("shared", args.hue)]
    for pair in range(args.pairs):
        row = {}
        for name, cli in modes[::1 if pair % 2 == 0 else -1]:
            cache = root / f"{pair}-{name}"
            cold, changed, repeat = [measure(cli, p, cache, env) for p in (a, b, b)]
            count = cold["std_misses"]
            assert count > 0 and cold["proof_hits"] == 0
            assert changed["std_hits"] == (count if name == "shared" else 0)
            assert changed["proof_hits"] == changed["std_hits"]
            assert changed["proof_misses"] == 3 + changed["std_misses"]
            assert repeat["std_hits"] == count and repeat["proof_misses"] == 0
            row[name] = dict(cold=cold, changed=changed, repeat=repeat)
        for stage in row["shared"]:
            assert row["baseline"][stage]["obligations"] == row["shared"][stage]["obligations"]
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
    with tempfile.TemporaryDirectory(prefix="hue-std-rebase-") as tmp:
        root = Path(tmp)
        extra = ("use std::bits::bytes_for_bits; use std::collections::buffer::swap_remove; "
                 "use std::primitive::min_i32;\n")
        print(json.dumps(dict(array=compare(root / "array", args, ""),
                              mixed=compare(root / "mixed", args, extra)), indent=2))


if __name__ == "__main__":
    main()
