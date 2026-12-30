# Hosted virtual data stack example

Two independently scoped 64 KiB logical arrays reserve a 2 GiB virtual address
range each on native Windows. Each begins with zero committed pages, commits
pages before writes, and releases the mapping at lexical scope exit. The
ordinary array capacity remains 1024 elements, and all bounds/lifetime proofs
remain mandatory. The example crosses a page boundary, retains a slice across
growth, mutates through it, verifies a second independent array, pops, and
repeats the function three times. No explicit allocation appears in Hue.

Both native backends and dev/release builds run the same source. Small or
freestanding locals still use bounded fixed backing; dynamic capacity and
shared region packing are not implemented yet.
