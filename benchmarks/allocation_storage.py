"""Match native global updates and scalar allocation across Hue, C, Rust, Zig and Odin."""

import argparse
import json
import math
from pathlib import Path
import shutil
import statistics
import subprocess
import tempfile
import time

from native_matrix import build_args, compiler


INITIAL = 2166136261
SEED = 123456789
WIDTH = 8

LEAVES = {
    "hue": {
        "static": """
static mut counter: u32 = {initial};
fn step(seed: u32) -> u32 {{
    counter = counter.shr(2).bit_xor(seed);
    counter.bit_xor(seed.shr(3))
}}
""",
        "heap": """
@fn request(value: u32) -> Option<@u32> {{ try_alloc@(value) }}
fn consume(owner: @u32) -> u32 {{
    let value = *owner;
    ~owner;
    value
}}
@fn step(seed: u32) -> u32 {{
    let allocation = request@(seed);
    if allocation == None {{ return 0; }}
    let value = consume(allocation.inner());
    value.shr(2).bit_xor(value).bit_xor(8191)
}}
""",
    },
    "c": {
        "static": """
#include <stdint.h>
static uint32_t counter = {initial}u;
static uint32_t step(uint32_t seed) {{
    counter = (counter >> 2) ^ seed;
    return counter ^ (seed >> 3);
}}
""",
        "heap": """
#include <stdint.h>
#include <stdlib.h>
static uint32_t *request(uint32_t value) {{
    uint32_t *owner = malloc(sizeof *owner);
    if (owner) *owner = value;
    return owner;
}}
static uint32_t consume(uint32_t *owner) {{
    uint32_t value = *owner;
    free(owner);
    return value;
}}
static uint32_t step(uint32_t seed) {{
    uint32_t *owner = request(seed);
    if (!owner) return 0;
    uint32_t value = consume(owner);
    return (value >> 2) ^ value ^ 8191u;
}}
""",
    },
    "rs": {
        "static": """
static mut COUNTER: u32 = {initial};
#[inline(never)] fn step(seed: u32) -> u32 {{
    unsafe {{
        COUNTER = (COUNTER >> 2) ^ seed;
        COUNTER ^ (seed >> 3)
    }}
}}
""",
        "heap": """
unsafe extern "C" {{
    fn malloc(size: usize) -> *mut u32;
    fn free(owner: *mut u32);
}}
#[inline(never)] fn request(value: u32) -> *mut u32 {{
    unsafe {{
        let owner = malloc(size_of::<u32>());
        if !owner.is_null() {{ *owner = value; }}
        owner
    }}
}}
#[inline(never)] fn consume(owner: *mut u32) -> u32 {{
    unsafe {{
        let value = *owner;
        free(owner);
        value
    }}
}}
#[inline(never)] fn step(seed: u32) -> u32 {{
    let owner = request(seed);
    if owner.is_null() {{ return 0; }}
    let value = consume(owner);
    (value >> 2) ^ value ^ 8191
}}
""",
    },
    "zig": {
        "static": """
var counter: u32 = {initial};
noinline fn step(seed: u32) u32 {{
    counter = (counter >> 2) ^ seed;
    return counter ^ (seed >> 3);
}}
""",
        "heap": """
extern "c" fn malloc(size: usize) ?*anyopaque;
extern "c" fn free(owner: ?*anyopaque) void;
noinline fn request(value: u32) ?*u32 {{
    const storage = malloc(@sizeOf(u32)) orelse return null;
    const owner: *u32 = @ptrCast(@alignCast(storage));
    owner.* = value;
    return owner;
}}
noinline fn consume(owner: *u32) u32 {{
    const value = owner.*;
    free(owner);
    return value;
}}
noinline fn step(seed: u32) u32 {{
    const owner = request(seed) orelse return 0;
    const value = consume(owner);
    return (value >> 2) ^ value ^ 8191;
}}
""",
    },
    "odin": {
        "static": """
package main
import "core:os"
counter: u32 = {initial}
step :: #force_no_inline proc(seed: u32) -> u32 {{
    counter = (counter >> 2) ~ seed
    return counter ~ (seed >> 3)
}}
""",
        "heap": """
package main
import "core:os"
import "core:c/libc"
request :: #force_no_inline proc(value: u32) -> ^u32 {{
    owner := cast(^u32)libc.malloc(size_of(u32))
    if owner != nil {{ owner^ = value }}
    return owner
}}
consume :: #force_no_inline proc(owner: ^u32) -> u32 {{
    value := owner^
    libc.free(owner)
    return value
}}
step :: #force_no_inline proc(seed: u32) -> u32 {{
    owner := request(seed)
    if owner == nil {{ return 0 }}
    value := consume(owner)
    return (value >> 2) ~ value ~ 8191
}}
""",
    },
}


