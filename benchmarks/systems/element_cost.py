"""Compare stock element helpers with bounds, values and write limits on Win64."""
from hashlib import sha256
import json
from pathlib import Path
import re
from statistics import median
import subprocess
import sys
import tempfile

from read_cost import pe_text


ROOT = Path(__file__).resolve().parents[2]
HELPERS = {
    "elements": [
        ("array", "get"),
        ("clone", "copy_at"),
        ("memory", "swap_at"),
    ],
    "dense": [("collections::buffer", "swap_remove")],
}


def sources_for(case):
    """Inline the same stock definitions into each copy of the native test."""
    path = ROOT / f"tests/fixtures/std_stress_{case}.hue"
    original = path.read_text(encoding="utf-8")
    variants = {"bounds": original, "values": original, "writes": original}
    for module, name in HELPERS[case]:
        path = ROOT / "std/src" / (module.replace("::", "/") + ".hue")
        module_source = path.read_text(encoding="utf-8")
        start = module_source.index(f"pub fn {name}<")
        end = module_source.index("\n}", start) + 2
        helper = module_source[start:end]
        ens = helper.index("\n    ens: [CopiedFrom(")
        body = helper.index("\n{", ens)
        line = f"use std::{module}::{name};"
        if original.count(line) != 1:
            raise ValueError(f"Unexpected import for {name}")
        variants["bounds"] = variants["bounds"].replace(line, helper[:ens] + helper[body:])
        values, count = re.subn(r",\s+WritesOnly\([^)]+\)(?=\]$)", "", helper[ens:body])
        if count != int(name != "get") or "WritesOnly" in values:
            raise ValueError(f"Unexpected write contract for {name}")
        variants["values"] = variants["values"].replace(line, helper[:ens] + values + helper[body:])
        variants["writes"] = variants["writes"].replace(line, helper)
    return variants


def inspect_helpers(ir, case):
    expected = {name for _, name in HELPERS[case]}
    counts = {}
    for name, body in re.findall(rb"^; (\w+) \([^\n]+\n(.*?)^\}", ir, re.M | re.S):
        name = name.decode("ascii")
        if name in expected:
            counts[name] = counts.get(name, 0) + 1
            if re.search(rb"\b(brif|trap\w*|call|call_indirect|malloc|memset)\b", body):
                raise ValueError(f"Inspect additional runtime work in {name}")
    if set(counts) != expected:
        raise ValueError(f"Cannot find every helper for {case}")
    return counts


def measure(cli, root, case):
    run = subprocess.check_output
    reference = {}
    results = {}
    for label, source in sources_for(case).items():
        folder = root / case / label
        folder.mkdir(parents=True)
        src = folder / "main.hue"
        src.write_text(source, encoding="utf-8")
        verify = [cli, "verify", src, "--json", "--deny-trust", "--deny-unchecked", "--timings"]
        clean = json.loads(run([*verify, "--clean", "--repeat", "11"]))
        warm = json.loads(run([*verify, "--proof-cache", folder / "cache.json", "--repeat", "12"]))
        if clean["status"] != "VERIFIED" or warm["status"] != "VERIFIED":
            raise ValueError(f"Verification failed for {case}/{label}")
        cold_runs = clean["timings"]
        warm_runs = warm["timings"][1:]
        if len(cold_runs) != 11 or len(warm_runs) != 11 or any(
            r["cache_misses"] or not r["cache_hits"] for r in warm_runs
        ) or any(
            r["cache_hits"] or r["cache_misses"] != warm_runs[-1]["cache_hits"] for r in cold_runs
        ):
            raise ValueError(f"Incomplete samples or unexpected cache miss for {case}/{label}")
        row = results[label] = {
            "source_sha256": sha256(src.read_bytes()).hexdigest(),
            "clean_verify_ms": median(r["verify_ms"] for r in cold_runs),
            "warm_verify_ms": median(r["verify_ms"] for r in warm_runs),
            "clean_samples_ms": [r["verify_ms"] for r in cold_runs],
            "warm_samples_ms": [r["verify_ms"] for r in warm_runs],
            "warm_hits": warm_runs[-1]["cache_hits"],
        }
        for mode in ("dev", "release"):
            flags = ["--release"] if mode == "release" else []
            ir = run([cli, "ir", src, "--cranelift", *flags])
            matches = ir == reference.setdefault(mode, ir)
            profile = row[mode] = {
                "helper_bodies": inspect_helpers(ir, case),
                "ir_matches_bounds": matches,
                "ir_sha256": sha256(ir).hexdigest(),
            }
            for backend in ("c", "cranelift"):
                exe = folder / f"{backend}-{mode}.exe"
                run([cli, "build", src, "--clean", "--backend", backend, "--out", exe, *flags])
                subprocess.run([exe], cwd=folder, check=True, timeout=15)
                code = pe_text(exe)
                profile[backend] = {
                    "exit": 0,
                    "text_bytes": len(code),
                    "text_sha256": sha256(code).hexdigest(),
                    "text_matches_bounds": code == reference.setdefault((mode, backend), code),
                }
    return results


if __name__ == "__main__":
    compiler = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="hue-element-cost-") as path:
        report = {case: measure(compiler, Path(path), case) for case in HELPERS}
    print(json.dumps({"compiler_sha256": sha256(compiler.read_bytes()).hexdigest(), **report}, indent=2))
    for case, rows in report.items():
        for label in ("values", "writes"):
            for mode in ("dev", "release"):
                result = rows[label][mode]
                if not result["ir_matches_bounds"] or not all(
                    result[backend]["text_matches_bounds"] for backend in ("c", "cranelift")
                ):
                    raise SystemExit(f"Inspect changed code for {case}/{label}/{mode}")
