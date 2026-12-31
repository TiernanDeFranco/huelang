# Target providers

A provider is a named, target-independent namespace of function signatures, not a struct, trait receiver or runtime value. Select exactly one whole implementation for the current target.

```hue
pub provider Leaderboard {
    fn submit(score: u64) -> bool;
}

#[target(Windows, Linux, MacOS)]
impl Leaderboard {
    fn submit(score: u64) -> bool { score > 0 }
}

#[target(Switch)]
impl Leaderboard {
    fn submit(score: u64) -> bool { score > 0 }
}

fn main() -> i32 {
    if Leaderboard::submit(42) { 0 } else { 1 }
}
```

These are illustrative, pure mock implementations, not Steam/Nintendo SDK calls. A provider function is selected by the compiler and lowers to an ordinary verified function call: no `self`, nominal implementation struct, allocation, cast, function pointer table or dynamic target test. `#[target(Windows, Linux, MacOS)]` selects any of the listed targets; nested target blocks intersect. Explicit target selection is required for provider implementations. Two active implementations of the same capability are rejected even if unused. A selected implementation must cover each declared function exactly once: checked Hue body, explicit native binding, or an explicit `unavailable method;` member. Implemented methods have identical canonical parameter and return types; omissions and duplicate members are hard errors. The declared allocation marker is an upper bound: a provider declared fn must have a fn implementation, while a declared @fn may select a plain fn body.

A provider name, function alias, or ordinary authored dependency function may mention an unavailable target capability. The interface still receives ordinary type checking, but an absent provider or explicitly unavailable method carries no code or proof authority. A function depending on an unavailable method is marked **UNAVAILABLE PROVIDER**, not verified, and its proofs, inferred contracts and body-derived memory summaries are not published or cached. An entry, native export, or compiled library that can reach such a definition is rejected with a target/provider call-chain diagnostic. References used as callbacks, trait witness tables and allocator-slot selectors participate in this gate; a missing method actually evaluated at compile time is also rejected. The compiler excludes literal-unreachable control-flow blocks, not arbitrary speculative dead code. Native output independently refuses a missing provider or unavailable definition: no runtime stub, trap, fallback or dummy trusted foreign declaration is generated. Unreachable selected methods need not be emitted as native code.

## Explicitly unavailable methods

A provider still has one selected implementation block. A target can
explicitly decline a method of that capability while preserving the
portable interface's other methods:

```hue
provider Storage {
    fn ready() -> bool;
    @fn open(path: &CStr) -> i32;
}

#[target(Freestanding)]
impl Storage {
    fn ready() -> bool { true }
    unavailable open;
}
```

There is no implicit partial implementation or runtime fallback.
`unavailable open;` retains the typed declaration but creates no callable
definition, native effect frame, assumed guarantee or allocator authority.
An unused import, alias or dependency path may mention it, but an actual
reachable call, compile-time execution, address reference used through a
callback, trait witness or exported entry gets a target-specific diagnostic
pointing to the selected unavailable member. A native Acquire or BorrowHandle
binding requires its concrete Release method to be available even if the
binding is never called. The declared ownership protocol is still checked
on targets where every resource method is explicitly unavailable.

A concrete synchronous ordinary Hue function may declare
`effects: [BorrowHandle(handle, Provider::close)]`. Its selected available
closer remains the actual trusted native Release declaration; all existing
borrow obligations and bounds proofs apply. If that closing slot is absent
or explicitly unavailable, the compiler validates its abstract Release
shape and the wrapper's ordinary signature restrictions, but installs no
permission frame at all. Even when the body never calls the closer, the
signature is a dependency on that missing provider. Unused imports and
unreachable wrapper definitions are legal, but reaching them through a
call, reference, compile-time evaluation or exported API is rejected.
No proof, inferred guarantee or reusable verifier cache entry is published
for an unavailable wrapper. Foreign imports and trait contracts do not
get this relaxation; this first form covers concrete authored functions.



## Target registration

Named custom targets use the exact manifest name, a PascalCase source identifier of up to 64 characters. They are independent of the ABI and OS. For example `name = "Switch"` with `os = "none"` makes `#[target(Switch)]` active, but does not enable any particular console SDK or prove its ABI. An unselected named target is inactive on ordinary Windows/Linux/macOS; it can remain in a portable source file. Built-in OS names retain their existing meaning. If a custom manifest also selects a built-in OS, both corresponding selectors may be active, so overlapping providers are diagnosed. Name identity, source environment and exact firmware recipe participate in the source projection cache.

