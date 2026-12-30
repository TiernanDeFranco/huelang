# Windows native handle kinds

This example needs Windows and Hue's native compiler tools. Run it from
this directory so the read-only input fixture is found:

```powershell
hue verify main.hue --audit
hue build main.hue --backend cranelift --out sdk-demo.exe
.\sdk-demo.exe
```

The successful native path reads the first byte of the provided
`sdk-reader.txt` (42), creates an unnamed event, checks that it starts
unsignaled, tests an aliased short-circuit condition before signaling and again after signaling, and closes both resources.
It also tries to open the absent file
`hue-sdk-confirmed-missing-file.txt` using OPEN_EXISTING, which does not
create the file. The C adapter converts the native INVALID_HANDLE_VALUE
failure to null before Hue receives it.

Win32 stores the file and event in the same HANDLE representation and
closes both with CloseHandle. The C adapter's opaque WinFile and WinEvent
tags and distinct protocol closers prevent wrong-kind operations at
compile time; no wrapper allocation or runtime type tag is introduced.
The native adapter is reviewed trust, not a proved implementation of
the Win32 API. Its two close adapters terminate if CloseHandle fails,
rather than claiming a live handle was successfully released.

The test fixture is copied to a private temporary directory, and the
test verifies six invalid variants are rejected before native execution.
