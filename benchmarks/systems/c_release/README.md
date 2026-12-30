# C release performance: first measured step

Run the Windows x64 suite with two independently built Hue tools using the
same std snapshot and bundled Clang. No FMA/fast-math or memory-safety
relaxation is used. The C harness is an explicit trusted boundary; the Hue
compute functions are verified. The harness validates the full arrays and
the independent integer results after each timed batch. It runs each
implementation through a volatile function pointer, rotates arm order, and
excludes setup and process creation from native timing.

    python -B benchmarks/systems/c_release/compare.py --baseline OLD_HUE --candidate NEW_HUE --out target/c-release --runs 3
    python -B benchmarks/systems/c_release/edit_builds.py NEW_HUE --out target/edit-latency --runs 3

## Windows i9-9900K, December 27, 2026

Both host compilers were development-profile Rust builds, but emitted the
native programs with release settings. The original Windows binary was a
snapshot taken while other verifier work was active. This is not an
exact same-source compiler build for that original comparison; the second
comparison isolates the backend change with the separately saved inline-only
candidate. The machine was under intermittent concurrent compiler load.

First comparison, pooled medians from 27 within-process samples per
implementation (ns per call/update):

| Workload | Old Hue C | Inline-enabled Hue C | Matched C in candidate |
| --- | ---: | ---: | ---: |
| Integer transform, 64 steps | 48.746 | 47.720 | 48.757 |
| XOR frame, 4,096 u32 | 378.312 | 345.653 | 335.566 |
| Particle, 4,096 updates | 947.737 | 565.131 | 585.837 |

The particle control used matching structure-of-arrays storage, 8 floats per
particle; only position and speed are hot. The candidate's C array-of-structs
control was 2,865.119 ns, so the column layout was about 5x faster on this
specific pass. This is a representation benefit, not a claim that Hue's code
generator beats an equivalently laid-out C program. C can write either
representation. The fixed-frame C control has no helper call and no
handwritten alias assumption. The ordinary Hue release profile now allows
Clang to inline generated Hue helpers; foreign C and external tools retain
their former flags. Integer and particle binaries were unchanged at 12,800
and 13,312 bytes, respectively. The audit had 329 and 12 proven obligations,
respectively, zero unchecked sites and zero terminating runtime checks; the
trusted FFI boundaries are retained.

Second comparison, held inlining constant and changed only verified output
alias facts. In the fixed particle update, inline-only and proof-fact
forwarding emit byte-identical instructions for the entire exported
`hue_update` function, including SIMD and loop control. Clang already knew
the two columns were distinct after inlining. Pooled particle timing was
447.344 ns (inline-only) vs 535.544 ns (with restricted output); the
same-layout C controls moved from 415.369 to 464.306 ns, respectively.
There is no evidence of an additional speedup or code regression in this
kernel from restrict. General arbitrary references are **not** marked
restricted. Only the exact strict SIMD body and independently verified
full-view disjointness facts qualify (by-value array inputs are separate by
construction). Existing overlap rejection tests and valid overlapping
ordinary references exercise both sides.

Do not extrapolate to whole engines, other targets, or large build workloads.
Future experiments should vary dynamic view extents and specialize only
facts that dominate the actual accesses, measure validation-inclusive
and reuse-only costs on sparse/packed structures, and compare matched
and idiomatic C representations separately.

## Development backend latency with the shared cache

The script builds the multi-file inline-buffer example twice, edits the
implementation and its independent output oracle, then undoes the edit.
Each arm uses its own clean cache, fresh compiler processes, and checks
exit code after every build. Three pairs, no release flag for generated code.
For a more realistic host compiler comparison, repeat using the existing
optimized Windows CLI from the moving-tail proof milestone (compiler build
`c527c50129844942ec4b4f939b741ddbc4269d193e98e4c72bd736739ecee3a1`,
not the new candidate). Median wall ms:

| Case | C | Cranelift |
| --- | ---: | ---: |
| Cold | 564 | 186 |
| Unchanged | 455 | 149 |
| Edit | 558 | 136 |
| Undo | 566 | 248 |