ARENA = {
    "hue": """
use std::alloc::arena;
use std::alloc::read;
use std::alloc::reserve;
use std::alloc::reset;
use std::alloc::write;

fn step(seed: u32) -> u32 {
    let mut memory = arena();
    let attempted = reserve(&mut memory, 16);
    if attempted == None { return 0; }
    let reservation = attempted.inner();
    if !write(&mut memory, reservation, 0, u8(seed % 251)) { return 0; }
    let observed = read(&memory, reservation, 0) ?? 255;
    if !reset(&mut memory) { return 0; }
    if read(&memory, reservation, 0) != None { return 0; }
    u32(observed).bit_xor(seed.shr(2)).bit_xor(8191)
}
""",
    "c": """
#include <stddef.h>
#include <stdbool.h>
#include <stdint.h>
typedef struct { _Alignas(16) uint8_t data[64]; size_t next; uint64_t generation; } Arena;
typedef struct { size_t offset, bytes; uint64_t generation; } Reservation;
typedef struct { bool present; Reservation value; } Optional;
static Arena arena(void) { return (Arena){0}; }
static Optional reserve(Arena *arena, size_t bytes) {
    if (bytes == 0 || bytes > 64 || arena->next >= 4) return (Optional){0};
    size_t count = (bytes - 1) / 16 + 1;
    size_t first = arena->next;
    if (first + count > 4) return (Optional){0};
    arena->next = first + count;
    return (Optional){true, {first * 16, bytes, arena->generation}};
}
static __attribute__((always_inline)) inline bool valid(const Arena *a, Reservation r, size_t i) {
    return r.generation == a->generation && i < r.bytes && i < 64 && r.offset < 64 &&
        r.offset / 16 + i / 16 < a->next && r.offset / 16 + i / 16 < 4;
}
static int read_byte(const Arena *a, Reservation r, size_t i) {
    return valid(a, r, i) ? a->data[(r.offset / 16) * 16 + i] : -1;
}
static bool write_byte(Arena *a, Reservation r, size_t i, uint8_t value) {
    if (!valid(a, r, i)) return false;
    a->data[(r.offset / 16) * 16 + i] = value;
    return true;
}
static bool reset(Arena *a) {
    if (a->generation == UINT64_MAX) return false;
    a->generation++;
    a->next = 0;
    return true;
}
static uint32_t step(uint32_t seed) {
    Arena memory = arena();
    Optional r = reserve(&memory, 16);
    if (!r.present || !write_byte(&memory, r.value, 0, seed % 251u)) return 0;
    int observed = read_byte(&memory, r.value, 0);
    if (!reset(&memory) || read_byte(&memory, r.value, 0) != -1) return 0;
    return (observed < 0 ? 255u : (uint32_t)observed) ^ (seed >> 2) ^ 8191u;
}
""",
    "rs": """
#[repr(C, align(16))]
struct Arena { data: [u8; 64], next: usize, generation: u64 }
#[derive(Clone, Copy)]
struct Reservation { offset: usize, bytes: usize, generation: u64 }
#[inline(never)] fn arena() -> Arena { Arena { data: [0; 64], next: 0, generation: 0 } }
#[inline(never)] fn reserve(a: &mut Arena, bytes: usize) -> Option<Reservation> {
    if bytes == 0 || bytes > 64 || a.next >= 4 { return None; }
    let count = (bytes - 1) / 16 + 1;
    let first = a.next;
    if first + count > 4 { return None; }
    a.next = first + count;
    Some(Reservation { offset: first * 16, bytes, generation: a.generation })
}
#[inline(always)] fn valid(a: &Arena, r: Reservation, i: usize) -> bool {
    r.generation == a.generation && i < r.bytes && i < 64 && r.offset < 64 &&
        r.offset / 16 + i / 16 < a.next && r.offset / 16 + i / 16 < 4
}
#[inline(never)] fn read_byte(a: &Arena, r: Reservation, i: usize) -> Option<u8> {
    if !valid(a, r, i) { return None; }
    Some(a.data[(r.offset / 16) * 16 + i])
}
#[inline(never)] fn write_byte(a: &mut Arena, r: Reservation, i: usize, value: u8) -> bool {
    if !valid(a, r, i) { return false; }
    a.data[(r.offset / 16) * 16 + i] = value;
    true
}
#[inline(never)] fn reset(a: &mut Arena) -> bool {
    if a.generation == u64::MAX { return false; }
    a.generation += 1;
    a.next = 0;
    true
}
#[inline(never)] fn step(seed: u32) -> u32 {
    let mut memory = arena();
    let Some(r) = reserve(&mut memory, 16) else { return 0; };
    if !write_byte(&mut memory, r, 0, (seed % 251) as u8) { return 0; }
    let observed = read_byte(&memory, r, 0).unwrap_or(255);
    if !reset(&mut memory) || read_byte(&memory, r, 0).is_some() { return 0; }
    u32::from(observed) ^ (seed >> 2) ^ 8191
}
""",
    "zig": """
const Arena = struct { data: [64]u8 align(16), next: usize, generation: u64 };
const Reservation = struct { offset: usize, bytes: usize, generation: u64 };
noinline fn arena() Arena { return .{ .data = @splat(0), .next = 0, .generation = 0 }; }
noinline fn reserve(a: *Arena, bytes: usize) ?Reservation {
    if (bytes == 0 or bytes > 64 or a.next >= 4) return null;
    const count = (bytes - 1) / 16 + 1;
    const first = a.next;
    if (first + count > 4) return null;
    a.next = first + count;
    return .{ .offset = first * 16, .bytes = bytes, .generation = a.generation };
}
inline fn valid(a: *const Arena, r: Reservation, i: usize) bool {
    return r.generation == a.generation and i < r.bytes and i < 64 and r.offset < 64 and
        r.offset / 16 + i / 16 < a.next and r.offset / 16 + i / 16 < 4;
}
noinline fn read_byte(a: *const Arena, r: Reservation, i: usize) ?u8 {
    if (!valid(a, r, i)) return null;
    return a.data[(r.offset / 16) * 16 + i];
}
noinline fn write_byte(a: *Arena, r: Reservation, i: usize, value: u8) bool {
    if (!valid(a, r, i)) return false;
    a.data[(r.offset / 16) * 16 + i] = value;
    return true;
}
noinline fn reset(a: *Arena) bool {
    if (a.generation == 18446744073709551615) return false;
    a.generation += 1;
    a.next = 0;
    return true;
}
noinline fn step(seed: u32) u32 {
    var memory = arena();
    const r = reserve(&memory, 16) orelse return 0;
    if (!write_byte(&memory, r, 0, @intCast(seed % 251))) return 0;
    const observed = read_byte(&memory, r, 0) orelse 255;
    if (!reset(&memory) or read_byte(&memory, r, 0) != null) return 0;
    return @as(u32, observed) ^ (seed >> 2) ^ 8191;
}
""",
    "odin": """
package main
import "core:os"
Arena :: struct #align(16) { data: [64]u8, next: uint, generation: u64, }
Reservation :: struct { offset, bytes: uint, generation: u64, }
arena :: #force_no_inline proc() -> Arena { return {} }
reserve :: #force_no_inline proc(a: ^Arena, bytes: uint) -> (Reservation, bool) {
    if bytes == 0 || bytes > 64 || a.next >= 4 { return {}, false }
    count := (bytes - 1) / 16 + 1
    first := a.next
    if first + count > 4 { return {}, false }
    a.next = first + count
    return {first * 16, bytes, a.generation}, true
}
valid :: #force_inline proc(a: ^Arena, r: Reservation, i: uint) -> bool {
    return r.generation == a.generation && i < r.bytes && i < 64 && r.offset < 64 &&
        r.offset / 16 + i / 16 < a.next && r.offset / 16 + i / 16 < 4
}
read_byte :: #force_no_inline proc(a: ^Arena, r: Reservation, i: uint) -> (u8, bool) {
    if !valid(a, r, i) { return 0, false }
    return a.data[(r.offset / 16) * 16 + i], true
}
write_byte :: #force_no_inline proc(a: ^Arena, r: Reservation, i: uint, value: u8) -> bool {
    if !valid(a, r, i) { return false }
    a.data[(r.offset / 16) * 16 + i] = value
    return true
}
reset :: #force_no_inline proc(a: ^Arena) -> bool {
    if a.generation == max(u64) { return false }
    a.generation += 1
    a.next = 0
    return true
}
step :: #force_no_inline proc(seed: u32) -> u32 {
    memory := arena()
    r, present := reserve(&memory, 16)
    if !present || !write_byte(&memory, r, 0, u8(seed % 251)) { return 0 }
    observed, readable := read_byte(&memory, r, 0)
    if !readable { observed = 255 }
    if !reset(&memory) { return 0 }
    _, stale := read_byte(&memory, r, 0)
    if stale { return 0 }
    return u32(observed) ~ (seed >> 2) ~ 8191
}
""",
}


