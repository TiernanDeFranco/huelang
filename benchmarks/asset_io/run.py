"""Compare complete file load and random-access animation reads."""

import argparse
import random
import shutil
import statistics
import struct
import subprocess
import tempfile
import zlib
from pathlib import Path
from time import perf_counter_ns

DIR = Path(__file__).resolve().parent
ROOT = DIR.parents[1]
LOOKUPS = [q * 3571 % 2040 for q in range(32)]

def sum_expression(names):
    if len(names) == 1:
        return names[0]
    mid = len(names) // 2
    return f"({sum_expression(names[:mid])} + {sum_expression(names[mid:])})"


def animation():
    rng = random.Random(23)
    table = bytearray([255])
    payload = bytearray()
    values = []
    for block in range(255):
        width = block % 13
        lanes = [rng.randrange(1 << width) for _ in range(8)]
        values.extend(lanes)
        width = max(lanes).bit_length()
        table.extend(struct.pack("<HB", 766 + len(payload), width))
        packed = sum(v << (lane * width) for lane, v in enumerate(lanes))
        payload.extend(packed.to_bytes(width, "little"))
    return table + payload, sum(values[i] for i in LOOKUPS)


def hue_source(compressed):
    clock = (DIR / "clock.h").read_text()
    zeros = ", ".join(["0"] * 4096)
    lookups = "\n".join(
        f"let v{i} = u64(track::sample(data, {index}) ?? 0);"
        for i, index in enumerate(LOOKUPS)
    )
    total = sum_expression([f"v{i}" for i in range(len(LOOKUPS))])
    codec = "use std::compress::deflate;" if compressed else ""
    output = f"let mut output: [u8; 4096] = [{zeros}];" if compressed else ""
    path = "track.deflate" if compressed else "track.bin"
    prepare = """
    let packed = storage[0..result.bytes];
    let report = deflate::decode_into@(packed, &mut output, 4096);
    if report.status != 0 || report.written > output.len() { return 1; }
    let data = output[0..report.written];
    let decoded = time_now();
    """ if compressed else "let data = storage[0..result.bytes]; let decoded = mid;"
    return f"""
use std::fs::File;
use std::ffi::CStr;
{codec}
trusted C {{
{clock}
#include <stdio.h>
}}
fn time_now() -> u64 {{
    trusted C() -> u64 effects: [] {{ return ticks(); }}
}}
@fn main() -> i32 {{
    let mut storage: [u8; 4096] = [{zeros}];
    {output}
    let begin = time_now();
    let result = File::read_all@(CStr::literal("{path}"), &mut storage);
    let mid = time_now();
    if result.status != 0 || result.bytes > storage.len() {{ return 1; }}
    {prepare}
    {lookups}
    let checksum = {total};
    let end = time_now();
    trusted C(begin, mid, decoded, end, checksum) -> i32 effects: [Alloc] {{
        if (end < decoded || decoded < mid || mid < begin) return 1;
        printf("%llu %llu %llu %llu %llu -1\\n", (unsigned long long)(mid-begin),
            (unsigned long long)(decoded-mid), (unsigned long long)(end-decoded),
            (unsigned long long)checksum, (unsigned long long)peak_kib());
        return 0;
    }}
}}
"""


def run(args, cwd):
    return subprocess.run(args, cwd=cwd, check=True, capture_output=True, text=True)


def measure(work, builds, expected, runs, decoded_bytes):
    for name, build in builds.items():
        exe = work / (name.replace(" ", "_") + ".exe")
        try:
            run([*build, "--out" if name.startswith("Hue") else "-o", exe], work)
        except subprocess.CalledProcessError as error:
            raise RuntimeError(f"{name} build failed\n{error.stdout}\n{error.stderr}") from error
        samples = []
        for _ in range(runs + 1):
            start = perf_counter_ns()
            loaded, decoded, looked_up, checksum, peak, allocations = map(int, run([exe], work).stdout.split())
            elapsed = perf_counter_ns() - start
            if checksum != expected:
                raise RuntimeError(f"{name} gave {checksum}, expected {expected}")
            samples.append((loaded / 1000, decoded / 1000, looked_up / 32, elapsed / 1e6, peak, allocations))
        load, decode, lookup, wall, peak, allocations = (statistics.median(x) for x in zip(*samples[1:]))
        decoding = f" | decode {decode:.2f} us ({decoded_bytes/decode:.1f} MB/s)" if decode else ""
        counted = f" | codec allocations {allocations:g}" if allocations >= 0 else ""
        print(f"{name:14} load {load:8.2f} us{decoding} | lookup {lookup:8.2f} ns/sample | process {wall:8.2f} ms | peak {peak:.0f} KiB{counted}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hue", required=True, type=Path)
    parser.add_argument("--cc", default="clang")
    parser.add_argument("--rustc", default="rustc")
    parser.add_argument("--runs", type=int, default=21)
    parser.add_argument("--deflate", action="store_true", help="also time direct-to-buffer raw DEFLATE")
    opts = parser.parse_args()
    hue = opts.hue.resolve(strict=True)
    cc = shutil.which(opts.cc) or str(Path(opts.cc).resolve(strict=True))
    rustc = shutil.which(opts.rustc) or str(Path(opts.rustc).resolve(strict=True))
    cc, rustc = str(Path(cc).resolve()), str(Path(rustc).resolve())
    if opts.runs < 1:
        parser.error("--runs must be at least 1")
    data, expected = animation()
    encoder = zlib.compressobj(wbits=-15)
    deflated = encoder.compress(data) + encoder.flush()
    print(f"Track {len(data)} bytes for 2,040 samples. Raw DEFLATE {len(deflated)} bytes ({len(deflated)/len(data):.1%}).")
    with tempfile.TemporaryDirectory(prefix="Hue asset io bench ") as tmp:
        work = Path(tmp)
        (work / "track.bin").write_bytes(data)
        (work / "main.hue").write_text(hue_source(False))
        shutil.copyfile(ROOT / "examples" / "packed_animation" / "track.hue", work / "track.hue")
        builds = {
            "Hue C": [hue, "build", "main.hue", "--release", "--backend", "c"],
            "Hue Cranelift": [hue, "build", "main.hue", "--release", "--backend", "cranelift"],
            "C": [cc, "-O3", DIR / "read.c"],
            "Rust": [rustc, "-C", "opt-level=3", DIR / "read.rs"],
        }
        print("Uncompressed file")
        measure(work, builds, expected, opts.runs, 0)
        if opts.deflate:
            print("Raw DEFLATE file")
            (work / "track.deflate").write_bytes(deflated)
            (work / "main.hue").write_text(hue_source(True))
            codec = work / "codec.o"
            run([cc, "-O2", "-c", DIR / "counted_deflate.c", "-o", codec], work)
            builds["C"] += ["-DBENCH_DEFLATE", codec]
            builds["Rust"] += ["--cfg", "bench_deflate", "-C", f"link-arg={codec}"]
            measure(work, builds, expected, opts.runs, len(data))


if __name__ == "__main__":
    main()
