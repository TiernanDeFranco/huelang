# Manual storage example

This two-module example uses an inline bump allocator for a byte label, a fixed pool for four values, and a cursor over a caller-owned byte array. `assets.hue` takes the caller's arena and implements a separate allocator policy for its own ordinary record. The smoke checks cover full storage, sixteen-byte alignment, refused growth preserving old bytes, in-place growth, reset, and stale pool leases.

```powershell
hue verify examples/manual_storage --json
hue build examples/manual_storage --backend cranelift --out manual-storage.exe
.\manual-storage.exe
```

An exit of zero means the smoke checks passed. [Allocation contracts and limits](../../docs/MANUAL_STORAGE.md)
