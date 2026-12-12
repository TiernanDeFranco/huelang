"""Measure clean release checks on small and scaled cross-package trait graphs."""

import argparse
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import time

from proof_cache import ROOT, summarize


FIXTURE = ROOT / "tests" / "fixtures" / "coherence"


def package_args(root):
    return [
        flag
        for package in ("protocol", "model", "adapter_a", "adapter_b")
        for flag in ("--extern", f"{package}={root / package / 'lib.hue'}")
    ]


def scaled_project(root, count):
    for package in ("app", "protocol", "model", "adapter_a", "adapter_b"):
        (root / package).mkdir(parents=True)
    (root / "protocol/lib.hue").write_text(
        "export trait ReadAs<T> { export fn read(&self) -> T; }\n", encoding="utf-8"
    )
    (root / "model/lib.hue").write_text(
        "".join(f"export struct R{i} {{ export value: i32 }}\n" for i in range(count)),
        encoding="utf-8",
    )
    for package, indices in (("adapter_a", range(0, count, 2)), ("adapter_b", range(1, count, 2))):
        (root / package / "lib.hue").write_text(
            "".join(
                f"impl protocol::lib::ReadAs<i32> for model::lib::R{i} {{\n"
                "    fn read(&self) -> i32 { (*self).value }\n}\n"
                for i in indices
            ),
            encoding="utf-8",
        )
    (root / "app/main.hue").write_text(
        "use model::lib::{R0, R1};\n"
        "fn main() {\n"
        "    let a = R0 { value: 2 };\n"
        "    let b = R1 { value: 3 };\n"
        "    protocol::lib::ReadAs::<i32>::R0::read(&a);\n"
        "    protocol::lib::ReadAs::<i32>::R1::read(&b);\n"
        "}\n",
        encoding="utf-8",
    )


def measure(cli, project, args, valid):
    start = time.perf_counter_ns()
    completed = subprocess.run(
        [str(cli), "verify", str(project / "app/main.hue"), *args, "--json", "--timings", "--clean"],
        cwd=ROOT,
        capture_output=True,
        timeout=60,
    )
    wall_ms = (time.perf_counter_ns() - start) / 1_000_000
    result = json.loads(completed.stdout)
    if result["ok"] != valid or completed.returncode != int(not valid):
        raise ValueError(f"{cli} returned unexpected verification status: {result['diagnostics']}")
    if not valid and [d["code"] for d in result["diagnostics"]] != ["HUE-R009"]:
        raise ValueError(f"{cli} did not report one coherence conflict")
    timing, = result["timings"]
    return {
        "wall_ms": wall_ms,
        "resolve_ms": timing["resolve_ms"],
        "verify_ms": timing["verify_ms"],
    }, (result["status"], result["verification"])


def run(clis, count, implementations):
    with tempfile.TemporaryDirectory(prefix="hue-coherence-") as directory:
        workspace = Path(directory)
        valid = workspace / "valid"
        shutil.copytree(FIXTURE, valid)
        shutil.copyfile(valid / "adapter_b/lib_bool.hue", valid / "adapter_b/lib.hue")
        scaled = workspace / "scaled"
        scaled_project(scaled, implementations)
        cases = (
            ("five-package-valid", valid, package_args(valid), True),
            ("five-package-conflict", FIXTURE, package_args(FIXTURE), False),
            (f"{implementations}-implementations", scaled, package_args(scaled), True),
        )
        for name, project, args, valid in cases:
            results = {cli: [] for cli in clis}
            _, reference = measure(clis[0], project, args, valid)
            for cli in clis[1:]:
                measure(cli, project, args, valid)
            for index in range(count):
                for cli in clis if index % 2 == 0 else reversed(clis):
                    timing, proof = measure(cli, project, args, valid)
                    if proof != reference:
                        raise ValueError(f"{name}: verification differs for {cli}")
                    results[cli].append(timing)
            for cli, samples in results.items():
                print(json.dumps({"cli": str(cli), "workload": name, "samples": count, **summarize(samples)}))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, action="append", required=True, help="Release binary. Repeat to compare two builds.")
    parser.add_argument("--samples", type=int, default=25)
    parser.add_argument("--implementations", type=int, default=256)
    args = parser.parse_args()
    if args.samples < 1 or args.implementations < 2:
        parser.error("use at least one sample and at least two implementations")
    clis = [cli.resolve() for cli in args.cli]
    if len(clis) != len(set(clis)):
        parser.error("each --cli must resolve to a different file")
    run(clis, args.samples, args.implementations)


if __name__ == "__main__":
    main()
