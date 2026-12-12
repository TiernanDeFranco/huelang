"""Compare overlapping array views in Hue, C and Rust on Windows x64."""

import argparse
import json
import math
from pathlib import Path
import platform
import re
import statistics
import subprocess
import tempfile


SOURCE = Path(__file__).resolve().parent
ROOT = SOURCE.parents[1]
TARGET = ROOT / "target"


def run(args, **options):
    result = subprocess.run(args, capture_output=True, text=True, timeout=180, **options)
    if result.returncode:
        raise RuntimeError(f"{args}\n{result.stdout}{result.stderr}\nExit {result.returncode}")
    return result.stdout


def clang_flags(clang):
    bin_dir = clang.parent
    return [clang, "--target=x86_64-w64-windows-gnu", f"--sysroot={bin_dir.parent}",
            f"--config-system-dir={bin_dir}", f"--config-user-dir={bin_dir}",
            "-std=c11", "-O2", "-fno-inline", "-ffunction-sections"]


def hue_object(output, clang, rustc):
    run(["cargo", "build", "--lib", "--release", "--locked", "--offline", "--target-dir", TARGET],
        cwd=ROOT)
    release = TARGET / "release"
    emitter = output / "emit.exe"
    run([rustc, SOURCE / "emit.rs", "--edition=2024", "--extern", f"hue={release / 'libhue.rlib'}",
         "-L", f"dependency={release / 'deps'}", "-C", "opt-level=2", "-o", emitter])
    source = SOURCE / "kernel.hue"
    symbol, count = run([emitter, source, output], cwd=ROOT).split()
    if count != "2":
        raise RuntimeError(f"Expected two proof assertions in the typed IR, found {count}")

    control = output / "no-proofs"
    control.mkdir()
    no_proofs = control / "kernel.hue"
    no_proofs.write_text("".join(line for line in source.read_text(encoding="utf-8").splitlines(keepends=True)
                                if not line.lstrip().startswith("#assert ")), encoding="utf-8")
    if run([emitter, no_proofs, control], cwd=ROOT).split() != [symbol, "0"]:
        raise RuntimeError("Removal of the proof assertions changed the kernel symbol or left a proof")
    for file in ("program.c", "program.h"):
        if (output / file).read_bytes() != (control / file).read_bytes():
            raise RuntimeError(f"Removing the proof assertions changed {file}")

    header = (output / "program.h").read_text(encoding="utf-8")
    signature = re.search(rf"\b{symbol}\((hue_t\d+) \* v0, int32_t v1\);", header)
    if not signature:
        raise RuntimeError(f"Unexpected generated signature for {symbol}")
    if f"typedef struct {{ int32_t items[4]; }} {signature[1]};" not in header:
        raise RuntimeError("Generated Hue array layout does not match the C timing driver")
    obj = output / "hue.obj"
    run([*clang, "-Dmain=hue_benchmark_entry", f"-D{symbol}=alias_kernel", "-c", output / "program.c", "-o", obj])
    return obj


def disassemble(objdump, obj, symbol):
    dump = run([objdump, "-d", f"--disassemble={symbol}", "--no-show-raw-insn", obj])
    if f"<{symbol}>:" not in dump:
        raise RuntimeError(f"Could not disassemble {symbol} from {obj}")
    body = []
    for line in dump.partition(f"<{symbol}>:")[2].splitlines():
        match = re.match(r"^\s*[0-9a-f]+:\s+(\S+)(.*)$", line)
        if match:
            body.append(" ".join(match[0].split()[1:]))
            if match[1] in {"ret", "retq"}:
                return body
    raise RuntimeError(f"No return found in {symbol}\n{dump}")


def benchmark(args, output):
    clang = clang_flags(args.clang)
    c_obj = output / "c.obj"
    rust_obj = output / "rust.obj"
    driver = output / "driver.obj"
    run([*clang, f"-DITERATIONS={args.iterations}", "-c", SOURCE / "driver.c", "-o", driver])
    run([*clang, "-c", SOURCE / "kernel.c", "-o", c_obj])
    run([args.rustc, SOURCE / "kernel.rs", "--edition=2024", "--crate-type=lib",
         "--target=x86_64-pc-windows-msvc", "--emit=obj", "-C", "opt-level=2",
         "-C", "panic=abort", "-o", rust_obj])
    objects = {"c": c_obj, "rust": rust_obj}
    if not args.baseline_only:
        objects["hue"] = hue_object(output, clang, args.rustc)

    executable = {name: output / f"{name}.exe" for name in objects}
    assembly = {}
    for name, obj in objects.items():
        run([*clang, f"--ld-path={args.clang.parent / 'ld.lld.exe'}", "-static", "-Wl,--gc-sections",
             driver, obj, "-o", executable[name]])
        assembly[name] = disassemble(args.objdump, executable[name], "alias_kernel")
        run([executable[name]])  # Discard a warm-up with the same output checks.

    samples = {name: [] for name in objects}
    names = list(objects)
    for index in range(args.samples):
        offset = index % len(names)
        for name in names[offset:] + names[:offset]:
            samples[name].append(float(run([executable[name]])))

    return {
        "machine": platform.platform(),
        "clang": run([args.clang, "--version"]).splitlines()[0],
        "rustc": run([args.rustc, "--version"]).strip(),
        "iterations": args.iterations,
        "sample_count": args.samples,
        "hue_proof_erasure_checked": "hue" in objects,
        "hue_kernel_matches_c_instructions": assembly.get("hue") == assembly["c"],
        "results": {
            name: {
                "median_ms": statistics.median(times),
                "p95_ms": sorted(times)[math.ceil(args.samples * 0.95) - 1],
                "median_ns_per_call": statistics.median(times) * 1_000_000 / args.iterations,
                "instructions_through_return": assembly[name],
            }
            for name, times in samples.items()
        },
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--clang", type=Path, required=True, help="Clang from the Hue Windows bundle")
    parser.add_argument("--objdump", type=Path, required=True, help="GNU objdump with PE/COFF support")
    parser.add_argument("--rustc", default="rustc")
    parser.add_argument("--iterations", type=int, default=50_000_000)
    parser.add_argument("--samples", type=int, default=15)
    parser.add_argument("--baseline-only", action="store_true", help="Measure C and Rust alone")
    args = parser.parse_args()
    if not (2 <= args.iterations < 2**31 and args.samples > 0):
        parser.error("Provide at least two iterations within i32 and at least one sample")
    args.clang = args.clang.resolve(strict=True)
    args.objdump = args.objdump.resolve(strict=True)
    with tempfile.TemporaryDirectory(prefix="Hue view benchmark ") as temporary:
        print(json.dumps(benchmark(args, Path(temporary)), indent=2))


if __name__ == "__main__":
    main()
