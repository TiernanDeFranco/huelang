# Native 64-bit resident GPU maps (Metal)
Use the same generic resident API with `u64` or `i64` and an independently
verified ordinary `(T,u32)->T` function. HGM4 is a distinct, resident-only
native eight-byte scalar storage and arithmetic profile. No CPU fallback or
carrier expansion; unsupported backends fail compilation and unsupported
devices fail preparation or allocation. The conservative GPU gate requires
unified memory and Apple7+, plus successful native compute pipeline creation.

The fixture covers 65,537 deterministic high/low/mixed-bit values including
unsigned wrap, checked shifts, signed minimum/maximum, and three consecutive
GPU dispatches without host transfer. Its independent C oracle compares every
result. Each native buffer length is 524,296 bytes (8 bytes per element).
Transfer exactly 8 bytes per element for explicit upload/download. Existing
HGM1/2/3 and ordinary raw shaders are unchanged. This is not a promise about
64-bit hardware instruction throughput or 64-bit atomics, other GPU families,
convenience map transport, floating point, or other unimplemented operations.
