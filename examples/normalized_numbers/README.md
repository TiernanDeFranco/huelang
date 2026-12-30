# Compact normalized number types

UNorm8/16 and SNorm8/16 use exactly 1 or 2 bytes of storage, respectively.
They supply raw-value conversion, f32 conversion rounded to nearest-even,
and checked vs explicit saturating conversion. Most-negative signed raw
patterns decode to -1; encoding -1 produces -127/-32767.
The checked example exercises all 256 UNorm8 raw round trips, NaN,
endpoints, out-of-range and tie values on both native backends/profiles.
No explicit C trust or allocation is involved.
