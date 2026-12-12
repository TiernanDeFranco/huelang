"""Compare clean and edited Hue builds using both native backends."""

import argparse
import json
import math
import os
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import threading
import time


LANE = """fn lane_{lane}(input: i32) -> i32
    req: [input >= 0, input <= 250]
    ens: [result >= 0, result <= 250]
{{
    let shifted = input + {offset};
    if shifted > 250 {{ return shifted - 251; }}
    shifted
}}

"""


def generate(root, requested_lines):
    """Each lane contributes to the executable result and has a checked interface."""
    lane_count = max(1, math.ceil(requested_lines / 10))
    module_count = math.ceil(lane_count / 64)
    names = [f"telemetry_{i}" for i in range(module_count)]
    lines = 0
    total_offset = 0
    for module, start in zip(names, range(0, lane_count, 64)):
        lanes = range(start, min(start + 64, lane_count))
        source = ""
        for lane in lanes:
            offset = lane % 13 + 1
            total_offset += offset
            source += LANE.format(lane=lane, offset=offset)
        source += "pkg fn run(input: i32) -> i32\n    req: [input >= 0, input <= 250]\n    ens: [result >= 0, result <= 250]\n{\n    let mut reading = input;\n"
        source += "".join(f"    reading = lane_{lane}(reading);\n" for lane in lanes)
        source += "    reading\n}\n"
        (root / f"{module}.hue").write_text(source, encoding="utf-8")
        lines += len(source.splitlines())

    main = "fn main() -> i32 {\n    let mut reading = 0;\n"
    main += "".join(f"    reading = {name}::run(reading);\n" for name in names)
    main += "    reading\n}\n"
    (root / "main.hue").write_text(main, encoding="utf-8")
    editable = root / "telemetry_0.hue"
    original = editable.read_text(encoding="utf-8")

    def edit(index):
        # Only lane_0 changes. Its independently verified contract stays stable.
        offset = 2 + index % 49
        editable.write_text(original.replace("input + 1;", f"input + {offset};", 1), encoding="utf-8")
        return (total_offset - 1 + offset) % 251

    return lines + len(main.splitlines()), lane_count, total_offset % 251, edit


def clamp(repo, root):
    shutil.copytree(repo / "examples" / "c_imports", root, dirs_exist_ok=True)
    editable = root / "main.hue"
    original = editable.read_text(encoding="utf-8")
    lines = sum(len(path.read_text(encoding="utf-8").splitlines()) for path in root.rglob("*.*"))

    def edit(index):
        editable.write_text(original.replace("= 400;", f"= {401 + index};"), encoding="utf-8")
        return 0

    return lines, 0, 0, edit


def kernel(root):
    source = LANE.format(lane=0, offset=1)
    previous = "lane_0"
    groups = 5
    width = 16
    for group in range(groups):
        name = f"batch_{group}"
        source += f"""fn {name}(input: i32) -> i32
    req: [input >= 0, input <= 250]
    ens: [result >= 0, result <= 250]
{{
    let mut reading = input;
    let mut index: usize = 0;
    while index < {width} {{
        reading = {previous}(reading);
        index += 1;
    }}
    reading
}}

"""
        previous = name
    source += f"fn main() -> i32 {{ {previous}(0) }}\n"
    editable = root / "main.hue"
    editable.write_text(source, encoding="utf-8")
    rounds = width ** groups

    def edit(index):
        offset = 2 + index % 49
        editable.write_text(source.replace("input + 1;", f"input + {offset};", 1), encoding="utf-8")
        return (rounds * offset) % 251

    return len(source.splitlines()), 1, rounds % 251, edit