Both cache implementations hit on unchanged and undo. C must preprocess
and fingerprint its bundled toolchain; Cranelift's warm codegen returned
zero milliseconds on hits. The unoptimized host candidate did much worse
on the C cache (8–10.5 s), reflecting the cost of scanning/hashing its
134.8 MB native tools, not generated program execution. The release host
control is more representative. This is one small example, not a
large-project scalability claim. Keeping Cranelift as the default dev backend is supported by these measurements.
The subsequent direct-backend work retains Cranelift as the default in both
profiles on supported hosts; optimized C remains selectable.

## Direct Cranelift follow-up

    python -B benchmarks/systems/c_release/compare.py --baseline OLD_HUE --candidate NEW_HUE --baseline-backend cranelift --candidate-backend cranelift --out target/direct-comparison --runs 3

Same machine, same C harness, same source fixtures and same std snapshot.
The before/after compiler snapshots were development-profile host builds from
the isolated branch; both emitted release code. Each result aggregates 27
samples. The machine was intermittently busy; comparisons between C and
Hue in each executable are more useful than absolute cross-session numbers.

| Workload | Prior Cranelift (ns) | New Cranelift (ns) | C control in new executable (ns) |
| --- | ---: | ---: | ---: |
| 4,096-word XOR frame | 4,084.923 | 439.262 | 363.665 |
| 4,096-particle f32 add | 1,447.706 | 621.500 | 535.331 |
| 64-step integer transform | 63.379 | 65.947 | 48.863 |

The frame improves 9.3x (an earlier run with only the bitwise change
measured 5,988.716 to 496.460 ns, roughly 12x). The particle update
improves 2.3x through four-group release unrolling of the explicit f32
SIMD loop. Relative to matched C columns, both are still slower; ordinary
C row layout measured 2,883.844 ns in the last particle run. The same-size
binaries remained 13,312 bytes. The bitwise transform is automatic on
independently verified exact loop shapes and does not require a directive.
Disassembly of the original frame function shows one scalar XOR per loop
step; the new version uses four unaligned packed XMM XOR operations per
16 elements, a single-vector tail, and a scalar remainder. It has no
runtime alias or bounds checks beyond these loop limit branches.
The f32 operation preserves independent additions, including tails; no
reassociation or contraction is introduced.

Native fixture `tests/pass/direct_bitwise_map.hue` tests all lengths 0–65,
all unsigned widths, AND, OR, XOR, multiple nontrivial masks, offset views
and unchanged sentinels; f32 checks all lengths as well. Five pure kernels
verify independently; only the C test interop boundary is conditional.
The test suite checks vector loads in release IR, absence in dev and in a
different nested-operation loop, and executes the same corpus with both
native backends in both profiles.

## Automatic float loops, bounded leaf inlining, fresh aggregate results

    python -B benchmarks/systems/c_release/compare.py --baseline OLD_HUE --candidate NEW_HUE --baseline-backend cranelift --candidate-backend cranelift --out target/inline --cases calls particle_auto --runs 3 --build-runs 5
    python -B benchmarks/systems/c_release/pure_builds.py --baseline OLD_HUE --candidate NEW_HUE --out target/pure-builds --runs 9

The old and new Cranelift tools were snapshots of the same isolated branch
immediately before and after this optimization pass, both development host
builds with the same std and native toolchain. Both emit release executables.
Median of 27 native samples, ns/op; all outputs checked against an independent
C calculation or the entire particle buffers:

| Workload | Prior Hue | New Hue | C control in new executable |
| --- | ---: | ---: | ---: |
| Ordinary verified f32 columns, no SIMD directive, 4,096 particles | 5,857.669 | 697.487 | 632.194 |
| 64 repeated calls to small scalar helper | 186.264 | 101.029 | 72.814 |
| Construct/consume 256-byte record | 92.647 | 26.598 | 8.993 |

The unchanged row-oriented C particle control was 3,286.475 ns. The
optimized same-layout C control is still faster in each case; the results
do not claim language-wide superiority. Source-level float runtime
semantics/rounding are unchanged. The direct backend converts the exact
verified full-view-disjoint float loop without a SIMD directive, inlines
small pure scalar leaves, and initializes fresh pointer-free aggregate
storage directly. The aggregate case no longer allocates any temporary
stack slot or calls memmove in its constructor: the caller has only one
record slot, compared with two previously. The helper call disappears from
release IR but is preserved in development. Argument snapshots and
ordinary overlapping assignments stay unchanged. The C reference
aggregate implementation is still faster; further scalarization and
cross-call specialization may help.

