# Hosted networking (std::net)

This module provides scoped IPv4/IPv6 TCP and UDP sockets, numeric addresses,
blocking hostname resolution, per-socket readiness waits and native blocking
I/O timeout options. It uses the native hosted socket provider on Windows
(Winsock), Linux (POSIX) and macOS (Darwin POSIX), without third-party libraries. Connect deadlines,
multi-socket event polling and higher-level protocols remain planned. TCP
connects and accepts block unless a listener has been set nonblocking. Each
newly accepted stream starts in blocking mode.

## Resource and buffer contracts

- A successful TCP listener/stream or UDP bind acquires a distinct opaque
  handle, and null is explicit failure. Each handle must be closed exactly
  once through its corresponding close function on every normal return path.
  Null access, wrong close, double close and use after release are rejected.
- Transfers read or write caller-owned initialized byte slices. The returned
  count is bounded by the slice length. The status output separates partial
  progress, would-block, EOF, invalid input, connection failure and truncation.
  No application heap allocations occur inside these transfer wrappers.
- TCP is a byte stream, not a message transport; successful writes can
  transfer only a prefix. A zero-capacity TCP read is success with zero bytes,
  whereas a nonempty read returning end_of_stream denotes peer shutdown.
- A UDP send represents one datagram and rejects payloads above 65,507 bytes.
  Receive consumes a datagram; truncation is distinct from success and
  returns only bytes present in the caller's storage. A zero-byte datagram is
  a successful message. Peer endpoints report IPv4 addresses in host order.
- Calls can block. Use nonblocking mode and handle would_block in a game loop.
  The current interface does not provide async IO or encryption.

All native declarations are explicitly trusted: the compiler proves the
caller's handle protocol and buffer-count obligations, not the host OS
implementation. The C adapter bounds the transfer counts and balances socket
and startup references. No unchecked instructions or local trust directives
are introduced.

## Per-socket blocking I/O limits

All IPv4 and IPv6 TCP streams and UDP sockets support independent read and
write limits. For example:

```hue
let result = net::udp_set_read_timeout(socket, 250);
let mut actual: u32 = 0;
let status = net::udp_read_timeout(socket, &mut actual);
```

Use the corresponding `tcp`, `tcp6`, `udp` or `udp6` prefix and
`set_read_timeout`, `set_write_timeout`, `read_timeout` and
`write_timeout`. Set zero to restore the platform default (no timeout).
Values above i32::MAX ms return invalid_input without changing the setting.
Getters return the effective native interval rounded up to milliseconds;
a host error sets the output to zero. The OS may round the configured limit.

These settings leave nonblocking mode unchanged. Expiration may be reported
as would_block on Linux/macOS or timed_out on Windows, and a failed TCP transfer
may leave a connection unusable. Timeouts are not total transaction,
connect or accept deadlines. Use an explicit readiness wait for a portable
timeout outcome and handle partial I/O separately.

The [timeout example](../examples/net_timeouts/main.hue) establishes real
loopback sockets, tests independent read/write options, invalid duration
refusal, reset, nonblocking behavior and four finite blocking receives
without data. Native Windows C/Cranelift dev/release runs all returned successfully in 229–246 ms for four 40 ms configured waits, with each individual read taking at least 30 ms on the monotonic clock. The UDP socket then received a real packet after timeout, and nonblocking mode preserved the configured timeout. The compiler checks the exact handle protocol; native
OS behavior remains conditional on the provider.

## Build and run

The [loopback example](../examples/net_loopback/main.hue) runs TCP and UDP
against ephemeral local ports, verifies buffer bounds and tests the expected
packet behavior. It requires neither an Internet connection nor a remote server.

```sh
hue verify examples/net_loopback --audit --deny-unchecked
hue run examples/net_loopback --backend cranelift --release
hue run examples/net_loopback --backend c --release
```

On Windows the compiler links Winsock only when a reachable native network
call needs the provider. Freestanding and unavailable hosted targets reject
reachable native network operations. An external target must explicitly
provide the net capability. Pure use of the endpoint type and constants does
not require native linking.

Status values are defined by functions in the module rather than host errno
constants. Do not presume a failed operation sets a meaningful peer: only a
successful receive/accept supplies a valid remote endpoint (on truncation,
Winsock may not report a source).

## Validation

Run `cargo test --locked --test std_net` for verification boundaries.
With a matching installed compiler and native tools, set
`HUE_TEST_PORTABLE_CLI` and run
`cargo test --locked --test std_net -- --ignored` for C and Cranelift in
both development and release profiles. Native provider claims are limited to
the host platforms actually exercised. On Apple Silicon use the C backend;
ARM Cranelift is not implemented.

Windows x64 evidence: all four native C/Cranelift dev/release builds passed the extended loopback example eight times each (32 executions); the independent 16-repeat C provider oracle in tests/fixtures/net_provider.c passed with -Wall -Wextra -Werror. Freestanding/foreign-target negative and DCE tests passed. Linux source is included, but the installed WSL distribution has no C toolchain, so Linux native behavior was not executed.

### Apple Silicon native evidence

Darwin may return from `recvmsg` with zero bytes and no sender address
when the iovec has length zero, even before a UDP packet arrives.
For a zero-capacity caller buffer the Darwin implementation now receives
into one private scratch byte. A genuine empty datagram is consumed
with success and its sender address; a nonempty datagram is consumed
with truncation and zero returned bytes. The caller buffer is untouched.
A nonblocking receive without a datagram returns would_block, not an
invented empty datagram. Linux and Winsock keep their existing paths.

`cargo test --locked --test macos_native_net -- --include-ignored --test-threads=1`
runs bounded subprocesses using only localhost/ephemeral loopback ports,
with Apple Clang and no graphical application. Both C development and
release builds of the IPv4/IPv6 loopback, buffered I/O, readiness,
timeouts, local resolver and zero-capacity fixtures execute after copied
source and private build cache are removed. The independent C oracle
runs at -O0/-O2 with strict warnings, covering actual peer identity,
empty/nonempty/truncated datagram consumption, untouched sentinel bytes
and nonblocking absence for both address families. It also verifies TCP
write after shutdown returns EPIPE as an I/O failure with SIGPIPE
unblocked and its default disposition inside the isolated helper.
This does not test Internet servers, remote DNS, ARM Cranelift, or
prove the native C/OS implementations.
