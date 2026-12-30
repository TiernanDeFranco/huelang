# Primitive range copy: 32-bit overlapping move

Windows x86-64, same Hue source and C driver for all modes. The driver makes 100,000 pairs of overlapping 4,095-element `u32` moves (one right, one left), with 16,380 bytes moved per call. It checks rejection of an out-of-bounds range, acceptance of an empty end range, every initial and final array element, and the total success count. Seven measured samples after a warm-up, rotated order.

| Release build | Median ns/call | Executable bytes |
| --- | ---: | ---: |
| Cranelift before this change (`d37ab1a`) | 2409.0230 | 11264 |
| Cranelift after width-scaled native move | 258.9595 | 10752 |
| Hue C backend, current compiler | 288.6075 | 11776 |

9.30x relative to the previous Cranelift compiler (89.25% lower). This matched run was about 10.3% lower latency than the C backend, not a general claim about hand-written or tuned C. The new native code uses the same runtime range refusal and overlap behavior, scales element offsets/counts by the concrete scalar width, and calls the hosted overlap-safe memmove. Aggregate, padded, edited/non-standard implementations and unsupported targets retain the original typed body.

Build the same `main.hue` with the two compiler snapshots and the C backend (`--release --clean --backend cranelift` or `--backend c`). This comparison is between compiler revisions because the prior range-copy optimization is not controlled by the general storage-elision flag.
