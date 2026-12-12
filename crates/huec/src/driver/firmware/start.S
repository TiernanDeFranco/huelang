/* QEMU enters Multiboot programs in 32-bit protected mode. */
.section .multiboot,"a",@progbits
.balign 4
.set mb_magic, 0x1badb002
.set mb_flags, 0x10000
header:
.long mb_magic, mb_flags, -(mb_magic + mb_flags)
.long header, __image_start, __image_end, __bss_end, _start

.section .text.boot,"ax",@progbits
.code32
.global _start
_start:
    cli
    cld
    movl $__bss_start, %edi
    movl $__bss_end, %ecx
    subl %edi, %ecx
    shrl $2, %ecx
    xorl %eax, %eax
    rep stosl

    movl $page_directory, %eax
    orl $3, %eax
    movl %eax, page_pdpt
    movl $page_pdpt, %eax
    orl $3, %eax
    movl %eax, page_pml4
    movl $0x83, page_directory /* first 2 MiB, present + writable + huge */

    movl $page_pml4, %eax
    movl %eax, %cr3
    movl %cr4, %eax
    orl $0x620, %eax /* PAE, OSFXSR, OSXMMEXCPT */
    movl %eax, %cr4
    movl $0xc0000080, %ecx /* EFER */
    rdmsr
    orl $0x100, %eax /* long-mode enable */
    wrmsr
    lgdt boot_gdt_pointer
    movl %cr0, %eax
    andl $0xfffffff3, %eax /* clear EM and TS */
    orl $0x80000002, %eax /* paging and MP */
    movl %eax, %cr0
    ljmp $8, $long_mode

.balign 8
boot_gdt:
    .quad 0
    .quad 0x00af9a000000ffff
    .quad 0x00cf92000000ffff
boot_gdt_end:
boot_gdt_pointer:
    .word boot_gdt_end - boot_gdt - 1
    .long boot_gdt

.code64
long_mode:
    movw $16, %ax
    movw %ax, %ds
    movw %ax, %es
    movw %ax, %ss
    xorw %ax, %ax
    movw %ax, %fs
    movw %ax, %gs
    leaq stack_top(%rip), %rsp
    fninit
    callq main
    testl %eax, %eax
    jne abort
    leaq passed(%rip), %rsi
    xorl %ebx, %ebx
    jmp finish

/* Also the abort hook used by checked C lowering. */
.global abort
abort:
    leaq failed(%rip), %rsi
    movl $1, %ebx

finish:
    movw $0x3fb, %dx
    movb $0x80, %al
    outb %al, %dx
    movw $0x3f8, %dx
    movb $1, %al
    outb %al, %dx
    movw $0x3f9, %dx
    xorl %eax, %eax
    outb %al, %dx
    movw $0x3fb, %dx
    movb $3, %al
    outb %al, %dx

serial_next:
    lodsb
    testb %al, %al
    jz emulator_exit
    movb %al, %cl
    movw $0x3fd, %dx
serial_wait:
    inb %dx, %al
    testb $0x20, %al
    jz serial_wait
    movw $0x3f8, %dx
    movb %cl, %al
    outb %al, %dx
    jmp serial_next

emulator_exit:
    movw $0xf4, %dx
    movl %ebx, %eax
    outl %eax, %dx
    cli
halt_forever:
    hlt
    jmp halt_forever

.section .rodata.boot,"a",@progbits
passed: .asciz "HUE BOOT OK\n"
failed: .asciz "HUE BOOT FAIL\n"

.section .bss.boot,"aw",@nobits
.balign 4096
page_pml4: .skip 4096
page_pdpt: .skip 4096
page_directory: .skip 4096
.balign 16
.skip HUE_BOOT_STACK_BYTES
stack_top:
