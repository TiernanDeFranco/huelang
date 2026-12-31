# Apple Silicon native threads

The hosted C adapter is verified with Apple Clang on Apple Silicon in development and release builds. The native regression executes standalone and joined threads, bounded FIFO mailbox behavior, particle batches, modular partitions, and serial, explicit and automatically sized reusable pools after project source removal.

Run:

```sh
cargo test --locked --test macos_native_threads -- --ignored
```

The test also compiles the three native pool, thread, and mailbox translation units with `-std=c11 -Wall -Wextra -Werror`. The POSIX pool selects `_DARWIN_C_SOURCE` on Apple before `_POSIX_C_SOURCE` so Apple's processor-count query is available. This does not change pool scheduling, resource limits or the Windows/Linux paths. The native C checks do not imply ARM Cranelift support.
