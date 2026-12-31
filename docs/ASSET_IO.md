# File, binary and compression APIs

`std::io` reads and writes little- and big-endian integers over caller-owned byte slices. It also supports unsigned 32- and 64-bit variable-length integers and checked alignment. `std::bits` reads and writes little-endian bit fields at arbitrary bit offsets with widths from 0 through 24. Both modules use verified Hue code. Their operations are allocation-free and are available on freestanding targets.

An invalid offset or truncated fixed-size field returns `None`. A failed fixed-size write returns `false` without changing the buffer. The `read_var_u32` and `read_var_u64` results distinguish truncation, invalid lengths and noncanonical encodings. Use the signed ZigZag helpers with these unsigned encodings. The compiler checks each index, conversion, arithmetic operation and shift using facts established by the implementation.

## Files and directories

Use `File::read_all@(path, &mut buffer)` and `File::write_all@(path, &bytes)` for bounded whole-file transfers. Their `Transfer` gives the completed byte count and portable status. `std::fs::error` maps error statuses to `Option<IoError>`. A short read can report EOF and a nonzero count. A read beyond the provided capacity reports `capacity_exceeded` rather than growing the buffer.

Open or create a scoped file handle for incremental reads, writes, seeking, flushing and metadata. Select buffered or unbuffered I/O at open. A null acquisition is handled explicitly. Close a successful handle before every return. The verifier tracks every alias of that handle, including across seek and flush. The bulk helpers handle this lifecycle in their Hue bodies. `File::write_all@` reports a buffered close failure, while durability is left to the OS. `Directory::next@` writes a file name into a supplied buffer and permits retrying an entry that did not fit. [File example](../examples/file_io/README.md)

For stream-oriented reads on an existing handle, `File::read_exact@(file, out, &mut status)` fills the requested initialized slice or reports the actual prefix and EOF/error. It consumes no extra probe byte. `File::read_until@(file, delimiter, out, &mut status)` consumes through and includes the first matching byte, including NUL; it returns `ok` for a delimiter, `end_of_file` for an unterminated final prefix, or `capacity_exceeded` when the buffer fills before a delimiter. An exact-fit delimiter succeeds; an exact-fit unterminated prefix reports capacity and the next call can discover EOF. A zero-length delimiter read reports capacity without consuming a byte; a zero-length exact read succeeds on a read handle. `File::write_all_bytes@(file, data, &mut status)` completes writes on an open write handle or reports partial progress. Buffering, flush and final close remain explicit; this API does not claim durability. All three verify the handle's acquisition/release identity and the returned count bound. They use the caller's storage and the selected host buffering mode, not a growing Hue allocation.

`std::fs::rename_no_replace@(source, destination)` refuses an existing destination using the host's native no-replace policy (Windows MoveFileExW, Linux renameat2 with RENAME_NOREPLACE, or Apple renamex_np when available). It never substitutes a racy existence check. `rename_replace@` explicitly permits the host's native replacement rules. Neither enables cross-volume copy/delete or recursive deletion; `cross_device()` and `unsupported()` are distinct failure categories, and durability is not promised. The host controls directory/file replacement compatibility. Empty path arguments refuse. These are explicitly effectful native filesystem calls, not pure lexical operations.

All public native file-handle operations on `File` are direct aliases of the selected `FileSystem` methods: acquire/open/create (including byte paths and exclusive create), read/write and stream transfer, seek/position/flush/size/metadata, and close. A custom provider can supply that family, or explicitly mark methods unavailable while still supporting `read_all`. A selected acquire or handle-borrow operation requires its actual close; custom handles cannot be passed to a different host or directory family. Directory open/open_path/next/close are also selected aliases of the same filesystem capability via its distinct directory closer; no file pointer is interchangeable with a directory pointer. Standalone path operations (metadata, create/remove, both rename policies, and byte paths) retain their existing public names as direct selected aliases of the original hosted C symbols. The verified `read_into/write_from` wrappers derive their concrete borrow family from the selected closer and call the selected read/write-all-bytes methods; they do not release the caller's handle. Whole-file `read_all/write_all/read_all_path/write_all_path` are the same selected provider functions through `FileSystem`, `File` and `std::fs`; dynamic reads require disjoint path and output buffers. Hosted writes still report a late buffered close error and release the outer handle exactly once. Their private finish operation consumes the native stream even on error, and is not public. Async APIs remain hosted. The hosted C adapters use UTF-16 Windows paths and byte-preserving POSIX paths. Use a checked `&CStr` path. Current file handles are local resources with explicit close and the APIs accept initialized buffers with capacity chosen by the caller.

