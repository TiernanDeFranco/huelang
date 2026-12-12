"""Compare two packaged Hue compilers with matched native workloads."""

import argparse
import json
import os
from pathlib import Path
import statistics
import struct
import subprocess
import time


ROOT = Path(__file__).resolve().parents[1]


def write(directory, name, source):
    path = directory / name
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(source, encoding="utf-8")


def fixtures(directory):
    tiny = directory / "tiny.hue"
    write(directory, tiny.name, "fn main() -> i32 { 0 }\n")

    dependency = directory / "unused_dependency"
    write(dependency, "hue.toml", """format = 1
name = "client"

[dependencies]
library = "deps/library"
""")
    write(dependency, "deps/library/hue.toml", 'format = 1\nname = "library"\n')
    write(dependency, "deps/library/src/lib.hue", "export fn used() -> i32 { 7 }\n" + "\n".join(
        f"export fn unused_{i}() -> i32 {{ {i} }}" for i in range(180)
    ))
    write(dependency, "src/main.hue", "use library::lib::used;\nfn main() -> i32 { if used() == 7 { 0 } else { 1 } }\n")

    generics = directory / "specializations.hue"
    tags = "\n".join(f"struct Tag{i} {{ id: i32 }}" for i in range(160))
    calls = "\n".join(
        f"    let quit{i}: Event<Tag{i}>::Quit = Event::Quit;\n"
        f"    let point{i}: Event<Tag{i}>::Move = Event::Move {{ x: 7 }};\n"
        f"    terminal = quit{i}.is_terminal() && terminal;\n"
        f"    terminal = point{i}.get() == 7 && terminal;"
        for i in range(160)
    )
    write(directory, generics.name, f"""
enum Event<T> {{ Quit, Data(T), Move {{ x: i32 }} }}
impl<T> Event<T>::Quit {{ fn is_terminal(&self) -> bool {{ true }} }}
impl<T> Event<T>::Move {{ fn get(&self) -> i32 {{ self.x }} }}
{tags}
fn main() -> i32 {{
    let mut terminal = true;
{calls}
    if terminal {{ 0 }} else {{ 1 }}
}}
""")

    repeated = directory / "repeated.hue"
    literal = "asset://textures/ui/shared/hud/" + "sprite-atlas-" * 8 + "diffuse.png"
    print_calls = "\n".join(
        f'    good = strlen(CStr::literal("{literal}")) == {len(literal)} && good;'
        for _ in range(128)
    )
    write(directory, repeated.name, f"""
use std::ffi::{{CSize, CStr}};
trusted ffi fn strlen(text: &CStr) -> CSize effects: [Read(text)];
fn main() -> i32 {{
    let mut good = true;
{print_calls}
    if good {{ 0 }} else {{ 1 }}
}}
""")

    immutable = directory / "immutable.hue"
    keys = [(i * 2654435761) % (1 << 31) for i in range(256)]
    declarations = "\n".join(f"static KEY_{i}: u32 = {key};" for i, key in enumerate(keys))
    updates = "\n".join(f"    state = state.bit_xor(KEY_{i});" for i in range(len(keys)))
    checksum = 0
    for key in keys:
        checksum ^= key
    write(directory, immutable.name, f"""
{declarations}
fn main() -> i32 {{
    let mut state: u32 = 0;
{updates}
    if state == {checksum} {{ 0 }} else {{ 1 }}
}}
""")

    scene = directory / "scene"
    scene_calls = "\n".join(
        f"    score = layer{i}::step(score, frame);" for i in range(16)
    )
    for i in range(16):
        write(scene, f"layer{i}.hue", f"""
enum Command {{ Draw {{ layer: u32 }}, Clear, Offset(u32) }}
static DRAW_LAYER: u32 = {i + 1};
fn encode(command: Command) -> u32 {{
    match command {{
        Command::Draw {{ layer }} => layer,
        Command::Clear => 0,
        Command::Offset(amount) => amount,
    }}
}}
pkg fn step(score: u32, frame: u32) -> u32 {{
    let command: Command = if frame % {i + 3} == 0 {{ Command::Draw {{ layer: DRAW_LAYER }} }}
        else if frame % 2 == 0 {{ Command::Offset(frame) }} else {{ Command::Clear }};
    score.bit_xor(encode(command))
}}
""")
    expected = 0
    for frame in range(2_000_000):
        for i in range(16):
            expected ^= i + 1 if frame % (i + 3) == 0 else frame if frame % 2 == 0 else 0
    write(scene, "main.hue", f"""
use C "replay.c";
trusted ffi fn replay_run() -> i32 effects: [];

ffi export fn replay_frame(frame: u32) -> u32 abi: C {{
    let mut score: u32 = 0;
{scene_calls}
    score
}}

fn main() -> i32 {{ replay_run() }}
""")
    write(scene, "replay.c", f"""
#include <stdint.h>
extern uint32_t replay_frame(uint32_t frame);
int32_t replay_run(void) {{
    uint32_t checksum = 0;
    for (uint32_t frame = 0; frame < 2000000; ++frame)
        checksum ^= replay_frame(frame);
    return checksum == {expected} ? 0 : 1;
}}
""")
    return {
        "tiny": (tiny, []), "dependency": (dependency, []), "generic": (generics, []),
        "repeated": (repeated, []), "immutable": (immutable, []), "scene": (scene, []),
        "variants": (ROOT / "examples/variant_methods", []),
        "data_stacks": (ROOT / "examples/data_stacks", []),
        "modules": (ROOT / "examples/modules_and_packages", []),
    }


