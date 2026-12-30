# Native async tasks

An `async fn` returns a lazy task recipe. It copies its arguments and does no work from the body. `.schedule()` turns the recipe into a concrete scheduled handle. The caller gives the handle a tick when it calls `.poll(tick)`. The first poll starts execution. Polling never waits for wall-clock time.

```hue
use std::task::{Poll, sleep};

async fn load(id: u64) -> u64
    req: [id < 100]
    ens: [result == id + 1]
    inv: [id < 100]
{
    await sleep(3);
    id + 1
}

fn main() -> i32 {
    let request = load(42);
    let mut task = request.schedule();
    if !(task.poll(0) is Poll::Pending) { return 1; }
    match task.poll(3) {
        Poll::Ready(value) => if value == 43 { 0 } else { 2 },
        _ => 3,
    }
}
```

## Lifecycle and storage

| State | Operation |
| --- | --- |
| Recipe | Capture immutable scalar arguments by value. Copying a recipe describes another independent run. |
| Scheduled | Own one inline execution frame. Poll to start. |
| Pending | Save timer progress, child frames, and any results a join is still holding. Later polls resume from that point. |
| Complete | Return `Poll::Ready(value)` once. A later poll returns `Poll::Finished`. |
| Cancelled | An explicit `.cancel()` returns true when it stops a scheduled or pending task. A later poll returns `Poll::Cancelled`. Cancelling a terminal handle returns false. |

A scheduled handle is affine. Moving it invalidates the old binding. Generic `T: Copy` helpers can copy a cold recipe. They reject a scheduled handle, including a handle inside a fixed array or selected through `std::array::get`. Inline timer and child frames have no retained addresses or external work, so they can move with their owner. Dropping a live handle discards its inline children safely. Explicit cancellation cancels children before checking the parent's invariant at the cancellation checkpoint.

The compiler uses one private layout per declaration. It lowers each step to ordinary checked Hue code and both native backends emit direct calls. Task construction and scheduling require no allocator. An `async @fn` may allocate in its completion body. Its direct poll uses `.poll@(tick)`, and allocations still use Hue's existing provider and failure rules.

A scheduled frame implements `std::task::Task<T>` for its completion type. The trait's `CanPoll` contract carries the declaration's requirements through static dispatch. The trait interface permits an allocating poll. The concrete handle's method retains the declaration's effect. Both interfaces dispatch the same native state machine.

## Proofs and effects

- `req` is checked at each poll. A recipe or scheduled handle can be created before its requirements hold. The checker establishes the parent and child requirements against their copied captures and the current memory state, then checks each child again at its own call. An intervening write to a premise can invalidate the next poll.
- `ens` is checked on every return from the body, including a returned `Result::Err`. `old` can observe a copied capture across a timer. A mutable static needs an explicit snapshot in a capture. Conditional enum-payload facts from a `Ready` result remain local to verification of the body.
- `inv: [...]` is checked at every `Pending` exit, including a poll on an unready timer. `inv cancel: [...]` is checked when cancellation succeeds, including cancellation propagated from a child. Both see copied captures and normally visible proof names. Cancellation can succeed before the first poll, so the poll's requirements are unavailable at that checkpoint.

The Memory Checker infers effects from the generated functions. Recipe construction and scheduling initialize inline data. A poll's summary includes the completion body and any child steps that the poll can reach. The compiler checks that timer expressions are allocation-free and have no external effects. The separate `cost` facility applies to the completion body. Composition excludes `cost` until child polls can be counted in the bound. The caller determines how many polls occur.

All of these proofs use the ordinary verifier. Code after the timer can use local references, ordinary contracts and owned resources. The current frame captures only immutable scalars and carries no borrowed storage across suspension. A `req` about a mutable global is rechecked using the caller's current state rather than preserved by the recipe.

## Application-driven scheduling

Use `std::task::Clock` for a manual monotonic clock, or pass ticks from one application clock domain directly. Start each independent handle and poll it from the update loop. The driver controls poll order and consumes each ready result. Timer arithmetic compares elapsed ticks without adding an absolute deadline that might overflow.

`std::task::join(sleep(a), sleep(b))` waits until both timers measured from the same start are ready. `race` completes at the earlier timer. Both are pure operations on timer requests. Consecutive leading `await` statements run in sequence. A following timer starts on the poll that observes the preceding timer ready. [Runnable example](../examples/async_timers/main.hue)