Existing external target `[modules]` registration makes explicitly selected adapter roots available to the resolver. The provider implementation can live in the declaring source package, entry project, or a registered target module, not in an arbitrary unrelated dependency. If using a provider declared in another source module, just import its capability symbol. The implementation does not need a nominal target or receiver type. A target-specific implementation source may use trusted FFI with reviewed memory and effect contracts; the normal Hue function and verification pipeline still applies.

Dedicated registered native adapter roots that contain selected providers, including implementations with every member explicitly unavailable, use the same lazy C import behavior as the std library: C units imported using `use C` are included for reachable reviewed foreign calls, not just because a provider capability was declared or imported. Regular project module C imports are unchanged, and globally listed target `toolchain.sources`/libraries retain existing explicit build behavior. Registered source module paths and actively projected C import paths must exist at resolution time, even if no function ultimately needs linkage; guard unavailable SDK files at source/module selection. No SDK compilation occurs merely because the unused provider has a present native source import. Cross-module SDK adapter dependencies should be represented by explicit FFI references.

## Supported contracts and first standard capability

- Concrete synchronous function signatures and ordinary verified implementations.
- Canonical type and allocation-marker matching; no custom associated types, provider generics, dynamic representation or provider-as-type.
- Provider req/ens clauses accept the same bounded, parameter-scoped Boolean contract predicates as static trait interfaces, with capture-safe parameter/result substitution. Omitted implementation contracts inherit the declaration; explicit requirements may not be stronger, and explicit guarantees must imply the original guarantee. Every selected implementation must prove its inherited postconditions. Provider declarations can now specify a bounded native ownership effect interface for direct bindings, described below. Cost and runtime requirements remain unsupported. The ordinary body and reviewed FFI calls remain checked. A future provider-associated type may implement traits, but the provider itself cannot.
- Source package support only; no new separately compiled .huelib provider ABI.
- The standard library now exposes `std::fs::FileSystem::read_all@(path, out)` with the existing `Transfer` return, verified `result.bytes <= out.len()` guarantee, and selected Windows/Linux/macOS implementation using the existing caller-buffer read algorithm. A custom target may implement this same provider interface in a registered module; pure custom storage need not link host filesystem C. The legacy `std::fs::read_all` and `std::fs::File::read_all` are re-exports of the same selected provider function, not allocating wrappers. All three names share one typed contract and target reachability decision. The existing hosted whole-file implementation keeps native handles entirely inside a private helper. APE permits only the existing direct whole-file native call edges from the canonical standard-library helpers; indirect calls and references to native handle operations do not gain authority. The target-selected `FileSystem` interface covers the public native file-handle family: open/create/create_new and their byte-path forms; read/write/read_exact/read_until/write_all_bytes; seek/position/flush/size/metadata; and close. `File` re-exports those same selected methods. Every acquisition and operation uses the selected concrete close identity; hosted implementations bind the original trusted C declarations directly, preserving the raw imports. The same `FileSystem` capability also selects directory open/open_path/next/close through the separate concrete `close_directory` slot; `Directory` re-exports those methods. Both file and directory opaque pointers retain distinct ownership families even on the same selected provider. The standalone path metadata, create/remove directory/file, and explicit rename policy functions (CStr and byte-path versions) are direct selected aliases of their original hosted C symbols, with no public duplicate raw path API. The ordinary verified `read_into/write_from` wrappers use the selected file closer and selected read/write-all-bytes functions. They are shared authored Hue code, not extra provider methods. A missing selected closer leaves these wrappers unavailable without any native or memory frame, while a missing operation in a wrapper body follows the existing reachability rules. Whole-file `write_all`, `read_all_path` and `write_all_path` share the same selected provider and existing `Transfer` bounds; dynamic reads retain their full-buffer `Disjoint` precondition. The three legacy `std::fs` and `File` names re-export the selected methods directly. Their hosted implementations retain private native helpers; only the existing CStr read/write helpers have APE native-call privileges. Asynchronous file reads use the separate AsyncFileReads provider; a custom handle must never be passed to a different host-native family. On an external target without a supported source OS, reachable built-in hosted filesystem C operations (including async and directory operations) are rejected even with the filesystem capability enabled. Unused imports and pure status helpers remain legal. Use the selected custom provider, not a desktop fallback. A custom provider that only supports whole-file reads must explicitly mark every other declared method `unavailable` in its implementation (including both close slots). A partial native handle provider must bind the appropriate concrete close whenever it binds a file or directory acquisition or handle-borrow method. No method is implicitly supplied. The hosted `write_all` and `write_all_path` retain exact buffered-close error handling (the native finish consumes and clears the stream even on failure; mandatory outer resource release follows); raw handle operations remain outside APE's direct whole-file privilege. One-shot scalar thread jobs are now selected through ThreadJobs; channel/registry threading, default allocation, network, entropy and device providers remain next migrations. External profiles also support a limited allocation-free freestanding mode with explicit trusted startup and static ELF output; arbitrary foreign SDK adapters remain unsupported there. See [external targets](EXTERNAL_TARGETS.md).

