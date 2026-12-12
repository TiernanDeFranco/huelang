# First-class enum variants

`Event<i32>` is the whole sum. `Event<i32>::Quit`, `Event<i32>::Data`, and `Event<i32>::Move` are three distinct receiver types. The generic inherent blocks also apply when the payload omits the enum's type parameter.

`read` uses a contract to prove a single active variant. `position` proves one of two possible variants and dispatches between their methods. Both examples leave the receiver as the parent type until the call.

The entry point exercises standard-library `Result<i32, bool>::Ok` and built-in `Option<i32>::Some`, plus a write through `&mut self` on an exact variant.

Run `hue verify examples/variant_methods` and `hue build examples/variant_methods --out variant-methods.exe`.

