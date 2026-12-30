# Perro-derived identity-rotation 3D transform chain

Extracted from `node_state_hotpaths.rs` (`build_chain_3d`, `chain_3d_cold_leaf`) and `Transform3D::compose` at Perro commit `e0953ad0947f1f66f50d3ea3c49463de867b9d97`. The source fixture has 256, 2,048 and 8,192 parent-linked nodes; local translations are `(i % 17)*0.25`, `(i % 11)*0.5`, `0.5`, identity rotation, unit scale. With those fixed rotation/scale conditions the translation component is sequential parent + local. Root is copied directly; every subsequent world position is cached. This benchmark extracts that **position-only computation and cached writes**, not full TRS normalization/quaternions, shear, dirty marking, arena traversal or complete runtime node overhead. It does not claim all transforms are translation-only.

Matched AoS layout `[Vec3;8192]` in a C-compatible struct, root position toggled by 0.5 each frame, no allocation. C and Rust checked implementation preserve addition ordering and write all world results. C driver validates exact output and untouched tail against independent double-precision additions on binary-fraction inputs (both pinned fixture and deterministic signed random cases). Count 0, small counts and 256/2048/8192 checked. Timed 500 frames per sample, seven paired rounds alternating C/candidate order. Each language runs in the same C driver process.

Run from the repo on x64 Windows with the built Hue CLI and bundled Clang, plus Rust's GNU target: `./benchmarks/systems/perro_chain/run-windows.ps1`. Build all candidates before timing. Override output directory and compiler paths with `-Output`, `-Hue`, `-Clang`.

## Baseline (December 28, 2026, Windows i9-9900K)

Plain floating record induction now proves `propagate` in five states and sixteen checked sites; wrapper four states/14 sites. No local trust or unchecked access. Native caller contract and C driver remain explicit foreign boundaries. Initial actual AoS native results, median microseconds per complete chain:

| Candidate | 256 | 2,048 | 8,192 |
|---|---:|---:|---:|
| Hue Cranelift | 0.881 | 7.501 | 30.702 |
| Paired C | 0.247 | 1.960 | 7.983 |
| Hue generated C | 0.247 | 1.965 | 7.985 |
| Paired C | 0.247 | 1.969 | 8.043 |
| Rust checked | 0.247 | 1.961 | 7.888 |
| Paired C | 0.247 | 1.965 | 7.920 |

All outputs match exactly. Cranelift materializes three stack records in each iteration and is roughly 3.8x slower; the optimization target is keeping the independent x/y/z components in a register, while preserving sequential additions along the chain.

After automatic packed prefix lowering (ordinary source unchanged), exact output oracle passed. Median 256/2048/8192 nodes: Hue Cranelift **0.248/1.968/7.899us**, paired C 0.247/1.965/7.882us. 8,192-node time improves 30.702 to 7.899us (3.89x), now effectively C and Rust parity. CLIF no stack slots or aggregate copies; one packed `fadd.f32x4` per nonroot node, exact 8+4-byte loads/stores for the 12-byte Vec3. The recurrence order is unchanged; native tests cover 2/3/4 fields, cancellation, sentinel after destination and nonmatching subtract expressions. This is the translation-only extracted kernel, not the engine's whole hierarchy update.
