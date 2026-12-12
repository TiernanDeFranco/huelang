"""Measure matched fixed, data-stack and heap array workloads on Hue's native backends."""

import argparse
import itertools
import json
import os
from pathlib import Path
import tempfile

from cranelift_build import build, summarize
from trait_dispatch import run_executable


WIDTH = 16
SEED = 123456789
MASK = (1 << 32) - 1
SALT = 2654435769
ARRAY_ITEMS = {
    "positions": (
        "seed",
        f"seed.shr(3).bit_xor({SALT})",
        "seed.bit_and(134217727).shl(5).bit_xor(seed.shr(7))",
        "seed.bit_xor(2779096485)",
    ),
    "indices": (
        "seed.bit_xor(1664525)",
        "seed.shr(2)",
        "seed.bit_and(536870911).shl(3).bit_xor(1013904223)",
        "seed.shr(4).bit_xor(65599)",
    ),
}


def workload_source(storage, depth):
    source = """fn checksum(positions: &[u32], indices: &[u32]) -> u32
    req: [positions.len() == 4, indices.len() == 4]
{
    positions[0].shr(1).bit_xor(positions[1].bit_and(536870911).shl(3))
        .bit_xor(positions[2].shr(5)).bit_xor(positions[3].bit_and(33554431).shl(7))
        .bit_xor(indices[0].bit_and(1073741823).shl(2)).bit_xor(indices[1].shr(3))
        .bit_xor(indices[2].shr(11)).bit_xor(indices[3].bit_and(268435455).shl(4))
}

"""
    allocating = storage == "heap"
    declaration = "@fn" if allocating else "fn"
    call = "@" if allocating else ""
    source += f"{declaration} step(seed: u32) -> Option<u32> {{\n"
    for name, items in ARRAY_ITEMS.items():
        if storage == "fixed":
            source += f"    let {name}: [u32; 4] = [{', '.join(items)}];\n"
        elif storage == "data":
            source += f"    let mut {name}: [u32] = data_stack(4);\n"
        else:
            source += f"    let mut {name}: @[u32] = @[];\n"
    if storage != "fixed":
        for items in zip(*ARRAY_ITEMS.values()):
            for name, item in zip(ARRAY_ITEMS, items):
                if allocating:
                    source += f"    if !{name}.try_push@({item}) {{ return None; }}\n"
                else:
                    source += f"    {name}.push({item});\n"
    if storage == "data":
        source += "    checksum(positions[0..positions.len()], indices[0..indices.len()])\n}\n\n"
    else:
        source += "    checksum(&positions, &indices)\n}\n\n"

    previous = "step"
    for group in range(depth):
        name = f"batch_{group}"
        source += f"""{declaration} {name}(seed: u32) -> Option<u32> {{
    let mut value = seed;
    let mut i: usize = 0;
    while i < {WIDTH} {{
        let next = {previous}{call}(value);
        if next == None {{ return None; }}
        value = next.inner();
        i += 1;
    }}
    value
}}

"""
        previous = name
    return source + f"""{declaration} main() -> i32 {{
    let checked = {previous}{call}({SEED});
    if checked == None {{ return 251; }}
    i32(checked.inner() % 251)
}}
"""


def reference_checksum(rounds, salt=SALT):
    value = SEED
    for _ in range(rounds):
        positions = (value, (value >> 3) ^ salt,
                     ((value << 5) & MASK) ^ (value >> 7), value ^ 2779096485)
        indices = (value ^ 1664525, value >> 2,
                   ((value << 3) & MASK) ^ 1013904223, (value >> 4) ^ 65599)
        value = ((positions[0] >> 1) ^ (positions[1] << 3)
                 ^ (positions[2] >> 5) ^ (positions[3] << 7)
                 ^ (indices[0] << 2) ^ (indices[1] >> 3)
                 ^ (indices[2] >> 11) ^ (indices[3] << 4)) & MASK
    return value % 251


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--hue", type=Path, required=True)
    parser.add_argument("--depth", type=int, default=5)
    parser.add_argument("--samples", type=int, default=11)
    parser.add_argument("--storage", choices=("fixed", "data", "heap"), nargs="+", default=["fixed", "data", "heap"])
    parser.add_argument("--profiles", choices=("dev", "release"), nargs="+", default=["dev", "release"])
    parser.add_argument("--backends", choices=("c", "cranelift"), nargs="+", default=["c", "cranelift"])
    parser.add_argument("--rss", action="store_true", help="sample the compiler process tree")
    parser.add_argument("--proof-cache", action="store_true", help="measure with a primed proof snapshot")
    parser.add_argument("--edit", action="store_true", help="change one constant in step after each build")
    args = parser.parse_args()
    if not 0 <= args.depth <= 5 or args.samples < 3:
        parser.error("--depth must be 0..5 and --samples must be at least 3")
    if args.edit and not args.proof_cache:
        parser.error("--edit requires --proof-cache")
    if args.rss:
        try:
            import psutil  # noqa: F401
        except ImportError:
            parser.error("--rss requires psutil")

    hue = args.hue.resolve(strict=True)
    rounds = WIDTH ** args.depth
    expected = reference_checksum(rounds)
    env = os.environ.copy()
    cases = list(itertools.product(args.storage, args.profiles, args.backends))
    with tempfile.TemporaryDirectory(prefix="hue-data-stacks-") as directory:
        runs = {}
        for storage, profile, backend in cases:
            root = Path(directory) / f"{storage}-{profile}-{backend}"
            root.mkdir()
            path = root / "main.hue"
            source = workload_source(storage, args.depth)
            path.write_text(source, encoding="utf-8")
            executable = root / ("app.exe" if os.name == "nt" else "app")
            command = [hue, "build", path, "--backend", backend, "--timings", "--json", "--out", executable]
            command += ["--proof-cache", root / "proof.cache"] if args.proof_cache else ["--clean"]
            if profile == "release":
                command.append("--release")
            runs[(storage, profile, backend)] = (command, executable, path, source, [], [])

        for index in range(args.samples + 1):
            offset = index % len(cases)
            if args.edit and index:
                expected = reference_checksum(rounds, SALT + index)
            for case in cases[offset:] + cases[:offset]:
                command, executable, path, source, builds, _ = runs[case]
                if args.edit and index:
                    path.write_text(source.replace(str(SALT), str(SALT + index)), encoding="utf-8")
                sample = build(command, executable.parent, env, args.rss)
                run_executable(executable, expected, env)
                if index:
                    builds.append(sample)

        for index in range(args.samples + 1):
            offset = index % len(cases)
            for case in cases[offset:] + cases[:offset]:
                _, executable, _, _, _, launches = runs[case]
                sample = run_executable(executable, expected, env)
                if index:
                    launches.append(sample)

        for (storage, profile, backend), (_, executable, _, _, builds, launches) in runs.items():
            print(json.dumps({
                "storage": storage, "profile": profile, "backend": backend,
                "proof_cache": args.proof_cache, "edited": args.edit, "samples": args.samples,
                "rounds": rounds, "exe_bytes": executable.stat().st_size,
                "metrics": {**summarize(builds), **summarize(launches)},
            }))


if __name__ == "__main__":
    main()
