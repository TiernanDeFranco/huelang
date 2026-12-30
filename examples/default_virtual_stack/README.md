# Native hosted default capacity

If a capacity-observing or unknown-growth program cannot derive a bounded
scratch reservation, Windows hosted arrays now default to the entire virtual
region. Explicit data_stack(N) still sets a strict logical limit. Simple
statically bounded non-observing arrays retain the small fixed fast path.
Freestanding and custom targets keep the existing bounded fallback.