def generate(ext, kind, depth):
    source = ARENA[ext] if kind == "arena" else LEAVES[ext][kind].format(initial=INITIAL)
    result = "step"
    mark = "@" if ext == "hue" and kind == "heap" else ""
    for level in range(depth):
        follow = f"batch_{level}"
        calls = "\n".join(f"    value = {result}{mark}(value)" for _ in range(WIDTH))
        if ext != "odin":
            calls = ";\n".join(calls.splitlines()) + ";"
        source += {
            "hue": f"\n{mark}fn {follow}(seed: u32) -> u32 {{\n    let mut value = seed;\n{calls}\n    value\n}}\n",
            "c": f"\nstatic uint32_t {follow}(uint32_t value) {{\n{calls}\n    return value;\n}}\n",
            "rs": f"\n#[inline(never)] fn {follow}(mut value: u32) -> u32 {{\n{calls}\n    value\n}}\n",
            "zig": f"\nnoinline fn {follow}(seed: u32) u32 {{\n    var value = seed;\n{calls}\n    return value;\n}}\n",
            "odin": f"\n{follow} :: #force_no_inline proc(seed: u32) -> u32 {{\n    value := seed\n{calls}\n    return value\n}}\n",
        }[ext]
        result = follow
    return source + {
        "hue": f"\n{mark}fn main() -> i32 {{ i32({result}{mark}({SEED}) % 251) }}\n",
        "c": f"\nint main(void) {{ return (int)({result}({SEED}u) % 251u); }}\n",
        "rs": f"\nfn main() {{ std::process::exit(({result}({SEED}) % 251) as i32); }}\n",
        "zig": f"\npub fn main() u8 {{ return @intCast({result}({SEED}) % 251); }}\n",
        "odin": f"\nmain :: proc() {{ os.exit(int({result}({SEED}) % 251)) }}\n",
    }[ext]


