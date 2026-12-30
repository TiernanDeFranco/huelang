# Relational, runtime-capacity remainder strength reduction

An ordinary runtime ring index is `x % cap`. The source guard establishes `cap > 0` and `x < 2*cap`; the multiplication in the guard is separately representable. Under those facts the exact unsigned result is `x` if `x < cap`, otherwise `x-cap`. The native optimization follows only immutable unaliased parameter relations through a bounded CFG fixed point; joins retain facts common to all reachable predecessors. Internal written requirements may seed facts, with no new assumptions. Export entry contracts are not used as seeds. An unrestricted branch still retains actual division. The negative control `x=34, cap=17` must return zero, rather than one-subtraction's incorrect 17.

Same ordinary C reference and indirect-call timing harness. Every 512x256 small input pair, 64 extreme pairs, and all timed checksums are compared to independent `%` arithmetic. Timed variants: fixed non-power-of-two cap17 with one-wrap indices; random capacities and one-wrap indices; 80% one-wrap/20% unrestricted; all unrestricted; high capacities near the u64 range limit. Build the fixture with the matched host snapshots using `hue build main.hue --backend cranelift --release --target-cpu native --out old.exe` then alternate with `../perro_history/paired.py --old old.exe --new new.exe --pairs 5 --out paired.json`. Use `../branch_dispatch/summarize.py paired.json` for per-variant results.

8,192 dispatched calls, median us on i9-9900K, release compiler snapshots:

| Distribution | Hue old | Hue new | Paired C old/new |
|---|---:|---:|---:|
| cap17 | 67.359 | 38.883 | 21.644/23.721 |
| Random one-wrap | 67.343 | 39.174 | 21.694/23.841 |
| Mixed | 65.621 | 42.238 | 21.632/23.833 |
| Unrestricted | 69.121 | 68.229 | 21.841/23.798 |
| High capacities | 61.975 | 62.270 | 56.921/59.941 |

Selected path actual native IR and disassembly have no division and retain its subtraction/conditional branch. Size11,264 bytes unchanged. C remains faster for small divisors, partly because its generated code selects a narrower divide. No universal speed claim. 613 affected tests passed, with 10 focused tests including both backends/profiles/storage modes and negative controls; raw `target/perf-probes/one-wrap-bench/paired.json`.
