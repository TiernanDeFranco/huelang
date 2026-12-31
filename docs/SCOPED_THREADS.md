# Hosted threads and parallel batches

`std::parallel::join_u64@` executes one verified Hue function on a native worker and another on the calling thread. Each receives a `u64` by value. Both results are written to a caller-owned `JoinedU64` after the worker joins. Status `0` reports success. Status `1` reports thread creation failure, before either function runs and without modifying the result slot.

```hue
use std::parallel::JoinedU64;
use std::parallel::join_u64;

fn square(input: u64) -> u64 {
    let value = input % 10000;
    value * value
}

@fn calculate(left: u64, right: u64, result: &mut JoinedU64) -> i32 {
    join_u64@(square, left, square, right, result)
}
```

## Verification boundary

`Spawn(job)` in a trusted C interface's `effects` metadata promises that calls to `job` may occur on another thread and finish before the interface returns. The interface must be `@fn` and declare `Dealloc`. A callback uses one protocol. `Call(job)` describes synchronous calls on the same thread.

The checker resolves a concrete function value at the call site. Its ABI is limited to allocation-free functions with scalar inputs and scalar or unit output. It must have a completed independent proof that covers all inputs without caller requirements. The verifier rejects foreign assumptions, allocation or deallocation, and external or unknown read and write footprints. Worker-local storage and its aliases belong to that invocation. The arguments and return type cannot carry pointers or references, so writing through ordinary Hue aliases remains a sequential operation. There is no inferred exclusivity on the caller's result slot.

The host adapter owns the job packet and its lifetime. It initializes the packet before starting the worker and uses the host join to publish the result. The caller's output pointer stays on the calling thread. On Win64 the adapter starts and joins through the CRT and Win32 synchronization APIs. On Linux it uses POSIX thread creation and join. It disables POSIX cancellation of the calling thread while the worker can access the stack packet. A violation of the private native join invariant terminates the process to prevent an unfinished stack borrow from escaping. Builds using this adapter report the C contract as conditional. [Win32 synchronization](https://learn.microsoft.com/en-us/windows/win32/sync/synchronization-and-multiprocessor-issues) · [POSIX memory synchronization](https://pubs.opengroup.org/onlinepubs/9799919799/basedefs/V1_chap04.html)