def records(root):
    lanes, fields = 96, range(48)
    source = ["struct Reading {", *(f"    f{i}: u8," for i in fields), "}"]
    for lane in range(lanes):
        source.append(f"fn lane_{lane}(reading: &Reading, seed: u8) -> u8 {{")
        source.append(f"    let mut result = seed.bit_xor({lane});")
        source.extend(f"    result = result.bit_xor((*reading).f{i});" for i in fields)
        source.extend(["    result", "}"])
    source.extend(["fn main() -> i32 {", "    let reading = Reading {"])
    source.extend(f"        f{i}: {(i * 17) % 251}," for i in fields)
    source.extend(["    };", "    let mut result: u8 = 0;"])
    source.extend(f"    result = lane_{lane}(&reading, result);" for lane in range(lanes))
    source.extend(["    i32(result) % 251", "}"])
    editable = root / "main.hue"
    contents = "\n".join(source) + "\n"
    editable.write_text(contents, encoding="utf-8")
    reference = 0
    for lane in range(lanes):
        reference ^= lane
        for i in fields:
            reference ^= (i * 17) % 251

    def edit(index):
        key = 1 + index % 250
        editable.write_text(contents.replace("seed.bit_xor(0);", f"seed.bit_xor({key});", 1), encoding="utf-8")
        return (reference ^ key) % 251

    return len(source), lanes, reference % 251, edit


def sample_rss(pid, stopped, peak):
    import psutil

    try:
        owner = psutil.Process(pid)
    except psutil.NoSuchProcess:
        return
    while not stopped.is_set():
        try:
            tree = [owner, *owner.children(recursive=True)]
            live = 0
            for process in tree:
                try:
                    live += process.memory_info().rss
                except psutil.NoSuchProcess:
                    pass
            peak[0] = max(peak[0], live)
        except psutil.NoSuchProcess:
            return
        stopped.wait(0.002)


def build(command, cwd, env, measure_rss):
    with tempfile.TemporaryFile() as stdout, tempfile.TemporaryFile() as stderr:
        start = time.perf_counter()
        process = subprocess.Popen(command, cwd=cwd, env=env, stdout=stdout, stderr=stderr)
        stopped = threading.Event()
        peak = [0]
        worker = None
        if measure_rss:
            worker = threading.Thread(target=sample_rss, args=(process.pid, stopped, peak))
            worker.start()
        try:
            process.wait()
            elapsed = (time.perf_counter() - start) * 1000
        finally:
            stopped.set()
            if worker:
                worker.join()
        stdout.seek(0)
        stderr.seek(0)
        payload = stdout.read()
        if process.returncode:
            raise RuntimeError(f"build failed: {command}\n{payload.decode(errors='replace')}\n"
                               f"{stderr.read().decode(errors='replace')}")
    output = json.loads(payload)
    phases = output["timings"][0]
    native = output["native"]
    stats = {
        key: value for source in [phases, native] for key, value in source.items()
        if type(value) in (int, float)
    }
    stats["wall_ms"] = elapsed
    stats["proof_cache_hits"] = (phases.get("persistent_cache") or {}).get("hits", 0)
    if measure_rss:
        stats["sampled_process_tree_rss_bytes"] = peak[0]
    return stats


def run_executable(path, expected, env):
    start = time.perf_counter()
    status = subprocess.run([path], cwd=path.parent, env=env, timeout=60).returncode
    elapsed = (time.perf_counter() - start) * 1000
    if status != expected:
        raise RuntimeError(f"{path} returned {status}, expected {expected}")
    return {"executable_wall_ms": elapsed}


def summarize(samples):
    return {
        key: {"median": statistics.median(values), "p95": values[math.ceil(.95 * len(values)) - 1]}
        for key in samples[0]
        if (values := sorted(sample[key] for sample in samples))
    }


