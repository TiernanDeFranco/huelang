# Windows settings through FFI

The `System` ABI group imports `GetDoubleClickTime` from `user32.dll` under the Hue name `double_click_ms`. The executable reads the current setting and succeeds when the interval is positive. The declaration permits native scratch allocation and promises the documented upper bound. [Microsoft API reference](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-getdoubleclicktime)

```text
hue build examples/ffi_windows --backend cranelift --out double_click.exe
```
