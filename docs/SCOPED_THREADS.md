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
