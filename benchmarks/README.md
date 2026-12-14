# Representative frontend benchmark

## Native executable size

Compare final executable bytes, sections, specialization counts, clean and warm builds, and native runtime. [Results and reproduction commands](NATIVE_SIZE.md)

## Root project builds

Compare clean, warm and one-edit builds of the same three-package program before and after manifest unification. [Results](PROJECT_BUILDS.md)

## Clean native builds

Run the commands from the repository root. On Windows, point `--hue` to the release compiler in an extracted [portable package](../docs/PORTABLE_WINDOWS.md). On Unix, use a release CLI and an installed 64-bit C11 toolchain. The source runner is built with Cargo.

```powershell
$hue = 'C:\tools\Hue\hue.exe'
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-native-build -- --hue $hue --lines 10000,100000,300000,1000000 --samples 5
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-native-build -- --hue $hue --lines 1000 --profiles dev --modes clean --samples 3 --budget 12000 --edits 200
```

The generator builds a multi-package telemetry workload with scoped generic dispatch, verified contracts, inline arrays, source std imports, and sequential raw-pointer writes. Every generated lane is called by the emitted program. Each measured build uses a new CLI process. Proof-assisted samples use an already populated snapshot. The runner checks the resulting exit status for each reported scenario and reports median and nearest-rank p95. It keeps ordinary OS file caches enabled. Toolchain activation and fixture generation are outside the timer.

