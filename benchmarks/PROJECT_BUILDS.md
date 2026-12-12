# Root project builds

Measured a 6,097-line project with two telemetry libraries and one executable on Windows x64. The earlier layout used three manifests. The unified layout used one root manifest and the same Hue source. Both snapshots used unoptimized compiler binaries and the Cranelift release backend. Nine alternating samples per mode followed two warm-ups. Each native executable returned the expected result.

| Build | Earlier layout | Root manifest | Root-manifest verification | Proof hits |
| --- | ---: | ---: | ---: | ---: |
| Clean | 738 ms | 688 ms | 15.7 ms | 0 / 613 |
| Warm | 928 ms | 901 ms | 0.7 ms | 613 / 613 |
| Edit one function body | 954 ms | 931 ms | 0.9 ms | 612 / 613 |

Whole-build timings include CLI startup, verification, native code generation and linking. Graph discovery was about 2.4–2.5 ms in both layouts. Both emitted 613 planned functions and 52,736-byte executables. Proof reuse cut the verification phase, while snapshot handling and proof-cache bookkeeping made the warm full native builds slower than clean builds on this workload. Native code generation and linking still run on each build.

## Parallel package builds

Measured a 24,351-line Windows x64 project with four independent executable packages and a fifth executable that depends on all four. Each build used clean proofs and Cranelift release code generation. The current compiler alternated one and four jobs across five measured samples per setting after a warm-up. The earlier sequential CLI was measured separately across six samples with `--jobs 4`.

| CLI and worker budget | Median total build time |
| --- | ---: |
| Earlier sequential CLI, four jobs | 5.24 s |
| Current CLI, one job | 5.53 s |
| Current CLI, four jobs | 3.41 s |

Four jobs cut total build time by 38% against one job on the current compiler. All five executables kept their file sizes and returned the expected results. The last executable spent about 2.06 seconds in Cranelift code generation with either budget. That package waits for the four prerequisite builds, and each target's Cranelift emission is serial.
