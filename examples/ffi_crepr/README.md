# Hue values at a C boundary

Run `hue run examples/ffi_crepr --backend c --out crepr.exe` from the repository. On Windows x64 also try `--backend cranelift`. Exit 0 means every check passed. A nonzero exit reports a failing line of caller.c. Verification is conditional on the two trusted imports: the C code must honor its declarations and never retain the views.

- A single generic `maybe<T: Copy>` feeds two concrete native exports. In Hue, `encode_number` returns `Option<i32>`. In C, it returns a record with a tag and a signed item. The unsigned export has a separate native symbol and an unsigned item.
- main.hue shows how to project an associated layout, explicitly decode foreign data and implement CRepr for a local PlayerId. A zero ID must fail, while an absent player is valid.
- caller.c independently declares the expected layouts and calls the Hue exports by value. It tests a nested optional result, both signed extrema, absent vs present-zero, invalid tags, ignored inactive payloads and arrays of lengths 2 and 7. A separate check reads a C string and a slice within the call.
- [Conversion rules](../../docs/FFI.md#explicit-value-conversions) and [standard-library code](../../std/src/ffi.hue).

