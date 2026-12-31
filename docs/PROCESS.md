# Hosted child processes (std::process)

An explicit process API for tools, build systems and applications. `spawn`
accepts a NUL-terminated executable path (`&CStr`), an initialized byte slice
of packed NUL-terminated arguments, and a status output. An empty slice is
zero arguments; a single zero byte is one empty argument. Every argument is
passed directly, without a shell, PATH lookup or scripting interpretation.
`argv[0]` is the executable path. Explicit relative paths resolve against the
current working directory; the process inherits its environment and working
directory. On Windows the provider converts strict UTF-8 to UTF-16 and quotes
arguments according to the CRT parsing convention. Other application-specific
Windows command-line parsers may interpret the resulting text differently.
POSIX uses `posix_spawn` and passes argument bytes without shell expansion.

A successful spawn acquires a distinct opaque `Child`. Check null before
using `poll` (nonblocking), `wait` (blocking) or `close`. `wait` and `poll`
cache the observed exit status; repeated waits are valid. `ExitStatus.kind`
separates normal exit from a POSIX signal and `.code` is the full unsigned
Windows exit code or POSIX exit/signal number. `close` consumes the handle and
waits for an unreaped child to avoid leaking a zombie: it does not kill or
detach the child and can block indefinitely. Use `poll` for responsive loops.
The initial interface does not yet support timeout, cancellation, custom
environment, child directory, separate redirected streams or detached processes.
Windows does not inherit arbitrary process handles; POSIX descriptors follow
normal spawn inheritance and close-on-exec behavior.

The native boundary is explicitly trusted. The verifier checks scoped handle
acquisition, null checks, borrow and release on all paths. A native provider
limits packed arguments to 1 MiB/4096 entries, validates termination and
reports host errors. Invalid input and OS failure don't acquire a resource.
No unchecked code or local trust directives are needed to use this API.
The OS provider is enabled on hosted Windows, Linux and macOS, and requires
the `process` capability in external targets. Freestanding/APE native calls
are rejected, while pure constants can still be imported. Native Windows execution passed on both C and Cranelift development and release builds, checking exact argument bytes/Unicode, repeated waits, missing executable, invalid arguments and nonzero exit. Native Apple Silicon C development/release tests also pass exact argv delivery,
repeated wait, missing/malformed executable and normal/signaled exit. A separate
strict C PID oracle checks 40 actual child processes are reaped (including
close without prior wait), verifying waitpid returns ECHILD after close. Linux
runtime behavior is not claimed.

See [the child process fixture](../examples/process_child/) and
`tests/std_process.rs` for argument delivery, Unicode, repeated wait, error
handling and negative handle cases.

## Blocking bounded output capture

`capture@(executable, arguments, &mut output, &mut exit, &mut status)`
launches an explicit program without a shell, supplies EOF on standard input,
and merges standard output and standard error into a caller-provided byte
buffer. It returns the stored prefix length (never larger than capacity).
Binary bytes, including zero, are preserved; no terminator is added. Nonzero
child exit status is distinct from errors launching or reading the process.

If output exceeds capacity, the remaining pipe bytes are drained and discarded
before waiting for the child. The caller receives output_limit (7) and the
actual exit status. This works even at zero capacity and prevents a full pipe
from blocking a child merely because the output buffer is full. It is not a
timeout, cancellation or process-tree supervision API: a child or descendant
holding a pipe open can delay completion indefinitely. Host errors take
precedence over the truncation status.

Windows uses an explicit inherited-handle list for the two child standard
handles, not broad inheritance by this call. POSIX uses spawn file actions,
close-on-exec pipe descriptors and /dev/null for input; Linux creates the pipe
with atomic O_CLOEXEC, while other POSIX targets flag descriptors after creation
and do not promise atomicity against unrelated concurrent fork/exec calls.
External native code must observe its host's handle-inheritance policies.

Native tests on Windows preserve bytes 0 and 255, merged stream order when
explicitly flushed, distinct exit code 37, untouched buffer tails, missing and
malformed executable calls, and draining 1 MiB into three- and zero-byte
buffers without deadlock, in all four backend/profile configurations.
Native Apple Silicon C development/release runs preserve merged binary bytes,
untouched tails and child exit status, and drain 1 MiB into three- and zero-byte
buffers. A strict C oracle additionally closes its own standard descriptors
0/1/2 before capture to exercise safe descriptor relocation, then verifies the
truncated bytes and reaps the child. Linux runtime is not claimed; the POSIX
non-atomic close-on-exec limitation above still applies on macOS.

## Command-line arguments

`std::process::arguments::count(&mut status)` returns the number of
arguments, including the executable at index zero.
`arguments::get(index, &mut bytes)` returns a bounded ReadResult, copying
the exact byte string without a NUL terminator. An empty argument succeeds
with zero bytes; out-of-range indices and insufficient storage are distinct
errors. No partial copy on capacity refusal.

The ordinary Hue entry signature remains `fn main()` or
`fn main()->i32`. When a stock argument provider is reachable, both native
backends generate a C ABI main accepting argc/argv and initialize the host
provider before calling Hue's entry. Windows takes a single process-lifetime
UTF-16 argument snapshot using CommandLineToArgvW and converts individual
arguments to strict UTF-8 on demand. POSIX retains the native argv bytes
from the CRT; native code must not mutate those strings or their pointers
while the interface is used. There is no heap allocation per retrieval.
A foreign host calling a Hue library without the generated executable entry
has no initialized argument provider and receives host_failure. Unused
imports do not introduce startup initialization or a library dependency.

The capability gate rejects reachable native process submodule operations
on freestanding and unsupported targets, while preserving pure constants.
Windows native tests cover empty, quoted, space-containing and Unicode
arguments, exact byte lengths and capacity refusal, both C and Cranelift
development/release; unused imports produce the same executable length
and no argument initialization in the link map. Native Apple Silicon C
development/release tests verify actual empty, Unicode, quoted and space-containing
arguments, capacity refusal and untouched output, and the process environment
fixture verifies missing/empty/Unicode values and current directory in a
private Unicode-named directory. All six native executables run after deleting
their own source and build cache. Reproduce with
`cargo test --locked --test macos_native_process -- --ignored --test-threads=1`.
This does not claim Apple ARM Cranelift or Linux native runtime verification.