The calls and auto-particle release images were 12,288 (previously 12,800)
and 13,312 bytes (unchanged), respectively. The C harness is a reviewed
foreign boundary; audit reports zero unchecked sites or hidden checks.

The first compile measurements were noisy under concurrent native/Cargo
builds. A second nine-pair run on two entirely Hue projects, fresh processes
and clean builds with rotating adjacent old/new order, found the median
paired **new / old wall ratio** of 1.002 (inline_buffer) and 0.846
(sparse_store). The paired machine-code generation ratios were 0.885 and
0.947, respectively. Lowering ratios were 1.064 and 1.156; that is only a
small fraction of whole-build time. Linked sizes unchanged at 10,240 and
14,336 bytes. The first, less controlled sparse-store run showed a large
wall-time increase alongside a similar linker/verifier increase; do not
claim a large-project compile win or regression from this loaded machine.
The paired control does not indicate a meaningful compile-time overhead
on these small programs. Retain the bounded inlining budget and benchmark
larger call graphs before expanding it.

### Fresh by-value argument forwarding (2026-12-27)

`arg_forward` uses the same independently checked C comparison as `calls`,
but constructs a 256-byte record directly as the argument to a private
by-value checksum rather than borrowing a previously constructed local.
Compare old/new Cranelift release builds using `compare.py --cases arg_forward`
with `--baseline-backend cranelift --candidate-backend cranelift`.

On the Windows i9-9900K, five randomized executions (45 samples per
compiler), with five clean builds, gave 28.424 -> 17.782 ns per call
(37.4% lower), versus the matching C median 6.009 ns. The scalar helper
control was 63.786 -> 64.329 ns. Both binaries were 12,288 bytes; clean
wall time was 569.30 -> 555.41 ms, with foreign C compilation dominating.
Disassembly of `hue_aggregate` shows stack subtraction 0x240 -> 0x130 and
removal of the 256-byte copy call. The C oracle independently checks
4,096 inputs and compares runtime digests. Results are local, workload-
specific and not a general C parity claim. The tests also exercise alias
mutation during argument evaluation and inside the callee, preserving
source value semantics. No new unchecked or terminating checks.

### Fixed field projection and inlining (2026-12-27)

`projected` reads three constant array indices from an existing 256-byte
value passed to a private pure checksum. Compare the two Cranelift release
versions with `compare.py --cases projected --baseline-backend cranelift
--candidate-backend cranelift` and the old/new CLI paths. The optimized C
oracle is independently compared on 4,096 inputs and runtime digests.
Five randomized executions (45 samples per compiler) on i9-9900K measured
28.031 -> 17.268 ns (38.4% lower) versus matching C 5.996 ns. The scalar
helper control was 63.053 -> 63.736 ns. Both binaries remained 12,288
bytes. Five clean builds had median wall times 542.43 -> 540.06 ms with
foreign compilation dominating, not a general compiler-speed claim.
The exported function's disassembly shows native stack subtraction
576 -> 304 bytes and three selected scalar reads; the 256-byte copy and
private callee call are gone. A constructor still materializes the record.
The 79 focused tests cover native parity and source snapshot semantics.

### Pure constructor / projected scalar fusion (2026-12-27)

`fused` uses an immediately consumed 256-byte record and three fixed fields.
The optimized C comparison explicitly marks its constructor and checksum
`always_inline`, counteracting the foreign-unit no-inline option; this gives
C a comparable opportunity to eliminate the record. Five randomized
executions (45 samples per CLI) on i9-9900K measured Hue 17.293 -> 1.677 ns
(90.3% lower, 10.3x faster) versus corresponding optimized C 1.435 ns.
The previous no-inline control gave Hue 17.291 -> 1.434 ns versus C
5.997 ns, but is not a fair claim of C superiority. The final comparison
used 11,776-byte binaries; median clean builds 538.93 -> 554.40 ms
(foreign compile dominates; no compile speedup claimed). The exported Hue
function went from a 304-byte stack frame, construction call, and three
loads to three register arithmetic instructions and return; no aggregate
slot, call or memory traffic. 309 focused tests passed, including unused
effectful constructor arguments and a side-effecting constructor fallback.

