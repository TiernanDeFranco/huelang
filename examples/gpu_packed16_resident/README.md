# Packed native 16-bit resident GPU map (Metal)

Same generic resident API; choose `u16` or `i16` in
`#resident::allocate[T,device,capacity,&mut status]` and prepare an ordinary
verified `(T,u32)->T` function. Both resident GPU input/output buffers are
actual native two-byte scalar arrays with separate element storage; no
32-bit carrier expansion, CPU packing loop or competing subword writes.
The checked HGM3 resident layout is separate from the existing HGM2
synchronous convenience map (which retains its four-byte carrier).

Supported on the conservative unified-memory Metal Apple7+ GPU profile
with successful native compiler and pipeline creation. Unsupported devices
reject allocation/preparation with no fallback. Resident storage_bytes reports
actual Metal buffer logical byte length. It is not physical VRAM usage.
For 65,537 logical elements per buffer, that length is 131,074 bytes.
Explicit upload/download copy exactly two bytes per element; intermediate
resident dispatches make no CPU copies.

The example's independent C fixture oracle enumerates all 65,536 raw values
plus an odd tail for u16 and i16, verifies every output after three actual
GPU dispatches, and checks capacity, exact kind, alias, cross-device,
initialized prefix, and refusal-before-write sentinels. GPU results never
come from the CPU oracle. No f16, BF16, FP8 or wider integer support is
claimed by this profile.
