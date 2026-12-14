# Binary header: calculate the layout during the build

This is an example of compile-time evaluation and memory checking working
together. The fixed little-endian wire format is independent of the native
layout of the returned Hue record.

| Byte offset | Meaning |
| --- | --- |
| 0 | Kind, one byte |
| 1 | Padding, ignored |
| 2–3 | Flags, little-endian u16 |
| 4–7 | Sequence, little-endian u32 |

`header_layout` selects the wire alignments in one place. At each staged
`#wire_layout` call, Hue evaluates the offset calculation and checks the
alignment requirements. Changing the sequence alignment from 4 to 3 rejects
the source during compilation. The emitted decoder never calls `wire_layout`.

At runtime, `decode_header` accepts any slice with at least eight bytes and
returns `None` for shorter input. The checker uses that one decision for all
seven indexed byte reads. There is no per-field length check, native struct
cast, allocation, or runtime layout pass. The example checks every truncated
length, exactly eight bytes, trailing bytes, padding, byte order, and maximal
field values. It is a hand-written fixed-format decoder that uses staged
constants, not a general schema-to-decoder generator.

```text
hue verify examples/staged_binary_reader
hue run examples/staged_binary_reader --backend c
hue run examples/staged_binary_reader --backend cranelift
hue ir examples/staged_binary_reader --cranelift
hue verify examples/staged_binary_reader --repeat 25 --timings --json
cargo test --test staged_binary_reader
```

The tests also shorten the computed record size in a warm session. Hue
re-evaluates the changed staged helper and rejects the now-unproven final
read, just as it does in a cold session.
