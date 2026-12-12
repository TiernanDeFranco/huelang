ENTRY(_start)
SECTIONS {
    . = 1M;
    __image_start = .;
    .multiboot : { KEEP(*(.multiboot)) }
    .text : { KEEP(*(.text.boot)) *(.text .text.*) }
    .rodata : { *(.rodata .rodata.*) }
    .data : { *(.data .data.*) *(.got .got.*) }
    __image_end = .;
    .bss (NOLOAD) : ALIGN(4096) {
        __bss_start = .;
        KEEP(*(.bss.boot)) *(.bss .bss.* COMMON)
        . = ALIGN(16);
        __bss_end = .;
    }
    /DISCARD/ : { *(.eh_frame .eh_frame_hdr .comment .note*) }
}
ASSERT(__bss_end <= 2M, "firmware exceeds the initial 2 MiB mapping")
