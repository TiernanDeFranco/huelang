# Explicit packed8 resident GPU maps (Metal)

Use the ordinary generic resident allocation and transfer APIs with `u8` or
`i8`, then opt in with `#resident::prepare_packed8_fn[device,fn,width,&mut status]`.
Unlike native 16/32/64-bit profiles, HGM5 uses verified, explicitly widened
32-bit GPU arithmetic and stores four logical bytes per u32 physical word.
No native int8 arithmetic, CPU shader fallback, or arbitrary native int8
capability is claimed. One invocation owns exactly one complete output word;
logical indices remain the original byte indices. Partial-word writes preserve
all bytes beyond the requested prefix. The workgroup width counts physical
words, not logical elements.

A 257-element buffer is 260 actual Metal bytes. Packed storage is zeroed once
when allocated so padding and uninitialized physical words are defined; its
logical initialized prefix remains zero until upload or successful dispatch.
Explicit upload/download each copy only n logical bytes. Intermediate GPU
dispatches require no CPU transfer, pack/unpack loop, or CPU fallback.
Apple7+ unified-memory Metal and successful native pipeline creation are
required. Other backends and unsupported operations refuse preparation.

The independent fixture enumerates all 256 byte values plus a tail and checks
wrapping, signed extrema, checked shifts, exact index semantics and three
resident dispatches. It verifies partial counts 0,1,3,4,5 and full257 against
an already initialized output, plus exact kinds, device identity, alias,
capacity and initialized-prefix guards. No floating-point or 128-bit expansion
is claimed.
