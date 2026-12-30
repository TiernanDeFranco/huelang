# In-place binary cursor

The same ByteCursor supports in-place operations with explicit full-extent
proof contracts on the cursor record and the supplied byte slice:

```hue
use std::io::cursor::start;

fn main() -> i32 {
    let mut bytes: [u8; 4] = [0, 0, 0, 0];
    let mut writer = start();
    let written = writer.write_next_u16_be(&mut bytes, 4660);
    if !written { return 1; }
    let mut reader = start();
    i32(reader.read_next_u16_be(&bytes) ?? 0)
}
```

The method declaration includes `Disjoint(self, 1, bytes, bytes.len())`.
Separate local cursor and buffer storage proves this at the ordinary call
site without a runtime alias check. The cursor advances only on successful
fixed-width or canonical varint transfer. A failed write leaves the buffer
unchanged and a failed read does not write the cursor. The by-value API
remains available when explicit return of the next cursor is preferred.