## Native ownership method bindings

A selected provider may directly bind an existing explicit trusted C
declaration. The binding is a provider member, not a scoped import or a
new native symbol. Abstract ownership effects name a Release method of
the same provider; the compiler compares the selected concrete function
identities and typed frames before verification.

```hue
provider Disk {
    @fn open(path: &CStr, status: &mut i32) -> ^mut ()
        effects: [Read(path), Write(status), Acquire(Disk::close)];
    @fn read(file: ^mut (), out: &mut [u8], status: &mut i32) -> usize
        ens: [result <= out.len()]
        effects: [BorrowHandle(file, Disk::close), Write(out), Write(status)];
    fn close(file: ^mut ()) effects: [Release(file)];
}

#[target(Windows)]
impl Disk {
    use native::open as open;
    use native::read as read;
    use native::close as close;
}
```

The `native` module must already declare each named function with
`trusted ffi`, valid C ABI, matching typed parameters/return, identical
allocation marker, req/ens and native effects. Parameter bindings can
differ in name; contract and effect comparison uses their positions.
There is exactly one selected native function per method and no second
declaration, adapter wrapper or vtable. Existing foreign conditional
trust and all handle lifetime checks apply to the actual native
function. Ordinary Hue functions cannot acquire or release native
ownership by declaring a provider effect. An absent target slot carries
no native frame, proof or linkage.

Effects support Read, Write, Acquire, BorrowHandle and Release plus a
restricted existing independent-thread protocol. A provider may declare
`@fn start(worker: fn(u64)->u64, input:u64)->^mut ()`
with exactly `effects: [Start(worker), Dealloc, Acquire(Jobs::close)]`,
and an allocation-free `fn wait(handle:^mut ())->u64` with exactly
`effects: [BorrowHandle(handle, Jobs::close), Dealloc]`. One immutable
allocation-free scalar callback and copied scalar parameters are required;
waiting borrows one live opaque handle and returns a scalar or unit.
The wait must share the same typed Release slot with a valid declared
Start method in this same provider. An unavailable Start describes the
abstract family only; a selected wait still needs its concrete closer.
The Release slot must resolve to the same concrete closer. No new runtime
callback conversion, native trust, heap exception or synchronization proof
is inferred. The existing trusted native Start contract and caller-side
independent-worker verifier remain operative; missing or explicitly
unavailable members never install a permission frame. Start and Dealloc
are not general provider effects: other callback protocols (Call, Spawn,
Dispatch, Lend), arbitrary Alloc/Dealloc, loans, library-symbol
bindings, associated native types or custom runtime resource ownership
are not supported by this extension. `std::thread::ThreadJobs` now uses this restricted protocol for the seven
existing one-shot methods. Channels and the named Thread registry are
unchanged; no generic callback or worker transfer authority is introduced.
Bound native methods cannot be reached on APE or external pure
freestanding targets; existing whole-file APE support and the
reviewed freestanding caller-buffer leaf boundary are unchanged.
Registered target adapters retain existing reachability-based native
source selection; ordinary package C imports retain existing behavior.
Future filesystem close error reporting must consume the native stream
even on a failure and preserve the current finish-then-release
ownership pattern for late buffered write failures.

## Independent thread job capability

`std::thread::ThreadJobs` selects `start_u64`, `wait_u64`, `close`,
`worker_id`, `set_name`, `current_id` and `try_result_u64`. The existing
`std::thread` function names are direct re-exports of the selected native
functions; hosted Windows/Linux/macOS bind the same original trusted C
symbols. A custom target supplies an explicitly registered implementation
using the same typed effects and concrete closer. Start takes a known
independently verified scalar worker and copied input; null means no job
started. Wait joins while retaining the handle, close joins if needed and
consumes it; try-result may leave output unchanged before publication.
The implementation still owns native scheduling, queueing, join and memory
ordering behavior under the trusted SDK contract. No proprietary SDK or
arbitrary callback conversion is provided by the compiler.

