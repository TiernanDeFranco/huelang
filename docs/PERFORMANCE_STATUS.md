# Hue performance status (Dec 28, 2026)

This is a concise handoff for the isolated Windows worktree, not a claim
that every systems language feature is complete. Detailed evidence and
latest test counts: [performance roadmap](PERFORMANCE_ROADMAP.md) and
[systems report](../benchmarks/systems/REPORT.md).

## Direction

C-level control and proof-first checks remain the language contract. Use
Cranelift by default on supported hosted x64 systems; C remains a portable
backend and an important optimized reference. No verified check, alias
constraint or arithmetic rule has been disabled to make benchmarks faster.
Unadmitted operations keep correct ordinary lowering.

| Approved track | Verified progress and remaining work |
|---|---|
| Zero-copy | Fresh aggregate construction and result destinations, verified snapshot projection, in-place exact record updates. Continue measuring broader data layout and real workloads. |
| Inlining | Bounded verified leaf/direct constructor fusion with exact argument evaluation and effect gates. More complex effectful code retains original calls. |
| SIMD | Stable portable numeric Simd/Mask across 1-64 lanes with exact tails and broad scalar oracles; automatic proof-directed record/maps/filter and strict arithmetic. True borrowed vector-slice reinterpretation is not promised; exact chunk transfers avoid padding, alignment and C aliasing problems. Native x64 vector width is presently 128 bits, so optimized AVX2 C can remain faster. |
| Build cache | Shared host-local content-addressed proof/native/C artifacts across checkouts, strict compiler/source/target/dependency invalidation, deterministic bounded worker counts. Windows default cache is `%LOCALAPPDATA%/Hue/cache`; installed std is versioned separately. |
| Disk and memory | Bounded proof snapshots, bounded object/function artifact stores; no extra native copies on exact hits. Large graph warm cache about 4.34 MB, process around 157 MB peak in measured fixtures. |
| Compiler throughput | Parallel body/type work, independent proof fingerprint layers, native function codegen, exact buffered and parallel object keys. Remaining serial lowering, snapshot decode and proof-cache phase costs are measured. |
| Systems validation | Independent C/Rust and Hue native oracles on synthetic Perro-like node transform/query kernels, separate ECS sparse data, FFI, freestanding and portable SIMD API. Not an actual Perro port or whole-engine speed claim. |

## Examples of measured native release wins

Same workload before/after Hue improvements, with optimized C reference
where available: unsigned byte flags 47.43 -> .719 us (C .431 us), u16
47.20 -> 1.735 us (C 1.077 us), u64 25.88 -> 6.83 us (C 4.62 us),
checked u32 quantized arithmetic 43.35 -> 4.81 us (C 2.35 us), float array
maps ~8.4x/4.2x over early scalar baseline and near tuned C. Perro-derived
spatial query improves from ~352 to ~210 us on the tested 20k-node fixture,
though expert wider AVX2 C still wins. These are narrow, exact benchmarks,
not a blanket claim that Hue beats C or Rust.

## Standard library growth

Simulated normal installed library with 1,024 additional unused modules
(16,384 functions) keeps the app exactly 9,216 bytes, 2 reachable native
functions and 10 checked functions. Warm build ~60 -> 61 ms; cache 6,041
bytes unchanged. Importing one module containing 4,096 functions still
emits the same 9,216-byte binary, but all declarations in that selected
module are checked, costing ~140ms warm. Keep std fine-grained. Custom
replacement std intentionally takes a conservative full-discovery route.

## Compiler latency

4,353-function unique scene graph: later paired releases reduce object-key
hashing from ~67ms to ~10ms using exact byte batching and canonical bounded
parallel fingerprints; matched warm build 348 -> 331ms in the last key
experiment, edited 533 -> 496ms. Full native codegen/proofs still run
when required. Clean builds and small cases have more variance. Additional
snapshot read and native lowering optimization proceeds from measured
phase timings, not assumptions.

## Integration

All performance changes are local scoped commits in the isolated Windows
performance worktree, not pushed or merged into the other active Hue
checkout. Review the latest branch history and reconcile with concurrent
proof/ABI work before merging. Do not replace the other checkout or drop
its changes. Keep a baseline release executable for paired measurements.

Latest complete gate: **538 regression tests passed** including shared
cache concurrency, exact serial/parallel key and typed snapshot duplicate
validation. Large proof read 14.85 -> 12.20ms and edited graph
503 -> 488ms in the matched snapshot experiment. Clone-free runtime traversal reduces large clean lowering 78.51 -> 72.00ms. See the report
for measurement limits. This status is a dated checkpoint, not a live log.

