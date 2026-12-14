# Native executable size

Measured on Windows x86-64 with the portable Hue toolchain, bundled Clang and MinGW LLD 23.1.7, and Cranelift 0.138.1. Both compiler snapshots were Rust development builds. Each timed Hue build used `--release`. Measurements use final executable file lengths, including alignment and metadata.

## Baseline

The empty C-backend program produced a 54,272-byte PE. `hue size` accounted for it as follows.

| File contribution | Bytes |
| --- | ---: |
| Code | 3,446 |
| Data | 2,372 |
| Imports | 520 |
| Unwind data | 192 |
| COFF symbols and strings | 4,664 |
| Debug data | 37,297 |
| Headers | 904 |
| Padding | 4,809 |
| Other | 68 |
| **Total** | **54,272** |

The largest named code spans were the CRT pseudo-relocator (approximately 784 bytes), CRT startup (560 bytes), and its memory-write helper (448 bytes). The largest physical sections were `.debug_info` (11,776 bytes) and `.debug_str` (11,264 bytes). The image had 31 import entries across nine DLLs. Those DLLs' separate files are outside the PE total.

## Matched builds

The package fixture loads a dependency with 181 exported Hue functions and calls one. The generic fixture requests 320 variant methods on 160 distinct type arguments. The literal fixture passes the same NUL-terminated text to C 128 times. Scene replay checks two million frames through a native ABI export shared by 16 Hue modules and a C host. Its checksum must equal the independent reference result. The last three rows use repository examples.

| Workload | C executable before → after | Cranelift executable before → after | Planned functions before → after |
| --- | ---: | ---: | ---: |
| Tiny | 54,272 → 9,216 | 54,272 → 9,216 | 1 → 1 |
| Unused dependency | 54,272 → 9,216 | 54,272 → 9,216 | 2 → 2 |
| Generic variants | 70,656 → 14,336 | 86,528 → 30,720 | 321 → 3 |
| Repeated C strings | 54,272 → 9,216 | 86,016 → 14,336 | 2 → 2 |
| Immutable scalar reads | 54,272 → 9,216 | 73,728 → 9,216 | 1 → 1 |
| Scene replay | 56,832 → 10,752 | 61,440 → 14,848 | 35 → 35 |
| Variant methods | 54,784 → 9,728 | 55,296 → 10,240 | 10 → 10 |
| Data stacks | 54,784 → 9,728 | 56,320 → 10,752 | 6 → 6 |
| Modules and packages | 54,272 → 9,216 | 54,784 → 9,728 | 5 → 5 |

The plan counter includes reachable foreign declarations. Clang can optimize away additional functions afterward. The variant stress test has no imports and its three remaining planned definitions are the entry and two methods. All cases passed their native result check in both backends.

### Timing

Medians in milliseconds. Seven build samples per cell after one warm-up, fifteen launches per runtime cell, and proof-cache reuse for the warm build. Launch times include process startup. The scene row runs the same two million frames every launch.

| Workload | C clean | C warm | Cranelift clean | Cranelift warm |
| --- | ---: | ---: | ---: | ---: |
| Tiny | 158.22 → 128.44 | 136.04 → 135.03 | 52.36 → 51.04 | 52.57 → 52.15 |
| Unused dependency | 150.25 → 136.07 | 184.32 → 160.00 | 60.71 → 59.71 | 79.72 → 80.57 |
| Generic variants | 767.72 → 594.13 | 776.75 → 594.76 | 540.50 → 348.58 | 543.59 → 343.11 |
| Repeated C strings | 216.89 → 214.43 | 230.32 → 227.34 | 174.20 → 173.02 | 189.29 → 182.54 |
| Scene replay | 206.80 → 206.86 | 210.90 → 209.32 | 196.21 → 193.07 | 195.93 → 195.98 |
| Variant methods | 213.79 → 206.11 | 215.60 → 219.19 | 127.44 → 129.93 | 140.76 → 140.49 |
| Data stacks | 206.75 → 206.46 | 225.69 → 218.58 | 135.11 → 136.54 | 148.50 → 147.25 |
| Modules and packages | 135.59 → 136.60 | 137.50 → 138.54 | 59.02 → 57.68 | 60.40 → 60.10 |

Scene runtime was 106.10 → 106.10 ms for C and 325.32 → 322.97 ms for Cranelift. An interleaved no-work process probe measured startup at 4.53 → 4.57 ms for C and 4.63 → 4.59 ms for Cranelift. Those startup differences were small compared with typical single-process timing variation.

A separate 10,148-line modular workload used the generator in `hue-bench-cranelift-build` and alternated baseline and changed links. C went from 96,256 to 32,768 bytes, 823.50 to 798.68 ms clean, and 1,173.46 to 1,139.47 ms after editing one module. Cranelift went from 145,408 to 81,408 bytes, 1,300.04 to 1,300.45 ms clean, and 1,565.76 to 1,558.17 ms after the edit. Both planned 1,017 functions and hit 1,016 cached proofs after the edit.