def checksum(kind, work):
    seed = SEED
    storage = INITIAL
    for _ in range(work):
        if kind == "static":
            storage = (storage >> 2) ^ seed
            seed = storage ^ (seed >> 3)
        elif kind == "arena":
            seed = (seed >> 2) ^ (seed % 251) ^ 8191
        else:
            seed = (seed >> 2) ^ seed ^ 8191
    return seed % 251


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for tool in ("hue", "cc", "rustc", "zig", "odin"):
        parser.add_argument(f"--{tool}")
    parser.add_argument("--kind", action="append", choices=("static", "heap", "arena"))
    parser.add_argument("--depth", type=int, default=7)
    parser.add_argument("--samples", type=int, default=7)
    parser.add_argument("--explicit-heap", action="store_true", help="add an explicit hosted provider directive to the Hue heap programs")
    parser.add_argument("--assembly-input", type=Path, help="copy the last executable for each comparison")
    options = parser.parse_args()
    if not 0 <= options.depth <= 8 or options.samples < 3:
        parser.error("--depth must be 0..8 and --samples must be at least 3")
    if options.assembly_input:
        options.assembly_input.mkdir(parents=True, exist_ok=True)
    runners = [
        ("Hue C", options.hue, "hue"), ("Hue Cranelift", options.hue, "hue"),
        ("C", options.cc, "c"), ("Rust", options.rustc, "rs"),
        ("Zig", options.zig, "zig"), ("Odin", options.odin, "odin"),
    ]
    for kind in options.kind or ("static", "heap", "arena"):
        work = WIDTH ** options.depth
        expected = checksum(kind, work)
        for language, tool, ext in runners:
            if not tool:
                continue
            tool = str(Path(shutil.which(tool) or tool).resolve(strict=True))
            with tempfile.TemporaryDirectory(prefix="hue-bench-storage-") as directory:
                path = Path(directory)
                source = generate(ext, kind, options.depth)
                explicit = options.explicit_heap and kind == "heap" and ext == "hue"
                if explicit:
                    source = "[#allocator: { std::alloc::Heap }]\n" + source
                executable = path / "app.exe"
                source_name = f"main.{ext}"
                (path / source_name).write_text(source, encoding="utf8")
                args = build_args(language, tool, source_name, "clean", None)
                if ext == "zig" and kind == "heap":
                    args.append("-lc")
                build, elapsed, peak = [], [], []
                for sample in range(options.samples + 1):
                    compile_ms, rss = compiler(args, path)
                    start = time.perf_counter_ns()
                    result = subprocess.run([executable], cwd=path, timeout=30)
                    process_ms = (time.perf_counter_ns() - start) / 1_000_000
                    if result.returncode != expected:
                        raise RuntimeError(f"{kind}/{language}: got {result.returncode}, expected {expected}")
                    if sample:
                        build.append(compile_ms)
                        elapsed.append(process_ms)
                        if rss is not None:
                            peak.append(rss)
                p95 = math.ceil(.95 * options.samples) - 1
                if options.assembly_input:
                    edition = language.lower().replace(" ", "-")
                    prefix = "heap-explicit" if explicit else kind
                    shutil.copyfile(executable, options.assembly_input / f"{prefix}-{edition}.exe")
                print(json.dumps({
                    "workload": kind, "language": language, "operations": work,
                    "source_lines": len(source.splitlines()), "samples": options.samples,
                    "build_median_ms": statistics.median(build), "build_p95_ms": sorted(build)[p95],
                    "run_median_ms": statistics.median(elapsed), "run_p95_ms": sorted(elapsed)[p95],
                    "build_peak_sampled_rss_bytes": max(peak, default=None), "exe_bytes": executable.stat().st_size,
                    "expected_status": expected, "explicit_heap": explicit,
                }), flush=True)


if __name__ == "__main__":
    main()