Expanded repository-wide audit (after the 538-test performance gate): 1,359 unique tests passed in the full no-fail-fast sweep. Nine opt-in HUELIB/APE tests require external three-platform score fixtures and Cosmopolitan tooling not available here. Two tests still assumed the old project-local C/proof cache; both now explicitly exercise an isolated shared cache and retain the original cold/warm, header-edit, package-edit and clean-build assertions. Those two and all three trait-growth tests passed when rerun (the latter needed a 16 MiB Rust debug test-thread stack). Total unique passed: **1,364**, with nine external-fixture tests still not run successfully. This is Windows evidence; not a claim of cross-target verification.

Latest affected regression gate: **585 tests passed** after moving local native body preparation into bounded parallel workers. Large graph planning 29.27 -> 20.41 ms, warm wall 328.25 -> 316.76 ms. Serial/parallel exact code and relocation equality also tested on combined generic, trait and conditional-trust fixture; workspace-level proof checks remain serial where required.

Latest full available Windows repository gate: **1,367 passed, zero failed**, across 139 test targets, with precisely nine named external fixture-dependent cases filtered because the three-platform score/Cosmopolitan fixtures are unavailable. The two-view position-history body independently verifies in five states without local trust/unchecked; eight native execution configurations pass. The fixed two-slot induction proof invalidates all affected backing-root read facts, requires ordinary initialized storage and distinct backing roots for two writes, and still checks every instruction on an arbitrary iteration and back edge. No initialization shortcut is extended to two output arrays.

Exact 8/12/16-byte immutable snapshot register storage now preserves all bytes without reading past the original record. A guard-page C oracle passed both backends, dev/release and baseline/native CPU. Matched position-history loop at 8,192 nodes: 30.340 -> 20.054 us (33.9% lower), paired C stable at about 9.97 us. The remaining 2x gap justifies separate constructor and vector-loop experiments.

Latest affected Windows regression gate: 590 passed, zero failed (565 focused/broad plus 25 shared-cache tests), including the new exact-width IR and native guard-page tests.

Direct unpadded scalar-record stores evaluate the complete RHS in source order before touching the destination, removing the constructor temporary only when every byte is covered by scalar fields. Padded records retain the fallback. Matched history 19.943 -> 14.549 us (27% lower) with paired C 9.866 -> 10.049 us; no explicit stack slot remains. Verified eight native execution configurations including alias swap and effect ordering. Latest affected gate: 592 tests passed, zero failed (567 plus 25 shared-cache tests).

Independently verified two-output history loops now lower complete groups of 2/3/4-field float records to packed x64 operations, with exact scalar tails, full disjointness/equal-length requirements, no extra proof assumptions, and bit-preserving inactive fields. Matched 8,192-node history 14.362 -> 8.238 us; C 9.855 -> 9.859 us, so this particular candidate is 16.4% below same-process optimized C latency. All 120 guarded configurations and two fallback executions passed; latest affected gate **594 tests passed, zero failed** (569 plus 25 shared cache).

Equal-count installed-library experiment: adding 4,096 functions across 512 unrelated modules leaves five checked functions, two emitted bodies, a 9,216-byte executable and 2,803-byte Cranelift cache. Warm build 59.91 -> 59.45ms. Same functions in the imported primitive module require 4,101 checks and about 2.30MB cache; warm build 136.27ms. Cross-worktree all proofs hit and the one-body edit invalidates exactly one. Fresh in-process memory-only versus private disk controls are separately measured; dense still costs more than tiny project. See REPORT.md.

Process-local std snapshot relocation now retains one exact alternate identifier layout, bounded to 8,192 lazily rebased reports, and computes direct identity once per independently matched source/settings/heap layout. Matched 4,100-report app switches: cache phase A 19.647 -> 13.839ms, B 15.197 -> 13.652; wall 92.861 -> 86.254ms and 87.631 -> 85.947ms. Exact fresh report/diagnostic comparisons passed; canonical and relocated counts are separately reported. Latest affected gate including std library, shared proof cache and native execution: **605 passed, zero failed** (580 + 25).

Generated-only Windows C direct linker now uses the proven bundled runtime path while mixed/native foreign C retains the existing driver. Warm C wall tiny 237.34 ->178.23ms, inline buffer 244.24->179.87ms, sparse store247.20->183.40ms, link phase ~103–108->50–52ms. All 90 matched executables run correctly; PE machine/subsystem/COFF/DLL characteristics and imports match. The latest affected regression gate including new direct/driver parity test is **606 passed, zero failed** (581 + 25).