Custom targets without a built-in hosted source OS cannot reach raw native
`std::thread` or `std::thread::channel` methods, even with the thread
capability enabled. Generated typed dispatch requires explicit selected
copy metadata on that target's registry; it never reaches the host queue
implicitly. The same restrictions are independently enforced in the native
emission plan, before linking host code. Unused imports/definitions and selected custom jobs may
remain legal without native host linkage. `Thread`, channels, the named
worker registry, generated thread fragments, and allocation protocols are
otherwise unchanged; the current `std::thread` freestanding import
restriction still applies. No desktop fallback is implicit.

## Clock capability

`std::time::clock::Clock` supplies `now()->Option<Instant>`, `utc_now()->Option<UnixTime>` and `sleep(Duration)->bool`. Existing `std::time::clock::{now,utc_now,sleep}` are direct re-exports of the exact selected methods. The built-in Windows/Linux/macOS implementation uses the existing reviewed host clock functions with checked duration-to-milliseconds conversion: zero sleep succeeds, nonzero fractional milliseconds round up, and requests beyond 4,294,967,294 milliseconds are rejected without blocking. No allocation or runtime provider dispatch is introduced. A missing clock can remain in unused authored code; a reachable direct or forwarded call is unavailable. A custom target may supply the same provider from a selected adapter module without compiling hosted OS C. The hosted `std::os::{monotonic_nanos,unix_millis,sleep_millis}` compatibility functions now adapt the same selected Clock, preserving the numeric units, None/false failure and zero-delay success / reserved UINT32_MAX sleep rejection. They retain the existing `std::os` hosted/import and external `os` capability rules, but a selected pure custom Clock needs no host C. The legacy `elapsed_seconds` numeric shim is unchanged and explicitly restricted to supported hosted OSes; its C conversion remains until a separately verified pure equivalent is available.

Monotonic readings are in nanoseconds in one clock domain and must not go backwards; UTC readings are milliseconds since the epoch and may move backwards. Clock acquisition can fail. Blocking sleep timing and scheduler behavior are target-dependent; a provider's actual clock accuracy and cross-call monotonicity are behavioral requirements, not proofs furnished by these typed signatures. Native Windows and Apple Silicon C development/release clock tests pass; Linux requires its own runtime tests.


## Console capability

`std::io::stdio::Console` supplies the five caller-buffer operations `read`, `write_all`, `write_error_all`, `write_encoded_utf8` and `write_error_encoded_utf8`. Each returns the existing `Transfer { bytes, status }` and proves that the transfer count cannot exceed the passed slice length. The ordinary public `read`, `write_all`, `write_error_all`, `write_text(string)` and `write_error_text(string)` functions forward to the same selected provider; the internal stack-encoded scalar writer does too. Existing print/println macros and caller-backed buffered streams keep their APIs and need no separate target binding.

The Windows/Linux/macOS source provider selects the existing reviewed native stream implementation only on those targets. No C handle crosses the Hue boundary; the underlying C implementation borrows process standard handles and never changes their mode or closes them. No allocation, buffering, runtime dispatch, extra read, retry beyond the existing native algorithm or hidden conversion is introduced. On real Windows consoles the text functions transcode valid UTF-8 to UTF-16, retrying no partial surrogate; invalid UTF-8 can return an I/O error. Redirected files/pipes and POSIX streams preserve the exact bytes even on the encoded-byte path. Raw byte methods do not transcode. The status/progress protocol preserves the existing zero-capacity no-op, EOF versus unavailable/would-block/I/O failure, and partial byte count. These behavioral requirements (including encoding and host progress) are not inferred solely from the numeric bound; native behavior remains a reviewed boundary.

An explicit custom profile with the `io` capability may register its own selected Console implementation. External profiles may select the hosted driver or the limited pure-Hue freestanding mode described in [external targets](EXTERNAL_TARGETS.md). The built-in firmware path can leave Console unused; its `#[target(freestanding)]` directive selects the project environment. An explicit `#[target(Freestanding)]` or `#[target(X86_64Qemu)]` selector supplies an implementation for that environment or exact firmware recipe, respectively. A pure provider need not compile the hosted C transport. Freestanding code may still import the declaration, status values, or unused helper functions that mention Console; reachable missing methods, including through formatting or buffering, fail at the provider gate. The low-level encoded-byte API exists to support stack-encoded characters without inventing unchecked string conversions; use the validated string convenience functions for ordinary text. Actual Windows redirected I/O is tested on C and Cranelift. On Apple Silicon, source-free C development/release tests confirm raw and UTF-8 byte preservation, zero-length/EOF, partial buffered progress, and formatted output. The native filesystem provider likewise matches legacy caller-buffer semantics for complete, short, missing, and empty files; its strict native C boundary also checks every byte of a 1,048,577-byte Unicode-named file and sentinels around full and truncated buffers. These are reproducible with `cargo test --locked --test console_provider --test provider_contracts macos_ -- --ignored` on Apple Silicon with Apple Clang; the ARM Cranelift backend is not claimed. Linux and real Windows interactive console behavior require their own native runtime validation.

