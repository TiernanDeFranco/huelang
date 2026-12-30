"""Differential test for the allocation-free native JSON converter.
Build a shared library from std/src/json/float.c, then pass its path here.
No dependencies outside Python's standard library.
"""
import ctypes as c
import random
import math
import struct
import sys
from fractions import Fraction

lib = c.CDLL(sys.argv[1])
f64, f32 = lib.hue_json_float64, lib.hue_json_float32
for fn in (f64, f32):
    fn.argtypes = [c.c_char_p, c.c_uint64, c.c_void_p]
    fn.restype = c.c_int32

def bits64(x):
    return struct.unpack("<Q", struct.pack("<d", x))[0]

def bits32(x):
    return struct.unpack("<I", struct.pack("<f", x))[0]

def exact32(s):
    x = abs(Fraction(s))
    sign = 0x80000000 if s.startswith("-") else 0
    # Compare with the exact overflow midpoint.
    if x >= Fraction(2**128 - 2**103):
        return 2, 0
    try:
        near = bits32(float(x))
    except OverflowError:
        near = 0x7f7fffff
    near = min(near, 0x7f7fffff)
    # Do not trust a binary64 -> binary32 conversion at a midpoint.
    # Compare neighboring binary32 values as exact rational distances.
    candidates = range(max(0, near - 1), min(0x7f7fffff, near + 1) + 1)
    def key(bits):
        value = struct.unpack("<f", struct.pack("<I", bits))[0]
        return abs(Fraction(value) - x), bits & 1
    return 0, sign | min(candidates, key=key)

rng = random.Random(4988)
cases = []
for _ in range(7000):
    d = rng.randint(1, 70)
    text = str(rng.randint(1, 9)) + "." + "".join(str(rng.randrange(10)) for _ in range(d)) + "e" + str(rng.randint(-500, 500))
    if rng.randrange(2):
        text = "-" + text
    cases.append(text)
cases.extend([
    "1." + "2" * 4080 + "e-320",
    "0." + "0" * 4080 + "1e4080",
    "2" + "4" * 4089 + "e-4413",
    "9" * 4090 + "e-4089",
    "1" + "0" * 4089 + "e-4089",
    "1.000000059604644775390625000000000000000001",
])

for i, text in enumerate(cases):
    b = text.encode()
    r64, r32 = c.c_uint64(), c.c_uint32()
    a = f64(b, len(b), c.byref(r64))
    d = f32(b, len(b), c.byref(r32))
    x = float(text)
    e64 = (0, bits64(x)) if math.isfinite(x) else (2, 0)
    e32 = exact32(text)
    assert (a, r64.value) == e64 and (d, r32.value) == e32, (
        i, text[:100], (a, r64.value), e64, (d, r32.value), e32
    )
print("PASS", len(cases), "decimal values, two precisions")
