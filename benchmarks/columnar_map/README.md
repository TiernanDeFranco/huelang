# Columnar Map scan (Windows, 2026-12-30)

Same 65,536 u64 keys/values, 1,024 thresholds from 32,000 through 33,023.
Every executable returns identical sum 33,817,088. Map construction and
scanning timed separately in-process using monotonic time, 10 interleaved
measurements after one warmup. The C control is a **dense array**, not a map.
Rust is default std::collections::HashMap, not an optimized columnar map.
The performance difference is layout and scan specialization, not a universal
language speed advantage.

| Implementation | Build ms | Scan ms (1024 scans) | us/scan |
|---|---:|---:|---:|
| Hue C | 12.7545 | 17.50495 | 17.095 |
| Hue Cranelift | 19.03 | 27.47535 | 26.831 |
| Rust HashMap | 3.2383 | 109.92305 | 107.347 |
| C dense array | 0.1314 | 17.6933 | 17.279 |

Hue C is 6.28x faster than Rust's default map on this scan. Cranelift is 4.00x.
C and Hue/C are effectively tied for the dense scan. Map insertion is slower
than Rust by 3.94x (C) or 5.88x (Cranelift); C array construction does not
include hashing/indexing and is not a fair map insertion baseline.

From this directory, with the matching Hue and native tools available:

```powershell
hue build main.hue --backend c --release --jobs 1 --out map_scan_hue_c.exe
hue build main.hue --backend cranelift --release --jobs 1 --out map_scan_cl.exe
rustc -C opt-level=3 hash_map.rs -o map_scan_rust.exe
clang -O3 dense_array.c -o map_scan_c.exe
python runner.py
```

All four Hue build configurations additionally passed the real standard
library collision/transactional-allocation oracle and the 65,536-entry native
example. Verified code never checks allocation success by assuming it; timing
and output depend on the OS C providers.

## First-slot fast path and power-of-two mask

A matched interleaved 10-run comparison of the original executable and the
new native implementation gives Hue C insertion 12.676 -> 6.926 ms (1.83x),
Cranelift insertion 19.594 -> 13.682 ms (1.43x). Values scan remained
17.49 -> 17.52 ms and 27.55 -> 27.54 ms. Rust insertion remained 3.19 ms.
The original collision/failure tests passed again on all four native profiles.
The fallback still checks every possible occupied slot and recognizes tombstones.

## First short collision group

Skip recursive probe-group dispatch when the first eight slots resolve the
operation. Paired 10-run source-equivalent benchmark: C 6.835 -> 6.022 ms,
Cranelift 13.740 -> 12.349 ms, Rust 3.365 ms. Same result, scan time unchanged
within measurement noise. New 100-key constant-hash test wraps across the
bucket boundary, crosses several eight-slot blocks, removes a key, repairs
the dense index and reuses its tombstone. All four native profiles pass and
18 allocations match 18 releases. Existing six failure positions also pass.

## Specialized rehash, not eager trait instances

Rehash now specializes private owning methods only for the concrete Map,
with statically selected MapKey hash. Cold custom-key verification 10.619 s
-> 0.551 s (~19x); the 65k Map workload verifies in 0.536 s. Fixed-only program
can load the root reexport and verify in 17.5 ms rather than 10.3 s. Ordinary
printing macro check 1.7 s with the full standard library. Both native Map
oracles and standard source discovery pass again. The interleaved runtime
receipt was collected while another compiler was active; insertion shows a
modest overhead (C 6.89 -> 7.31 ms, Cranelift 14.20 -> 16.74 ms), scan remains
within run variance. Prefer the compile-time improvement; further optimize
moves/loops rather than reintroduce eager specialization.

## Cranelift exact medium aggregate snapshots

Release-only x64 lowering reads all 32–128 bytes into unaligned SSE2 chunks
and exact integer tails before stores (safe for overlap), rather than calling
memcpy/memmove for common 80/88-byte owning descriptors. In the Map workload,
347 aggregate-copy libc references fell to 1, with 1,744 vector loads in the
lowered program. Paired 10-run median construction 14.227 → 12.715 ms (1.12x),
scan 27.815 → 27.683 ms, exact output unchanged. File 85,504 → 108,032 bytes
(+22.5KB) and machine codegen roughly 414→461ms; total native build time
remained about 1.14s. The bounded size tradeoff favors speed only in release
with storage elision enabled. The independent 87-byte record sentinel/source
snapshot test passes all four native configurations, and CLIF regression
asserts vector loads in release but not eliminated baseline libc copying.