## Freestanding environment and actual firmware recipes

Lowercase `#[target(freestanding)]` and `#[target(hosted)]` are project configuration. Uppercase `#[target(Freestanding)]` and `#[target(Hosted)]` are declaration/scope selectors and may select whole provider implementations. `#[target(X86_64Qemu)]` selects only the actual built-in `x86_64-qemu` firmware recipe, not every target lacking an OS. These built-in selectors are reserved from external profile names. OR lists and nested intersections work the same way as for OS targets. A source-only environment directive outside all selectors reprojects the entire entry before loading imports, including when the incoming OS is already `none`. The selected firmware recipe itself explicitly selects the freestanding environment.

A pure mock adapter illustrates the syntax; a real hardware adapter must implement the declared behavioral and memory contracts:

```hue
#[target(freestanding)]
use std::time::{Duration, Instant, UnixTime, instant_from_ticks};
use std::time::clock::Clock;

#[target(X86_64Qemu)]
impl Clock {
    fn now()->Option<Instant>{instant_from_ticks(123)}
    fn utc_now()->Option<UnixTime>{None}
    fn sleep(delay:Duration)->bool{delay.is_zero()}
}
fn main()->i32 { if Clock::now()==None { 1 } else { 0 } }
```

This is intentionally not a hardware timer. Selecting a firmware recipe grants no additional FFI, allocation, SDK or native ownership authority. A broad and an exact implementation active simultaneously are rejected, even if unused. Named external freestanding SDK manifests remain a separate driver capability; `os = "none"` on an external hosted profile does not select Freestanding.

## Portable allocation markers and selected free implementations

A provider's declared allocation marker is the portable calling interface.
An allocation-capable provider can have an allocation-free implementation
on a target; this does not change the source call signature.

```hue
provider Storage {
    @fn read(out: &mut [u8]) -> usize ens: [result <= out.len()];
}

#[target(Hosted)]
impl Storage {
    @fn read(out: &mut [u8]) -> usize {
        // Hosted implementation is permitted to allocate.
        let value = try_alloc@(42);
        if value == None || out.len() == 0 { return 0; }
        out[0] = 42;
        1
    }
}

#[target(Freestanding)]
impl Storage {
    fn read(out: &mut [u8]) -> usize {
        if out.len() == 0 { return 0; }
        out[0] = 42;
        1
    }
}

@fn main() -> i32 {
    let mut data: [u8; 1] = [0];
    let n = Storage::read@(&mut data);
    if n == 1 && data[0] == 42 { 42 } else { 1 }
}
```

Both branches use the exact same `Storage::read@(...)` notation and
caller allocation permission. An ordinary `fn` cannot call this
allocation-capable interface, even when the selected provider currently
has a free body. A `fn` provider declaration cannot be implemented
by an `@fn`. The compiler retains separate interface and body markers.

When the selected plain `fn` provider closure is independently verified
to have no allocation, resize or deallocation effects, the verifier may
recognize that actual fact at a direct, concrete call site. It does not
change the allocation permission, manufacture ownership facts, waive
native trust, or grant the same effect refinement to indirect calls,
generic proof fallbacks, unresolved recursive callees or ordinary
allocation-capable function interfaces. A strict heap audit may accept
the free selected provider on the freestanding target while rejecting
the same portable source on a target that uses allocation. Existing
trusted native calls remain conditional and cannot establish this fact.

The public filesystem and native handle APIs are not migrated by this
change. The reviewed native provider bridge remains the existing plain
`fn` interface; the separate native protocol and ownership restrictions
remain unchanged.


## Entropy capability

`std::crypto::Entropy` (also `std::crypto::random::Entropy`) selects
`@fn fill(out: &mut [u8]) -> bool`. Windows, Linux and macOS use the same
existing reviewed `hue_crypto_random` C adapter and exact `Write(out)`
boundary: BCryptGenRandom, getrandom (including interrupted reads), and
SecRandomCopyBytes respectively. Only the selected host imports its native
source and runtime library. No algorithm implementation or ABI has changed.
The ordinary `std::crypto::fill@` and `std::crypto::random::fill@` names share
the original Boolean public wrapper. Empty output succeeds; the wrapper
clears the entire caller-supplied slice if the selected provider reports
failure, including a partial write by a custom adapter. This is an ordinary
observable buffer clear, not a guarantee that independent secret copies
or registers have been erased. No additional allocation is introduced.