### Straight-line scalar inlining (2026-12-27)

`straight` exercises a 64-step dependent loop whose helper now contains
multiple local scalar assignments. Compare old/new Cranelift builds with
`compare.py --cases straight --baseline-backend cranelift --candidate-backend
cranelift`. Five randomized executions (45 samples per CLI) on i9-9900K
measured 98.428 -> 63.644 ns (35.3% lower); same C kernel 66.267 ns.
That measured near parity does not establish a general advantage. Machine
code removed the helper call inside the loop and shrank the stack frame
48 -> 16 bytes. The aggregate control stayed 17.776 -> 17.736 ns. Both
binaries were 12,288 bytes; clean mixed builds were 541.58 -> 539.00 ms.
Separate five paired pure-Hue cold builds measured median new/old wall
ratios 1.008 (inline_buffer), 1.031 (sparse_store) and machine codegen 1.007
for both; binary sizes unchanged. Small overhead/noise remains measurable.
310 focused tests passed, including argument mutation ordering.

### Strict same-lane float maps (2026-12-27)

`float_maps` checks addition, subtraction and scaling for both 32- and
64-bit floats with offsets 0..3 and lengths 0..65, six factors and finite,
signed-zero, subnormal, infinity and NaN inputs; a reversed subtraction
control retains scalar code. All four native mode combinations passed.
Non-NaN results and untouched elements are compared bitwise, while touched
NaNs compare classification, not payload. The timed comparison repeatedly
scales 4,096 same-layout values by -1.0, checks complete final arrays, and
compares the independently compiled C loop. Three randomized executions
(27 samples per compiler), i9-9900K:

- f32: 2,973.150 -> 352.294 ns (8.44x); C 331.025 ns.
- f64: 2,996.381 -> 705.913 ns (4.24x); C 672.131 ns.

Native disassembly of the actual Hue callees contains `mulps`/`mulpd`,
unaligned vector moves and scalar tail multiplies, whereas the old callees
were scalar. No reassociation, contraction, new runtime check or CPU feature
requirement. Mixed clean build median 579.80 -> 590.09 ms; binary size
14,336 -> 15,360 bytes because scalar and vector paths coexist. 312 focused
tests passed, including native C/Cranelift parity. No general C dominance
claim.

### Parallel full-content native-tool fingerprint (2026-12-27)

`fingerprint_cache.py` compares matching Windows host CLIs built with
BLAKE3 optimized (`profile.dev.package.blake3.opt-level=3`), otherwise dev,
using the bundled compiler and two jobs. This is not a release-host claim.
Four randomized paired runs on i9-9900K completed the same inline-buffer
workload and independently executed the result at every phase. Median
wall times, old -> new: cold 414.31 -> 360.34 ms; relocated unchanged
296.10 -> 238.17 ms; edit 343.73 -> 320.39 ms; undo 286.26 -> 247.11 ms.
Paired median wall ratios 0.871/0.836/0.932/0.849. Corresponding C phase
ratios 0.782/0.736/0.822/0.726; exact cache hits on relocated and undo
remained one, and binaries remained 55,808 bytes. Every hash includes the
full content of all selected native tools. No time-only fingerprint cache
or extra persistent tool state is introduced.
39 focused CLI and installed/shared-cache tests passed, including same-size
DLL changes, rename invalidation and serial/parallel key identity.

### Concurrent cache reads and crash staging recovery (2026-12-27)

Two regression fixtures each inject an 8 MiB abandoned reserved staging
file, a corrupt object, a similarly named legacy file and a same-prefix
directory. Both caches reclaim the 8 MiB at the next exclusive publication,
repair the object, accept simultaneous shared reader locks and preserve
unrecognized files/directories. C publication now reads source object bytes
once instead of twice; checksums cover the same key and full payload.
Three paired `fingerprint_cache.py` runs after this change with two jobs
and optimized BLAKE3 host profile gave median wall ratios 0.931 cold,
0.982 relocated, 0.976 edit, 0.981 undo; exact cache hits and 55,808-byte
output unchanged. Small timing differences are not a speedup claim. 270
focused lib/CLI/shared-cache tests passed, including contention, corruption,
installed cache and policy invalidation.