def timed(args, cwd, *, capture):
    start = time.perf_counter_ns()
    child = subprocess.run(args, cwd=cwd, stdout=subprocess.PIPE if capture else subprocess.DEVNULL,
                           stderr=subprocess.PIPE)
    return child, (time.perf_counter_ns() - start) / 1_000_000


def pe_sections(path):
    data = path.read_bytes()
    if data[:2] != b"MZ":
        return {}
    pe, = struct.unpack_from("<I", data, 60)
    _, count, _, symbol_offset, symbols, options, _ = struct.unpack_from("<HHIIIHH", data, pe + 4)
    strings = symbol_offset + 18 * symbols
    sections = []
    for index in range(count):
        offset = pe + 24 + options + 40 * index
        name, span, _, raw = struct.unpack_from("<8sIII", data, offset)
        name = name.rstrip(b"\0")
        if symbol_offset and name.startswith(b"/") and name[1:].isdigit():
            start = strings + int(name[1:])
            name = data[start:data.index(b"\0", start)]
        sections.append([name.decode("ascii"), raw, span])
    return sections


def run(hue, cases, output, samples, runtime_samples, backend, c_cache):
    output.mkdir(parents=True, exist_ok=True)
    result = {}
    for name, (source, flags) in cases.items():
        exe = output / (name + (".exe" if os.name == "nt" else ""))
        proof = output / (name + ".proof")
        args = [hue, "build", source, "--backend", backend, "--release", "--out", exe,
                "--timings", "--json", *flags]
        modes = {"clean": ["--clean"], "incremental": ["--proof-cache", proof]}
        modes["incremental"] += ["--c-cache"] if c_cache else []
        medians = {}
        for mode, options in modes.items():
            durations = []
            for index in range(samples + 1):
                child, ms = timed(args + options, output, capture=True)
                report = json.loads(child.stdout) if child.stdout else {}
                if child.returncode or not report.get("native"):
                    raise RuntimeError(f"{name} {backend}: {report.get('diagnostics', child.stderr)!r}")
                if index:
                    durations.append(ms)
            medians[mode] = round(statistics.median(durations), 2)
            if mode == "incremental":
                medians["proof_hits"] = report["verification_cache"]["hits"]

        durations = []
        exit_codes = set()
        for index in range(runtime_samples + 1):
            child, ms = timed([exe], output, capture=False)
            exit_codes.add(child.returncode)
            if index:
                durations.append(ms)
        if exit_codes != {0}:
            raise RuntimeError(f"{name} {backend}: unexpected exits {exit_codes}")
        native = report["native"]
        result[name] = {
            **medians, "run_ms": round(statistics.median(durations), 2),
            "exit": exit_codes.pop(), "bytes": exe.stat().st_size,
            "sections": pe_sections(exe), "functions": native["functions"],
            "object_bytes": native.get("object_bytes"), "codegen_ms": native.get("codegen_ms"),
            "c_cache_hits": native["c_cache_hits"],
        }
        print(f"{backend:9} {name:12} {result[name]['bytes']:>7} B  {native['functions']:>3} IR entries"
              f"  {medians['clean']:>7.2f} ms clean  {medians['incremental']:>7.2f} ms warm"
              f"  {result[name]['run_ms']:>7.2f} ms run", flush=True)
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("hue", type=lambda path: Path(path).resolve())
    parser.add_argument("output", type=lambda path: Path(path).resolve())
    parser.add_argument("--samples", type=int, default=5)
    parser.add_argument("--runtime-samples", type=int, default=15)
    parser.add_argument("--backend", action="append", choices=["c", "cranelift"])
    parser.add_argument("--case", action="append")
    parser.add_argument("--c-cache", action="store_true", help="also time Windows foreign object reuse")
    args = parser.parse_args()
    if min(args.samples, args.runtime_samples) < 1:
        parser.error("sample counts must be positive")
    if args.c_cache and os.name != "nt":
        parser.error("--c-cache is supported on Windows")
    cases = fixtures(args.output / "input")
    if args.case:
        cases = {name: cases[name] for name in args.case}
    for backend in args.backend or ["c", "cranelift"]:
        result = run(args.hue, cases, args.output / backend, args.samples, args.runtime_samples,
                     backend, args.c_cache)
        write(args.output, backend + ".json", json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