A named hosted custom target can supply the same `Entropy` provider in its
registered module, using only its authorized native random service. There
is no implicit host adapter, deterministic PRNG or success fallback.
An absent or explicitly unavailable provider cannot be reached. A provider
must return true only after every output byte has been filled with genuine
cryptographically secure entropy; direct provider calls rely on the actual
selected implementation and must not use the output on failure. Neither
randomness quality nor success completeness is proved by the signature;
trusted native service behavior remains conditional. The broader
`std::crypto` hosted-import restriction and pure external freestanding
native-boundary restrictions are unchanged, so this is not a certificate
for arbitrary hardware entropy or proprietary console SDKs.


### Native cleanup-on-acquire protocol

A selected native acquisition can open resources or allocate intermediate
storage and release them on failure before returning its one owned opaque
handle. For this shape the provider may declare exactly
`@fn open(input: &CStr, size: usize, status: &mut i32) -> ^mut ()`
with `effects: [Read(input), Write(status), Dealloc, Acquire(Resource::close)]`.
The rule is typed, not special to filesystem names or CStr: one distinct
whole shared C-readable region and one whole mutable C-writable region,
other immutable copied scalar parameters only, no additional callbacks,
raw untracked addresses, static effects, borrowed handles or Start.
The existing signature/contract/permission comparison binds the exact
trusted native function and exact concrete Release identity; the native
implementation must not retain either caller view. The usual C frame
and caller preconditions still apply (including explicit Disjoint
requirements if overlapping buffers are not allowed by the native
contract). Neither an abstract nor an unavailable provider method installs
native authority. This is not a general Dealloc permission, async
scheduler, callback bridge or a way to manufacture a handle in Hue.
A cleanup acquisition does not establish the separate Start family
required for a BorrowHandle/Dealloc wait. Existing ordinary ownership
and native scalar-worker protocols are unchanged.


## Asynchronous file reads

`std::fs::async_io::AsyncFileReads` selects the existing four operations
`start_read@`, `poll_read`, `request_cancel` and `close_read`. The old
`std::fs::async_io` names are direct re-exports of the same selected native
function IDs. The original hosted C symbols, cleanup-on-acquire effects,
poll bound and cancellation status contract are unchanged. The Windows,
Linux and macOS implementation uses the existing actual native worker;
there is no synchronous fallback or language callback. Start opens the
path on the caller and the worker owns the resulting file and scratch.
No caller path/status pointer survives start. Poll only copies published
bytes when they fit, leaves short/pending/cancelled destinations unchanged,
and permits repeat reads of a completed result. Cancellation requests
compete with completion; confirmation is published after the native file
is closed. Close requests cancellation if necessary, joins the worker and
consumes this handle. The exact async closer is distinct from ordinary
file, directory and ThreadJobs resource families.

A custom named hosted target can bind all or some methods through its
selected native adapter, explicitly marking unsupported methods unavailable.
The acquisition and all handle borrows must share an available concrete
async Release slot. Unused imports do not link native units; reached
unavailable methods fail. Legacy raw hosted async names remain typed, but
reached canonical hosted FS raw calls on a custom OS without a hosted
backend are rejected by both frontend and native planner. APE and pure
external freestanding restrictions are unchanged. The caller-visible
status protocol (including pending=8, cancelled=9, destination-too-small=10)
and real worker behavior are requirements of the native adapter, not
claims that arbitrary custom native code is independently verified.


## Bounded scalar thread channels

`std::thread::channel::ThreadChannels` selects the existing nine bounded
scalar request/result channel operations: open_u64, try_send_u64,
try_receive_u64, receive_u64, close, worker_id, set_name, try_submit_u64
and try_latest_u64. Existing channel names re-export the exact same selected
native IDs. The hosted Windows/Linux/macOS implementation binds the
original C declarations and independent scalar Start callback proof,
preserving the positive capacity requirement and exact caller effects.
Both queued work and unread results count against capacity. A receive
returns the oldest ready result, a latest receive discards older completed
results without consuming unfinished work, and zero leaves output
unchanged. Try-submit and try-latest may report lock contention. Close
finishes the running callback and releases the channel, discarding pending
work/results. This concrete closer family is distinct from one-shot
ThreadJobs and from registry launch/shutdown or attach/detach.

