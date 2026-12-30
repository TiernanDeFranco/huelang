# Native numeric C ABI

Wide integer and floating formats cross the C ABI as explicit storage records,
not platform-dependent compiler scalar extensions. U128, I128 and F128 have two
64-bit limbs, low then high (I128 wraps U128). The 16-bit and 8-bit formats
carry one raw integer field; every possible bit pattern is valid storage.
Header generation emits size, alignment and offset assertions.

The independent C oracle calls Hue exports that call C again with the same
values: all 65,536 patterns of each 16-bit format, all 256 patterns of each
8-bit format, and 4,096 patterns per wide format. Run with both C and Cranelift
in development and release. Identity tests intentionally preserve NaN payloads
and the alternate signed-normalized -1 encoding; arithmetic applies its
usual normalization/rounding separately.

This does not promise ABI compatibility with native C __int128, __float128,
_Float16, or vendor-specific GPU types. Native Windows x64 verified.
