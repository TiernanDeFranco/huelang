# Win32 window and event loop

This example is the first `std::window` vertical slice. It creates a visible
Win32 window, consumes `WM_SIZE` resize events and `WM_KEYDOWN` input, and
stays open until Escape or a close request. Resize events switch the title
between narrow and regular modes. The ignored native smoke test targets the
child HWND by PID, resizes its client area to 320x333 and 777x333 with
`SetWindowPos`, checks both title changes, and sends Escape with `PostMessage`,
without moving the user's cursor or focus.

```powershell
hue build examples/window_events --backend c --out window_events.exe
./window_events.exe
hue build examples/window_events --backend cranelift --out window_events.exe
./window_events.exe
```

The backend is currently Windows x64 only. Linux, macOS, freestanding and
non-x64 Windows targets have no tested window backend. The compiler rejects
reachable window operations on freestanding and non-Windows targets.
Unused wrappers can remain in portable dependencies. A renderer and
graphics-context integration remain separate work.
