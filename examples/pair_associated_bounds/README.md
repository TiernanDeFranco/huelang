# Two independent constrained trait bounds
A function with two independent direct by-value witnesses can use each
trait's own caller input application and associated output constraints,
including default and named caller inputs. Each side selects its actual
visible implementation before validating output equality. Lowered output
projections retain the exact left/right types, even when both actual
receivers have the same nominal type. The existing bounded pair
specialization and direct receiver/forwarding restrictions remain.

```sh
hue verify examples/pair_associated_bounds --deny-trust --deny-unchecked
hue build examples/pair_associated_bounds --backend c --release --out pair-bounds
```
