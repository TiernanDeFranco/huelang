"""Run isolated Hue regression and repair loops using a real native executable."""
from __future__ import annotations

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parent


def command(argv, cwd, timeout, payload=None):
    started = time.perf_counter()
    try:
        proc = subprocess.run(
            [str(v) for v in argv], cwd=cwd, input=payload, text=True,
            encoding="utf-8", errors="replace", capture_output=True, timeout=timeout,
        )
    except (OSError, subprocess.TimeoutExpired) as error:
        raise RuntimeError(f"Could not run {argv[0]}: {error}") from error
    return proc, round((time.perf_counter() - started) * 1000, 2)


def report(proc, phase):
    try:
        value = json.loads(proc.stdout.lstrip("\ufeff"))
        if not isinstance(value, dict):
            raise ValueError("expected a JSON object")
        return value
    except ValueError as error:
        raise RuntimeError(f"{phase} did not return JSON:\n{proc.stdout}\n{proc.stderr}") from error


def run_project(hue, project, binary, backend, timeout, *, checker_only=False):
    verify, ms = command([hue, "verify", project, "--memory", "--json"], project, timeout)
    proof = report(verify, "Hue verification")
    diagnostics = proof.get("diagnostics", [])
    evidence = {"verify_ms": ms, "diagnostic_codes": [d.get("code") for d in diagnostics]}
    if verify.returncode or proof.get("status") != "VERIFIED" or proof.get("ok") is not True:
        return {**evidence, "gate": "checker"}, diagnostics
    if checker_only:
        # A known bad fixture must not reach native code even if checking regresses.
        return {**evidence, "gate": "unexpected_checker_pass"}, []

    memory = proof.get("memory", {})
    if (
        proof.get("assume_allocation_success") is not False
        or proof.get("assumes_foreign_contracts") is not False
        or memory.get("verification_passed") is not True
        or memory.get("may_allocate_heap") is not False
    ):
        return {**evidence, "gate": "proof_policy"}, [
            {"message": "Require verified, heapless code with no foreign or allocation-success assumptions."}
        ]

    # A fresh output path per round prevents execution of a stale successful build.
    build, ms = command(
        [hue, "build", project, "--backend", backend, "--out", binary, "--json"],
        project, timeout,
    )
    evidence["build_ms"] = ms
    if build.returncode or not binary.is_file():
        return {**evidence, "gate": "build"}, [
            {"message": "Native build failed", "stdout": build.stdout, "stderr": build.stderr}
        ]
    proc, ms = command([binary], project, timeout)
    evidence.update(run_ms=ms, exit_code=proc.returncode, stdout=proc.stdout, stderr=proc.stderr)
    if proc.returncode:
        return {**evidence, "gate": "behavior"}, [
            {"message": "Independent behavior oracle failed", "exit_code": proc.returncode,
             "stdout": proc.stdout, "stderr": proc.stderr}
        ]
    return {**evidence, "gate": "pass"}, []


def inputs(project):
    # An external repair program is expected to print a proposed file, not edit
    # this workspace. Detect changes to all staged input files.
    return {
        path.relative_to(project).as_posix(): hashlib.sha256(path.read_bytes()).digest()
        for path in project.rglob("*")
        if path.is_file() and "target" not in path.relative_to(project).parts
    }


def proposed_source(args, case, project, edited, current, feedback, round_number, reference):
    if not args.repair_command:
        # A deterministic reproduction, not a claim of general AI repair.
        return reference
    before = inputs(project)
    payload = json.dumps({
        "task": "Fix only the source below. Preserve the specified behavior and memory safety.",
        "response": "Print only a JSON object with a single string field named source; do not edit files.",
        "file": edited.relative_to(project).as_posix(),
        "scenario": case["behavior"],
        "attempt": round_number,
        "source": current,
        "fixed_context": {
            path.relative_to(project).as_posix(): path.read_text(encoding="utf-8-sig")
            for path in project.rglob("*.hue")
            if path != edited and "target" not in path.relative_to(project).parts
        },
        "feedback": feedback,
    }, ensure_ascii=False)
    proc, _ = command(args.repair_command, project, args.repair_timeout, payload)
    if before != inputs(project):
        raise RuntimeError("Repair command changed staged input files instead of returning a proposal.")
    if proc.returncode:
        raise RuntimeError(f"Repair command failed ({proc.returncode}): {proc.stderr}")
    reply = report(proc, "Repair command")
    if set(reply) != {"source"} or not isinstance(reply["source"], str):
        raise RuntimeError("Expected only a string source field in the repair response.")
    return reply["source"]


