# Reduced precision floating formats

F16 is IEEE binary16; BF16 is bfloat16; F8E5M2 has infinities and NaNs;
F8E4M3FN uses its finite-only encoding and explicit saturating overflow.
Conversion from f64 is bit-exact nearest-even, including subnormals, signed
zero and NaNs (canonicalized). Arithmetic methods calculate using f64 and
requantize; the arithmetic path has not yet been exhaustively tested.
This implementation is allocation-free and uses no trusted C. All native
profiles passed, and a freestanding x86_64-qemu image linked.