### Scoped children

After optional leading timer awaits, an async function can await one direct same-file child call or a two-child `join` or `race`. Write `await child(value);` to discard its completion value, `let result = await child(value);` to bind it, or `await child(value)` as the body tail. Children can themselves compose tasks. Child arguments are copied parameters or scalar literals. Scheduling builds their inline frames. The first poll that reaches a child starts it.

`await join(left(value), right(value))` yields a tuple in source order. The parent stores an earlier result until its sibling completes. `await race(left(value), right(value))` yields `Winner::First(value)` or `Winner::Second(value)`. The parent polls left first when both are eligible and cancels the loser before returning the winner. A returned `Result` stays in the typed payload for ordinary match-based handling. Child polling runs one step at a time on the caller's thread. [Nested awaits, join, race and cancellation example](../examples/async_children/main.hue)

### Hosted file reads

`std::fs::async_io` can start a bounded read on a hosted worker. `start_read@` opens the file on the calling thread and transfers it to the worker along with a private, allocator-backed scratch buffer. The worker never retains a Hue reference. `poll_read` returns immediately with a pending or terminal status and only copies bytes after the worker publishes completion. A short destination can retry with a larger buffer.

`request_cancel` records a cooperative request. A pending host read may continue using its scratch buffer after that request. The adapter confirms cancellation only after the read returns and the worker closes the file. `close_read` joins before freeing the buffer. The Memory Checker keeps the handle obligation live through the request and rejects use after close. These APIs expose their trusted C boundary explicitly and are driven by the application alongside task polls. [File read API](../std/src/fs/async_io.hue)

## Future work

General await placement, child calls across modules, locals and borrowed captures across suspension, wake registrations, direct language awaits of hosted I/O, and detached or multithreaded scheduling require additional lowering and effect rules.

A future native operation that retains a borrow needs a tracked pending access tied to the operation's completion token. The checker must retain that access when cancellation is requested and release it only after confirmed completion and cleanup. It must compare intervening accesses with the occupied range, preserve pinned addresses for operations that retain them, and invalidate only the facts those effects can change. The same rule applies to an OS completion, GPU fence or later synchronization primitive. Native operations in the implemented timer slice retain no references.

A multithreaded queue would move an affine handle between workers only when its captures, frame borrows and pending operations satisfy checked transfer and affinity rules. Wake registrations would enqueue a handle for another poll without granting memory access. A lock or channel would need a checked publication rule before its receive or acquire operation could restore facts about shared storage. The existing hosted worker permissions remain scoped to their current scalar and disjoint-memory protocols. [Hosted threads and partition proofs](SCOPED_THREADS.md)

## Measurements

Five Win64 samples of 500,000 callbacks on an Intel Core i9-9900K. All paths returned the same checksum. The timer path includes construction, scheduling and two polls. The join path schedules two children and takes three parent polls, including one where the earlier result is retained. Both use the refusal allocator and the callback proof excludes Hue heap effects. The benchmark host uses trusted C for the clock and repeated calls. [Reproduction tool](../tools/src/bin/hue-bench-async-tasks.rs): `cargo run --manifest-path tools/Cargo.toml --bin hue-bench-async-tasks -- PATH_TO_HUE`.

| Backend | Workload | Time per callback | Clean build | Native bytes |
| --- | --- | ---: | ---: | ---: |
| Cranelift | Direct | 1.44 ns | 370 ms | 33,792 |
| Cranelift | Timer | 30.12 ns | 439 ms | 35,328 |
| Cranelift | Joined children | 127.74 ns | 470 ms | 37,888 |
| C | Direct | 1.43 ns | 400 ms | 33,792 |
| C | Timer | 9.74 ns | 461 ms | 34,304 |
| C | Joined children | 34.80 ns | 468 ms | 35,840 |

The one-`u64` timer uses an 8-byte recipe and a 32-byte scheduled frame. `Poll<u64>` uses 16 bytes. The nested [example](../examples/async_children/main.hue) uses a 144-byte join frame and an 80-byte race frame, checked against the native layout. The minimal synchronous program stayed at 9,216 bytes and compiled zero foreign C units even with unused timer and async file imports. Both backends matched the earlier compiler's image after PE timestamp normalization. Clean synchronous builds measured 48.0 → 49.8 ms for Cranelift and 121.7 → 129.5 ms for C.
