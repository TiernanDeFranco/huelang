# Windows window support

`std::window` provides a small, hosted Win32 surface for a native event loop.
`create` opens a visible `HWND`; `poll` pumps the thread queue without
blocking, and `wait_event` blocks until it returns a `WindowEvent` record for
keyboard presses, resizing, or close requests.
Resize width and height are the client-area dimensions reported by `WM_SIZE`.
Requested dimensions must be nonzero and fit in a signed 32-bit Win32 `int`.
The title is passed through the ANSI Win32 API. `set_title` returns 1 when the
live window accepts a nonempty title and 0 for a missing or destroyed handle.
`close` destroys and releases the native handle. The API owns no renderer,
graphics context, clipboard, or input mapping policy.

The implementation uses a reviewed `trusted ffi` boundary and an explicit C
source adapter. The adapter owns the `HWND`, bounds its event queue to 63
pending events, drops the oldest event on overflow, and reports status 1 for
Win32 failure or status 2 for allocation failure. `poll` never allocates.

The implemented target is hosted Windows x64 using the package's Win32
toolchain. No Linux, macOS, freestanding, non-x64 Windows, graphics surface,
DPI, controller, or clipboard backend is claimed. The interface remains
visible to portable code. The compiler diagnoses a reachable native window
operation on an unsupported target with `HUE-PKG004` and a reference trace.
Only Windows selects the C adapter. Unused wrappers require no Win32 link.

The backend is single-threaded per GUI event loop. `poll` is nonblocking and
`wait_event` blocks on the owning thread's input queue. The backend keeps the
Win32 user-data pointer installed until `DestroyWindow`
has completed, clears it at `WM_NCDESTROY`, and leaves the handle live when a
destruction call fails. It does not post a process-wide `WM_QUIT` from
`WM_DESTROY`, so one window cannot terminate another window's event loop.
`WM_SYSKEYDOWN` reaches `DefWindowProc`, preserving Alt+F4 close behavior.
The class registration accepts an existing class only when its window
procedure matches Hue's procedure. A full queue drops the oldest pending event
to retain the newest input or resize state.

Use `examples/window_events` for the checked native smoke path. It stays open
until Escape or close. The ignored test sends only targeted window messages
and checks the received resize dimensions plus Escape key code.
