"""Differential JSON escape tests. Run with a native Hue CLI and matching std."""
import argparse
import json
from pathlib import Path
import random
import statistics
import subprocess
import tempfile
import time


def vectors(seed, count):
    rng = random.Random(seed)
    for code in (0, 31, 34, 92, 127, 128, 2047, 2048, 0xD7FF, 0xE000,
                 0xFFFF, 0x10000, 0x10FFFF):
        yield json.dumps(chr(code), ensure_ascii=True).encode()
    for token in (b'""', br'"\ud800"', br'"\uDC00"', br'"\ud800\u0041"',
                  br'"\u12xz"', br'"\x00"', b'"\xc0\x80"', b'"\xed\xa0\x80"',
                  b'"\xf4\x90\x80\x80"', b'"\x00"', b'"\xf0\x9f"'):
        yield token
    for i in range(count):
        code = rng.randrange(0x110000)
        token = bytearray(json.dumps(chr(code), ensure_ascii=True).encode())
        if i % 3 == 1:
            token[rng.randrange(1, len(token)-1)] = rng.randrange(256)
        elif i % 3 == 2:
            del token[rng.randrange(1, len(token)-1)]
        yield bytes(token)


def cases(seed, count):
    for raw in vectors(seed, count):
        try:
            expected = json.loads(raw.decode("utf-8")).encode("utf-8")
        except ValueError:
            yield raw, b"", 16, 1, 0
            continue
        yield raw, expected, len(expected), 0, len(expected)
        if expected:
            yield raw, b"", len(expected)-1, 2, len(expected)


def array(data):
    return "[" + ",".join(map(str, data)) + "]"


def program(rows):
    # Reuse the example's whole-buffer sentinel checks, not its answers.
    example = Path(__file__).resolve().parents[1] / "examples/json_strings/main.hue"
    prefix, marker, _ = example.read_text(encoding="utf-8").partition("fn case_0()")
    if not marker:
        raise ValueError("Review the JSON example's test helpers")
    parts = [prefix]
    for i, (raw, expected, capacity, kind, needed) in enumerate(rows):
        data = expected or b"\0"
        view = "&e" if expected else "e[0..0]"
        parts.append(f"fn check_{i}()->bool{{let p:[u8;{len(raw)}]={array(raw)};"
                     f"let e:[u8;{len(data)}]={array(data)};"
                     f"expect(&p,{view},{capacity},{kind},{needed})}}\n")
    parts.append("fn main()->i32{\n")
    for i in range(len(rows)):
        parts.append(f"if !check_{i}(){{return {i+1};}}\n")
    return "".join(parts) + "0\n}\n"


def run(cli, rows, repeats):
    with tempfile.TemporaryDirectory(prefix="hue-json-oracle-") as temp:
        work = Path(temp)
        entry = work / "main.hue"
        entry.write_text(program(rows), encoding="utf-8")
        start = time.perf_counter()
        audit = subprocess.run([cli, "verify", entry, "--clean", "--json", "--audit",
                                "--deny-trust", "--deny-unchecked"], cwd=work,
                               capture_output=True)
        verify_ms = (time.perf_counter()-start)*1000
        try:
            report = json.loads(audit.stdout)
        except ValueError as exc:
            raise RuntimeError((audit.returncode, audit.stderr[:1024], audit.stdout[:512])) from exc
        if audit.returncode or report["status"] != "VERIFIED":
            raise RuntimeError(report["diagnostics"][:3])
        decoder = next(f for f in report["verification"]
                       if f["function"] == "std::json::strings::decode")
        summary = decoder["summary"]
        if summary["allocation"] != "free" or summary["effects"]["may_allocate"]:
            raise RuntimeError(summary)
        print(json.dumps(dict(cases=len(rows), invalid=sum(r[3] == 1 for r in rows),
                              verify_wall_ms=verify_ms, decoder_allocation=summary["allocation"])))
        if not repeats:
            return
        for backend in ("c", "cranelift"):
            exe = work / (backend + ".exe")
            start = time.perf_counter()
            subprocess.run([cli, "build", entry, "--release", "--clean", "--backend",
                            backend, "--out", exe], cwd=work, check=True, stdout=subprocess.DEVNULL)
            build_ms = (time.perf_counter()-start)*1000
            samples = []
            for _ in range(repeats):
                start = time.perf_counter()
                status = subprocess.run([exe], cwd=work).returncode
                samples.append((time.perf_counter()-start)*1000)
                if status:
                    case = rows[status-1] if 0 < status <= len(rows) else None
                    raise RuntimeError((backend, status, case))
            print(json.dumps(dict(backend=backend, build_wall_ms=build_ms,
                                  image_bytes=exe.stat().st_size,
                                  median_process_ms=statistics.median(samples))))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("cli", type=Path)
    parser.add_argument("--seed", type=int, default=719)
    parser.add_argument("--count", type=int, default=64)
    parser.add_argument("--repeats", type=int, default=5, help="0 for verification only")
    args = parser.parse_args()
    if args.repeats < 0 or not 0 <= args.count <= 100:
        parser.error("repeats must be nonnegative and count must be 0..100 for portable exit codes")
    run(args.cli.resolve(strict=True), list(cases(args.seed, args.count)), args.repeats)
