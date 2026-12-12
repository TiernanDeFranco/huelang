"""Compare trait-value representations with matching values and calls."""

import argparse
import json
import math
from pathlib import Path
import statistics
import subprocess
import tempfile
import threading
import time

from native_matrix import compiler


MASK64 = (1 << 64) - 1
WORKLOADS = ("homogeneous", "predictable", "randomized")
DESIGNS = (("boxed", "boxed"), ("grouped", "grouped"), ("borrowed", "borrowed"),
           ("enum", "enum_storage"), ("generic", "generic"))


def reference(items, rounds, workload):
    circles = [workload == "homogeneous" or i % 7 < 5 for i in range(items)]
    if workload == "randomized":
        state = 0x4D595DF4D0F33173
        for tail in range(items - 1, 0, -1):
            state ^= (state << 13) & MASK64
            state ^= state >> 7
            state ^= (state << 17) & MASK64
            other = state % (tail + 1)
            circles[tail], circles[other] = circles[other], circles[tail]
    scores = [3 * (i % 251) + 1 if circle else i % 251 + 15 for i, circle in enumerate(circles)]
    checksum = 0
    for _ in range(rounds):
        for score in scores:
            checksum = ((((checksum << 7) & MASK64) | (checksum >> 57)) + score) & MASK64
    return checksum, sum(scores) * rounds, sum(circles)


def run(program, items, rounds, workload):
    try:
        import psutil
    except ImportError:
        psutil = None
    finished = threading.Event()
    peak_rss = None
    start = time.perf_counter()
    command = [program, str(items), str(rounds), workload]
    with subprocess.Popen(command, stdout=subprocess.PIPE) as process:
        def sample():
            nonlocal peak_rss
            if psutil is None:
                return
            try:
                child = psutil.Process(process.pid)
                while not finished.is_set():
                    memory = child.memory_info()
                    peak_rss = max(peak_rss or 0, getattr(memory, "peak_wset", memory.rss))
                    finished.wait(0.001)
            except (psutil.NoSuchProcess, psutil.AccessDenied):
                pass

        monitor = threading.Thread(target=sample)
        monitor.start()
        try:
            output, _ = process.communicate(timeout=60)
        except subprocess.TimeoutExpired:
            process.kill()
            process.communicate()
            raise
        finally:
            finished.set()
            monitor.join()
        if process.returncode:
            raise RuntimeError(f"{program} exited {process.returncode}")
    return dict(json.loads(output), process_ms=(time.perf_counter() - start) * 1000, rss=peak_rss)


def stats(values):
    values = sorted(value for value in values if value is not None)
    if not values:
        return None
    return {"median": statistics.median(values), "p95": values[math.ceil(.95 * len(values)) - 1]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--rustc", default="rustc")
    parser.add_argument("--items", type=int, default=100_000)
    parser.add_argument("--rounds", type=int, default=24)
    parser.add_argument("--samples", type=int, default=9)
    parser.add_argument("--workload", choices=(*WORKLOADS, "all"), default="predictable")
    opts = parser.parse_args()
    if not (1 <= opts.items <= 1_000_000 and 1 <= opts.rounds <= 100 and opts.samples >= 1):
        parser.error("use 1..1000000 items, 1..100 rounds and a positive sample count")
    workloads = WORKLOADS if opts.workload == "all" else (opts.workload,)
    expected = {workload: reference(opts.items, opts.rounds, workload) for workload in workloads}
    source = Path(__file__).resolve().with_suffix(".rs")
    with tempfile.TemporaryDirectory(prefix="hue-trait-layout-") as temporary:
        root = Path(temporary)
        for design, config in DESIGNS:
            selected = [
                workload for workload in workloads
                if design != "generic" or workload == "homogeneous"
            ]
            if not selected:
                continue
            program = root / f"{design}.exe"
            command = [
                opts.rustc, "--edition=2024", "--cfg", config, "-C", "opt-level=2",
                source, "-o", program,
            ]
            rows = {workload: [] for workload in selected}
            for index in range(opts.samples + 1):
                build_ms, compiler_rss = compiler(command, root)
                for workload in selected:
                    checksum, batch, _ = expected[workload]
                    row = run(program, opts.items, opts.rounds, workload)
                    observed = row.pop("checksum")
                    batch_sum = row.pop("batch_sum")
                    ordered_sum = row.pop("ordered_sum")
                    if observed != checksum or batch_sum not in (None, batch) or ordered_sum not in (None, batch):
                        raise RuntimeError(f"{design}/{workload} differs from the reference")
                    if index:
                        rows[workload].append(dict(row, build_ms=build_ms, compiler_rss=compiler_rss))
            for workload, samples in rows.items():
                checksum, _, circles = expected[workload]
                print(json.dumps({
                    "design": design, "workload": workload, "items": opts.items, "circles": circles,
                    "rectangles": opts.items - circles, "rounds": opts.rounds, "samples": opts.samples,
                    "checksum": checksum, "exe_bytes": program.stat().st_size,
                    "metrics": {key: stats(row[key] for row in samples) for key in samples[0]},
                }), flush=True)


if __name__ == "__main__":
    main()
