# Huge native virtual data stacks

On the verified Windows hosted target, source capacity can now describe the
entire 2 GiB reservation. This example reserves two regions, writes only small
prefixes and retains an earlier slice across appends. No heap, no 4 GiB binary
or physical backing. Freestanding targets still enforce their fixed-storage
limits. Large loops are separately constrained by the verifier's current
initialized-prefix proof capability.
