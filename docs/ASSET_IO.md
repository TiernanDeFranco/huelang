# File, binary and compression APIs

`std::io` reads and writes little- and big-endian integers over caller-owned byte slices. It also supports unsigned 32- and 64-bit variable-length integers and checked alignment. `std::bits` reads and writes little-endian bit fields at arbitrary bit offsets with widths from 0 through 24. Both modules use verified Hue code. Their operations are allocation-free and are available on freestanding targets.

An invalid offset or truncated fixed-size field returns `None`. A failed fixed-size write returns `false` without changing the buffer. The `read_var_u32` and `read_var_u64` results distinguish truncation, invalid lengths and noncanonical encodings. Use the signed ZigZag helpers with these unsigned encodings. The compiler checks each index, conversion, arithmetic operation and shift using facts established by the implementation.

## Files and directories

Use `File::read_all@(path, &mut buffer)` and `File::write_all@(path, &bytes)` for bounded whole-file transfers. Their `Transfer` gives the completed byte count and portable status. `std::fs::error` maps error statuses to `Option<IoError>`. A short read can report EOF and a nonzero count. A read beyond the provided capacity reports `capacity_exceeded` rather than growing the buffer.

Open or create a scoped file handle for incremental reads, writes, seeking, flushing and metadata. Select buffered or unbuffered I/O at open. A null acquisition is handled explicitly. Close a successful handle before every return. The verifier tracks every alias of that handle, including across seek and flush. The bulk helpers handle this lifecycle in their Hue bodies. `File::write_all@` reports a buffered close failure, while durability is left to the OS. `Directory::next@` writes a file name into a supplied buffer and permits retrying an entry that did not fit. [File example](../examples/file_io/README.md)

The hosted C adapters use UTF-16 Windows paths and byte-preserving POSIX paths. Use a checked `&CStr` path. Current file handles are local resources with explicit close and the APIs accept initialized buffers with capacity chosen by the caller.

## Compression

`std::compress::zstd` and `std::compress::deflate` expose buffered `encode_into@` and `decode_into@` operations over disjoint byte views. [Zstandard](https://github.com/facebook/zstd/blob/v1.5.7/lib/zstd.h) uses Zstandard frames. [Deflate](https://zlib.net/manual.html) uses raw RFC 1951 streams. `CodecResult` carries the byte count and status. A single-frame decode checks both the destination extent and `max_output` and rejects trailing input. Failed decodes can overwrite a prefix of the initialized destination. Only successful output counts should be used.

Use `open_decoder@`, `decode_step@`, the progress counters and `close_decoder` for chunks. The matching encoder operations are `open_encoder@`, `encode_step@` and `close_encoder`. A stream handle enforces a total output budget. A step borrows its current input and output, so the same storage can be reused after a step. Zstandard also limits decoder window memory to 32 MiB by default. Use `open_decoder_window@` for a tighter maximum window expressed as a base-two logarithm from 10 through 25. Status 0 requests further input or output, status 7 marks completion, and other statuses report a limit, malformed or truncated input, allocation failure, or an unsupported input size. [Compression example](../examples/compression/main.hue)

`std::compress::rle` implements a small verified run format entirely in Hue. `next`, `parse`, `emit`, and `expand` operate on runs of at most eight bytes with explicit truncation, malformed and output-limit statuses. It is allocation-free and can be composed into a caller-driven stream. `std::compress::lz4` implements a standard-compatible final literal block of up to 14 bytes. Its decoder reports match sequences and extended lengths as unsupported. General LZ4 adds ordered, potentially overlapping back-reference copies and additional format validation. [LZ4 block format](https://github.com/lz4/lz4/blob/v1.10.0/doc/lz4_Block_format.md)

The verifier proves disjoint views, buffer extents, scoped handles and the ordinary Hue contracts. OS behavior, bounded writes inside the C wrappers, compression correctness and internal C allocation remain explicit foreign assumptions. Native builds compile the pinned C sources only for codecs they reach. [Dependency provenance and licenses](../std/src/compress/vendor/README.md) · [Trusted ABI](FFI.md#slice-buffers-and-c-strings)

## Asset example and benchmark

The animation example encodes quantized values in independent blocks with a width chosen per block. A small offset table gives direct access to a frame. The parser verifies the table, rejects unsupported widths and truncated blocks, and returns `Option<u32>` to the caller. Reusable helpers in `std::compress::predict` cover exact signed deltas between unsigned samples, checked reconstruction, and unsigned 12-bit quantization and width selection. [Animation example](../examples/packed_animation/main.hue) · [Track implementation](../examples/packed_animation/track.hue)

Run the benchmark with a packaged Hue executable and a C compiler. It generates a real packed track, checks the same output in Hue, C, and Rust, and measures file load, random-access lookup, process time and peak resident memory. Add `--deflate` for separate direct-to-buffer decoding measurements. The C and Rust codec baselines include a count of requests to the codec allocator. See [the benchmark](BENCHMARKS.md#packed-animation-file-io).

```powershell
cargo run --quiet --manifest-path tools/Cargo.toml --bin hue-bench-asset-io -- --hue C:/path/to/hue.exe --cc C:/path/to/clang.exe --deflate
```
