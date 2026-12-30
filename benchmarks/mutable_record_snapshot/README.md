# Mutable sparse record snapshot

Windows x86-64 native benchmark, 5 million calls per timed sample; seven measured samples after one warm-up, with rotated run order. A 64-field 256-byte record is copied semantically, two fields are updated/read locally, and the original record is independently mutated. The C driver checks the accumulated result against an independent formula.

| Hue release mode | Median ns/call |
| --- | ---: |
| Cranelift, storage elision off | 20.1701 |
| Cranelift, storage elision on | 2.8052 |
| C backend | 2.0488 |

7.19x relative to the Cranelift baseline (86.1% lower). C is still faster on this workload. The release CLIF regression requires no snapshot stack slot; development/baseline, whole-record assignments and address exposure retain the original storage path. Scalar field capture is at original binding; later updates do not read from the source again. Only ordinary Copy scalar records without invariants or enum semantics qualify, with at most 64 fields and sparse demand for records larger than eight fields.

```powershell
hue build main.hue --backend cranelift --release --clean --no-storage-elision --out baseline.exe
hue build main.hue --backend cranelift --release --clean --out optimized.exe
hue build main.hue --backend c --release --clean --out c.exe
```
