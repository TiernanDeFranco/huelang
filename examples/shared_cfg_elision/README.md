# Proof-directed shared ownership across control flow

The original owner remains alive while the shared temporary is borrowed in
either arm of a branch and again at the join. Hue checks the program and
proves the payload's lifetime before native lowering replaces the temporary
strong handle with a borrow. The existing fallible allocation and final
owner release stay intact.

The example runs both branches. The native test also changes the owner
mode to Atomic and injects refusal into the first or second allocation.
On success both allocations are released exactly once; on refusal each
successful allocation is released exactly once.

    hue verify examples/shared_cfg_elision/main.hue --audit --deny-trust --deny-unchecked
    hue build examples/shared_cfg_elision/main.hue --backend cranelift
    hue build examples/shared_cfg_elision/main.hue --backend c

The existing counted representation is not yet implemented for escaped
owners, overlapping temporaries, observers or an owner dropped before its
temporary. The widening does not introduce a new allocation or claim
every reference-count operation is elidable.
