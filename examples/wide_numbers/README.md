# Wide numerical values

The allocation-free standard-library U128 and I128 types use two concrete
64-bit limbs (16 bytes). Implemented wrapping and checked add/sub/mul,
comparison, logical shifts and bitwise operations on U128, signed two's
complement comparisons and checked arithmetic, and checked div/rem for both.
Division by zero and signed min/-1 return None. The division recurrence
processes sixteen-bit chunks. The oracle fixture contains 56 deterministic
Python big-integer cases including boundary and seeded random operands.
Both native backends, dev and release passed. These are nominal library
types, not new language primitive spellings or C ABI guarantees.