A registered named hosted target can explicitly supply the same native
channel protocol. Missing capability or method does not fall back to the
host; reached unavailable methods fail and dormant imports do not require
native linkage. Raw legacy hosted channel names retain the existing
frontend and native planner guard for custom OS targets. The named worker
registry, Thread record, generated typed dispatch/copy bridge, private
stateful native channels and other worker APIs are not migrated by this
change. Their callback and lifetime protocols remain distinct; no raw
typed payload authority or extra callback effects are introduced.


## Named thread registry

`std::thread::ThreadRegistry` (also `std::thread::channel::ThreadRegistry`)
selects nineteen existing native operations: launch, shutdown, register_key,
find_key, try_find_key, peek, submit, run_to, busy, sync, publish, push, pull,
create, stop, attach, detach, dispatch and pump. Hosted Windows/Linux/macOS bind the original reviewed native
declarations and exact effects. Launch owns a snapshot worker with a
concrete Shutdown release slot and the existing independently verified
Start callback and positive capacity precondition. `Thread::register`
borrows only that selected owner and calls its selected register_key;
it is not allowed to borrow a ThreadChannels, ThreadJobs or callback
binding handle. The existing public launch/shutdown names are direct
re-exports, and the ordinary Thread methods and destination use the same
selected key registry. `Thread::main()` and `id()` remain pure.

A Thread record remains a copyable key, not a native resource or owning
reference. The native registry must reserve 0 as invalid, 1 as Main and
never reuse a successful named key. Successful shutdown removes the
registration before releasing its resources. A stale key must not resolve
to its replacement or touch retired storage. Registration copies the
name during the call, lookup/submit never expose a pointer, and ownership
is still checked against the precise selected Shutdown method. A named
custom target may implement this snapshot protocol in a registered native
module. The pure Hue interfaces prove memory and handle use; no claim is
made that arbitrary native code actually enforces its semantic registry
requirements.

Main job pumping follows the selected registry, including compiler-reserved
typed copy dispatch when the selected adapter supplies explicit copy metadata. On the existing host registry run_to accepts
managed workers only; launching a plain snapshot worker does not grant
that authority. Selected managed methods consume the same native registry. Dormant unsupported imports require no
native linkage and no missing provider grants authority. Raw legacy host
symbols retain both frontend and native planner checks. There is no new
key lifetime proof, general Dealloc permission or user callback bridge.


### Paired keyed registry lifecycle

A native adapter can own resources in a registry keyed by a copyable `u64`,
rather than hand out a native pointer. The first supported lifecycle shape is:

```hue
provider Registry {
    @fn create(name: &[u8], capacity: usize) -> u64
        effects: [Read(name), RegistryCreate(Registry::stop)];
    fn stop(key: u64) -> u8 effects: [RegistryStop(key)];
}
```

Bind these methods directly to trusted C declarations with the same effects
(the concrete create names its native stop). The pair is checked by exact typed
selected function identity, including when slots are unavailable. The native
create may allocate or free intermediate private resources and read one scoped
shared C region; all remaining inputs are copied scalars. Stop receives only
the copied key and may release registry resources, returning a status. Both
effects conservatively count as deallocation, and create still requires `@`.
An available native create requires a concrete available paired stop. There is
no generic provider Dealloc admission, callback, raw pointer or borrowed-handle
authority in this shape.

These are explicit trusted native contracts, not verified native implementation
behavior. The adapter must never retain the caller's borrowed data, must
synchronize registry access as needed, and must reject stale or arbitrary keys
without touching retired storage. Resource-owning registry cleanup and key
uniqueness are obligations of native code. Hue does **not** infer a live key,
convert it into an owned pointer, require every key to be stopped, or infer that
stop succeeded; callers observe native status. Absent slots never provide a
permission frame. Existing unrelated raw trusted Dealloc, opaque Acquire/Release
and scalar Dispatch are unchanged by this compiler capability.


### Managed keys and worker leases

The same `ThreadRegistry` now also selects four managed operations:
`create`, `stop`, `attach`, and `detach`. `Thread::new@` and
`Thread::stop` call the selected keyed pair with the existing copied name
and capacity semantics; `bind`/`unbind` re-export the exact selected
Start/Acquire and Release lease functions. The original native C
symbols are unchanged. A managed key and a snapshot key share one name
and monotonically non-reused identity namespace, while the registry-owned
managed resource is distinct from a snapshot launch owner. Stop does not
consume an opaque Hue handle or infer successful release; it returns
status. The existing hosted stop refuses snapshot keys, stale keys,
live callback leases and outstanding work. Detach drains accepted jobs
and releases only the callback lease, not the managed registry resource.
A selected custom adapter must preserve these native semantics.

