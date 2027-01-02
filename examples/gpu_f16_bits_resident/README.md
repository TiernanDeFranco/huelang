# Explicit nominal F16 raw-bit resident GPU profile (Metal)

The actual standard `f16` type has C layout of one raw u16. Use
`#resident::allocate[f16,device,capacity,&mut status]`, ordinary generic
upload/download with F16 slices, and explicit
`#resident::prepare_f16_bits_fn[device,fn,width,&mut status]`.

HGM6 is a nominal F16 **storage and raw sign-flip** profile, not floating
arithmetic. The compiler admits exact standard F16 identity and ordinary
unary negation only; the exact standard operator and helper typed bodies
are structurally checked and independently verified before lowering
negation to a raw integer XOR. Custom lookalike types, arbitrary calls,
altered standard negation bodies, and F16 arithmetic are rejected.
NaNs (including payload and signed signaling encodings), infinity, zeros,
and subnormals are transferred bit-for-bit; negation flips only the sign.

Native Metal Apple7+ unified memory and successful pipeline creation are
required. Actual buffer stride is 2 bytes and logical element index is
unchanged. Explicit transfer copies 2 bytes per logical element; no
CPU intermediary or runtime shader fallback is used. This profile makes
no native hardware half-arithmetic, F16 add/sub/mul/div or 128-bit claim.

The independent fixture enumerates 65,536 raw patterns plus an odd
tail, checks precise partial-prefix preservation and repeats actual
resident dispatches using both identity and negation.
