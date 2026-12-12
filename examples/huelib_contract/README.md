# Checked calls into a prebuilt library

The producer in [lib.hue](lib.hue) exports native `b` with `a < 10`
and `result == a + 1`. `source_only` is deliberately *not* a native
export. In [client/main.hue](client/main.hue), the Hue wrapper `advance`
calls `b` and proves the same guarantee. After guarding the input,
`checked_input` uses that guarantee to prove `next == a + 1`. The wrapper
keeps the native trust assumption.

Analyze the producer from this directory without creating a native file.

```text
hue check lib.hue --library
hue verify lib.hue --library --json
hue symbols lib.hue --library
hue doc lib.hue --library
hue lint lib.hue --library
```

`--library` checks that the native interface can carry the caller's
obligation. Plain `hue check lib.hue` rejects this `req` with HUE-F020
because an ordinary C export must accept every ABI-valid input.

Run `hue lib build lib.hue` from this directory on each corresponding
native host. Collect the three outputs and their sibling generated
headers and `.contracts.json` files into the indicated directories.
Do not run a single Windows compiler three times to produce three
different ABIs.

```text
hue lib build lib.hue --kind static --out windows/score.lib
hue lib build lib.hue --kind static --out linux/libscore.a
hue lib build lib.hue --kind static --out macos/libscore.a
```

After reviewing the three native builds:

```text
hue lib pack score --kind static --header windows/score.h --windows windows/score.lib --linux linux/libscore.a --macos macos/libscore.a --out client/score.huelib
hue lib inspect client/score.huelib --json
cd client
hue lock
hue check --locked
hue query . score::lib::b --locked --json
hue run --locked
```

For a dynamic build use `--kind dynamic`, `windows/score.dll`,
`linux/libscore.so`, `macos/libscore.dylib`, and pass the Windows
import archive to the packer with `--import-lib windows/score.lib`.
Use separate output directories. Lock the reviewed package again.
The same Hue caller works for either kind. A prebuilt native call is
**CONDITIONAL** even when the caller satisfies the requirement.

Try replacing `b(a)` with `b(12)`. The new call violates the requirement
at compile time (HUE-M009). Try deleting the guard: for an unknown
`a`, the caller cannot establish the requirement either. With the
guard, `checked_input(12)` returns the chosen error code *without calling*
`b`. Hue does not generate a hidden fallback for the native call.

[Format and trust model](../../docs/HUELIB.md)

