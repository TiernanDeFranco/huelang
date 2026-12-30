"""Fresh-process scene-query module scaling with a proof and native output oracle."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def make_project(root, modules):
    root.mkdir()
    entry = []
    for m in range(modules):
        name = f"scene_{m}"
        source = ["use std::array::get_i32;"]
        for i in range(16):
            source.append(f"""pub fn sample_{i}(values: &[i32], n: usize) -> i32 req: [n < values.len()] {{
    let value = get_i32(values, n);
    if value < 0 {{ return 0; }}
    value
}}""")
        source.append("pub fn sample_index(values: &[i32], n: usize) -> i32 { "
                      "if n < values.len() { return sample_0(values, n); } 0 }")
        (root / f"{name}.hue").write_text("\n".join(source), encoding="utf-8")
        entry.append(f"use {name};")
    entry.append("fn main() -> i32 { let values = [0,1,2,3];")
    for m in range(modules):
        entry.append(f"if scene_{m}::sample_index(&values, 1) != 1 {{ return 1; }}")
    entry.append("0 }")
    (root / "main.hue").write_text("\n".join(entry), encoding="utf-8")


def measure(cli, project, jobs, opts):
    exe = project / ("app.exe" if os.name == "nt" else "app")
    cmd = [str(cli), "build", str(project), "--backend", "cranelift", "--release",
           "--out", str(exe), "--jobs", str(jobs), "--timings", "--json", *opts]
    start = time.perf_counter()
    report = json.loads(subprocess.check_output(cmd))
    elapsed = (time.perf_counter() - start) * 1000
    subprocess.run([str(exe)], check=True)
    t, n = report["timings"][0], report["native"]
    proof = t["persistent_cache"] or {}
    return dict(wall_ms=elapsed, proof_hits=proof.get("hits", 0), proof_misses=proof.get("misses", 0), **{k: t[k] for k in (
        "load_ms", "lex_ms", "parse_ms", "resolve_ms", "type_ms", "verify_ms", "cache_ms")},
        **{k: n[k] for k in ("lower_ms", "machine_codegen_ms", "link_ms", "output_bytes",
                           "functions", "cranelift_cache_hit")},
        digest=hashlib.sha256(exe.read_bytes()).hexdigest())


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("hue", type=Path)
    p.add_argument("--baseline", type=Path)
    p.add_argument("--runs", type=int, default=3)
    p.add_argument("--sizes", type=int, nargs="+", default=[4, 16, 64])
    p.add_argument("--jobs", type=int, nargs="+", default=[1, 8])
    a = p.parse_args()
    compilers = {"candidate": a.hue.resolve()}
    if a.baseline:
        compilers["baseline"] = a.baseline.resolve()
    results = []
    with tempfile.TemporaryDirectory(prefix="hue-module-scale-") as tmp:
        for size in a.sizes:
            project = Path(tmp) / str(size)
            make_project(project, size)
            entry = project / "main.hue"
            original = entry.read_text(encoding="utf-8")
            changed = original.replace("scene_0::sample_index(&values, 1) != 1",
                                       "scene_0::sample_index(&values, 2) != 2", 1)
            assert changed != original
            audits = {}
            for label, cli in compilers.items():
                audit = json.loads(subprocess.check_output(
                    [str(cli), "verify", str(project), "--audit", "--deny-trust",
                     "--deny-unchecked", "--clean", "--json"]))
                assert audit["status"] == "VERIFIED" and not audit["diagnostics"]
                audits[label] = audit["audit"]["summary"]["proven_obligations"]
            assert len(set(audits.values())) == 1
            for jobs in a.jobs:
                rows = {}
                for label, cli in compilers.items():
                    cache = project / f"cache-{label}-{jobs}"
                    cold = measure(cli, project, jobs, ["--shared-cache", str(cache)])
                    rows[label] = dict(modules=size, compiler=label, jobs=jobs, cold=cold,
                                       obligations=audits[label], clean=[], warm=[], edit=[], undo=[])
                # Alternate host order per pair; edit only one caller and restore it.
                for pair in range(a.runs):
                    for label in list(compilers)[::1 if pair % 2 == 0 else -1]:
                        cli = compilers[label]
                        cache = project / f"cache-{label}-{jobs}"
                        options = ["--shared-cache", str(cache)]
                        row = rows[label]
                        row["clean"].append(measure(cli, project, jobs, ["--clean"]))
                        row["warm"].append(measure(cli, project, jobs, options))
                        entry.write_text(changed, encoding="utf-8")
                        row["edit"].append(measure(cli, project, jobs, options))
                        entry.write_text(original, encoding="utf-8")
                        row["undo"].append(measure(cli, project, jobs, options))
                for row in rows.values():
                    assert all(r["output_bytes"] == row["cold"]["output_bytes"]
                               for r in row["clean"] + row["warm"] + row["undo"])
                    assert all(r["cranelift_cache_hit"] and r["proof_misses"] == 0
                               for r in row["warm"] + row["undo"])
                    assert row["edit"][0]["proof_misses"] > 0
                    for name in ("clean", "warm", "edit", "undo"):
                        values = row[name]
                        row[name+"_median"] = {k: statistics.median(v[k] for v in values)
                                                for k in values[0] if k.endswith("_ms")}
                    results.append(row)
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
