# True binary128

F128 is 16 bytes of IEEE binary128 stored in two u64 words. Its hosted
arithmetic uses the selected native compiler runtime's real __float128
operations, with an ordinary two-word C ABI, not long double or double-double.
The provider refuses targets without a 16-byte binary128 representation.
Windows C and Cranelift dev/release passed both the basic fixture and 37
independent exact-rational oracle cases (add/sub/mul/div, finite boundaries,
subnormals, overflow). Native arithmetic is a trusted C boundary; a portable
freestanding provider and primitive compiler syntax remain future work.
