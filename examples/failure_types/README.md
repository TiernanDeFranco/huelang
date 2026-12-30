# Hue failure types

[Diagnostic guide: why each failure occurs and how to fix it](../../docs/FAILURE_TYPES.md).
The standalone memory pairs cover a guard invalidated by a call, overlapping
writable views into the same array, and a copied view after successful growth.

| Check the rejected case with `hue test` | Run the fixed case with `hue run --out` |
| --- | --- |
| [Stale guarded field](memory_alias_fail.hue) | [Snapshot the guarded scalar](memory_alias_fixed.hue) |
| [Overlapping writable ranges](memory_disjoint_fail.hue) | [Partition the backing array](memory_disjoint_fixed.hue) |
| [Stale view after growth](memory_lifetime_fail.hue) | [Keep values, reacquire views](memory_lifetime_fixed.hue) |

## Multi-file fixtures

These are runnable projects with a separate implementation file and behavior
oracle. Each has two deliberate regressions so a successful run proves the
gates actually reject bad code. Each fixture states its expectation in the
source, using exactly one ordinary comment:

```text
// assert-fail: HUE-M001
// assert-exit: 3
```

Use `assert-fail` in `mutation/unsafe.txt` to require a specific Hue
diagnostic without building or running that fixture, even if the checker
unexpectedly accepts it. Use `assert-exit` in
`mutation/wrong.txt` to require successful verification and a specific
nonzero behavior-oracle exit (1–255). These are test harness directives,
not proof assumptions or compiler waivers. The loop fails if the
expectation is missing, malformed or does not match the observed outcome.
Other diagnostics may accompany the expected code. Only the original fixture
sets the expectation; a repair proposal cannot change it.

| Project | Rejected by Hue before running | Verifies but fails the native behavior oracle |
| --- | --- | --- |
| steering | An unchecked sensor-sample index (HUE-M009) | The wrong steering dead zone |
| scoreboard | A full-buffer write past capacity (HUE-M001) | The score is written incorrectly |
| packet_budget | A dependency introduces an allocation under a nonallocating interface (HUE-M018, HUE-PKG002) | The packet checksum is off by one |

Every accepted candidate runs through verify --memory --json, native build
and execution. The harness refuses allocation-success assumptions, foreign
assumptions, or heap effects. It never builds or runs a checker-rejected
candidate. Each execution uses a fresh output file and only the editable
implementation changes; the oracle and project settings stay fixed. All
mutations and proposals are staged in temporary copies.

## Run the regression replay

From the Hue checkout, with Cargo and an installed Hue CLI on PATH:

    cargo run --manifest-path tools/Cargo.toml --bin failure_loop --

Use --hue PATH or HUE_CLI for a different Hue executable. Use --backend c
to check the other backend, --project NAME to limit the run, or --json for
machine-readable results and per-stage timings. This default mode restores
the known-good source after a rejected attempt so the regression is
deterministic. It does not call a model.

## Let Codex propose the repairs

Use an installed, signed-in native Codex CLI, for example in PowerShell. If the CLI is not on PATH or you use a shell shim, set CODEX_CLI to the native executable:

    cargo build --manifest-path tools/Cargo.toml --bin codex_repair
    $adapter = (Resolve-Path tools/target/debug/codex_repair.exe).Path
    cargo run --manifest-path tools/Cargo.toml --bin failure_loop -- --json --repair-command $adapter

Keep --repair-command last. This mode sends just the staged example source,
fixed test context and diagnostics to Codex. The local adapter runs Codex
read-only and returns one candidate file. The harness alone applies it in
the temporary copy and verifies, builds, and runs again. It stops after
three proposals per case by default, reports the failed gate if none pass,
and never edits the original examples. For a custom local adapter, accept
one JSON object on stdin and emit only {"source":"..."} on stdout.
The adapter runs with your local user privileges, so only point it at
commands you trust.

Passing the examples is evidence about these programs under Hue’s current
Memory Checker and the behavior cases in the test drivers. It is not a
claim that every possible program behavior was tested.


## Standalone proof regression blocks

Run `hue test examples/failure_types/assert_fail.hue` to check isolated
`#[assert_fail("HUE-M001", { ... })]` blocks. The test passes only for a single
matching diagnostic inside that block. A different diagnostic, additional
diagnostics, or successful verification fails the test. Omit the code with #[assert_fail({ ... })] to discover a single diagnostic.
The terminal and tests[].actual_code in --json report the code. Pin it in
the block header for a stable regression test. No block is compiled
to native code or executed. This is separate from the annotated multi-file
repair-loop fixtures above.
