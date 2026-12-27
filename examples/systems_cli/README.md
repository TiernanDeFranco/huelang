# Native systems CLI

This project is a small file-based native CLI. It uses the hosted standard
library to read `manifest.hue`, parse a decimal `version=` field in the range
0..255, keep the parsed value in the fixed-capacity `collections::buffer`,
format a report in a caller-owned `alloc::Arena`, and write
`manifest.report`.

Run it from a writable directory containing a manifest.

```powershell
Set-Content -Encoding ascii manifest.hue "version=42`nname=hue"
hue build examples/systems_cli --backend cranelift --out systems-cli.exe
.\systems-cli.exe
Get-Content manifest.report
```

The parser accepts a one-, two-, or three-digit version, an optional LF or
CRLF terminator, and ignores later lines. It rejects malformed and out-of-range
values. The example has fixed input and output bounds. A missing file,
malformed version, full collection, failed arena reservation, or failed
transfer returns a distinct nonzero status.
