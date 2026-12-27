"""Windows x64. Pass two package-compatible Hue compiler paths, before and after."""
import csv
import hashlib
import json
from pathlib import Path
from statistics import median
import subprocess
import sys
import tempfile


SOURCE = Path(__file__).with_name("main.hue").resolve()
SIZES = (8, 64, 240)


def prepare(name, cli, root):
    def hue(*args):
        return subprocess.check_output([cli, *args], cwd=root, timeout=120)

    audit = json.loads(hue("verify", SOURCE, "--deny-unchecked", "--audit", "--json"))
    summary = audit["audit"]["summary"]
    if audit["status"] != "CONDITIONAL" or summary["conditional_sites"] != 4:
        raise ValueError("Review changed foreign dependencies")
    ir = hue("ir", SOURCE, "--cranelift", "--release")
    body = ir.split(b"; copy_within (")[1].split(b"\n}")[0]
    if (b"%Memmove" in body) != (name == "after"):
        raise ValueError(f"unexpected {name} lowering")
    exe = root / f"{name}.exe"
    build = json.loads(hue("build", SOURCE, "--backend", "cranelift", "--release",
                           "--clean", "--out", exe, "--json"))
    return {
        "compiler_sha256": hashlib.sha256(cli.read_bytes()).hexdigest(),
        "object_bytes": build["native"]["object_bytes"],
        "exe_bytes": exe.stat().st_size,
        "audit": summary,
    }


def measure(exe):
    data = subprocess.check_output([exe], cwd=exe.parent, timeout=60, text=True)
    samples = {n: [] for n in SIZES}
    for row in csv.DictReader(data.splitlines()):
        size = int(row["bytes"])
        pair = [float(row[key]) for key in ("hue_ns", "c_ns")]
        if int(row["sample"]) != len(samples[size]) or min(pair) <= 0:
            raise ValueError(row)
        samples[size].append(pair)
    if any(len(batch) != 12 for batch in samples.values()):
        raise ValueError("incomplete timing series")
    return samples


def compare(before, after, root):
    compilers = {"before": before, "after": after}
    result = {name: prepare(name, cli, root) for name, cli in compilers.items()}
    order = ["before", "after", "after", "before"]
    result["rounds"] = [
        {"compiler": name, "pairs_ns": measure(root / f"{name}.exe")} for name in order
    ]
    for name in compilers:
        result[name]["median_ns"] = {}
        for n in SIZES:
            pairs = [p for r in result["rounds"] if r["compiler"] == name
                     for p in r["pairs_ns"][n]]
            result[name]["median_ns"][n] = dict(
                zip(("hue", "c"), map(median, zip(*pairs)))
            )
    return result


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="hue-move-") as scratch:
        print(json.dumps(compare(Path(sys.argv[1]).resolve(strict=True),
                                 Path(sys.argv[2]).resolve(strict=True),
                                 Path(scratch)), indent=2))
