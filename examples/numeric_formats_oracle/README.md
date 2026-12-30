# Numeric format oracle

The C oracle is independent from the pure Hue implementation. It checks
every 16-bit F16/BF16 and 8-bit FP8 encoding, decode/round trip and all
adjacent finite midpoints (including the immediately adjacent binary64
numbers), infinities and NaN. It also checks all UNORM/SNORM bit patterns
including canonical signed endpoints. The C test harness alone is trusted;
the library formats are ordinary verified Hue. All four native profiles pass.
