# Immutable nested record lookup tables

Windows x86-64, 1,000,000 calls per timed sample; one warm-up, seven measured samples with rotated order. Each call indexes a 128-entry table of padded `Entry` records (u8, u32, [u16;2]) and reads three scalar projections. The separate C driver checks the same accumulated output against an arithmetic oracle.

| Release mode | Median ns/call | Executable bytes |
| --- | ---: | ---: |
| Cranelift, storage elision disabled | 129.7524 | 14,848 |
| Cranelift, storage elision enabled | 1.9332 | 12,288 |
| Hue C backend | 258.2242 | 22,016 |
| Explicit static const C, Clang -O3 | 1.1048 | 58,880 |

67.1x relative to the matched Cranelift baseline, 133.6x relative to this generated C backend. Explicitly tuned C remains faster for this workload; its executable uses ordinary C startup/link configuration and size is not directly comparable. The promotion works from the ordinary local table declaration, with no manual static directive. Data is pooled by exact bytes and alignment; padding is not observable because whole-value use, address-taking, mutation and unchecked accesses fall back. Nested scalar projection paths and fixed lengths are allowed. Ownership-bearing records, enum variants, pointers and uninitialized-prefix representations are excluded.

The native regression tests also exercise exact signed integer and f32 literal bits in padded records, dynamic nested indices, duplicate tables, mutable fallback and exposed-record fallback.

```powershell
hue build main.hue --backend cranelift --release --clean --no-storage-elision --out baseline.exe
hue build main.hue --backend cranelift --release --clean --out optimized.exe
hue build main.hue --backend c --release --clean --out c.exe
clang -O3 driver.c tuned.c -o tuned.exe
```

## C backend promotion

The C emitter subsequently reused the same conservative eligibility analysis, emitting normal C11 `static const` aggregate initializers. Finite float fields use exact hexadecimal literals; nonfinite float and ABI record initializers retain the ordinary lowering. Same workload, seven rotated samples:

| Mode | Median ns/call | Executable bytes |
| --- | ---: | ---: |
| Hue C, storage elision disabled | 258.1504 | 22,016 |
| Hue C, storage elision enabled | 1.4472 | 12,288 |
| Hue Cranelift, storage elision enabled | 1.9352 | 12,288 |

178.4x over matched C-backend baseline. C storage placement uses the C compiler's actual typed record layout; explicitly C-repr records remain conservative fallback. Unlike Cranelift, cross-function pooling is not guaranteed by the C emitter.
