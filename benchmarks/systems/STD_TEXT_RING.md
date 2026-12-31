# Std text and ring audit, Windows x64

Base std at `d79a719`. Same prebuilt Windows compiler for both std trees
(build fingerprint prefix `50f6eb818c17`). Compiler source at HEAD was
not rebuilt during concurrent native work. No platform extrapolation.

## Differential gates

* [JSON strings](../../examples/json_strings/README.md) with seed 719
  passed 123 cases (52 invalid) before and after extraction of the UTF-8
  encoder. The isolated staged compiler also passed seed 17 with
  `--count 100 --repeats 7` (173 cases, 74 invalid). Both release backends
  returned zero. The example and JSON encoder verified 584 and 462
  obligations respectively with trust and unchecked denied. Both loaded
  only lib, json, json::strings and unicode from std.
* [Ring deque](../../examples/ring_deque/README.md) passed 768 operations
  on C and Cranelift in dev and release. Prefix the generated oracle with
  `#[target(freestanding)]` and run `hue verify FILE --clean --audit --json
  --deny-trust --deny-unchecked` with bundled std. Verified 8,345
  obligations, zero conditional obligations, unchecked sites or terminating
  checks. Freestanding execution remains untested. Removing either pop's
  decrement or replacing constructor capacity with zero independently
  produced HUE-M009.
* Compiler summaries classify JSON decode, scalar encode and ring operations
  as allocation-free. Unused map, set and clone declarations in the wider
  collection closure have potential allocation effects. These are static
  summaries. No runtime allocator instrumentation was used.

## Matched measurements

Run `python scripts/test_json_strings_native.py PATH_TO_HUE --repeats 7`
with each std selected via HUE_STD_PATH on the unbundled compiler.
One clean verify and one clean release build per backend. Process time
is the median of seven executions including startup. Times in ms, size
in bytes. The second workload adds legacy scalar imports and checks
U+10FFFF, surrogate and out-of-range rejection to the JSON example.

| Workload | Backend | Build base / new | PE bytes base / new | Process base / new |
|---|---|---:|---:|---:|
| JSON seed 719 | C | 1572 / 1462 | 55808 / 56320 | 8.53 / 9.44 |
| JSON seed 719 | Cranelift | 684 / 915 | 39424 / 39936 | 11.37 / 10.60 |
| JSON + scalar | C | 2011 / 2114 | 74752 / 74752 | 10.36 / 12.63 |
| JSON + scalar | Cranelift | 1057 / 756 | 122880 / 122368 | 10.87 / 11.71 |

Seed 719 clean verification took 924 / 1552 ms. JSON alone grew by
512 bytes on both backends. Sharing the implementation removes duplicate
source and retains the old import path. These samples show no consistent
speed gain. Repeat under isolated load before drawing latency conclusions.

The additional staged run used the legacy format-1 layout with a local
std copy and linked tool directory. Explicit std replacement discovers a
wider module set, including allocating string helpers that interfere with
freestanding checks. Use normal bundled discovery for that gate. Current
installer relocation and format-2 validation remain separate work.