Whole-CFG scalar constant propagation follows branch-local exact facts, including across matching joins and through a conservative loop fixed point. Command decoder selected branches remove redundant integer arithmetic; 8,192 calls improve by 10–14% for three common opcode distributions and remain near-neutral for two fallback-heavy distributions. Exhaustive65,536 input oracle and 608 affected regression tests passed. Same 4,353-function graph and proof count: clean build349.63->348.85ms, warm314.27->305.66, edit324.30->345.62ms; edit variance observed, clean native lowering5.30->5.50ms. No universal win claimed.

General LICM now records exact total arithmetic once in the natural-loop preheader and deduplicates repeated expressions, with preserving existing canonical vector-loop shape tested explicitly. Initial affected610 passed; corrected8 focus+237 native passed. Machine runtime for the ordinary gain map is neutral (6.036->6.002us at8192), while C auto-vectorizes to0.44us. This finding motivates a generalized same-index scalar DAG vectorizer, not a claimed LICM speedup. Edited graph variability lives mainly in persistent cache, native regeneration is zero in both matched edited builds.

Relational unsigned one-wrap remainder recognizes stable unaliased parameter relations from written internal requirements and branch paths, retaining generic remainder at ambiguous joins and unrestricted inputs. Measured 42% lower native latency on one-wrap distributions (cap17 and runtime-varying non-power-of-two capacities), 36% lower mixed case, fallback nearly unchanged. All 131,136 oracle pairs and timed checksums, 613 affected tests pass; binary size unchanged. Range and branchless backend experiments next.

Verified short-circuit static effects corrected at ce0cd96: invalid stale global index rejected, eight native configuration regressions pass and available full sweep passed 1,386 distinct tests after a test-directory uniqueness fix. Pure short-circuit graph 64 functions/514 states: 19.0145->19.094ms wall, verification1.3278->1.3757ms.

Proof-directed integer ranges and bit arithmetic preserve actual reachable CFG predicates, independent verified return summaries, and original effects. At 8,192 calls, narrow positive division81.718->23.837us (C21.725us), dynamic power-of-two remainder66.348->15.718us (C9.873us), and one-wrap conditional subtract38.416->17.872us (C21.693us). Mixed and fallback paths also pass independent oracles; ordinary unconditional remainder remains available. Same 11,264-byte executables across all three; 618 affected regression cases pass across 19 targets. Matched five alternating pairs, native host features, same toolchain/source. No general claim against all C code.

Generalized ordinary same-index mutable scalar expression DAG packs independently verified unsigned 8/16/32/64-bit slice loops into exact 128-bit SIMD chunks, hoists uniform arithmetic only after nonempty guard, and handles tails without speculative memory. At 8,192 gain-map elements, 5.87–6.02us became 1.027–1.068us (paired C0.429–0.456us; ordinary Rust0.434–0.452us), roughly5.7x improvement. 6,240 guard-page oracle cases across release C/Cranelift baseline/native (two operation families); 621 affected tests passed. All18 matched systems fixtures passed native oracles, the other workload median changes were within about1.3%; one small 256-record timing outlier had byte-identical native IR. No wider SIMD claim: current Cranelift x64 lowering uses 128-bit vectors.

Verified acyclic thin-reference memory helpers now inline into caller SSA with argument evaluation order preserved, actual mutation and branches intact, and automatic budget limits. 50,000 operations in the matched Perro-derived state fixture: typed read190.997->71.800us (paired C71.790), typed mutation181.597->84.137us, cached read193.490->155.749, cached mutation226.335->179.598, repeated-peer read199.135->168.913, repeated-peer mutation240.973->173.065, distinct peer read335.664->297.052, mutation366.520->300.544. Rust remains faster on dynamic access; no full-engine claim. Binary13312->13824 bytes. 623 distinct affected regressions pass after updating only direct-call structural expectations to test both dev and fully inlined release; all19 matched systems oracles pass. Isolated dead sections next.

Dead inlined leaves are now deferred until the exact lowered native reference closure is known. Entry, exported functions, slot providers, trait-table targets and actual function-address imports stay reachable; diagnostic dumps retain all bodies. Independently audit emitted symbol relocations and fall back to complete emission on any discrepancy. Plain Windows per-function sections were experimentally rejected because they did not shrink the linked image. Matched 256-helper graph: executable39424->21504 bytes (-45.45%), object37174->19078 (-48.68%), machine generation7.227->2.887ms (-60.05%), lower1.982->0.918ms; full build160.21->163.063ms, not a whole-build speedup due C toolchain and link. All19 matched systems oracles, final focused debug-twin/size tests, and1395 distinct full available regression cases passed after correcting three outdated structural/cache-count expectations. Perro state fixture13824->12800 bytes. 256-module graph same17670 proofs, clean349.72->334.41ms, warm298.59->309.26, edit313.72->316.0, same output size. No claim of uniform speedup.

