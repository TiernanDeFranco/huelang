# Binary stream cursor

`std::io::cursor` layers a Copy cursor over caller-supplied byte slices.
No heap allocation or file/OS calls are required. Reads and writes return
the next cursor explicitly, so no hidden mutable reference to the input
buffer is retained. This also keeps the cursor change independent of the
borrowed byte storage.

```hue
use std::io::cursor::start;

fn main() -> i32 {
    let mut bytes: [u8; 4] = [0, 0, 0, 0];
    let cursor = start();
    let next = cursor.write_u16_be(&mut bytes, 4660);
    if next == None { return 1; }
    let decoded = cursor.read_u16_be(&bytes);
    if (decoded.value ?? 0) != 4660 { return 2; }
    0
}
```

Fixed-width unsigned fields support both endiannesses. Canonical unsigned
LEB128 carries its explicit truncated, overflow and noncanonical error
codes through the cursor. Failed reads return their original cursor;
failed writes return None and preserve the buffer. seek/skip refuse an
out-of-range or overflowing position. take returns start/end indices for
zero-copy slicing and the next cursor rather than copying any bytes;
callers can establish bounds with the usual checked guards. The same
cursor can safely be used with a shorter slice because each operation
validates its byte extent again.
