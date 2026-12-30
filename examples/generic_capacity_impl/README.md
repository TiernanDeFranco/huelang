# Generic capacity methods

```hue
struct Buffer<T; N> { data: [T; N] }

impl<T; N> Buffer<T; N> {
    fn len(&self) -> usize { N }

    fn get(&self, index: usize) -> T
    req: [index < N]
    {
        self.data[index]
    }

    fn replace(&mut self, value: T) {
        self.data = [value; N];
    }
}
```

A direct capacity parameter in an inherent impl is specialized for each
requested concrete nominal record capacity. The usual type-only generic
method specialization still handles the element type. A method can use
the integer in its body, contract, computed array fields or repeated
literals without storing that integer in the object. A value-only record
may also use `impl<; N> Counter<; N>` for an associated constructor.

Methods remain subject to normal contracts, privacy and overlap checks.
A capacity parameter cannot be shadowed. Specialization is demand-driven
and bounded; an impl cannot currently recursively materialize previously
unrequested dependent record capacities through a method's type. Use a
value-generic free function to construct new capacity types instead.
Associated constructors with generic element types retain the existing
language restriction on generic associated functions.
