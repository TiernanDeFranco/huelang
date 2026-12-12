# Boot Hue on QEMU without an OS

This example uses the embedded preset, the named QEMU target, and a
caller-backed scratch buffer. From the example directory:

    hue check
    hue build
    qemu-system-x86_64 -display none -serial stdio -monitor none -no-reboot -device isa-debug-exit,iobase=0xf4,iosize=0x04 -kernel target/hue/dev/firmware_qemu.bin

Use `hue build --out firmware.bin` to choose a different output path, or
`hue build --json` to inspect the linked image and static RAM sizes.

The firmware prints HUE BOOT OK and the emulator exits with status 1.
A nonzero Hue return or a call to the firmware's `abort` prints HUE BOOT FAIL
and exits with status 3. These odd exit codes are assigned by QEMU's
isa-debug-exit device. Hardware faults are not handled; the simple startup
has no interrupt or hardware driver support. The target
is a QEMU x86-64 Multiboot image, not a PC image to flash to a physical disk.