Signed/float automatic scalar DAG (Windows): signed i32 7.984->1.685us, f32 5.950->1.478us, f64 7.871->3.927us at8192 elements. Same binary size; 4,680 independent guard-page comparisons, 627 affected regressions, all19 matched system workloads pass. See roadmap for paired C/Rust controls.

Direct verifier arithmetic range evidence (Windows): independent record field bounds, exact source sites, audit-visible and cached. 8192 calls: division65.543->25.567us (C19.651, Rust19.674), remainder66.863->23.584us (C19.659, Rust19.635), executable11,264 bytes unchanged. All19 matched native workload oracles pass; 1399 distinct tests passed across full run and targeted corrections. Five-pair module graph clean348.11->340.76ms, warm296.66->299.17, edit317.36->313.95, same17670 proofs. Conditional and unchecked evidence do not authorize these rewrites. See roadmap for conservative scope.

Signed integer invariant literals and verified signed narrowing: negative bounds and signed minimum literals accepted with contextual range validation; MIN32/-1 division and remainder stay wide. 8192 signed quotient calls63.791->23.642us and remainder66.617->23.746us, both within about10% of matched optimized C/Rust. 50 affected cases and all19 native workload oracles pass. Same11264-byte output.

Verified loop operand ranges: independently checked counted-loop symbolic bodies and ordinary backedges; header facts excluded after summary and filtered summary opts out. 8192 varying signed divisions58.884–58.897->17.625–17.647us (C15.646–15.696, Rust14.696–14.710). Same11264 bytes. All19 systems oracles and full available1404 tests passed, zero failures; nine external fixture cases excluded.

Proof-directed uniform scalar fills use a single scalar expression on the independently verified nonempty path, then packed stores without reading the destination, across 10 numeric types. Preserve signed/unsigned power-of-two reductions and scalar fallback. Matched 8192-element dynamic quotient fill 3924.22->1715.62 ns (paired optimized C1278.91), 256 elements 132.42->45.51 ns; binary11264->11776 bytes. 347 focused regressions plus 2 distinct native guard-page cases, all19 matched native workload oracles pass (median changes -2.13% to +2.97%). Full all-target gate blocked by available disk; no claim that Hue beats C on this workload.

Hosted byte-only uniform scalar fills use libc memset for at least 512 elements, with the original vector and exact tails for smaller inputs. Signed/unsigned semantics preserved, no destination loads, runtime call uses proven initialized slice extent. 8192 bytes 165.43->110.16ns vs C108.98ns; 2048 39.45->30.86ns; 256 unchanged at6.64ns. Same11264-byte binary. 347 focused tests plus native guard pages across new 511/512/513/1024/1025/2047 lengths; 19 matched native workload oracles passed. Full all-target gate remains disk constrained.

Hosted uniform fills now recognize exact repeated-byte literals across signed and unsigned 16/32/64-bit lanes; byte-count overflow guard retains original SIMD path and mixed-byte/dynamic/freestanding fills stay unchanged. At8192 elements 1761.72->1061.52ns vs C1062.69ns, same11776-byte output. 348 focused regressions plus independent guard-page tests, all19 matched systems workload oracles passed. Full all-target gate remains disk constrained.

Native exact unsigned record-byte replication (u16/u32) uses one SSSE3 PSHUFB per packed chunk instead of logical shift, mask and multiply. At 2048 records1150.42->680.06ns (paired C426.99), 8192 4691.15->3326.34ns (C2283.06); five matched pairs, native binary12800->12288 bytes. 348 focused regressions, dedicated native/baseline C+Cranelift eight-pattern oracle, all19 matched systems workload oracles pass. Other workload medians -1.44..+2.76%, no broad C superiority claim. Baseline/portable and scalar tails retain original arithmetic.

Exact uniform AND/OR/XOR chain composition hoists two scalar masks outside flat record SIMD loops, so 3+ bitwise stages become one AND plus one XOR per packed chunk. Matched 8192 records: u8 714.19->677.56ns; u16 1740.38->1655.67; u32 3624.69->3393.40; u64 6863.37->5796.05; median reductions across groups 5.55%, 5.65%, 5.69%, 15.48%. u64 binary13312->12800 bytes, other sizes unchanged. Independent bit-at-a-time oracle passes all widths/normal/long/refusal shapes, 349 focused plus dedicated oracle, all19 matched systems. Scalar tails and all nonflat/nonuniform chains preserved.
