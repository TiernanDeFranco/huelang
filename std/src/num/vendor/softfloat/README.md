# Hue's Berkeley SoftFloat 3e subset

Source: https://github.com/ucb-bar/berkeley-softfloat-3, revision
c7108fe3ed4138751b141840b1cc359af0f1d445 (Release 3e, John R. Hauser).
Original source copyright/license notices are retained in every source file
and COPYING. The upstream license applies to this subset.

Only IEEE binary128 add/sub/mul/div, comparisons, and binary64 conversion
plus their dependencies are compiled. Hue uses the 8086-SSE NaN specialization,
portable integer primitives and explicit endian-aware two-word ABI. The
provider has fixed nearest-even rounding and after-rounding tininess policy;
floating exception status is intentionally not exposed. Global rounding and
exception storage/writes were removed, and external provider symbols were
namespaced (hue_sf_). The arithmetic code otherwise follows upstream.
No heap, TLS, mutable global status, native __float128, or OS libraries.
This is the trusted C provider for std::num::quad, not a Hue proof of IEEE
arithmetic. Big-endian branch follows upstream layout and remains untested.

Validation: Windows C/Cranelift debug/release and exact rational oracle; in
addition, examples/binary128/portable_oracle.c independently compares 100,000
seeded operand cases against Clang native __float128 (eight operations per
case, NaN payloads not compared). Build the oracle with the Windows LLVM
toolchain: clang -O2 examples/binary128/portable_oracle.c std/src/num/quad.c
-o quad-oracle.exe. The provider cross-compiles and standalone-links without
undefined symbols for aarch64-none-elf and x86_64-none-elf. Integration into
Hue's firmware compiler is separate; the existing firmware restrictions on
arbitrary foreign code remain intact.