The output separates lexing, parsing, resolution, typing, verification, cache work, native emission, C compilation, linking and publishing. Sampled process-tree RSS includes Hue and its live toolchain children. It can miss short peaks or count shared pages twice. The footprint figures count file payload bytes. The scratch upper bound sums generated C, object and staged executable sizes. The edit scenario checks the configured proof limit and that no generated C or object survives a build. [Measured results](RESULTS.md#clean-native-builds)

## Native FFI

Measure matched C imports before and after the `ffi` redesign, plus direct Windows DLL imports, C callbacks and Hue exports. [Runner and results](FFI_INTEROP.md)

## Bounded data-stack arrays

Compare fixed inline, bounded data-stack and heap storage on both native backends using the same verified workload. [Runner and measurements](DATA_STACKS.md)

## Overlapping array views

The matched Hue, C and Rust kernel compares native instructions and timed calls through overlapping views. [Runner and measured results](view_aliases/README.md)

## Native milestone comparison

The [milestone benchmark](NATIVE_MILESTONE.md) compares record-heavy proof-cache edits before and after changes to layout and hashing. It also runs the same integer transform through Hue, C, C++, Rust LLVM, Rust Cranelift, Zig, Odin and Go, checking the result of every build.

The [allocation and storage benchmark](ALLOCATION_STORAGE.md) compares hosted allocation, scalar statics and inline arena reserve/reset. It includes disassembly notes and measures explicit Heap selection against the hosted default.

The [trait dispatch benchmark](TRAIT_DISPATCH.md) compares static concrete slices and borrowed descriptor slices in Hue and Rust. The [storage experiment](TRAIT_REPRESENTATIONS.md) separately compares boxes, aligned type groups with an order index, and borrowed descriptors.

## Representative verification

The checked-in program under [examples/representative](../examples/representative) has 97 source lines in three files. It imports platform-independent std functions for slices, options, pointers and UTF-8, checks a local macro and a compile-time call, and verifies heap aliasing under an explicit allocation-success assumption. It exercises guard checks, declared contracts, inferred returns, a loop invariant and early destruction.

Run from the repository root with a release CLI.

```powershell
cargo build --release --bin hue
cargo bench --bench representative -- --cli target/release/hue.exe --samples 40 --label current
```

The harness prints one CSV row per scenario and metric. Wall time and phase timings are milliseconds. Cache figures are counts. The median averages the middle values when the sample count is even. The p95 uses the nearest rank at `ceil(0.95 * n)`. An initial discarded CLI check warms ordinary operating-system caches. There is no OS file-cache flush.

| Scenario | Measurement boundary |
| --- | --- |
| `cli-cold` | Fresh release CLI process, including spawn, checker and JSON collection |
| `cli-cold-invalid` | Same boundary for an out-of-bounds call and its diagnostic |
| `session-cold` | Fresh compiler session in the benchmark process |
| `session-warm` | Unchanged app and std in the same session |
| `std-cached-fresh-project` | Same session checks a different app path with an extra source file and function, after checking std for the original app |
| `std-cached-user-reload` | Same app and std, with every app source span shifted to force rechecking while std can retain verified summaries |
| `session-edit-local-body` | One same-width scalar edit that preserves the explicit public contract |
| `session-edit-inferred-contract` | One same-width return edit that changes the published inferred contract and rechecks a caller |
| `session-edit-allocation-effect` | Same-width edit changes one interface from `fn` to `@fn` and leaves a caller missing its marker |
| `session-edit-macro` | Same-width template edit that regenerates one expression and rechecks its enclosing function |
| `session-edit-invalid-call` | One same-width index edit that violates a std precondition |

All fixture writes target isolated temporary copies. Writes, setup checks, and the clean verification used to compare incremental diagnostics, obligations and summaries sit outside the timed check. Each incremental scenario starts from the same app state. Cold CLI rows include process and output cost. Direct session wall times exclude that cost. Standard-library discovery is included in load time. Internal phase counters may not add exactly to wall time.

Use identical source, options, Rust release profiles, and sample counts for comparisons. Save a baseline run before changing the compiler, then rerun with a separate label. The CLI binary must be from the same compiler revision as the linked benchmark for a complete comparison. A 97-line application does not establish a million-line throughput claim.

To format a matching table, run `cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-compare -- baseline.csv improved.csv`. Use `--metric` to compare an internal phase such as `verify_ms`.


Run `cargo bench --bench obligations` to measure inferred bounds across a writable setter and wrapper. It reports release fresh-session, warm and edit wall and proof timings, validates verification-cache misses, and compares each cached result to a clean check. [Measured results](RESULTS.md#inferred-memory-requirements)

Run `cargo bench --bench frontend` for 25 release samples at 16, 128, 512, and 2,048 functions. It reports wall median and p95 along with median compiler phases and cache counts.

Run the persistent proof benchmark from a release build:

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-proof-cache -- --cli target/release/hue.exe --samples 25
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-proof-cache -- --cli target/release/hue.exe --project examples/valid/inferred_memory_requirements.hue
```

Repeat `--cli` with different binaries to compare compiler revisions. The runner primes a separate temporary cache for each binary, reverses clean/warm run order every other sample, and requires identical status, proofs and diagnostics across samples and binaries. It passes `--assume-allocation-success` for the representative app; the inferred-requirements sample does not allocate. Wall time includes CLI startup and JSON collection. See [the recorded comparison](RESULTS.md#persisting-inferred-requirements).

Measure cross-package coherence with a release build:

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-coherence -- --cli target/release/hue.exe --samples 25
```

Repeat `--cli` to pair a baseline binary with the current build. The runner checks a valid five-package diamond, a conflict in the same fixture, and a generated project with 256 concrete implementations by default. It compares verification outcomes and measures wall time, resolution and proof checking separately. Resolution time includes the coherence pass.

## Generated scoped-trait workload

Run the release session benchmark from the Hue repository root. Each generated project has five packages with an explicit trait contract, a generic trait-bound helper, adapter implementations, standard-library calls, and checked `^mut` reads and writes. The application has modules of up to 96 telemetry functions. Reported line counts include the five generated packages and omit the compiler-bundled standard library. The workload is synthetic and exercises a repeated shape of function, module, and dependency.

```powershell
$env:HUE_SCALE_PROFILE = 'scoped'
$env:HUE_SCALE_LINES = '10000,100000,1000000'
$env:HUE_SCALE_SAMPLES = '7'
cargo test --offline --release --bench scoped_scale -- --ignored --nocapture
```

Set `HUE_SCALE_PROFILE=unscoped` for the same workload using ordinary globally coherent implementations. The unscoped workload gives the second adapter a different concrete receiver. The scoped workload lets the two adapters implement the same trait for the same receiver and selects one adapter per telemetry module. Set `HUE_SCALE_MODE` to a comma-separated subset of `cold,warm,noop,local,contract,selection`. Selection requires the scoped profile.

| Mode | Measured action |
| --- | --- |
| `cold` | Check with a fresh compiler `Session`. The operating system's filesystem cache may be warm. |
| `warm` | Recheck unchanged contents in the same already warm session. |
| `noop` | Rewrite one module with the same bytes and recheck the primed session. |
| `local` | Change one raw-pointer store from `7` to `8` and recheck. |
| `contract` | Tighten a shared generic API precondition while keeping all callers valid. |
| `selection` | Change one module's selection to the other adapter. |

The harness emits JSON lines with median and nearest-rank p95 timings for each phase, cache hit and miss counts, and the process high-water resident memory when Windows or Linux supplies it. The high-water mark accumulates across earlier modes and sizes in the same process. Set a single size and mode for an isolated memory measurement. File generation, edits, reset checks, and output run outside the measured check time. Native generation and linking await a Hue backend.

For a native backend baseline, measure frontend checking, backend lowering, machine-code emission, and linking as separate intervals. Measure a fast development profile first with inexpensive optimization and independently reusable codegen units. Measure stronger whole-program optimization under the release profile. Include emitted code size and native no-op, local-edit, and implementation-selection rebuild times for the same source graph.