def collect(args, repo, label, env):
    for profile in args.profiles:
        for mode in args.modes:
            with tempfile.TemporaryDirectory(prefix="hue-native-comparison-") as path:
                root = Path(path)
                if label == "clamp":
                    lines, lanes, expected, edit = clamp(repo, root)
                elif label == "kernel":
                    lines, lanes, expected, edit = kernel(root)
                elif label == "records":
                    lines, lanes, expected, edit = records(root)
                else:
                    lines, lanes, expected, edit = generate(root, int(label))
                rows = {backend: [] for backend in args.backends}
                commands, outputs = {}, {}
                for backend in args.backends:
                    output = root / backend / "app.exe"
                    output.parent.mkdir()
                    outputs[backend] = output
                    cmd = [args.hue, "build", root / "main.hue", "--out", output,
                           "--backend", backend, "--json", "--timings"]
                    if profile == "release":
                        cmd.append("--release")
                    if mode == "clean":
                        cmd.append("--clean")
                    else:
                        cmd.extend(("--proof-cache", output.parent / "proof.cache"))
                        if args.foreign_cache and label == "clamp":
                            cmd.append("--c-cache")
                    commands[backend] = cmd
                for _ in range(args.warmups):
                    for backend in args.backends:
                        build(commands[backend], root, env, args.rss)
                for trial in range(args.samples):
                    if mode == "edit":
                        expected = edit(trial)
                    # Alternate each pair's launch order to reduce systematic warmup bias.
                    order = args.backends if trial % 2 == 0 else reversed(args.backends)
                    for backend in order:
                        sample = build(commands[backend], root, env, args.rss)
                        if sample["functions"] < lanes:
                            raise RuntimeError("the emitted runtime closure must include every telemetry lane")
                        if backend == "cranelift" and label != "clamp" and sample["c_compile_invocations"]:
                            raise RuntimeError("direct native output of pure Hue must not compile C")
                        rows[backend].append(sample)
                        # Check the output after every edit, including proof-cache rebuilds.
                        if mode == "edit":
                            run_executable(outputs[backend], expected, env)
                for backend in args.backends:
                    samples = rows[backend]
                    runtime = [run_executable(outputs[backend], expected, env)
                               for _ in range(max(args.run_samples, 1))]
                    metrics = summarize(samples)
                    if args.run_samples:
                        metrics.update(summarize(runtime))
                    print(json.dumps({
                        "workload": {
                            "clamp": "mixed-clamp",
                            "kernel": "pure-loop-kernel",
                            "records": "wide-record-projections",
                        }.get(label, "pure-telemetry"),
                        "requested_lines": int(label) if label.isdigit() else None,
                        "source_lines": lines, "lane_functions": lanes,
                        "profile": profile, "mode": mode, "backend": backend,
                        "samples": args.samples, "run_samples": args.run_samples,
                        "foreign_cache": mode == "edit" and args.foreign_cache and label == "clamp",
                        "expected_exit": expected, "metrics": metrics,
                    }), flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hue", required=True, type=Path, help="Hue CLI beside its native tools")
    parser.add_argument("--workloads", default="clamp,kernel,100,10000,100000")
    parser.add_argument("--profiles", default="dev,release")
    parser.add_argument("--backends", default="c,cranelift")
    parser.add_argument("--modes", default="clean,edit", help="clean or single-function edit")
    parser.add_argument("--samples", type=int, default=9)
    parser.add_argument("--warmups", type=int, default=2)
    parser.add_argument("--run-samples", type=int, default=7,
                        help="sample executable wall time, including process startup")
    parser.add_argument("--rss", action="store_true", help="sample approximate process-tree RSS with psutil")
    parser.add_argument("--foreign-cache", action="store_true", help="opt in to the Windows C object cache for mixed edits")
    args = parser.parse_args()
    for name in ("profiles", "backends", "modes"):
        setattr(args, name, getattr(args, name).split(","))
    if args.samples < 1 or args.warmups < 0 or args.run_samples < 0:
        parser.error("sample and warmup counts must be non-negative and --samples positive")
    for name, valid in [("profiles", {"dev", "release"}), ("backends", {"c", "cranelift"}), ("modes", {"clean", "edit"})]:
        if set(getattr(args, name)) - valid:
            parser.error(f"invalid --{name}")
    if args.rss:
        try:
            import psutil  # noqa: F401
        except ImportError:
            parser.error("--rss requires psutil")
    args.hue = args.hue.resolve(strict=True)
    env = os.environ.copy()
    if os.name == "nt":
        windows = Path(os.environ["SystemRoot"])
        env["PATH"] = os.pathsep.join([str(windows / "System32"), str(windows)])
    repo = Path(__file__).resolve().parent.parent
    for workload in args.workloads.split(","):
        if workload not in {"clamp", "kernel", "records"} and (not workload.isdigit() or int(workload) <= 0):
            parser.error("workloads must be clamp, kernel, records or positive line counts")
        collect(args, repo, workload, env)


if __name__ == "__main__":
    main()
