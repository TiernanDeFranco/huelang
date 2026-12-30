# Controller input

`std::input::gamepad` provides portable, allocation-free snapshots, typed button
positions, edge comparisons and normalized axes/triggers. It is independent of
window keyboard/mouse events. The application chooses its polling cadence and
whether to ignore controller input while its window is unfocused.

```hue
use std::input::gamepad;
use std::input::gamepad::Button;
@fn main()->i32 {
    let mut status:i32=0;
    let provider=gamepad::open@(&mut status);
    if provider.is_null(){return 1;}
    let mut current=gamepad::empty();
    if gamepad::poll(provider,0,&mut current)==gamepad::ok(){
        let stick=gamepad::axis(current.left_x);
        let left=stick.to_f32();
        let trigger_input=gamepad::trigger(current.right_trigger);
        let trigger=trigger_input.to_f32();
        let action=gamepad::held(&current,Button::South);
    }
    gamepad::close(provider);
    0
}
```

The native provider is currently implemented for hosted Windows via the system
XInput API. It explicitly loads the system library in `open@`; polling and
vibration do not allocate in Hue or the provider, and do not load libraries.
A provider owns one load reference and must be closed once; calls through it
must be serialized. On close, it attempts to stop only vibration it started.

`poll` slots 0..3 return a coherent native packet; failure always writes a
neutral snapshot. Compare `pressed(previous,current,button)` and `released`
only between two connected snapshots for the same slot. On disconnect, discard
the previous snapshot rather than manufacturing a button release. Analog axes
retain the full i16 raw range, triggers retain u8; convert via `SNorm16` and
`UNorm8` when normalized. No hidden dead-zone, response curve or focus policy.
Vibration uses raw u16 left/right motor intensities (0 is off).

Actual Windows provider calls are tested on an unplugged machine; a deterministic
native mock verifies all four slot indexes, raw limits and exact preservation of all raw button bits,
disconnection/error neutralization, invalid slot refusal and motor cleanup.
Physical controller behavior has not been tested. Portable snapshot operations
are also available freestanding; native provider calls require explicit
`gamepad` capability in external Windows targets. Linux and macOS native
providers are not yet implemented. Keep platform-specific operations behind a
target gate if using those platforms.
