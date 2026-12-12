# Custom pool growth and identity

The primary policy permits two live slots. The secondary permits only one
eight-byte object. The example fills a primary array, occupies its remaining
slot, and proves a refused growth leaves the original view valid. After
releasing the extra object, growth requested inside a secondary scope must
still use the primary issuer. Destruction inside that same scope restores the
primary pool while the secondary object stays live.

    hue check examples/custom_slot_growth
    hue build examples/custom_slot_growth --backend c --out slots.exe
    hue build examples/custom_slot_growth --backend cranelift --out slots.exe

The test uses bounded growth inside compiler-reserved static storage. It does
not require a hosted allocator, though the commands above build native hosted
executables to exercise the two backend paths.
