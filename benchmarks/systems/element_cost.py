"""Compare bounds, values and write limits through generic Win64 helpers and methods."""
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
    "paired": [("collections::buffer", "swap_remove")],
}


def paired_sources():
    """Hold both swap-removes and all runtime comparisons fixed."""
    folder = ROOT / "examples" / "paired_store"
    model, ops, main = (
        (folder / f"{name}.hue").read_text(encoding="utf-8")
        for name in ("model", "ops", "main")
    )
    ops = ops.replace("use pkg::model::Store;", "")
    main = main.replace("use model::Store;", "").replace("use ops;", "")
    # Only the fully specified version can prove the caller's exact values.
    # Leave the independent runtime comparison intact in both versions.
    control, assertions = re.subn(r"    #assert\[.*?\];\n", "", main)
    scalar, clauses = re.subn(
        r",\n              (?:WritesOnly|Remapped)\(.*?\]\n    \{",
        "]\n    {", ops, flags=re.S,
    )
    scalar, reads = re.subn(r"        ens: \[CopiedFrom\(result,.*\n", "", scalar)
    if (assertions, clauses, reads) != (2, 2, 1) or any(
        clause in scalar for clause in ("WritesOnly(", "CopiedFrom(", " Remapped(old(")
    ):
        raise ValueError("Inspect changed paired store contracts")
    return {"bounds": model + scalar + control, "record": model + ops + main}


def sources_for(case):
    """Inline the same stock definitions into each copy of the native test."""
    if case == "paired":
        return paired_sources()
    path = ROOT / f"tests/fixtures/std_stress_{case}.hue"
    original = path.read_text(encoding="utf-8")
    variants = {"bounds": original, "values": original, "writes": original}
    if case == "dense":
        # Keep all historical control inputs identical. Only the fourth
        # variant also declares value and frame guarantees on the methods.
        control, count = re.subn(
            r"(ens: \[\(\*self\)\.len == old\(\(\*self\)\.len\) [+-] 1),\n"
            r"              WritesOnly\(.*?\]\n    \{",
            r"\1]\n    {", original, flags=re.S,
        )
        if count != 2 or "CopiedFrom" in control or "WritesOnly" in control:
            raise ValueError("Unexpected dense wrapper contracts")
        variants = dict.fromkeys(variants, control)
        variants["record"] = original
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
        if "record" in variants:
            variants["record"] = variants["record"].replace(line, helper)
    if case == "dense":
        # Compare with exactly the two redundant caller decisions folded
        # by hand. Keep the remove calls and all runtime loop checks.
        manual = variants["writes"]
        for test in ("first.tag != 2 || first.payload != 8001",
                     "second.tag != 3 || second.payload != 8002"):
            if manual.count(test) != 1:
                raise ValueError(f"Missing padded-row test: {test}")
            manual = manual.replace(test, "false")
        variants["folded"] = manual
    return variants


def inspect_helpers(ir, case):
    expected = {name for _, name in HELPERS[case]}
    if case == "dense":
        expected.update(("push", "remove"))
    if case == "paired":
        # remove also branches to maintain the selection. Compare that
        # entire implementation against the control below.
        expected.update(("push", "read"))
    counts = {}
    for name, body in re.findall(rb"^; (?:impl\([^\n]+\)::)?(\w+) \([^\n]+\n(.*?)^\}", ir, re.M | re.S):
        name = name.decode("ascii")
        if name in expected:
            counts[name] = counts.get(name, 0) + 1
            # Each remove invokes the stock swap_remove once.
            if re.search(rb"\b(brif|trap\w*|call_indirect|malloc|memset)\b", body) or (
                len(re.findall(rb"\bcall\b", body)) != int(name == "remove")
            ):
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
                "conditional_branches": len(re.findall(rb"\bbrif\b", ir)),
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
        for label in (("record",) if case == "paired" else ("values", "writes")):
            for mode in ("dev", "release"):
                result = rows[label][mode]
                if not result["ir_matches_bounds"] or not all(
                    result[backend]["text_matches_bounds"] for backend in ("c", "cranelift")
                ):
                    raise SystemExit(f"Inspect changed code for {case}/{label}/{mode}")
    for mode in ("dev", "release"):
        rows = report["dense"]
        record = rows["record"][mode]
        folded = rows["folded"][mode]
        baseline = rows["writes"][mode]
        if (record["ir_sha256"] != folded["ir_sha256"] or
                record["conditional_branches"] >= baseline["conditional_branches"]):
            raise SystemExit(f"Check dense caller branch elimination in {mode}")
        for backend in ("c", "cranelift"):
            if record[backend]["text_sha256"] != folded[backend]["text_sha256"]:
                raise SystemExit(f"Inspect dense wrapper code for {backend}/{mode}")