def fixture_expectation(source, variant, label):
    """Read one expected rejection from a fixture, not from a repair proposal."""
    annotations = [
        line.strip() for line in source.splitlines()
        if re.match(r"^\s*//\s*assert-(?:fail|exit)\b", line)
    ]
    kind = "fail" if variant == "unsafe" else "exit"
    hint = "// assert-fail: HUE-M001" if kind == "fail" else "// assert-exit: 3"
    if len(annotations) != 1:
        raise RuntimeError(f"{label}: expected exactly one annotation such as {hint}.")
    value = r"(HUE-[A-Z]+[0-9]{3})" if kind == "fail" else r"([1-9][0-9]{0,2})"
    match = re.fullmatch(rf"//\s*assert-{kind}:\s*{value}", annotations[0])
    if not match or (kind == "exit" and int(match[1]) > 255):
        raise RuntimeError(f"{label}: malformed or misplaced annotation; expected {hint}.")
    if kind == "fail":
        return {"gate": "checker", "diagnostic": match[1]}
    return {"gate": "behavior", "exit_code": int(match[1])}


def require_expected_rejection(expected, outcome, label):
    matched = outcome["gate"] == expected["gate"]
    if expected["gate"] == "checker":
        matched = matched and expected["diagnostic"] in outcome["diagnostic_codes"]
    else:
        matched = matched and outcome.get("exit_code") == expected["exit_code"]
    if not matched:
        wanted = expected.get("diagnostic", expected.get("exit_code"))
        raise RuntimeError(
            f"{label}: expected {expected['gate']} rejection ({wanted}); got {outcome}."
        )


