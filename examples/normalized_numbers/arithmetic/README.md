# Normalized integer arithmetic

Ordinary unorm8 / unorm16 represent [0,1]; snorm8 / snorm16 represent
[-1,1]. All arithmetic stays in integer representation, with exact nearest
rounding (quotient ties to even). Product is closed over the format. Addition,
subtraction and division require the compiler to prove the normalized result
is representable and division has a nonzero denominator. For dynamic data,
checked_add/sub/div return Option; explicit saturating_add/sub clamp to the
domain. Signed raw minimum is the alternate -1 encoding and is canonicalized
for arithmetic and comparisons.

On Windows, an independent C oracle exhaustively checked all 65,536 ordered
pairs for each signed and unsigned 8-bit format (multiply, checked and
saturating add/sub, checked divide, signed comparison). An additional 200,000
seeded pairs for both 16-bit formats checked multiply and divide, plus edge
cases. Both C/Cranelift in development and release passed. Six invalid
arithmetic expressions were refused by the proof checker. The freestanding
fixture linked as a 671-byte image; QEMU execution was not available.
