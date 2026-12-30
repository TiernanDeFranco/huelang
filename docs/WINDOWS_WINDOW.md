# Hosted windowing and input

`std::window` exposes one window and input interface across Windows (Win32),
Linux (X11), and macOS (Cocoa). It does not create a renderer or graphics
context; applications can use the platform window/display identities for
their rendering adapters. The compiler selects the provider for the source OS,
and links its native dependencies only for reached window operations.

## Use

```hue
use std::ffi::CStr;
use std::window::{InputEvent, create, close, poll_input, closed};

@fn main() -> i32 {
    let mut status: i32 = 0;
    let window = create@(CStr::literal("Hue"), 640, 360, &mut status);
    if window.is_null() { return 1; }
    let mut event = InputEvent { kind:0, key:0, width:0, height:0,
        x:0, y:0, scroll_x:0, scroll_y:0, codepoint:0, flags:0 };
    let mut running = true;
    while running {
        while poll_input(window, &mut event) != 0 {
            if event.kind == closed() { running = false; }
        }
        // Update and render here.
    }
    close(window);
    0
}
```

An acquired window must be released exactly once through `close`. OS close
events destroy the native window but do not consume Hue's wrapper. State
queries remain tied to the wrapper, and `native_window` returns zero after
native destruction. Null, wrong protocol, leaked and released handles remain
subject to the compiler's FFI handle checks.

## Per-window event and held state

`poll_input` returns one `InputEvent`; `wait_input` blocks for an event or
returns zero after the native window closes and its queue drains. Drain events
before reading the held state or rendering. Input is scoped to a window, not
the global desktop. Native callbacks dispatch to the window owner, while the
GUI thread pumps the native event loop.

| Event | Useful fields |
| --- | --- |
| key_down, key_up | key; repeat flag on repeated key-down |
| resized | width, height (client backing pixels) |
| focus_gained, focus_lost | kind |
| mouse_moved, mouse_down, mouse_up | x, y; button in key for button events |
| scrolled | signed scroll_x, scroll_y (120 units per conventional wheel tick) |
| text_input | Unicode codepoint; independent from key presses |
| mouse_entered, mouse_left | kind |
| input_cancelled | focus loss cancelled held interaction; no artificial release |
| capture_cancelled | lost pointer capture while a button was held |
| closed | native window has closed |

Key codes use common virtual-key identifiers for letters, digits, arrows,
escape, editing/navigation, modifiers and function keys. Unmapped native keys
may not be exposed, and layouts differ between providers. UTF-8 titles and
Unicode scalar text input are separate from physical controls; full IME
composition, controller input, global/raw mouse input and cursor capture modes
are future work.

`key_held`, `mouse_held`, `mouse_position`, `focused`, and `client_size`
query this window's own state. Losing focus clears held keys and buttons;
capture loss clears pointer buttons and suppresses any delayed fake release.
A genuine release outside a window while capture is still owned is delivered
normally. This matters for interactions that commit on button-up.

Motion and resize events may coalesce; the bounded queue holds 255 events
and drops the oldest when full, flagging overflow on the next delivery. Held
state is tracked independently. Legacy `WindowEvent`, `poll`, and
`wait_event` retain the original 16-byte ABI and report the original key-down,
resize and close event subset. Do not mix old and new polling on one window.

## Native providers and validation

- **Windows:** Win32 Unicode APIs, no global input hooks. Client resize, window
  visibility, title, close, key presses/releases, text, pointer events and
  focus/capture cancellation are verified using real windows. The independent
  C oracle sends only messages to windows it created; the two-window test
  distinguishes cancellation from a genuine outside release. Hue C and
  Cranelift dev/release smoke runs and both legacy native backends passed.
- **Linux:** Xlib provider, with display/window identity, event processing,
  XIM when available, window-manager close protocol, and per-window connection.
  Uses X11 (not native Wayland); Xwayland interoperability is not verified.
  Source selection and link dependency passed compiler tests; native compile
  and runtime remain unverified because the available WSL instance lacks
  a C development toolchain and X11 headers.
- **macOS:** Objective-C AppKit provider using the main-thread NSApplication
  event owner, NSWindow and NSView/delegate callbacks, per-window state,
  backing-pixel coordinates and Cocoa framework linkage. The actual provider
  compiled and linked on macOS with Apple Clang, strict warnings, and the
  current shared headers. Native Cocoa window creation, resizing, hide/show,
  closing and recreation have also been exercised by the generic Metal RHI
  [window fixture](../tests/fixtures/metal/window-rhi.m), with four actual
  positive presentation timestamps. This does not prove all input events or
  complete Hue macOS build support. Cocoa sends text codepoints but has no complete
  IME marked-text implementation yet.

Freestanding, APE and unavailable targets refuse reached native window
operations; an external target must allow the window capability. The native
provider is a declared trusted C/Objective-C boundary, not an unchecked
memory operation. The Cocoa source is included in bundled std resources.
GUI operations must remain on their owning thread (main thread on Cocoa).
Linux X11 requires libX11 development files when compiling.