def example(args, directory, out):
    case = json.loads((directory / "case.json").read_text(encoding="utf-8-sig"))
    relative = Path(case["source"])
    if relative.is_absolute() or ".." in relative.parts or relative.suffix != ".hue":
        raise RuntimeError(f"Invalid editable source in {directory.name}: {relative}")
    reference = (directory / relative).read_text(encoding="utf-8-sig")
    results = []
    selected = ("unsafe", "wrong") if args.scenario == "both" else (args.scenario,)
    suffix = ".exe" if os.name == "nt" else ""
    for variant in selected:
        workspace = out / f"{directory.name}-{variant}"
        project = workspace / "project"
        bins = workspace / "bin"
        bins.mkdir(parents=True)
        shutil.copytree(directory, project, ignore=shutil.ignore_patterns("mutation", "case.json", "target"))
        edited = project / relative
        # The compiler may create a lock file on first use. That happens before
        # a proposal is requested and becomes part of the protected snapshot.
        fixture = directory / "mutation" / f"{variant}.txt"
        label = f"{directory.name}/mutation/{fixture.name}"
        initial = fixture.read_text(encoding="utf-8-sig")
        expected = fixture_expectation(initial, variant, label)
        baseline, _ = run_project(args.hue, project, bins / f"baseline{suffix}", args.backend, args.timeout)
        if baseline["gate"] != "pass":
            raise RuntimeError(f"{directory.name} baseline failed: {baseline}")
        edited.write_text(initial, encoding="utf-8")
        current = initial
        attempts = []
        for n in range(args.max_repairs + 1):
            outcome, feedback = run_project(
                args.hue, project, bins / f"round-{n}{suffix}", args.backend, args.timeout,
                checker_only=n == 0 and expected["gate"] == "checker",
            )
            outcome["attempt"] = n
            attempts.append(outcome)
            if n == 0:
                require_expected_rejection(expected, outcome, label)
            if outcome["gate"] == "pass":
                break
            if n == args.max_repairs:
                break
            started_repair = time.perf_counter()
            patch = proposed_source(args, case, project, edited, current, feedback, n + 1, reference)
            outcome["repair_ms"] = round((time.perf_counter() - started_repair) * 1000, 2)
            if patch == current:
                raise RuntimeError(f"{directory.name}: repair proposed exactly the same source.")
            if re.search(r"\b(?:unsafe|trusted|ffi)\b|\[\s*#\s*(?:target|allocator|link)", patch):
                raise RuntimeError(f"{directory.name}: repair uses a waiver or changes the execution boundary.")
            edited.write_text(patch, encoding="utf-8")
            current = patch
        results.append({"project": directory.name, "scenario": variant, "baseline": baseline,
                        "expected_rejection": expected, "attempts": attempts,
                        "ok": attempts[-1]["gate"] == "pass"})
    return results


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hue", default=os.getenv("HUE_CLI", "hue"), help="Hue executable with native toolchain")
    parser.add_argument("--project", action="append", help="Select named example; defaults to all")
    parser.add_argument("--scenario", choices=["both", "unsafe", "wrong"], default="both")
    parser.add_argument("--backend", choices=["c", "cranelift"], default="cranelift")
    parser.add_argument("--max-repairs", type=int, default=3)
    parser.add_argument("--timeout", type=int, default=60)
    parser.add_argument("--repair-timeout", type=int, default=180)
    parser.add_argument("--json", action="store_true")
    parser.add_argument("--repair-command", nargs=argparse.REMAINDER, help="Optional local repair adapter, last option")
    args = parser.parse_args()
    if args.max_repairs < 1 or args.timeout < 1 or args.repair_timeout < 1:
        parser.error("repair limit and timeouts must be positive")
    resolved = shutil.which(args.hue)
    if resolved is None:
        parser.error(f"Hue executable not found: {args.hue}")
    args.hue = str(Path(resolved).resolve())
    if args.repair_command == []:
        parser.error("--repair-command requires a local command")
    if args.repair_command and (adapter := shutil.which(args.repair_command[0])):
        args.repair_command[0] = str(Path(adapter).resolve())

    available = {p.name: p for p in ROOT.iterdir() if p.is_dir() and (p / "case.json").is_file()}
    names = args.project or sorted(available)
    if not names or any(name not in available for name in names):
        parser.error(f"Choose an example from: {', '.join(sorted(available))}")
    results = []
    error = None
    start = time.perf_counter()
    mode = "external_repair_command" if args.repair_command else "deterministic_reference_replay"
    try:
        # Everything executable or mutable stays under a freshly allocated temp directory.
        with tempfile.TemporaryDirectory(prefix="hue-failure-types-") as temporary:
            out = Path(temporary).resolve(strict=True)
            if not out.is_relative_to(Path(tempfile.gettempdir()).resolve(strict=True)):
                raise RuntimeError("Temporary workspace is outside the configured temp directory.")
            for name in names:
                results.extend(example(args, available[name], out))
    except (OSError, RuntimeError, KeyError, ValueError) as failure:
        error = str(failure)
    ok = error is None and bool(results) and all(case["ok"] for case in results)
    summary = {"ok": ok, "repair_mode": mode, "backend": args.backend,
               "elapsed_ms": round((time.perf_counter() - start) * 1000, 2),
               "cases": results}
    if error:
        summary["error"] = error
    if args.json:
        print(json.dumps(summary, indent=2))
    else:
        print(f"Hue failure types ({mode}, {args.backend})")
        for case in results:
            labels = []
            for attempt in case["attempts"]:
                gate = attempt["gate"]
                if gate == "checker":
                    labels.append("checker rejected (" + ", ".join(attempt["diagnostic_codes"]) + ")")
                elif gate == "behavior":
                    labels.append(f"oracle rejected (exit {attempt['exit_code']})")
                else:
                    labels.append("verified + ran" if gate == "pass" else gate)
            steps = " -> ".join(labels)
            print(f"  {case['project']}/{case['scenario']}: {steps}")
        if error:
            print(error, file=sys.stderr)
        print(f"{'PASS' if ok else 'FAIL'} in {summary['elapsed_ms']:.0f} ms")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
