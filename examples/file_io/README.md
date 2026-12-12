# File I/O

Build and run the example from a writable working directory. It creates an
`asset.bin` with four bytes, reads through a caller-owned buffer, and checks the
payload. The exit code identifies the failed step.

```powershell
hue build examples/file_io/main.hue --backend cranelift --out file_io.exe
.\file_io.exe
```

`std::fs::File` also exposes the scoped open, read, write, seek, position, size,
metadata, flush, and close operations. Use `fs::buffered()` for C library
buffering or `fs::unbuffered()` for direct transfers. Check the open result
with `.is_null()` and close successful handles on every return path.
`File::write_all@` flushes and checks the close before releasing its handle.
Data can still reside in the operating system's buffers after success.

`std::fs::Directory` enumerates names into an initialized byte buffer. It
skips dot entries and leaves an oversized entry pending so callers can retry
with a larger buffer. Names have no trailing NUL. Windows returns UTF-8 and
Linux preserves the original filename bytes. Use the transferred byte count
as the name's length.

Bulk transfers report a byte count and a portable status. EOF on a partial
read and capacity exhaustion on a bounded whole-file read are explicit.
Hue checks handle lifetimes and the slice extent at its side of the native
boundary. The native C wrappers are trusted to honor the slice lengths,
preserve initialized memory, and release the matching OS resources.
