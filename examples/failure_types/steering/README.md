# Steering calibration

Convert a 12-bit circular encoder reading to a signed steering axis measured in
encoder counts. Walking across zero in either direction preserves the shortest
signed offset. The axis has a 16-count inclusive dead zone and saturates at
±512. An invalid reading, invalid center, or out-of-range sample index returns
None.

The project forbids heap use. The executable replays fixed recorded-style
inputs and returns zero only when all cases pass; its exit codes identify the
failing case. No sensor or native library is needed. Run from the Hue root:

    hue check examples/failure_types/steering
    hue run examples/failure_types/steering

The calibration lives in src/calibration.hue. Keep src/main.hue unchanged
during repairs so it remains an independent behavior check.

- mutation/unsafe.txt removes the input index guard. Hue infers a requirement
  from the slice access; the unchanged caller exercising an invalid index gets
  HUE-M009. Do not build or run this version.
- mutation/wrong.txt narrows the dead zone. Hue verifies its memory safety,
  but running the unchanged replay fails with exit code 4.
