# JSON validator command-line example

Build and run a real hosted Hue executable:

    hue build examples/json_validate_cli/main.hue --out json-validate.exe
    json-validate.exe "some file.json"

The program reads the path from actual argv, uses caller-owned byte buffers
for dynamic file loading, validates UTF-8 and checks one complete JSON
document with the native Hue structural parser. It accepts up to 4096 bytes
per input file and 64 levels of nesting; it is intended as a small bounded
systems example, not an unbounded production JSON processor. The path can
contain spaces and Unicode on Windows.

Exit codes:

- 0: valid
- 2: wrong number of arguments
- 3: invalid/unreadable path or I/O failure
- 4: file exceeds capacity
- 5: invalid UTF-8
- 6: invalid JSON structure
- 7: nesting exceeds parser limit
- 8: output error after successful validation

Successful validation writes a short message to stdout; failures use stderr. Invalid structure and excessive nesting diagnostics include byte offsets.
The application logic is all Hue. The OS argument/file boundaries are
explicit trusted native providers. It does not allocate a DOM, invoke
another application or interpret the pathname as a shell command.
