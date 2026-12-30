# Mutable sparse array snapshot

Same Windows x86-64 native harness pattern as `../array_snapshot`: 5 million calls per timed sample, seven measured samples after one warm-up, rotated run order. The 1,024-byte array is copied in language semantics, two selected elements are read or updated locally, and the original source is independently mutated. A conditional update exercises multiple control-flow paths. The harness verifies the full accumulated result against an independent formula.

| Release mode | Median ns/call |
| --- | ---: |
| Cranelift, storage elision off | 29.4996 |
| Cranelift, storage elision on | 2.5205 |
| C | 2.0714 |

This matched sparse mutable-snapshot workload is 11.70x faster in Cranelift (91.5% lower median), with optimized C still faster. The compiler preserves the fallback for dynamic index writes, whole-array stores, address-taking, and effectful source expressions. The test also covers an independent snapshot used as a nested index of a rejected dynamic array access.

```powershell
hue build main.hue --backend cranelift --release --clean --no-storage-elision --out baseline.exe
hue build main.hue --backend cranelift --release --clean --out optimized.exe
hue build main.hue --backend c --release --clean --out c.exe
```
