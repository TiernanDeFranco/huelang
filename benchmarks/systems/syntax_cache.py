"""Compare warm frontend reuse against a prior compiler or local proofs."""
import argparse
import json
from pathlib import Path
import statistics
import subprocess
import tempfile
import time


def measure(cli, project, options):
    start = time.perf_counter()
    result = subprocess.run(
        [cli, "verify", project, "--json", "--timings", "--audit",
         "--deny-trust", "--deny-unchecked", *options],
        check=True, capture_output=True,
    )
    wall = (time.perf_counter() - start) * 1000
    report = json.loads(result.stdout)
    assert report["status"] == "VERIFIED"
    timings = report["timings"][0]
    return {
        "wall_ms": wall,
        "syntax_ms": timings["lex_ms"] + timings["parse_ms"] + timings.get("syntax_cache_ms", 0),
        "verify_ms": timings["verify_ms"],
        "resolve_ms": timings["resolve_ms"],
        "pattern_hits": timings.get("persistent_expansion_hits", 0),
        "type_ms": timings["type_ms"],
        "type_hits": timings.get("persistent_type_hits", 0),
        "syntax_hits": timings.get("persistent_parse_hits", 0),
        "proof_hits": timings["persistent_cache"]["hits"],
        "proof_misses": timings["persistent_cache"]["misses"],
        "obligations": report["audit"]["summary"]["proven_obligations"],
    }


def call_module(count):
    # Isolate repeated generic resolution from proof search and native codegen.
    calls = "".join(f"let v{i} = keep(n); " for i in range(16))
    return ("fn keep<T: Copy>(x: T) -> T { x }\n" +
            "".join(f"fn row_{i}(n: i32) -> i32 {{ {calls}v15 }}\n" for i in range(count)) +
            "fn main() -> i32 { row_0(0) }")


def pattern_module(count):
    return ("macro score { ($a:expr, $b:expr) => { $a + $b } }\n" +
            "".join(f"fn f_{i}() -> i32 ens: [result == 10] {{ #score(1+2,3+4) }}\n"
                    for i in range(count)) + "fn main() -> i32 { f_0() }")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("hue", type=Path)
    parser.add_argument("--baseline", type=Path, help="prior shared-cache compiler")
    parser.add_argument("--baseline-syntax", action="store_true",
                        help="baseline already caches syntax for large inputs")
    parser.add_argument("--baseline-typed", action="store_true",
                        help="baseline already caches typed bodies and syntax")
    workload = parser.add_mutually_exclusive_group()
    workload.add_argument("--calls", action="store_true",
                          help="measure modules dominated by generic calls")
    workload.add_argument("--patterns", action="store_true",
                          help="measure repeated pattern macro invocations")
    parser.add_argument("--pairs", type=int, default=7)
    args = parser.parse_args()
    if args.pairs < 1:
        parser.error("--pairs must be positive")
    repo = Path(__file__).resolve().parents[2]
    model = (repo / "tests/fixtures/std_stress_sparse_keyed.hue").read_text()
    function = model[model.index("fn row_after_remove"):model.index("fn check_survivors")]
    results = []
    with tempfile.TemporaryDirectory(prefix="hue-syntax-") as temp:
        counts = [32, 128, 256, 512] if args.calls else [32, 256, 640, 1024]
        for count in ([32, 128, 512, 1024] if args.patterns else counts):
            root = Path(temp) / str(count)
            root.mkdir()
            source = "".join(function.replace("row_after_remove", f"row_{i}")
                             for i in range(count)) + "fn main() -> i32 { 0 }"
            if args.calls:
                source = call_module(count)
            elif args.patterns:
                source = pattern_module(count)
            for name in ["a", "b"]:
                (root / name).mkdir()
                (root / name / "main.hue").write_text(source, encoding="utf-8", newline="\n")
            modes = {"proof": (args.hue, ["--proof-cache", root / "proof.json"]),
                     "shared": (args.hue, ["--shared-cache", root / "shared"])}
            if args.baseline:
                modes = {"baseline": (args.baseline, ["--shared-cache", root / "baseline"]),
                         "shared": modes["shared"]}
            # Explicit local proofs are path-bound. Seed that control at
            # the measured path and relocate only the shared-cache input.
            cold = {k: measure(cli, root / ("b" if k == "proof" else "a") / "main.hue", options)
                    for k, (cli, options) in modes.items()}
            assert all(row["syntax_hits"] == row["proof_hits"] == row["type_hits"] == row["pattern_hits"] == 0
                       for row in cold.values())
            samples = {k: [] for k in modes}
            for pair in range(args.pairs):
                for name in list(modes)[::1 if pair % 2 == 0 else -1]:
                    cli, options = modes[name]
                    sample = measure(cli, root / "b/main.hue", options)
                    syntax = name == "shared" or (name == "baseline" and
                                                  (args.baseline_syntax or args.baseline_typed))
                    assert sample["syntax_hits"] == int(syntax and len(source) >= 131072)
                    typed = args.calls and count >= 128 and (name == "shared" or
                                                             (name == "baseline" and args.baseline_typed))
                    assert sample["type_hits"] == (count + 2 if typed else 0)
                    patterns = args.patterns and name == "shared" and count >= 128
                    assert sample["pattern_hits"] == (count if patterns else 0)
                    assert sample["proof_hits"] == cold["shared"]["proof_misses"] > 0
                    assert sample["proof_misses"] == 0
                    assert sample["obligations"] == cold["shared"]["obligations"]
                    samples[name].append(sample)
            medians = {mode: {key: statistics.median(row[key] for row in rows)
                              for key in rows[0]} for mode, rows in samples.items()}
            results.append(dict(bytes=len(source), calls=args.calls, patterns=args.patterns, cold=cold,
                                medians=medians, samples=samples))
    print(json.dumps(results, indent=2))


if __name__ == "__main__":
    main()
