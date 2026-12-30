# Pretransformed clip-space perspective division

Extracts the strict component formula clip.xyz / clip.w from actual Perro
runtime/render/three_d.rs and graphics render_pass.rs at pinned commit
e0953ad0947f1f66f50d3ea3c49463de867b9d97. This synthetic CPU batch starts
with pretransformed clip coordinates and ends with NDC coordinates. It
is not a measurement of the full renderer, projection matrix, culling,
GPU shader, or whole game.

The private Hue kernel independently verifies lengths, complete view
separation and initialized reads/writes; the C bridge is a reviewed FFI
boundary. Division uses the original strict IEEE operation, not
reciprocal approximation or a reassociated multiply. The exact scalar
oracle covers all 19 boundary sizes, 5 variants, signed zero, zero
denominators, infinities, NaN classification, and untouched input/output
suffixes. The checked Rust equivalent uses an unsafe conversion only at
entry. Run run-windows.ps1 with the portable toolchain; compare matching
executables with adjacent perro_rotate/paired.py.

Five alternating native process pairs (25 samples per size):

| Vertices | Old Cranelift us | New Cranelift us | Paired optimized C us |
|---:|---:|---:|---:|
| 256 | 0.55135 | 0.32625 | 0.36685 |
| 2048 | 4.43325 | 2.60225 | 2.94960 |
| 8192 | 18.11365 | 10.66870 | 11.92570 |

At 8,192 the new packed fdiv path is 1.70x faster than old Cranelift
and 10.5% less time than the paired optimized C implementation. Checked
Rust used 7.508 us in a separate same-driver run, faster than Hue;
Hue C was 11.942 us. All pass the same exact oracle. This is a narrow
benchmark result, not a universal language or whole-engine claim.

General record-map division is additionally verified across 9 mode/field
combinations, 68 counts and 5 variants (3,060 cases per backend/profile),
including flat, transverse and in-place forms with both CPU targets.
The mixed-width projection fixture is separately exercised on both
backends and profiles.
