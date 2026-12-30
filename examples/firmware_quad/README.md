# Free-standing IEEE binary128

The fixture uses normal f128 literals, arithmetic, comparison, conversion to
and from f64, signed zero and NaN without a heap or operating-system provider.

Build:
  hue build examples/firmware_quad/main.hue --firmware x86_64-qemu --backend c --release --out quad.bin

Windows native toolchain on 2026-12-30 linked a 6,960-byte release image and
a 6,752-byte development image; boot emulation was not available locally.
The existing hosted arithmetic oracle separately verifies the audited
SoftFloat provider's numerical results.

The firmware compiler embeds the reviewed SoftFloat implementation when
building Hue itself. The exact bundled std::num::quad Hue declaration text
and its eight known externs are required. Other foreign code remains refused.
An adversarial minimal std override with quad.c replaced by #error still
produced an image with the exact original SHA-256, demonstrating the linked
provider was the embedded one. Changing the declaration text, declaring a
spoofed hue_quad_add outside the std module, or mixing a separate arbitrary
foreign call into the same program all failed the existing firmware foreign
code guard.