Native Apple Silicon C tests now execute the existing scoped file and directory
fixture matrix, including seek/size/metadata, read/write and flush, partial
EOF, directory entry retry, buffered/unbuffered stream operations and checked
BorrowHandle transfer wrappers. Native rename-no-replace, replacement,
exclusive creation (eight racing processes: one wins, seven refuse), Unicode
paths, dynamic path refusal and real JSON CLI execution pass in development
and release. Async file publication and a deterministic delayed-read
cancellation oracle pass in release. The ordinary file/directory fixture also
runs in both C profiles after removal of its isolated source/build workspace.
Reproduce on Apple Silicon with
`cargo test --locked --test file_io -- --include-ignored --test-threads=1`.
This matrix was recorded for the original local-handle APIs prior to the
`FileSystem` open/read/close provider migration. Apple ARM
Cranelift and Linux native runtime are not claimed by this matrix. Windows/Linux
retain their existing two-backend test selections.

## Compression

`std::compress::zstd` and `std::compress::deflate` expose buffered `encode_into@` and `decode_into@` operations over disjoint byte views. [Zstandard](https://github.com/facebook/zstd/blob/v1.5.7/lib/zstd.h) uses Zstandard frames. [Deflate](https://zlib.net/manual.html) uses raw RFC 1951 streams. `CodecResult` carries the byte count and status. A single-frame decode checks both the destination extent and `max_output` and rejects trailing input. Failed decodes can overwrite a prefix of the initialized destination. Only successful output counts should be used.

Use `open_decoder@`, `decode_step@`, the progress counters and `close_decoder` for chunks. The matching encoder operations are `open_encoder@`, `encode_step@` and `close_encoder`. A stream handle enforces a total output budget. A step borrows its current input and output, so the same storage can be reused after a step. Zstandard also limits decoder window memory to 32 MiB by default. Use `open_decoder_window@` for a tighter maximum window expressed as a base-two logarithm from 10 through 25. Status 0 requests further input or output, status 7 marks completion, and other statuses report a limit, malformed or truncated input, allocation failure, or an unsupported input size. [Compression example](../examples/compression/main.hue)

`std::compress::rle` implements a small verified run format entirely in Hue. `next`, `parse`, `emit`, and `expand` operate on runs of at most eight bytes with explicit truncation, malformed and output-limit statuses. It is allocation-free and can be composed into a caller-driven stream. `std::compress::lz4` implements a standard-compatible final literal block of up to 14 bytes. Its decoder reports match sequences and extended lengths as unsupported. General LZ4 adds ordered, potentially overlapping back-reference copies and additional format validation. [LZ4 block format](https://github.com/lz4/lz4/blob/v1.10.0/doc/lz4_Block_format.md)

The verifier proves disjoint views, buffer extents, scoped handles and the ordinary Hue contracts. OS behavior, bounded writes inside the C wrappers, compression correctness and internal C allocation remain explicit foreign assumptions. Native builds compile the pinned C sources only for codecs they reach. [Dependency provenance and licenses](../std/src/compress/vendor/README.md) · [Trusted ABI](FFI.md#slice-buffers-and-c-strings)

### Apple Silicon codec validation

Run `cargo test --locked --test macos_native_compression -- --include-ignored --test-threads=1`
with the Apple C SDK. The ordinary compression example and 512-byte
independent raw DEFLATE stress fixture run as native C development and
release executables after copied source and private cache removal; the
compiler audits report no unchecked sites or missing contracts. The
existing native foreign assumptions remain explicit.

A separate native oracle constructs raw stored DEFLATE and uncompressed
Zstandard frames directly (257 known payload bytes), plus empty frames.
It checks every shorter destination and budget independently (514 cases
per codec), every truncated prefix, all 256 one-byte suffixes, concatenated
frames, malformed headers, zero-length views, and five chunk sizes for
streaming encode/decode and budget truncation. It verifies consumed and
written count bounds, sentinels outside caller capacity/budget, terminal
step behavior, and exact recovered bytes. Zstandard rejects a frame with
a 4 KiB declared window under a 1 KiB cap and succeeds at the 4 KiB cap.
Raw DEFLATE also interoperates in both directions with the separate
macOS system zlib rather than relying solely on the bundled round trip.
The oracle is compiled with strict warnings and executed at -O0/-O2 and
with address/undefined-behavior sanitizers (including the unmodified
pinned vendor code; leak detection is not claimed). No dependency
download, native ARM Cranelift, general LZ4 match support or proof of all
possible compressed data is implied.


## Asset example and benchmark

The animation example encodes quantized values in independent blocks with a width chosen per block. A small offset table gives direct access to a frame. The parser verifies the table, rejects unsupported widths and truncated blocks, and returns `Option<u32>` to the caller. Reusable helpers in `std::compress::predict` cover exact signed deltas between unsigned samples, checked reconstruction, and unsigned 12-bit quantization and width selection. [Animation example](../examples/packed_animation/main.hue) · [Track implementation](../examples/packed_animation/track.hue)

Run the benchmark with a packaged Hue executable and a C compiler. It generates a real packed track, checks the same output in Hue, C, and Rust, and measures file load, random-access lookup, process time and peak resident memory. Add `--deflate` for separate direct-to-buffer decoding measurements. The C and Rust codec baselines include a count of requests to the codec allocator. See [the benchmark](BENCHMARKS.md#packed-animation-file-io).

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-asset-io -- --hue C:/path/to/hue.exe --cc C:/path/to/clang.exe --deflate
```
