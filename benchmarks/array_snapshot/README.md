# Sparse immutable array snapshot

The fixture calls the same Hue export five million times from a small native C timing harness. Each call snapshots a 256-element u32 array (1,024 bytes), updates two source elements, and returns the XOR of the previous two elements. The checksum must match independently computed expected output. The scalarization pass captures the two requested values at the original binding; it never moves a read past the write.

Windows x86-64, Tiernan's i9-9900K desktop, release, same compiler and source, seven samples per mode following a warm-up, rotating order. QueryPerformanceCounter measures the kernel loop (not process startup). The C backend is separately linked with exactly the same harness. Local executable runs were checked for exit status 0.

| Mode | Median ns/call |
| --- | ---: |
| Cranelift, `--no-storage-elision` | 20.8998 |
| Cranelift, normal release | 1.8359 |
| C, normal release | 1.2296 |

The targeted Cranelift workload is 11.38x faster than its own baseline (91.2% lower median), while the C backend is still faster on this specific workload. It is not a general language performance comparison. The associated CLIF test demonstrates no snapshot stack allocation in the release fast path, while dynamic indexing, borrowed snapshots and development preserve the ordinary materialization path.

```powershell
hue build main.hue --backend cranelift --release --clean --no-storage-elision --out baseline.exe
hue build main.hue --backend cranelift --release --clean --out optimized.exe
hue build main.hue --backend c --release --clean --out c.exe
```