The Linux adapter links directly on glibc 2.34 and later. A project using an older glibc can declare `#[link(dynamic("pthread"))]` at its entry point. [GNU C Library 2.34 release notes](https://sourceware.org/pipermail/libc-announce/2021/000032.html)

`HUE-F017` reports incomplete worker resource effects. `HUE-F018` reports an ineligible worker and includes the call site and available declaration evidence. `verify --json` reports the worker effects in `foreign_effects` alongside the native trust assumption.

## Standalone workers and channels

`std::thread::start_u64@(job, input)` starts an OS thread that owns a copied scalar input. It returns null on start failure. `wait_u64(handle)` joins the worker and returns its result. The caller must still `close(handle)`, which can also join a worker whose result is no longer needed. The `Start(job)` effect requires one callback, an allocation effect and a matching `Acquire` operation. Thread starters accept copied scalar input. `HUE-F022` identifies invalid starter metadata. [Runnable example](../examples/thread/main.hue)

`std::thread::channel::open_u64@(job, capacity)` creates a bounded FIFO of requests and results. Capacity includes unfinished requests and unread results. `try_send_u64` copies an input or reports a full queue. `try_receive_u64` reports whether a result is ready, and `receive_u64` waits for an outstanding result. Both receive functions return zero on an empty queue and one when they write a result. `close` discards outstanding messages and waits for an already running callback before releasing the channel. The queue allocates once at open and uses a host mutex and condition variable to synchronize publication. [Runnable example](../examples/worker_channel/main.hue)

## Queue an inline block

Create a worker once with `Thread::new@("Physics")` and check the optional
result. Given the resulting handle and a local `tick: u64`, choose one form.

```hue
let queued = #threaded[physics, tick] { (tick % 1000) * 2 };
let named = #threaded["Physics"] { 42 };
let on_main = #threaded[Thread::Main] { 123 };
```

The expression returns a `u8`. One means accepted. Zero means missing worker,
contention or a full queue. Retain required work for retry on a later tick.
A standalone block may omit the semicolon and discards this status.

A block can take one explicit local by value. Bundle related values in
a struct. An accepted job owns a snapshot taken during submission, so the
sender can immediately reuse or change its local.

```hue
struct Step { id: u64, dt: f32 }
let step = Step { id: 42, dt: 0.016 };
let queued = #threaded[physics, step] {
    if step.dt > 0.0 { step.id } else { 0 }
};
```

The compiler picks up a function parameter, annotated local or direct
record literal. For other expressions, annotate the binding or write
`#threaded[physics, step: Step]`. An untyped scalar defaults to `u64`.
The input needs a concrete native layout with alignment up to 16 bytes.
Integers, floats, booleans, nested value records and fixed arrays can be
copied. References, string views, raw pointers, function pointers and
owning fields are rejected recursively. Pass IDs for external resources.
The scalar `u64` path uses the existing queue word. Other inputs up to 128
bytes stay inline. Larger values require an allocating `@fn` caller, use
one allocation and can be rejected on allocation failure. See
`examples/threaded_struct/main.hue` for a complete example.

Each block becomes a separately verified private worker. It cannot capture
other locals, borrow scene memory or call foreign code. Its final `u64`
expression becomes the latest
result (zero if omitted). Read via `physics.latest()`. Later completions may
overwrite earlier values. The main loop must call `Thread::pump(limit)` to run
up to that many Main blocks on the calling thread. Scalar jobs use the
selected `ThreadRegistry::dispatch` and `ThreadRegistry::pump` pair, including
on a named custom adapter; the compiler-only typed-copy bridge uses the
same selected registry when its explicit copy metadata is available.
Only pump from main;
the API does not check the calling thread's identity. Pumping does not
allocate, but it may release private queue storage for large copied inputs.
It is therefore an ordinary allocation-free function with a deallocation
effect, not suitable for heap-forbidden builds, protected timer expressions,
or independently verified worker callbacks.
See `examples/threaded/main.hue` for creation, completion checks and shutdown.

### Native hosts and ordinary blocks

`hue_std_thread_host(callback, context, public_capacity)` opens a worker.
Bind a public name with `hue_std_thread_bind`. A failed bind leaves the
private worker usable. The combined `hue_std_thread_service` constructor
requires a unique name and takes total capacity including one host slot.

Ordinary `#threaded` blocks on that name publish to `latest()` as usual.
A block result never calls the host callback. Only the native owner can
post a command using the private channel pointer. The callback runs on
that worker. Its result does not overwrite the latest public block result.
Use the context for host results and read them after the command fence.

`hue_std_thread_host_post` takes the queue lock and returns a sequence ticket.
`hue_std_thread_host_try_post` also rejects contention. Zero means rejected.
A reserved slot keeps public traffic from filling the entire queue. Jobs
execute in FIFO order, so long blocks can delay later host work.
`hue_std_thread_host_wait(channel, ticket)` waits for the accepted prefix
through that ticket. Close after producers and owner waits stop. Closing
unregisters the name and drains accepted work before releasing the context.

## Idle threads, work and synchronization

[Runnable two-file example](../examples/thread_sync/main.hue) binds a module's
entry function to a named OS thread. Import `Thread`, `bind` and `unbind`
from `std::thread`. The following is the control flow after checking
creation and binding for failure.

```hue
let main = Thread::main();
let accepted = physics.run_to(&main, tick);
let previous_or_latest = physics.latest() ?? previous;
```

* `Thread::new@("Physics")` returns an optional idle thread. Duplicate names,
  the reserved name Main and empty names fail. Resolve a name once with
  `Thread::get("Physics")` and keep the copyable value. The registry owns the
  idle worker. Call `stop()` on all successful creation paths. Explicit stop
  is a developer responsibility, unlike the compiler-tracked binding.
* `bind@(physics.id(), step)` accepts a verified function such as an imported
  module entry point. Check for null. A worker accepts one binding at a time.
  Use a dispatcher for related operations. This does not move module globals,
  arbitrary captures or scene state. The present input and output are u64.
  `unbind(binding)` rejects new work and drains accepted jobs. Bind another
  function or call `physics.stop()`. Stop refuses a live binding.
* `physics.run(input)` queues one call. `physics.run_to(&main, input)` also
  reserves space in the destination inbox before accepting work. Completed
  results enter that inbox in completion order. Closing the destination
  discards its messages. A replacement with the same name has a different ID.
  The worker sleeps when idle. Capacity is 32 outstanding jobs.
* `push` and `pull` use an independent 32-entry FIFO per thread.
  `publish` and job completion replace a single latest value. `latest`
  is a non-consuming read. Nonblocking sends can fail on contention, missing
  binding, stale registration or capacity. Retry required commands. A failed
  poll leaves the caller free to use its previous state.
* `Thread::main()` returns the reserved Main mailbox. It has no extra OS
  worker. The application decides when to drain it and apply the values.
* `physics.wait()` captures the current submitted sequence and waits for that
  prefix. `physics.sync(&audio)` takes both fences and waits for both. Main
  blocks require explicit pumping and are outside these fences. Neither call transfers arbitrary data
  or drains an inbox. `busy()` conservatively returns true on contention.
  Keep waits off the frame path unless a dependency requires a fresh result.

Compile `tests/thread_sync.c` as a single C17 translation unit to exercise
independent progress, saturated queues, routing, rebinding and 10,000 fences.

## Named snapshot workers

[Runnable example](../examples/named_thread/main.hue). Launch once during setup.
The verifier checks the callback at launch and tracks shutdown through the local
owner. Registration copies a unique nonempty name of at most 63 bytes without
NUL. A native debugger label is best effort. Handle failures before proceeding.

```hue
use std::thread::{Thread, launch, shutdown};

fn simulate(tick: u64) -> u64 { tick % 1000 }

@fn main() -> i32 {
    let owner = launch@(simulate, 3);
    if owner.is_null() { return 1; }
    let named = Thread::register("Physics".bytes(), owner);
    if named == None { shutdown(owner); return 2; }
    let physics = named.inner();
    let accepted = physics.try_submit(1);
    let snapshot = physics.latest() ?? 0;
    shutdown(owner);
    0
}
```

Use `Thread::find("Physics")` during setup elsewhere in the same linked
runtime. Cache the returned Thread. Its ID is a monotonically assigned
registration key. Closing unregisters it before joining. An old key never
addresses a replacement with the same name. Only the launch owner can close.
Worker callbacks still have the scalar and foreign-call restrictions above.

A worker processes accepted inputs in order. Capacity includes the running
input. Publishing releases its slot immediately and replaces the last result.
Submitting returns false on contention, shutdown or full capacity. Preserve
and retry required work. Reading returns None on contention, shutdown or
before first publication. Keep the previous snapshot on a miss. Multiple
readers can sample the same result. Intermediate results can be skipped.
Both operations use try-locks. Registration, find and shutdown may block.
Use a separate FIFO for ordered events. The example polls until a result
to test completion. In a frame loop poll once and continue rendering.

[Standalone workers and FIFO polling](../examples/thread_latest/main.hue)
also expose native IDs (reusable after exit), debugger labels, a nonjoining
result poll and channel try-submit and try-latest. FIFO try-latest consumes
the entire completed prefix in constant time. It never discards pending jobs.
The native context adapter in `std/src/thread/channel.h` accepts a C-owned
state pointer whose lifetime must extend through close. No Hue pointer is
retained. This is a trusted native boundary.

## Worker pools

`std::parallel::pool_open@(workers, min_items)` creates a reusable pool. The worker count includes the submitter. A count of zero selects the CPUs available to the process. A minimum of zero selects a platform default. Below the threshold or with one participant, work runs on the submitter. The runtime uses one shared work cursor for bounded batches and runs nested submissions inline. Verified Hue workers currently have no effect that can submit a nested job. A live pool handle must be closed after its last batch.

| Operation | Storage and order |
| --- | --- |
| `map_indices_u64@`, `map_u64@`, `zip_u64@` | Write one value per index into initialized output. Read-only inputs may share storage. A writable output must be disjoint. |
| `filter_u64@` | Write the stable selected prefix. The caller supplies the initialized output and a disjoint count buffer that selects the number of blocks. |
| `reduce_u64@`, `reduce_f64@` | Fold each consecutive block from the supplied identity and combine partials in increasing block order. The caller supplies disjoint scratch that fixes the grouping. |
| `for_each_i32_mut@`, `for_each_u64_mut@` | Give each invocation one distinct mutable element plus copied scalar context. |
| `for_each_chunk_u64_mut@` | Give each invocation a distinct consecutive chunk of the requested length, including a possibly short last chunk. |
| `for_each_pair_u64_mut@` | Apply separate workers to two mutable views whose full extents the checker proves disjoint. |

Fixed scratch length, equal inputs and the same operation give the same reduction grouping at every worker count. Use an associative operation and its identity for a mathematical reduction. Floating-point results can round differently from a sequential fold or a different scratch length. For cross-platform bit identity, use a suitably proved integer or fixed-point operation and specify overflow behavior. Batches need no separate temporary allocations beyond caller storage and the pre-opened pool. [Runnable map, zip, filter and reduction](../examples/parallel_pool/main.hue) · [Disjoint mutation](../examples/parallel_particles/main.hue)

### Partition proof

`Spawn(job, items)` promises that native code visits non-overlapping initialized elements or chunks, keeps each borrow within the call, and allows no conflicting access while the workers run. The callback's only pointer parameter is a matching mutable element or chunk. Additional arguments are copied scalars. It returns unit and must verify without caller requirements. The checker uses the callback's completed read and write summaries and rejects foreign assumptions, global memory access, allocation and escape. Each partitioned slice needs explicit `Read` and `Write`. When several slices are supplied, the checker proves every pair disjoint in backing-relative coordinates. `HUE-F021` points to both conflicting arguments. The native adapter owns the schedule and the join. `HUE-F018` points to a callback that cannot establish isolation.

To reuse a disjoint partition across an ordinary Hue function boundary, require `Disjoint(first, first.len(), second, second.len())` on the two slices. The caller proves the full extents and the callee can use that evidence for a scoped submission. An overlapping call fails with `HUE-M009` at the outer contract. [Modular partition regression](../tests/scoped_threads.rs)

Arbitrary closure captures, shared Hue atomics and lock guards, thread-local state APIs, and generic parallel iterator traits need a broader transfer and sharing model. The safe interfaces here accept named workers, scalar inputs, and explicitly scoped mutable regions.

[Scheduling, compile time, and binary size measurements](../benchmarks/PARALLELISM.md) · [Rayon reference](https://github.com/rayon-rs/rayon)


Typed `#threaded` dispatch uses the same target-selected native `ThreadRegistry`
as scalar dispatch and pump. The existing hosted adapter supplies its private
copied-dispatch symbol. A named target may explicitly opt in on its selected
scalar trusted C import:

```hue
trusted ffi fn adapter_dispatch(key:u64, worker:fn(u64)->u64, input:u64)->u8
    thread_copy: "adapter_dispatch_copy"
    effects:[Dispatch(worker)];
```

This metadata belongs only to the canonical registry's selected direct scalar
binding; it does not declare a Hue-callable function, nor give another foreign
declaration a typed callback or pointer permission. The private C entry has
the erased ABI `uint8_t adapter_dispatch_copy(uint64_t,
uint64_t (*)(const void *), const void *, uint64_t)` and is defined in the same
native source module as the selected scalar dispatch. Use an adapter-owned
symbol name outside the compiler/runtime namespace (the original hosted
`hue_std_thread_dispatch_copy` spelling is also allowed). For every generated
call Hue checks independently verified worker isolation, a closed Copy
payload, a nonzero concrete layout of at most 16-byte alignment, the exact
size and matching worker provenance. The existing <=128-byte ordinary
allocation-free path and >128-byte explicit caller allocation permission
remain. If the selected adapter has no copy metadata, typed dispatch is
unavailable only when reached; unused declarations do not link the host
queue. APE continues to reject this native boundary.

The **trusted native implementation**, not Hue's verifier, must copy the
entire initialized layout before reporting success, retain no sender address,
keep its own copy aligned for the callback, enqueue exactly once into the same
registry/FIFO as scalar dispatch, and reject stale keys, contended/full queues
or failed allocation without publishing a partial job. At most 128 bytes must
use allocation-free inline storage. A larger accepted copy has one privately
owned allocation, released after the callback or during valid queue cleanup.
The callback receives only the initialized private copy, which it must never
retain. If supplied, the selected pump drains this same queue and conservatively
may release private heap storage. The compiler does not prove a native
implementation's scheduler behavior, native memory handling or Main thread
identity. No named vendor SDK is claimed by this interface.