New custom implementations must explicitly bind or mark unavailable all
four managed slots. A selected concrete create requires its exact paired
stop, and attach requires its exact concrete detach; no incomplete
available ownership pair is permitted. Raw hosted thread symbols remain
guarded on named custom OS. Main scalar pump shares the selected registry.
Compiler-only typed copy dispatch additionally requires explicit copy metadata
on the selected scalar Dispatch adapter; no extra callback authority is introduced.


### Bounded scalar Dispatch contract

A provider can directly bind the existing independently verified scalar
callback queue effect, initially only the exact allocation-free shape:

```hue
provider Queue {
    fn dispatch(key: u64, block: fn(u64) -> u64, input: u64) -> u8
        effects: [Dispatch(block)];
}
```

The selected native C declaration must have the exact same typed signature
and frame. There is one immutable named callback, copied scalar key and
payload, and no other effects or allocation permission. The verifier still
requires a resolved, independently verified callback with no extra caller
requirements, shared/foreign memory footprint, or allocation. The native
adapter is responsible for the bounded queue, copied scalar data, and
eventual accepted execution; the returned status conveys acceptance, not
completion. Unavailable slots have no frame, and no runtime dispatch or
additional callback authority is created by a provider. The standard `std::thread::ThreadRegistry::dispatch` now directly binds the
original independently verified scalar native declaration. The legacy
`std::thread::dispatch` alias and scalar `#threaded` lowering select that same
function, using the selected managed key namespace. Custom implementations
must explicitly supply or mark unavailable this method. Raw canonical hosted
Dispatch remains guarded. The compiler-only typed-copy bridge selects the
same registry when its explicit copy metadata is present.
No additional callback authority or runtime enforcement of main thread
identity is introduced.

The compiler also supports an explicit paired queue drain in an independent
provider, now used by the standard ThreadRegistry pump:

```hue
provider Queue {
    fn dispatch(key: u64, block: fn(u64) -> u64, input: u64) -> u8
        effects: [Dispatch(block)];
    fn drain(limit: usize) -> usize effects: [QueueDrain(Queue::dispatch)];
}
```

Bind both to trusted C declarations with the same concrete effects.
The native drain uses `QueueDrain(native_dispatch)`, resolving to the
exact allocation-free scalar Dispatch in the **same native adapter
module**. It accepts one immutable copied size and returns a size
(`usize` is the unsigned 64-bit size type on all four currently supported
C ABIs: Win64, SysV64, AAPCS64 and AppleArm64; no 32-bit target ABI is
supported). The selected pair
must be the two actual native bindings of the same provider, and a
bound drain cannot reference an unavailable dispatch slot. Unavailable
slots describe signatures but carry no native authority or callback frame.

The native contract is limited to running up to that many previously
accepted independently verified queue callbacks and releasing only private
queue storage, returning the number processed. No allocation, caller
pointer storage, arbitrary additional effects or callback admission is
authorized by the drain. It is an ordinary fn with a conservative
deallocation effect, so the existing heap-forbid and protected timer
rules still apply. It does not prove caller thread identity, initial
queue contents, synchronization or actual native code correctness.
No runtime provider registry or new generic Dealloc permission is added.
Inline trusted C and ordinary Hue bodies cannot declare QueueDrain.

`ThreadRegistry::pump(limit)` selects the original native hosted pump or
the named custom adapter paired to its exact selected scalar Dispatch.
The ordinary `Thread::pump(limit)` convenience method calls that same
selected function; it does not allocate. Both direct and scalar macro
dispatch can enqueue Main jobs into this same namespace, with the
existing limit and count semantics. A custom adapter must explicitly
bind or mark unavailable pump; a selected concrete pump requires its
selected concrete dispatch. Missing pump never falls back to the host.
Hosted generated typed copies still use the original native queue and
this same pump; they retain their existing 128-byte inline/large
allocation boundary. Custom typed-copy is available only through explicit
metadata on the selected scalar Dispatch adapter, with no hosted fallback.


### Compiler-generated typed thread dispatch

The canonical `std::thread::ThreadRegistry::dispatch` selected trusted native
declaration may carry `thread_copy: "private_native_copy_symbol"` before its
effects clause. This is optional metadata on that exact existing scalar
binding, not a new provider member or general native-call permission. See
[SCOPED_THREADS.md](SCOPED_THREADS.md) for the private erased ABI, copy ownership,
worker proof, inline capacity and selected source-module obligations. A target
which supplies scalar dispatch but no typed copy metadata retains scalar
behavior; a reachable typed `#threaded` call is rejected without native host
fallback. No implementation is selected by searching raw symbol names.