## Linux and debugging

Both backends were also run in Ubuntu 24.04 on x86-64 with GCC 13.3 and GNU ld. With the same compiler and just the link flags varied, tiny ELF images were 15,808 bytes before, 14,336 with stripping, and 14,256 with stripping plus GC. The mixed Hue/C fixture kept its FFI export and distinct callback addresses. With 8 KiB of dead foreign data it went from 24,272 to 22,544 bytes with stripping and to 14,280 bytes with GC added. GNU ld maps parsed against the shipped image.

Both backends produced Windows and Linux debug companions with matching image identifiers and load addresses. GDB resolved and disassembled the Windows export `hue_on_ready`. GNU `addr2line -f` resolved the Linux export `hue_ready`. These are address-to-function checks. The native backends do not currently generate Hue source line tables.

## Attribution and design

- **Reachability and proofs.** Native planning already kept the verified entry, explicit FFI exports, callbacks and necessary witnesses. The unused-package baseline emitted two Hue functions, and retained proof-driven lowering already omitted bounds checks and proven branches. The package test confirms that all 180 unused functions remain outside native emission. Verified allocation and ownership elision remain in use, with guards retained for recoverable allocation and effectful expressions.
- **Linking and metadata.** The tiny PE saved 45,056 file bytes on both backends. Its C text shrank by 80 mapped bytes, while the raw `.text` and `.rdata` spans stayed 3,584 and 3,072 bytes. In a controlled COFF probe with dead foreign C data, stripping alone saved 45,568 bytes and GC with C function/data sections alone saved 8,192. Together they took the PE from 62,976 to 9,216 bytes. Splitting generated Hue C raised object bytes from 53,778 to 146,137 on the 10,148-line workload at the same final size. Hue uses split sections for foreign C, which can contain unreachable code or data outside the verified Hue closure.
- **Generic specialization.** With the new linker settings held fixed, sharing unit and fixed-field variant bodies saved 5,120 executable bytes in C and 4,608 in Cranelift. 318 native specializations disappeared in each backend. Payload-dependent instances with different calling representations are still emitted separately.
- **Constant pooling and immediates.** Clang already pooled the repeated foreign string. With the new linker settings held fixed, direct-backend pooling saved 19,968 executable bytes. In a separate Cranelift-only experiment using the identical pre-change linker invocation, pooling 128 equal literals took the PE from 82,432 to 60,928 bytes and its object from 37,612 to 9,560 bytes. Mapped `.rdata` shrank from 17,584 to 2,856 bytes and `.reloc` from 336 to 72 bytes. The machine-code section stayed at 9,878 bytes. Lowering 256 immutable scalar reads as immediates separately saved 6,144 Cranelift executable bytes with the new linker, while Clang already folded them. Literal storage has no per-occurrence identity guarantee. Mutable globals, allocations, and address-observable functions keep their identities.
- **Instruction and layout choices.** Pinned Cranelift emits a 22-byte Windows entry wrapper in the tiny release probe. Dropping it alone would not cross the 512-byte file alignment boundary. Its per-function and per-data settings split sections, with no COFF COMDAT selection. The deliberately unreachable-function and 4,096-byte-data probe stayed at 58,368 PE bytes with split sections and `--gc-sections`. ELF GNU ld dropped both with split sections, giving 13,016 → 8,848 bytes. Hue's direct backend already emits the reachable closure, so extra Cranelift sections did not establish a benefit on Hue programs.
- **Function identity and size profiles.** COFF LLD ICF did not shrink the direct-call identical-code probe. Hue limits pre-codegen sharing to specializations of one declaration without a type-dependent payload, callee or cleanup. Native callback and export tests exercise distinct function addresses. Clang `-Os` saved 3,072 bytes on the modular probe and 512 bytes on the arithmetic kernel. The kernel took 5.65 ms at `-O2` and 5.89 ms at `-Os` including startup. Pinned Cranelift uses the same optimizer path for `speed` and `speed_and_size`. Release keeps the measured speed settings.

## Reproduce

Pass each compiler executable from its own unpacked portable installation. Use different output directories to preserve both sets of binaries. For compiler snapshots that predate `hue.toml`, use the runner from the corresponding source revision.

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-native-size -- D:/path/to/baseline/hue.exe target/tmp/native-size-baseline --samples 7
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-native-size -- D:/path/to/updated/hue.exe target/tmp/native-size-final --samples 7
hue size target/tmp/native-size-final/cranelift/repeated.exe --compare target/tmp/native-size-baseline/cranelift/repeated.exe
hue build examples/variant_methods --release --backend cranelift --out example.exe --link-map example.map --debug-artifact example.debug
hue size example.exe --map example.map
```

The JSON files retain the build and runtime medians, file and section lengths, object bytes, exit codes, proof hits and planned functions. Add `--c-cache` to the Windows benchmark to include foreign object cache validation. The default warm measurements use only the proof cache.
