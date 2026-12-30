# Immutable scalar lookup-table promotion

Windows x86-64, 1,000,000 calls per timed sample, one warm-up and seven samples with rotated run order; the C driver checks the sum against an independent arithmetic formula. The same Hue source and driver are compiled in three configurations.

| Mode | Median ns/call | Executable bytes |
| --- | ---: | ---: |
| Cranelift release, storage elision disabled | 67.2264 | 12,288 |
| Cranelift release, storage elision enabled | 1.3313 | 10,752 |
| Hue C backend release | 15.7325 | 11,776 |

50.5x over the matched Cranelift baseline, 11.8x over this generated C backend on this specific workload. The C backend comparison is not handwritten, explicitly static C. Promotion stores exact constant bytes once in a pooled, aligned, read-only region; only a dynamic scalar index is computed at runtime. Mutable tables, address-taking, whole-value use and unchecked reads do not qualify. The optimizer applies only in release with storage elision enabled.

```powershell
hue build main.hue --backend cranelift --release --clean --no-storage-elision --out baseline.exe
hue build main.hue --backend cranelift --release --clean --out optimized.exe
hue build main.hue --backend c --release --clean --out c.exe
```

A follow-up four-way run used the same driver and a separate, explicitly `static const` handwritten C table compiled with bundled Clang `-O3`:

| Mode | Median ns/call |
| --- | ---: |
| Cranelift release, storage elision disabled | 62.4981 |
| Cranelift release, storage elision enabled | 1.3313 |
| Hue C backend release | 15.6884 |
| Handwritten C, explicit static const | 1.2022 |

Optimized Hue is approximately 11% slower than the tuned C case here; the major win is obtaining almost the same shape from a normal local literal. The tuned executable size (57,344 bytes) is not directly comparable because it uses the compiler's ordinary C startup/link configuration.

## C backend promotion

A later change applies the same conservative eligibility analysis when emitting C. The generated source declares a typed local `static const` aggregate and omits per-call initialization. Same driver, seven interleaved samples:

| Mode | Median ns/call | Executable bytes |
| --- | ---: | ---: |
| Hue C, storage elision disabled | 15.6457 | 11,776 |
| Hue C, storage elision enabled | 1.1959 | 10,752 |
| Hue Cranelift, storage elision enabled | 1.3501 | 10,752 |

13.1x over the matched C-backend baseline. The C translation uses a constant initializer, not type punning, and does not promise pooling across functions or translation units. Both deployment backends obtain the optimization automatically unless storage elision or trust instrumentation disables it.
