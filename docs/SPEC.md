# Hue language specification

This is the language and static verification subset. Acceptance means the compiler verified the obligations it generates for the supported semantics and selected assumptions. Program termination and runtime resource availability are outside that guarantee. The [memory model](MEMORY_MODEL.md) defines source execution and ownership. [Verification](VERIFICATION.md) describes proof obligations, analysis limits and the independent test model. [Host builds](NATIVE_BUILD.md) define the smaller subset that the compiler can lower to an executable.

The Memory Checker infers reads, writes, and invalidation from checked code and verified callees. Proof blocks can bind immutable ghost scalars for verified reasoning, including entry observations through `old(...)`. See [inferred effects](WRITE_FRAMES.md) and [proof contracts](CONTRACTS.md).

An ordinary function can declare a [direct iteration bound](RESOURCE_BOUNDS.md) with `cost: [Iterations <= ...]`. The compiler checks this resource bound and erases it. The supported root `#[asset(name = "file")]` directive declares a bounded [compile-time input](METAPROGRAMMING.md#declared-byte-assets).

## Source and modules

A project has one root `hue.toml`. Its implicit package uses the project name, or its `[packages]` table declares named executables and libraries with separate source roots. Every package has its own namespace and package visibility. A member lists its direct dependencies by name. They can be other project members or external packages. Commands can select one package and its transitive dependencies or build every project member. [Project configuration and build commands](PACKAGES.md)

Source files are UTF-8 with ASCII names, decimal number literals with optional underscores, `//` comments, and nested `/* ... */` comments. Character and text literals accept UTF-8 source and escapes including `\n`, `\r`, `\t`, `\0`, escaped quotes and backslashes, and `\u{hex}` for one Unicode scalar. Spans count UTF-8 bytes and use an exclusive end. Reports display one-based lines and columns.

A file's module path is its path relative to the package source root, with `.hue` removed and directory separators written as `::`. For example, `src/math/vector.hue` is `pkg::math::vector` when `src` is the source root. A directory supplies a namespace. A file and directory with the same stem share a path, so `math.hue` can define `math::Scalar` alongside `math/vector.hue`. Each referenced file is discovered automatically. Names are case-sensitive on every host.

A standalone file uses its containing directory as the source root. A package can have `main.hue`, `lib.hue`, or both. Conventional discovery prefers `main.hue` for an inferred executable and uses `lib.hue` for a library. These files can live in `src/` or directly in the package directory. A manifest can override discovery with `kind`, `source_root`, and `entry`. Dependencies use the entry of the referenced package. [Project configuration](PACKAGES.md)

| Form | Who can name the item |
|---|---|
| `fn helper() {}` | Its defining file |
| `pkg fn calculate() {}` | Files in the defining package |
| `pub fn render() {}` | Files in the defining package and packages that depend on it |

The same rules apply to structs, fields, enums, traits and their methods, contracts, constants, type aliases, and statics. A field's visibility governs both construction and access. A trait method defaults to file-private and is bounded by its trait's visibility. Implementations keep the method's declared access and contracts. Enum variants inherit the enum's visibility and can be narrowed with `pkg`. Variant payload fields inherit their variant's visibility unless an explicit modifier narrows access.

```hue
use math::vector::{Vec2, length as magnitude};
pkg use math::vector::Point;
pub use math::vector::Vec2 as Vector;
```

`use` binds a name in the current file. `pkg use` and `pub use` make the alias available at that file's module path under the corresponding visibility. They preserve the declaration's identity and cannot widen its visibility. Imported names can be grouped, including nested groups. A grouped `self` imports the enclosing path. Use `as` to avoid a collision. Use `pub use math::vector::Vec2 as Vector;` to expose an imported binding from the current module under an alias.

An unqualified path starts with a binding in the current file, a package-root module, or a direct dependency name. `self::` stays in the current module. `super::` starts in the enclosing directory's namespace and can repeat. `pkg::` starts at the current package's source root, including when the executable entry lives deeper in the tree. `std::` starts at the bundled standard library. Packages name direct dependencies by their manifest keys. Use `dep::name::` to disambiguate a dependency from a local module. A dependency can expose another package's exported declaration through an explicit re-export.

The resolver reports duplicate bindings, ambiguous roots, missing path components, and visibility failures. Cyclic import aliases and explicit import cycles are errors. Qualified references are checked against the resolved declarations and their ordinary call and proof rules.

A dependency namespace includes every module's file component. An exported declaration in the dependency's entry file also has a short public API path: for example, `NAME::item` and `NAME::lib::item` both address the same public declaration in `lib.hue`. Explicit child modules take precedence over short entry names. `use NAME::*;` (or `use dep::NAME::*;`) imports the direct dependency's authored public entry declarations and reexports, not its private names, child modules, or recursively generated declarations. Conflicting local/import names are errors. This works with manifest dependencies or `--extern NAME=FILE`. [Local package format](PACKAGES.md)

## Values and control flow

`const COUNT: usize = 4;` declares a checked scalar constant without runtime storage. Initializers support scalar literals, immutable names, and checked scalar operations. `type Index = usize;` creates a transparent, non-generic alias resolved in its defining module. Cyclic aliases are rejected.

Module items `static NAME: T = expression;` and `static mut name: T = expression;` declare process-lifetime scalar storage. The initializer is checked at compile time. Each declaration follows ordinary module visibility, and imported names preserve storage identity. The checker records static reads and writes under the resolved storage identity. A postcondition can use `old(name)` for the entry value. Supported runtime accesses are direct and sequential. [Static storage rules](STATIC_STORAGE.md)

| Form | Meaning |
|---|---|
| `i8`, `i16`, `i32`, `i64` | Signed integers with the stated width |
| `u8`, `u16`, `u32`, `u64` | Unsigned integers with the stated width |
| `usize`, `isize` | Unsigned and signed 64-bit types. Lengths use `usize`. |
| `f32`, `f64` | IEEE 754 single- and double-precision floating-point values |
| `bool`, `()` | Boolean and unit |
| `char` | A Unicode scalar value |
| `string`, `@String` | A validated UTF-8 view passed by value and a growable owner. Contextual `&str` literals remain supported. [Text APIs](STANDARD_LIBRARY.md#utf-8-views) |
| `[T; N]` | Array of `N` inline elements |
| `@[T]` | Owning growable heap array |
| `@T` | Heap owner holding a value. `@[T; N]` owns an inline array on the heap. |
| `Trait` | Move-only inline trait value with a captured implementation |
| `&T`, `&mut T` | Read-only and writable verified references |
| `^T`, `^mut T` | Read-only and writable raw pointers |
| `&[T]` | Read-only pointer to a slice |
| `Option<T>` | Absent or present `T` |
| `(T, U)`, `(T,)` | Structural product types with ordered fields |
| `Enum`, `Enum::Variant` | The whole nominal enum and one particular variant |
| `std::collections::SlotMap<T; N>` | Inline optional slots with capacity `N` and generation-checked keys |
| `fn(T) -> U`, `@fn(T) -> U` | Function values with allocation-free and may-allocate interfaces |

`fn` declarations give types to parameters. Omit the return annotation for unit. An unannotated local takes its initializer's type. Integer literals use the contextual integer type when known and default to `i32`. Hue requires matching operand types except for contextual literal typing and supported conversions such as wrapping a value in `Option` and creating a slice view. A block may end in a value expression. Blocks and if expressions can serve directly as statements, binding initializers, branch values, or return values. Use a local to feed a control-flow value into a nested expression. `return` exits the current function. `if` conditions must be boolean. An `if` used as a value needs an `else` branch. `while` and `loop` form back edges. `break` and `continue` act on the innermost loop. Verification uses only reachable abstract paths.

A `let` binding is immutable unless declared with `mut`. A declaration without an initializer needs `let mut` and an explicit type. Every read must follow initialization on its path. Assignment requires a writable place. Pointer binding mutability controls reassignment of the binding. Pointee permissions control assignment through `*p`. A range view taken directly from a named inline array grants element access as defined in the memory model.

From strongest to weakest, expressions group as postfix calls/indexing/methods, prefix operators, multiplicative, additive, ordering, equality and enum `is` tests, `&&`, `||`, `??` and assignment. Binary arithmetic and comparisons associate left. Coalescing and assignment associate right. `&&`, `||` and `??` evaluate their right operands lazily.

`u16(value)`, `i32(value)`, and the other integer type names perform value-preserving integer conversions. The checker must establish that the mathematical value fits the destination type. For unsigned integers, `.bit_and(bits)`, `.bit_or(bits)` and `.bit_xor(bits)` use same-type operands. `.shl(count)` and `.shr(count)` require a `usize` count smaller than the integer's width. Left shift additionally requires that the result fit the type. Right shift fills with zeros. The compiler emits these operations after proving their obligations.

Write a floating literal with a fractional part such as `3.14159` or an exponent such as `1e-2`. A contextual `f32` or `f64` type picks the width, and an otherwise unconstrained literal defaults to `f64`. The decimal rounds directly to the selected width. The literal must be finite at that width. Runtime negation, addition, subtraction, multiplication, division and comparisons use same-width floating-point operands. Computation can produce infinities and NaNs under IEEE 754 rules. The checker verifies initialization, access and other memory obligations for these values. It treats the floating-point results as opaque for numerical proofs.

## Generic functions

Ordinary functions can declare type parameters with a `Copy` bound. The current bound admits integers, booleans, characters, unit, and options or concrete records built from those types. All supported substitutions have no embedded pointers or destruction responsibility. A generic body can copy an opaque `T` and use it inside supported types such as `Option<T>` and `&[T]`. The bound does not provide arithmetic or equality on `T`.

```hue
fn get<T: Copy>(items: &[Option<T>], index: usize) -> Option<T> {
    if index < items.len() {
        return items[index];
    }
    None
}
```

Direct calls infer type arguments from value arguments in source order. A borrowed inline array can supply a slice argument, and the backing element type participates in inference. An argument whose type still depends on an unknown type parameter needs to provide enough type information to infer it. The inferred types specialize the call's parameter types, return type, and proof obligations. The generic body is checked once. Declared allocation effects and writable call rules still apply.

Generic function values, explicit type arguments on ordinary function calls and general record capacity parameters remain planned. Compile-time invocation of ordinary `Copy` generic functions supports concrete scalar and optional values through the typed evaluator; see [generic CTFE](../examples/generic_ctfe/). Source enum declarations support concrete type arguments as described below.

`struct R<T> { x: T }` declares a nominal record with automatic private layout. Its fields and type arguments must be self-contained Copy values in the generic function domain. Use a return type, parameter type or local annotation such as `let r: R<u8> = R { x: 7 };` to supply the literal's type arguments. Function calls can infer arguments from an existing `R<T>`. Each concrete instantiation has its own field types, size, alignment and nominal identity. Generic records reject explicit alignment, C layout, raw addresses, references and owners. A separate `impl<T> R<T>` has the usual field visibility. Scalar invariants can reference concrete integer fields independently of `T`. See [generic Buffer](../examples/generic_buffer/).

### Generic dispatch through traits

```hue
fn read_channel<T: ReadAs<i32>>(sensor: &T, channel: usize) -> i32
    req: [channel < 2]
{
    sensor.read(channel)
}
```

A function can declare one interface bound on its first type parameter, followed by independent `Copy` type parameters. The bound can use a qualified trait name and concrete trait arguments. The first function parameter has type `T`, `&T`, `&mut T`, `&[T]`, or a nominal record (by value or reference) containing `T` as exactly one direct type argument. For example, `fn select<K: Key, V: Copy>(pair: &Pair<K,V>) -> Option<V>` selects the `Key` witness from the actual record argument `K`, and infers the independently typed `V` from the complete nominal receiver. An unrelated record with identical fields does not match. The frontend currently builds one specialization for each supported named implementation matching the bound in the source build; independent Copy arguments remain generic until call specialization. A call with no matching implementation is a type error. Bodies are checked for their concrete specializations. Nested record projections, multiple independent interface bounds, and trait-bounded inherent impl headers remain future work. See `examples/generic_keyed_record`.

A dot call on the bounded receiver selects a declared `self` method from that implementation. The receiver must match the method's parameter type under the ordinary coercion rules. Write an explicit borrow or dereference where required. The selected method retains its inherited requirements, verified guarantees, and allocation effect. The function's own requirements and guarantees are checked for each specialization. The frontend records direct call targets in typed IR. Native code generation can choose a separate specialization policy when a backend is available.

An ordinary trait with no associated types or explicit trait arguments may also have an unscoped generic implementation, for example:

```hue
struct Boxed<T> { value: T, count: usize }
trait Counted { fn count(&self) -> usize; }
impl<T> Counted for Boxed<T> {
    fn count(&self) -> usize { self.count }
}
fn count<C: Counted>(value: &C) -> usize { value.count() }
```

A receiver with a capacity parameter or nested fixed-array parameter can bind an extent in the same way, e.g. `impl<; N> Counted for Marker<[u8; N]>`. Direct capacity records also work: `impl<T; N> Counted for Buffer<T; N>` uses the exact compile-time record capacity. A fixed capacity with generic payload type is supported as well. Repeated capacities must agree and receiver identity is nominal. Hue specializes the ordinary implementation for the concrete receiver types selected by supported direct method and bound-function calls. It rejects overlapping witnesses on a selected receiver, unresolved implementation parameters and invalid method bodies. A concrete type-qualified constructor or a known nominal receiver method with a declared interface bound now also requests the exact generic implementation for its key parameter. For example, a collection of InlineString<16> selects its content-key implementation without a manual hash call. A standalone call also selects the same implementation through an inferred Option payload, and a derived record discovers its concrete field witnesses through the implementing Self type. These discovery steps infer types only; Option presence still requires ordinary proof. Open explicit trait arguments and scoped generic providers are still outside this subset.
Put the trait and generic function together when the function needs only the trait's interface. Define concrete types in the package that owns them. An adapter package can import both and supply the implementation. Use `pub use` to expose a public type, trait or helper through a shorter path. The [three-package example](../examples/external_traits/) follows this layout.

## Fixed-capacity slot maps

Import `SlotMap` from `std::collections`. The type takes a payload type and a decimal capacity, including zero. In `let mut pool: SlotMap<i32; 256> = SlotMap::new();`, the expected type supplies both arguments. Construction creates empty inline slots. It has no heap effect. User-defined types with capacity parameters and computed capacities remain planned.

Each slot holds an `Option<T>` and a generation. `try_insert(value)` fills the lowest empty, reusable slot and returns an opaque `SlotKey`. A full map returns `None`. `get(key)` copies a matching payload. `take(key)` removes and returns it, advancing the slot generation. Both return `None` for an absent slot or mismatched generation. A slot retired at generation exhaustion is never reused. `capacity()` reports the fixed slot count, including any retired slots.

A key is Copy and meaningful within the issuing map. It carries an index and generation, so an unrelated map with a matching pair may accept it. Replacing a map with a freshly constructed one starts a new key domain. A key grants no access to an address. Moving the whole map preserves slot and generation state. Insert and remove require a writable place. Sequential writable aliases are permitted.

The frontend supports self-contained Copy payloads such as scalars, inline arrays, options and concrete records of supported values. Pointer-bearing and owning payloads await broader value and ownership models. The library declares the type names in Hue source. The current compiler implements typed slot operations and verification. Native layout and execution remain future work.

## Records and matching

On the current x64 native targets, a private-ABI Copy record may request minimum alignment with `#[align(16)]`. The permitted values are 1, 2, 4, 8 and 16. Natural field alignment still applies. This directive cannot be combined with `#[abi(C)]`. `size_of::<T>()`, `align_of::<T>()` and `offset_of::<T>(field)` produce `usize` constants for supported concrete layouts. The last query respects field visibility. These constants work in executable and proof expressions. [Layout rules](MEMORY_MODEL.md#representations-and-boundaries)

A non-generic `struct` declares a nominal inline record with at least one named field. A field is file-private by default and may be marked `pkg` or `pub`. A record item follows ordinary module and import visibility. `Point { x: 1, y: 2 }` names the record and initializes each field once. Field shorthand `Point { x, y: 2 }` means `Point { x: x, y: 2 }`: the same name is resolved as an ordinary value expression, including normal moves, type checking and visibility. A single-field shorthand `One { value }` is also valid. In a control-flow header use parentheses around an otherwise ambiguous single-field shorthand, so `if flag { value }` remains a conditional with a block. Initializers evaluate in written order. Field declaration order controls cleanup. The frontend bounds record dependency depth and projected shape size. Recursive record layouts, including recursive pointers, await a separate nominal layout representation.

An inherent implementation on a concrete nongeneric record may also declare ordinary associated functions without a `self` receiver. They are called through the type's path, not with dot syntax, and preserve ordinary visibility, contracts and overlap checks. For example:

```hue
struct Counter { points: i32 }
impl Counter {
    fn new(points: i32) -> Self { Counter { points: points } }
    fn zero() -> Self { Counter { points: 0 } }
}
fn demo() -> i32 {
    let counter = Counter::new(42);
    counter.points
}
```

Associated functions lower to ordinary direct calls. The first supported form is concrete nongeneric records and nongeneric functions; enum/generic associated functions and direct imports of associated members remain later work.

`point.x` projects a named place from a stored record. With a checked reference, `p.x` uses the same checked dereference as `(*p).x`. Raw pointers still need explicit dereference. A field inherits its base's access permissions. Borrowing a field preserves its storage identity and projection. A field of an uninitialized record cannot be independently initialized. Copy and destruction recurse into fields. The current subset supports moving a whole record. Extracting an owning field by value requires future partial-move tracking. Cross-call records must have a supported abstract value. Owning and embedded-pointer transfers across calls remain outside this subset.

Structs use named fields even for single-field wrappers such as `struct EntityId { value: u32 }`. Tuple struct declarations such as `struct EntityId(u32);` are invalid.

Tuples are structural products of self-contained Copy fields. Write `(i32, bool)` as a type and `(42, true)` as a value. A trailing comma distinguishes a single-field tuple `(value,)` from a grouped expression `(value)`. Use `()` for the unit type and value. Tuple fields have zero-based projections such as `pair.0`. Ordinary structs use their named fields.

`let (value, _) = pair;` binds the first tuple field and skips the second. `let Point { x, y: height } = point;` binds two named fields, using shorthand for `x` and renaming `y` to `height`. A destructuring binding evaluates its initializer once and can have an explicit type before `=`. It must be irrefutable and spell out every field. Bindings are immutable, and the usual field visibility rules apply. This subset supports only Copy values in destructuring and one level of patterns.

A `match` evaluates its subject once. Boolean patterns are `true`, `false` and `_`. Option patterns are `None`, `Some(name)`, `Some(_)` and `_`. Arms use `pattern => expression` or a block and are separated by commas. Matching selects the first applicable arm. Every case must be covered and an arm already fully covered is rejected. A payload binding is immutable and scoped to its arm. An owning subject moves into the match. Binding a present payload transfers responsibility to the arm, while a payload ignored by the pattern is destroyed at match exit. The selected result is evaluated before cleanup. As with `if`, use a local to supply a match result to nested expressions.

```hue
fn weight(found: Option<i32>) -> i32 {
    match found {
        Some(value) => value,
        None => 0,
    }
}
```

Eligible Boolean and Option matches can be staged with `#`.

## Enums

An `enum` declares a nominal sum. `Event` is a type containing any of its variants. `Event::Move` is a type for the payload of that particular variant. Variants can have no fields, positional fields, or named fields. Types in separate declarations remain distinct even when their payloads have identical fields.

```hue
enum Event {
    Quit,
    Damage(u32),
    Move { x: i32, y: i32 },
}

fn movement_x(event: Event::Move) -> i32 {
    event.x
}

fn project(event: Event) -> i32 {
    match event {
        Event::Quit => 0,
        Event::Damage(_) => 0,
        Event::Move { x, y: _ } => x,
    }
}

fn demo() -> i32 {
    let moved: Event::Move = Event::Move { x: 4, y: 8 };
    let event: Event = moved;
    project(event)
}
```

`Enum::Variant` constructs a unit variant. `Enum::Variant(a, b)` supplies a tuple variant's payload in declaration order. `Enum::Variant { x: a }` initializes named fields by name. A positional projection such as `event.0` is available on a tuple variant value with a known variant type. Match arms can bind or skip each payload field. Named patterns accept shorthand `{ x }` for `{ x: x }` and require an entry for every payload field. Each named field and binding may appear only once.

A match on the parent enum must cover every variant, including inaccessible variants. A wildcard can cover them. Missing, redundant or structurally invalid enum patterns raise `HUE-T017`. A match on a variant type needs only that variant. An empty enum is uninhabited and has no constructors. A match on it has no arms. Payloads that are themselves uninhabited are rejected.

A named enum can also select a proper subset of its original variants, for
example `type ActiveShot = Shot[Aiming, Moving];` or
`fn update(shot: Shot[Aiming, Moving])`. The set is canonical (order has
no significance), an exact singleton selects the existing variant type,
and selecting every declared variant (all must be visible) normalizes to the parent. No
discriminants are renumbered. Proper subsets initially keep the same parent
tag/union layout and the same original nested Copy payloads; a match is
exhaustive over the selected tags, and common variant methods are checked
only for those tags. Widening to the parent preserves the representation.
Narrowing from a parent or wider subset requires proof of membership
(`HUE-M099`), including disjunctive guards. Excluded/duplicate/unknown or
inaccessible variants are rejected. See [enum subsets](../examples/enum_subsets/).

Proper subsets support self-contained Copy enums with at most 128 declared
variants, including concrete generic enum payloads. A direct by-value
owning subset is supported when its parent already has a verified owning
transfer layout. A concrete mixed owning parent may also contain genuine
unit variants, which have no payload slot and require no native free. The
mixed profile supports direct ordinary by-value transfer, a single direct
mixed field with plain Copy siblings, and Option of a direct mixed sum.
Generic/trait and shared-reference entry are not admitted by this extension.
It remains non-Copy
whenever the parent is non-Copy, even if only Copy payload alternatives
are selected. Narrowing consumes the source; widening preserves its sole
release responsibility. Match and consuming by-value methods operate on
the selected original tags, and destruction releases only the active
payload. The builtin Option transfer wrapper is supported.

A concrete plain Copy proper subset supports a checked shared reference
to a direct local binding, and an exact same-type shared reborrow. A direct
ordinary non-generic reader may take one such reference with scalar
arguments and a scalar or Unit result. The caller and each read independently
establish current membership and live nominal storage; a tag retarget on
the same binding invalidates the former variant proof. The reference uses
the existing parent layout and no added discriminant. Mutable subset refs,
owning subset refs, pointer retyping, reference storage/return, raw pointers,
native FFI, arbitrary generic arguments that are themselves subsets, and
new trait witness synthesis remain unsupported. A concrete ordinary Hue struct may store one direct owning
proper subset field together with self-contained Copy metadata. Moving that
sole owning field consumes the whole containing struct, using existing
single-owner transfer rules. Its physical field uses the same parent
enum layout. No in-place replacement, partial move, additional owning
field, nested owning subset container, generic or C-layout struct is
admitted. Owning proper subsets still exclude array storage, heap boxing,
shared handles and indirect calls. Narrow to
an existing exact variant or explicitly widen to the parent before using
its existing borrowing operations where supported. Mixed owning parents
remain by-value only at ordinary verified boundaries.
Existing exact variants and whole enums retain their established behavior.
This is not a compact storage optimization.

Unit variants carry no data payload. Enum equality compares tags and, when the tags agree, the active payload. Tuples and Copy records compare fields when every leaf is an integer, Boolean, character, float, or unit. Padding and inactive payload storage have no effect on equality.

### Variant facts and checked conversions

An expected parent type accepts a value of one of its variants. An expected variant type checks that the value belongs to its nominal parent and that the current proof establishes the active variant. Narrowing without sufficient proof raises `HUE-M099`. `is` compares the active tag with a visible variant of the same enum. Use it in an ordinary control-flow condition or a checked contract.

```hue
fn known_x(event: Event) -> i32
    req: [event is Event::Move]
{
    movement_x(event)
}

fn guarded_x(event: Event) -> i32 {
    if event is Event::Move { known_x(event) } else { 0 }
}
```

The tag proof refers to the observed value. Replacing a parent enum or writing through an alias can invalidate that fact. A narrowed Copy value in a separate local keeps its own variant independently of subsequent replacement of the original. The parent type exposes no payload fields. Match or bind a value to the checked variant type before accessing its fields. Narrowing copies the active payload and grants no reference into the parent's shared storage.

### Enum type parameters and ownership

Declare enum type parameters as in `enum Outcome<T> { Absent, Present(T) }`. Write `Outcome<i32>` for the concrete parent and `Outcome<i32>::Present` for a concrete variant. All arguments are part of the nominal type, including those unused by the variant payload. A constructor gets them from its expected type, its payload when that determines every argument, or explicit arguments in a unit or positional constructor such as `Outcome::<i32>::Absent` or `Outcome::<i32>::Present(42)`. Named-field constructors can use a type annotation to supply arguments.

Payloads currently require supported self-contained Copy types. Inline recursion, owning and pointer-bearing payloads, payload references that alias parent enum storage, and nested patterns remain outside this subset. For a recursive data model, store nodes in backing storage and use checked integer indices as links. Check an index before reading a node or carry its validity in a contract. The enum carries the index by value and the backing container keeps ownership. This also works for mutually recursive logical node sets.

### Inherent methods and trait implementations

An inherent implementation attaches methods to a nominal record, enum, or variant in the type's package. Use `impl Type { ... }`. A generic variant implementation names the enum arguments in its receiver type. Methods use ordinary file, package, and export visibility, capped by the receiver's visibility. Two inherent definitions of the same method with overlapping receiver types are rejected. Method-local type parameters follow the ordinary function rules.

```hue
enum Event<T> {
    Quit,
    Data(T),
    Move { x: f32, y: f32 },
}

impl<T> Event<T>::Quit {
    pub fn is_terminal(&self) -> bool { true }
}

impl<T> Event<T>::Data {
    pub fn inner(self) -> T { self.0 }
}

impl<T> Event<T>::Move {
    pub fn x(&self) -> f32 { self.x }
}
```

An inherent call can borrow an addressable receiver for `&self` or `&mut self`. A mutable call needs a writable place of the exact receiver type. A variant retains its type when the method changes a payload field. Writing a different variant requires replacing a value of the parent type.

Implement a trait for a specific variant with `impl Trait for Enum::Variant`. Concrete generic variants can implement traits and satisfy bounds, for example `impl Trait for Event<i32>::Data`. A grouped `impl Trait for Enum` can give each method an explicit variant receiver. Grouped methods are checked as separate implementations, with ordinary scoped selection, coherence rules, and trait contracts applied to each variant. Each included variant must implement the required methods. Other variants need no implementation. Open generic trait implementation headers remain unsupported.

```hue
trait Measure {
    fn measure(&self) -> i32;
}

impl Measure for Event {
    fn measure(&self: Event::Quit) -> i32 { 0 }
    fn measure(&self: Event::Move) -> i32 { self.x }
}
```

Method lookup first uses the exact receiver. Inherent methods take precedence over trait dot calls on that receiver. A variant value can fall back to a parent method through widening. A parent enum uses an enum-wide method when present. Otherwise a call can use visible variant methods with a common argument and result signature and allocation effect. The Memory Checker must prove that every possible active tag has a suitable method. Narrowing for one candidate uses the normal variant proof. Several candidates in a statement, binding, or return use tag dispatch, and a reachable uncovered tag raises `HUE-M100`. Bind the result before using such a dispatch within another expression.

A general enum value or shared reference supplies a Copy snapshot for variant dispatch. The call cannot retain a borrow into overlapping parent storage. Use an exact variant place for writable access. An ordinary trait implementation on the parent can satisfy an enum-wide trait bound. Variant-specific methods do not synthesize a total trait implementation.

Concrete owning payload-bearing enums support unique `@String` and supported fixed-size heap owner payloads. Whole moves transfer the active payload; a checked consuming narrowing transfers its active variant, and destruction dispatches on the actual tag. By-value function and optional return boundaries support owning sums when every variant carries a payload. A shared reference to a root owning enum can be narrowed to a shared exact variant only after the tag is proven; its projection retains a proof guard checked at later accesses, without a runtime tag check. Replacing the parent can invalidate that proof. Shared owning enum parameters currently need an isolated shared reference interface. Read-only text views returned from these variants retain the whole parent lifetime; lifetime-only paths do not establish address identity or disjointness. Mutable/raw narrowed views and nested owning projections are not yet supported. The `size_of` and `align_of` queries also accept concrete nominal owning enum layouts.
### Layout

A data enum has a naturally aligned tag and one shared payload area with room for its largest alternative. Arrays have the fixed stride reported by `size_of::<Enum>()`. The shared area has the strictest alignment required by its payloads. A data enum uses an 8-bit tag through 256 variants, a 16-bit tag through 65,536, and a 32-bit tag otherwise. Unit-only parent enums keep their established 32-bit representation. The known type of a payload variant can use just its product layout. These are Hue layouts. C interfaces use explicitly supported C-layout types.

Use `hue symbols FILE --json` to inspect `enum_layouts`. It reports each known concrete enum's stride, alignment and tag width. Each variant entry has its payload size and alignment, its stride with a tag and just that payload, and the extra bytes imposed by the shared enum stride. The advisory identifies variants that use at least 32 extra bytes and at least half the enum stride per element. A practical option for rare large payloads is to keep them in separate storage and carry a checked arena index.

Storage changes that affect stride, allocation, aliasing, address stability, mutation or native ABI require an explicit representation choice. Direct values retain fixed stride. An application can group payloads in separate arrays and use typed tags and checked indices. [Measured storage comparison](../benchmarks/ADT_LAYOUT.md)

## Bounded data-stack arrays

`[T]` declares a growable local with stable backing and an initialized prefix. A typed literal initializer may infer a bounded reservation from direct appends, branch maximums, simple push/pop sequences, and literal or statically bounded range loops. Unknown or capacity-sensitive uses keep the 64-element default. The Memory Checker proves the resulting bounds, with no implicit heap fallback. `data_stack(N)` starts empty and accepts a literal capacity of 1 through 4096 within 1 MiB. Elements require a supported pointer-free fixed Copy layout. `&[T]` and `&mut [T]` remain ordinary borrowed slices.

`push` requires proved spare capacity, `try_push` reports exhaustion, and `pop` returns an option. Growth preserves backing and existing slice extents. Successful pop and scope exit invalidate outstanding views. Data-stack owners stay in their declared local. Calls can borrow slices. Use `@[T]` when an array needs independently transferable heap ownership. [Data-stack rules](DATA_STACKS.md)

## Ownership, pointers and cleanup

`&value` and `&mut value` create references. `^value` and `^mut value` create raw pointers from addressable storage. Caret is a prefix type and expression operator. Existing arithmetic, logical and comparison precedence is unchanged. `*value` accesses the target of a reference, raw pointer or heap owner. Each access has to prove its live initialized target and permission. [Value and address rules](MEMORY_MODEL.md#access-aliasing-and-evaluation-order)

Raw pointer creation from typed storage preserves tracked identity, bounds and alignment. `raw.as_ref()` checks that a sized typed raw address targets a live, aligned and initialized object with read permission. `raw.as_mut()` also requires a writable raw address with write permission. Both preserve the storage identity and lifetime. Use `init(raw, value)` with a tracked writable raw address to initialize a whole Copy object. A nullable or opaque address needs independently established provenance and extent before conversion or access. A null test does not supply that proof.

- `[a, b]` creates an inline array. `@[a, b]` and `@value` explicitly create a heap array or heap owner. Both array forms provide indexing and `.len()`. A slice carries the identity and length of the storage it views. Iteration follows the rules below.
- `base[start..end]` creates a half-open view of initialized `Copy` elements. Use `usize` endpoints and establish their order and upper bound with constants, guards, or a checked contract. Every subsequent index must fit that view. A range from a named inline array can write its elements, even with `let`. Other writable places and writable references retain their permission. A read-only reference produces a read-only view. Views may overlap and see each other's sequential writes. [Memory model](MEMORY_MODEL.md#access-aliasing-and-evaluation-order)
- Copying an integer, Boolean, character or pointer preserves the original value. Copying a pointer preserves provenance and permission. It transfers no destruction obligation. An inline array or option is copyable when its contents are copyable.
- Using an owned value in a consuming position moves destruction responsibility. Subsequent use of the moved-from place requires reinitialization. [Whole mutable owner slots](MEMORY_MODEL.md#refilling-an-owner-slot) accept a direct move into a proven vacancy. Assignment cannot silently discard a live owner. A named product with exactly one owning field and otherwise self-contained Copy fields can be consumed by moving that sole owning field out; the whole product is moved. Other partial moves, including owners in array elements or products with several owners, still require finer initialization tracking.
- `&place` requires tracked live initialized storage and creates read-only access. `&mut place` also requires a writable place. `*p` accesses the pointee. `*owner` accesses the value held by a scalar heap owner. Multiple pointers can name a place, including multiple writable pointers. Every read and write must satisfy the applicable lifetime, initialization, bounds and permission rules.
- `~owner` consumes a named local owner and destroys its owned contents and storage. Scope exit destroys remaining owners in reverse local declaration order. A move or early destruction leaves no cleanup obligation for that value at its former place. Return evaluates its operand before ending local lifetimes. Assignments currently require a copyable destination type.
- Ending a local's lifetime invalidates pointers into that local. Destroying heap storage invalidates all derived pointers and views. `array.push@(value)` appends to a named mutable heap array and always relocates its backing storage in this frontend's semantics. Existing pointers and views into that backing storage retain its old identity and fail verification if accessed. A new borrow can address the new backing storage.
- A supported read-only call checks the argument's provenance, lifetime and initialization. A writable call permits one writable Copy reference, two supported Copy slices with a full-extent `Disjoint` precondition, or a read-only and writable Copy pair with a verified [exact alias requirement](CONTRACTS.md#memory-predicates). A single writable reference may target a supported scalar Copy value, a record of those values, an inline array or a slice. Its callee must already have a completed proof. Existing caller aliases can remain live across the call. The interface grants access only to initialized storage and preserves the backing identity and length. A verified write-free summary preserves stored facts. A verified simple integer update computes the new caller value. Other writes conservatively discard affected facts. Writable bodies still check their own postconditions. Importing writable postconditions at the call site, retaining or returning pointers and callee-side relocation of borrowed storage need further effect rules. Completed verified calls can move supported pointer-free `@T` values, including nested owners. Arguments that transfer an owner cannot share an interface with borrowed-pointer inputs. An old caller alias to a transferred owner becomes unusable. A returned owner supplies fresh tracked authority and initialized storage. The checker imports its shape and, for scalar payloads, verified joined integer or Boolean facts. Other contents use conservative abstractions. Growable array owners and aggregates with embedded owners remain outside the call-transfer subset.

### Allocation effects

| Syntax | Meaning |
| --- | --- |
| `fn f(...)` | Allocation-free function body and ordinary call interface |
| `@fn f(...)` | Function permitted to allocate and a may-allocate call interface |
| `f(...)` | Call through an allocation-free interface |
| `f@(...)` | Acknowledge a may-allocate call interface |
| `@value` | Allocate storage for the evaluated value and return its unique owner |

```hue
fn calculate() -> i32 { 42 }
@fn create() -> @i32 { @42 }

@fn main() {
    let a = calculate();
    let b = @calculate();
    let c = create@();
    let d = @create@();
}
```

Evaluate the call and its arguments before a surrounding prefix allocation. Here `a` is inline, `b` and `c` are `@i32`, and `d` is `@@i32`. Each owner has its own cleanup responsibility. The postfix marker does not allocate by itself. Call-site markers are checked statically against the resolved interface, even in unreachable syntax. A reachable allocation, resize or may-allocate call fails verification in an ordinary `fn`. Known unreachable operations do not contribute runtime effects.

A trait method declares its call effect. An allocation-free implementation can satisfy an `@fn` method, and its own body stays allocation-free. Calls through the trait still use the declared trait effect. An allocating implementation cannot satisfy a `fn` method. Named function values can be stored and called when their targets are known on every reached path. Their function types include the effect. A value of type `fn(A) -> B` can widen to `@fn(A) -> B` with matching parameter and result types. Calling the widened value uses the broader interface. Calls retain the concrete target's proof obligations. Opaque callback parameters, returned function values and capturing closures require further verification support.

For a parameter-free trait, an explicitly empty memory-effect list on an ordinary by-value projection declares a stronger interface than allocation-free alone:

```hue
struct NodeID { raw: u64 }
trait AsNodeID {
    fn as_node_id(self) -> NodeID effects: [];
}
impl AsNodeID for NodeID {
    fn as_node_id(self) -> NodeID { self }
}
```

The implementation inherits (or repeats) the empty effect declaration. The supported projection takes only by-value self and has a closed Copy receiver/result in each materialized implementation. Its completed independent proof must exclude external memory reads and writes, static accesses, heap effects, unknown or indirect calls, foreign/trusted effects and recursion. The initial contract is deliberately restricted to Copy computation and independently proved Copy helpers. Concrete definitions are checked even if unused. Open implementation templates only acquire a concrete certificate after demand materialization and verification; there is no certificate for all hypothetical receiver types. The abstract trait proof can use the declared empty memory guarantee but never additional implementation-specific memory or result facts. Omitting the declaration retains the existing conservative trait interface. This is not an effect-list extension to ordinary free or inherent methods, and it does not change native BorrowHandle contracts.

Built-in destruction and scope cleanup can release storage in an ordinary `fn`. Growth via `try_push@` can allocate, resize and release old backing. This method uses the may-allocate interface even when the checker establishes spare capacity for an individual call. Custom `Drop` and allocator implementations are gated until their effects can be checked wherever they run, including implicit cleanup. A future allocation-capable destructor will require allocation permission at each reached implicit or explicit invocation. Compile-time evaluation has a separate effect boundary. The current evaluator rejects reached heap operations. A staged call on an eligible allocation-free path contributes no runtime allocation effect even if its function interface is `@fn`.

The markers authorize effects. Allocation success still requires the separate provider and failure proof described below. `HUE-T018` identifies a missing call marker, `HUE-T019` an unnecessary call marker, and `HUE-M018` an allocating operation in an ordinary body. A rejected transitive call shows its interface and, when available, a reached call chain to the heap operation.

The compiler models copy, moves and cleanup for built-in storage. Future integration of user-defined `Copy`, `Clone` and `Drop` will apply the same ownership rules. See the [standard-library design](STANDARD_LIBRARY.md) for the trait boundary. The frontend supports Unicode character literals and UTF-8 text literals, byte length and owned text creation from a borrowed view. Text growth, path APIs and maps remain library and verifier work.

## Iteration

Built-in ranges and indexed storage have counted lowering. A half-open `lo..hi` runtime range evaluates both endpoints once. Fixed arrays, supported growable arrays, and slices visit elements in increasing index order. A mutable array or slice reference supplies checked mutable element references. A value or read-only view copies supported elements. Supported owning trait collections borrow the current owner. A derived reference keeps the backing storage's identity, so a scope exit or relocation still invalidates it.

For a nominal cursor source, `for item in source` evaluates the source once and calls the scoped implementation of `std::iter::IntoIterator<I>::into_iter`. It then calls the selected `std::iter::Iterator<T>::next` on the stored mutable cursor and stops at `None`. The binder may be a supported tuple or record pattern. Both calls use ordinary visibility, contracts and allocation-free interfaces. Competing scoped implementations produce the usual ambiguity diagnostic.

`std::iter::range` constructs a lazy `Range` with `take`, `skip`, `zip` and `enumerate`. `DoubleEndedIterator<T>` visits the back of the same remaining sequence, and `ExactSizeIterator` gives its remaining length when implemented. Iteration over user cursors uses the ordinary loop proof budget. The built-in counted rule covers supported indexed bodies, including one integer-slice store through a mutable element binding. [Checked iterator example](../examples/iterators/main.hue) Â· [Counted loop proof rules](SYMBOLIC_LOOPS.md) Â· [Rust iterator reference](https://doc.rust-lang.org/core/iter/)

## C interoperability

`use C "file.c";` adds a C translation unit. `use C "file.h";` includes the header in the declaring module's generated C unit and introduces its supported types, constants and declaration-only prototypes into that Hue module. `trusted C { ... }` adds module-scope C, and `trusted C(captures) -> Type` embeds a C expression implementation. Omit `-> Type` for a statement block. `trusted ffi fn` declares a linked symbol with an explicit trust boundary. Hue compares a matching imported prototype against the explicit declaration, proves each reached boundary's `req`, and checks that the audited `effects: [...]` metadata is compatible with the caller's authority and state. Any use of a foreign guarantee is conditional on the C implementation honoring the boundary. Native foreign calls are unavailable during compile-time evaluation.

For a generated function, an entry-package `[build.c_contracts]` effect clause can supply the reviewed trust boundary without restating the signature. An unreviewed prototype remains declaration-only. The selected target determines the header parser ABI and the files exposed through target module roots. See [binding rules and external targets](EXTERNAL_TARGETS.md).

`ffi fn` introduces a native interface. A declaration ending in `;` imports a symbol and requires reviewed trust before a reached call. A definition has a verified Hue body. `ffi export fn` publishes a definition under its native linker name. A leading `pkg` or `pub` controls Hue visibility. A per-function `symbol: "name"` selects a linker name independently of its calling convention. A `trusted ffi export fn` attaches an explicit whole-object raw memory contract to the native entry. Hue checks the body under the contract and checks its requirements at ordinary Hue calls. Native callers must establish the requirements and avoid conflicting concurrent access. Ordinary executable exports can call reviewed native interfaces under conditional verification. This does not make their guarantees independent or relax the library producer policy. A generated executable header rejects trusted raw caller obligations.

`ffi { ... }` groups imports. `ffi from "name.dll" { ... }` selects a library, and `abi: System;` supplies an optional group default. Functions can instead supply `abi: C` or `abi: System` after their signatures and before contract clauses. The default is the target C ABI. Project link directives select native libraries separately from ABI. `#[layout(C)]` or `#[abi(C)]` gives a struct the selected C field layout. Raw foreign pointers, checked C strings and verified Hue references remain distinct types. `syscall` is reserved for a future direct kernel-call interface. The [native interoperability specification](FFI.md) defines the supported profiles, proof obligations and exposed assumptions.

Clang extracts supported scalar callback prototypes, typedefs and opaque C struct tags automatically. `Call(cb)` in a trusted C effects list declares synchronous, non-retaining use of a verified Hue callback on the calling thread. Nullable C-owned `void *` resources and pointers to named incomplete structs or opaque unions support `Acquire(close)`, `BorrowHandle(handle, close)`, and `Release(handle)`. Each opaque input needs its own borrow entry, and acquisition may use such inputs while returning a fresh resource. Closing invalidates all copies and does not confer access to the payload. Neither protocol is inferred from a prototype. An ordinary synchronous Hue function can declare one to eight `BorrowHandle(handle, close)` effects for concrete handle types, including in Copy-generic wrappers. Multiple inputs may alias; the protocol supplies no proof of distinct addresses. Its callers must prove live matching identity; its body cannot release or escape the borrowed resource and must stay within the declared effects. This contract has no runtime representation and is not an additional foreign trust declaration. See [callbacks and C-owned handles](FFI.md#callbacks-and-c-owned-handles).

## Hosted threads

`Spawn(job)` declares a worker that receives scalar values and joins within the foreign call. `Spawn(job, items)` binds a verified worker to distinct initialized elements or chunks of one writable, C-layout slice. The checker proves that all simultaneously writable views are disjoint and that the callback cannot access memory outside its assigned region. The trusted platform adapter partitions the work, starts or wakes workers, and joins before returning those borrows to the caller.

`Start(job)` declares an independently running worker with copied scalar inputs. The trusted interface returns a handle paired with `Acquire(close)`. The handle must be closed on every path that starts a thread. To pass a worker through any of these effects, Hue needs a known function with a completed independent proof, no caller requirements, and an eligible memory footprint. The native scheduler and synchronization guarantees remain explicit foreign assumptions. [Threads, worker channels and pools](SCOPED_THREADS.md)

## Async tasks

`async fn` constructs an allocation-free task recipe from immutable scalar captures. Scheduling produces an affine handle with a concrete frame. `.poll(tick)` starts or resumes the task. The supported body has optional leading timer awaits, then an optional await of a direct same-file child or a two-child join or race. An unready operation returns `Pending`, and successful completion returns `Ready(value)` once. Explicit cancellation cleans up inline children before returning and subsequent polls return `Cancelled`.

The Memory Checker proves ordinary requirements anew at each poll and proves completion postconditions, infers effects, and checks supported resource bounds. It proves `inv` at each pending exit and `inv cancel` on successful explicit cancellation. [Lifecycle, contracts, and runtime limits](ASYNC.md)

## Shared ownership

`std::memory` declares `Shared<T, Local>`, `Shared<T, Atomic>` and `Watch<T, Mode>`. `Shared::local@(value)` and `Shared::atomic@(value)` infer `T` and select the mode. Reachable construction requires an allocating function and the existing verified allocator policy. Infallible construction needs an explicit allocation-success premise. `Shared::try_local@(value)` and `Shared::try_atomic@(value)` return `None` if allocation fails and a strong owner on success. Their payload must have a self-contained native heap layout.

`owner.share()` acquires another strong owner, `owner.watch()` creates an observer, and `observer.upgrade()` returns `Option<Shared<T, Mode>>`. A stored owner also supports `owner.borrow()` for ordinary read-only pointer access. These methods have allocation-free interfaces. `~` or scope exit releases one handle. Moving a handle transfers its obligation, and an option uses the ordinary verified extraction and move rules.

The frontend checks locally tracked handles in sequential code for both modes. A shared handle or observer cannot currently cross a function boundary. The native subset lowers strictly verified singleton owners and temporary shares backed by a strong owner that stays live through their release. The payload keeps its initial allocation and final release, while eligible handles emit no reference counts. The allocation result remains fallible. [Memory model](MEMORY_MODEL.md#shared-ownership) Â· [Shared ownership elision](SHARED_ELISION.md)

## Static expression facts and failure

Hue can know an expression's value from assignments, control flow, or an already verified function result. A mutable binding can have an exact value at one point. An immutable input can have only its type's range. The checker separately tracks value facts, storage identity and permissions. Overwriting a place replaces its value facts. A copied value keeps facts about its earlier value.

```hue
fn example() -> i32 {
    let a = 1;
    let b = a + 2;
    let items = [10, 20, 30];
    items[b]
}
```

This access fails with `HUE-M001` and `VIOLATION`. The evaluated index is 3 and the valid indices are 0, 1 and 2. The repair is to correct the index or supply a larger array. A growable array can instead be grown before the access, subject to the allocation rules and view invalidation. If the index or length remains unconstrained, a guard or caller requirement can establish the missing fact.

Ordinary analysis uses abstract facts and verified summaries. `#expression` requires a staged result under the [compile-time rules](METAPROGRAMMING.md). A proof about a runtime expression still leaves that expression in ordinary program code.

Array indexing accepts any integer expression and requires a nonnegative index strictly less than the current array length. A standalone index literal uses `usize` unless another integer context determines its type. A dominating condition or contract can establish a bound. The checker distinguishes a definite invalid access on a feasible path from an access it cannot prove. Guard a possibly missing element and handle the other path according to the API, or establish the bound at every call.

```hue
fn find(items: &[i32], i: usize) -> Option<i32> {
    if i < items.len() {
        return items[i];
    }
    return None;
}
```

`None` represents absence and requires an expected option type. A value in an expected `Option<T>` position can construct a present option. `result != None` tests the tag and preserves the payload of a stored option, including a non-Copy one. `.inner()` extracts the value only when presence is proven. `.inner()` and `??` move a non-Copy payload from its owning option. A tag test of a temporary destroys any payload it still owns at the end of the comparison. `result ?? fallback` evaluates the fallback only when absent. When presence is unknown, the verifier needs a fallback that preserves ownership and storage.

`Option<T>` is built in, with Hue-source helpers in `std::option`. For supported Copy payloads, `Option<T>::Some` and `Option<T>::None` are exact types. The qualified `Option::Some(value)` and `Option::None` constructors, qualified match patterns, and `value is Option::Some` work with the existing option representation. A present variant exposes `.0` and `.inner()`. Extracting its payload needs no runtime tag test. An option known only as its parent still needs a proof of presence before extraction. Built-in parent options continue to support moving owned payloads. Exact option variant types and source-managed enums currently require Copy payloads.

Arithmetic requires proof that the result fits its type, that divisors are nonzero, and that signed division and remainder avoid the minimum-value and negative-one case. The language has no implicit wrapping or panicking fallback for a failed proof. A caller can use branch conditions and explicit results to handle an unacceptable operand.

`try_alloc@(value)` requests storage and returns `Option<@T>`. `None` reports refusal and owns nothing. The initializer is evaluated once before the request. On success the option contains one unique owner. The verifier checks both outcomes without an allocation-success premise. Supported payloads are self-contained native scalars, fixed arrays and records. The ordinary allocation effect and cleanup rules apply. [Memory and failure rules](MEMORY_MODEL.md#options-and-failure)

`#[allocator(provider)]` selects a provider at the project root, in a module, or as the first statement of a block, including a function body. The nearest override wins, and direct allocating calls inherit the caller's selection when their defining scopes leave it unspecified. The built-in selections are `std::alloc::Heap` and `std::alloc::Refuse`. The executable root can also select a checked fixed-slot policy function. Projects that select a custom root policy can use other named policies in module and block scopes. Each distinct function identifies a static pool. Owners retain their issuing provider's release responsibility. [Selection and specialization](ALLOCATOR_SELECTION.md)

Infallible allocation and relocation require success evidence. `--assume-allocation-success` supplies a recorded frontend premise for the modeled hosted allocator. Native builds reject code that relies on that premise. A reached allocation without a required provider fails with `HUE-M013`. An unsupported custom allocator selection fails with `HUE-M014`.

`@[]` constructs an empty growable array in an expected `@[T]` position without allocating. A named mutable local array supports `array.try_push@(value)` as a direct condition or value binding. The method evaluates the candidate once and returns `true` after appending it or `false` when growth is refused. A successful append leaves the old elements in order and invalidates existing views into the backing. A failed append preserves that backing and its contents and views. A non-Copy candidate moves into the array on success and is destroyed on refusal. `Refuse` allows an append into existing spare capacity. The native path supports self-contained scalar, fixed-array and record elements, and the supported trait element forms below. [Memory and allocation rules](MEMORY_MODEL.md#options-and-failure)

## Compiler directives

```text
#[name(argument)]
#macro[argument]
#macro[: { ... }]
#function(argument)
#{ ... }
```

Directives use `#[...]`, macro invocations use `#macro[...]`, and ordinary compile-time calls use `#function(...)`. The colon introduces a macro block payload inside the brackets. Function calls with square brackets and macro calls with parentheses are rejected with delimiter-specific repair hints.

The `#[...]` form identifies a directive. Its position determines what it can attach to. An attached or root directive ends at the closing bracket. Local proof statements end in a semicolon after the closing bracket. The built-in names in the following table are reserved. Attribute macros will have their own resolved names and cannot replace compiler directives.

| Name | Placement | Scope and obligation |
| --- | --- | --- |
| `requires` | Immediately before a function or trait method declaration | Resolves parameters and their types in the declaration's module even though the directive appears first. A call must prove it for the supplied arguments. The implementation may rely on it at entry. |
| `ensures` | Immediately before a function or trait method declaration | Resolves parameters as entry values and `result` as the value returned by that invocation. The implementation must prove it on every reachable successful return. |
| `assert` | A standalone directive in a function block | Resolves names in scope at that point. The checker adds supported facts only after it establishes the assertion on every reachable path. |
| `invariant` | Immediately before a `while`, `loop` or `for` statement | Resolves names in scope at the loop header. A `for` item binding is available only inside its body. The checker proves the invariant on entry and each reached back edge, including `continue` paths. |
| `invariant` | Before a Hue-layout struct, including before `pub struct` | Declares a [record invariant](RECORD_INVARIANTS.md). Scalar clauses and each [initialized inline prefix](RECORD_INVARIANTS.md#initialized-inline-prefixes) must hold before observation. A parent may relate [direct buffer children](RECORD_INVARIANTS.md#paired-columns). |
| `target` | A standalone root module item | Selects the `hosted` or `freestanding` capability profile. A root can select it once. The default is `hosted`. |
| `allocator` | A module item or first statement of a runtime block | Selects a verified provider. The executable root sets the default. Defining modules and lexical blocks override inherited selection. |
| `align` | Immediately before a private-ABI struct | Raises the layout's minimum alignment on the supported x64 targets. |

Adjacent proof directives form lists of obligations. Prefer `req` and `ens` on functions, `inv` on loops, and `#assert` statements in new source. Each predicate must be Boolean. The checker treats repeated function predicates of the same kind as a conjunction. Proof instructions exist only in typed compiler IR. These forms add no runtime checks or panics. A failed or unresolved assertion, invariant, postcondition, or call precondition fails verification.

`#[check(condition)];` requests a local runtime guard. The condition is an ordinary Boolean expression evaluated once, under the same safety and effect rules as an `if` condition. Failure terminates execution like `req: [condition] else panic`. There is no recovery or unwinding. Only paths that continue past this statement can use its successful result. Proof bodies and staged blocks cannot introduce a runtime check. The optimizer can erase a pure, independently proven guard. To handle failure explicitly use ordinary control flow or a [recoverable entry requirement](../examples/runtime_requirements/).

`#[trust(slot < 4, reason = "Device reports a two-bit slot")];` introduces a
local scalar premise. Directly compare integer locals or integer literals
using `<`, `<=`, `>`, `>=`, `==` or `!=`. The reason must be nonblank.
A known contradiction is an error (`HUE-M101`). An unresolved premise is
the programmer's responsibility. The verifier applies ordinary comparison
refinement to the current values on paths through the statement.
Reassignment does not transfer the assumption to the new value.

Reaching a false premise violates the program's contract. Execution from
that point has no language guarantee and may perform an invalid memory
access. Normal builds emit no guard. Use `--instrument-trust` in a test
build to trap on failure. A reached premise makes the function and its
reached callers conditional even when the comparison could have been proved.
Proof bodies, staged evaluation and independent proof reuse cannot introduce
these premises. See [verification audit](VERIFICATION_AUDIT.md).

### One unchecked fixed-array read

```hue
fn lane(data: &[i32; 4], index: usize) -> i32 {
    #[unchecked(bounds, reason = "Device selects the lane")] let value = (*data)[index];
    value
}
```

The directive covers exactly one immutable, inferred `let` binding.
Use a nonempty fixed array of integers held in a local or directly accessed
through an immutable reference local. The index must be a `usize` local.
The reason must be nonblank. Fields, computed indices, nested indexing,
raw pointers, slices, stores and wider scopes are outside this form.
Initialization, live storage, reference permissions and index evaluation
remain checked. The compiler charges a read of the entire array to the
function's footprint. Neither the index bound nor the element value enters
the proof state. An invalid index has undefined behavior. Normal and
trust-instrumented builds both emit an ordinary unguarded read.

A reached operation marks the function and its reached callers
`UNVERIFIED`. Other proof obligations still apply. Its contract cannot
serve as a verified guarantee for callers or a reusable proof. `--deny-unchecked`
rejects even inactive syntax. Prefer a precondition, a checked branch or
a justified scalar premise when its truth can be made explicit.

## Proof and compile-time forms

| Form | Role |
| --- | --- |
| `fn` | Defines executable behavior with optional `req`, `ens` and `cost` clauses. The checker infers ordinary Hue memory effects. |
| `contract Name(...) { condition }` | Defines a predicate by its final Boolean expression. |
| `contract Name(...) req: [...] ens: [...] { ... }` | Defines a reusable proof with checked obligations and guarantees. |
| `contract Name(&self) {}` inside a trait | Declares a predicate each implementation supplies. |
| `spec fn model(...) -> Type = expression;` | Defines a pure specification value. |
| `#[assert(condition)];` | Proves a condition at the current point using available facts. |
| `#[assert(Name(args))];` | Applies a named proof after establishing its requirements. |
| `#[assert_eq(actual, expected)];` | Proves equality with the same rules as `#[assert(actual == expected)];`. |
| `#[assert_ne(actual, unexpected)];` | Proves inequality with the same rules as `#[assert(actual != unexpected)];`. |

`#[assert_fail("HUE-M001", { ... })]` is a test-only block, not a proof or contract.
Run it with `hue test FILE.hue`. It checks each block as an independent source
entry and expects a single matching diagnostic within that block. A block without a code,
`#[assert_fail({ ... })]`, reports a single diagnostic as tests[].actual_code in
JSON output. Multiple diagnostics fail as ambiguous. Expected
failures are never admitted to an executable. Ordinary `hue check` and
`hue build` do not accept test wrappers.
| `#expression` and `#{ ... }` | Evaluate supported code with known inputs and substitute the result. |

Contract declarations use braced bodies. Proof and specification forms can reason about inputs whose value is only available at runtime. See [reusable proofs](CONTRACTS.md) for purity, supported argument types and expansion rules.

### Proof facts and pre-state

```hue
fn get(items: &[i32], i: usize) -> i32
    req: [i < items.len()]
    ens: [result == items[i]]
{
    #[assert(i < items.len())];
    return items[i];
}
```

A safe function may perform low-level operations when the checker establishes its obligations under its declared or inferred requirements. At a call, facts already available from an inline array or a dominating guard can prove its requirements directly. An additional assertion adds no information when those facts already suffice. The index proof is an obligation even within a predicate. The example compares against a stable observation of a read-only integer slice. The verifier recognizes stable reads in the supported subset of function proofs. Callers can use supported postcondition facts from a successfully verified callee after proving its preconditions. Current exported facts include integer ranges and bounds relations, Boolean values and option presence. A guarantee about the payload of a possibly absent option becomes usable after presence is proven. A postcondition covers each normal return, including an error returned as a value. Termination is a separate property. The checker verifies recursive groups together and publishes their postconditions to callers outside the group after success.

For a verified writable call returning an option, supported relations
conditional on the result become available on the matching branch.
When the verifier establishes that parameter writes occur only on paths
returning a present value, the absent branch can also reuse unaffected
[observations of initialized elements](CONTRACTS.md#observing-a-refused-update).

For example, these ordinary safe functions share a bounds proof across the call boundary.

```hue
fn first_index(items: &[i32]) -> Option<usize>
    ens: [result != None implies result.inner() < items.len()]
{
    if items.len() > 0 {
        return 0;
    }
    None
}

fn read_first(items: &[i32]) -> Option<i32> {
    let index = first_index(items);
    if index != None {
        return items[index.inner()];
    }
    None
}
```

The implication short circuit protects `.inner()` on an absent result. Its right-associative `implies` operator binds less tightly than `||` and more tightly than `??`. The caller's presence guard then activates the conditional bounds fact, tied to the original slice backing. A checked subtraction by a positive value can establish a strict bound on its result. For example, a length greater than zero proves that `items.len() - 1` fits `usize` and is below that length. See the [composition examples](../examples/valid/verification_composition.hue).

A read-only Hue lookup can also establish which **value** occupies a
returned row. For example, `result != None implies dense[result.inner()] == wanted`
relates a present index to the original key. A second clause can relate
the key's slot to the same row. These [lookup guarantees](CONTRACTS.md#successful-lookups)
refer to the evaluated arguments. They require an independently checked
read in the postcondition and a proof of presence at the caller.
A write through an alias can invalidate a match before extraction.

### Inferred call requirements

The checker uses local facts first. A guarded indexed read or write needs no caller bound if the branch establishes it. For an unresolved access, Hue can infer `i < items.len()` when `items` is an immutable entry parameter of read-only or writable scalar slice type and `i` is an immutable entry `usize` parameter or a supported constant. A computed exact `usize` index can also supply the constant on an established path. A wrapper can pass a computed constant as a call argument when the same analysis establishes it. The checker rechecks every operation with the resulting candidate. It can also infer `value != None` for extraction from an immutable supported `Option` input. A caller can prove the condition from a guard, literal values and fixed lengths, or a contract. Direct argument substitution can propagate a requirement through wrappers.

```hue
fn set(items: &mut [i32], i: usize, value: i32) {
    items[i] = value;
}

fn update(items: &mut [i32], index: usize) {
    if index < items.len() {
        set(items, index, 42);
    }
}
```

Moving the guard into `set` verifies the same in-bounds writes and removes its caller bound. For an unguarded getter called with a three-element inline array, index `1` proves the requirement, index `5` contradicts it, and an unconstrained index leaves it unproven. Each failing call reports the required condition, available caller facts and the originating access. A guard can skip the write, select a fallback or take a different control-flow path. The compiler inserts no failure behavior.

Inference applies to an ordinary function with a distinct caller in the checked project, including a public function called there. A standalone entry point, `main`, standard-library functions, trait implementations, recursive groups and functions with declared preconditions do not acquire inferred requirements. Use an explicit contract for a stable interface or an external entry boundary. An inferred contract describes the current implementation and changing it rechecks callers that depend on it.

The compiler rechecks the body under candidate requirements and publishes them only after strict verification. Concrete contradictions, proof directive failures and memory effects that prevent the candidate from establishing the access cause rejection. Up to eight distinct inferred conditions are supported per function. Permission, initialization, provenance and lifetime still receive call boundary checks. The compiler does not currently lift arbitrary pointer offsets, alias disjointness, allocation success, ownership and lifetime transfers, arithmetic constraints or facts about overwritten inputs. Use `verify` to inspect the inferred contracts, or `verify --json` for the `inferred_requires` field and source traces on failed calls.

Without an explicit postcondition, the compiler joins facts at successful returns. It can infer exact integer or Boolean results, bounded integer ranges, option presence or absence, and scalar payload facts conditional on presence. A separate guarded constant-index pattern can relate an optional result to a read-only slice. It requires every syntactic present return to have a direct incoming guard that proves the same bound against the same immutable slice parameter. An unknown return widens the summary. A rejected or never-returning analysis supplies no inferred return guarantee. With a completed write footprint for checked references, supported explicit postconditions refine value facts after those writes. Use `ens` to state a guarantee. Use `verify --json` to view `inferred_ensures`.

The name of a parameter in a postcondition denotes its entry value. A read through an entry pointer observes its target at return, subject to lifetime, bounds and initialization checks. A move, relocation or rebinding can make an earlier fact unusable. For example, replacing the slice through a writable alias does not transfer its old index bound to the new backing. Assigning an option through an alias replaces the value on which a presence proof was based.

Predicates use pure expressions supported by the verifier. Calls with unverified effects and unsupported observations produce diagnostics. For a condition that can fail at runtime, branch explicitly and return or handle the failure. `#[assert(condition)];` requests proof at that point. Diagnostics can suggest an explicit branch or a `req` clause for callers.

A function with an `ensures` clause must use a different name for any parameter named `result`.

`old(expression)` in a postcondition denotes an entry-time observation under the preconditions. Supported observations include scalar parameters, checked scalar dereferences, selected scalar field projections and initialized elements of direct slice parameters. Lifetime and initialization obligations apply at the observation point. [Pre-state expressions](CONTRACTS.md#pre-state)

`CopiedFrom(result, old(items[i]))` and `CopiedFrom(dst[j], old(items[i]))`
specify equality of typed Copy values without a runtime equality operator.
The compiler checks each entry read before the body and each guarantee on
every return path. This operation is reserved for proofs. It grants no
access rights and generates no runtime snapshot or check.
[Supported indices and call rules](CONTRACTS.md#slice-element-snapshots)

`old(items[i].slot)` selects one field of a flat Copy record of integers
at entry. The whole selection must be accessible, initialized and in
bounds at entry. A `usize` field of an initialized inline row can name a
write position in another initialized array of the same owner. Prove
both bounds separately. Replacing the row leaves the selected entry
value unchanged. [Entry fields](CONTRACTS.md#entry-fields-as-slot-indices)

An ordinary function may declare `WritesOnly(items, i)` or
`WritesOnly(items, i, j)` directly in `ens`. Each write to the initialized
mutable Copy slice must be confined to those entry indices, including
through aliases and calls. The indices are `usize` parameters or integer
literals proven in bounds on entry. A temporary write counts even when
restored before return. Zero writes satisfy the limit. The clause emits
no executable instructions. [Restrictions and examples](CONTRACTS.md#slice-write-limits)

These clauses also apply to a direct reference parameter's
`Initialized(data, len)` array. An ordinary position must be live on
entry. In a write limit, `old((*b).len)` names the next physical slot
of that record and requires spare space. The same position can be a copy
destination once initialized. A direct Copy input may supply `old(value)`.
The limits concern the array only. They confer no permission to observe
an uninitialized slot. [Append and removal rules](CONTRACTS.md#initialized-record-fields)

A loop invariant can describe storage or scalar state that must hold before every iteration.

```hue
fn advance() -> usize {
    let mut i: usize = 0;
    while i < 3 inv: [i <= 3] {
        i += 1;
    }
    i
}
```

### Quantified predicates and loop proof limits

`for j in lo..hi { predicate }` in a proof directive means the predicate holds for every integer in the half-open range. Both endpoints have type `usize`. Endpoints are evaluated in the surrounding proof scope, and `j` is an immutable binding inside the predicate only. An empty range is true. Conditions in the body use ordinary Boolean short circuiting. Nested quantifiers have their own lexical bindings. The body and endpoints are read-only proof expressions, and any evaluated access or arithmetic must itself be proven safe.

The frontend enumerates exact ranges, or checks a fresh arbitrary member under the range inequalities when endpoints are symbolic. An unproven symbolic predicate raises `HUE-M092`. Exact instances can report a concrete counterexample. One top-level expression has at most 256 checks across nested ranges (`HUE-M093`). Proof quantifiers generate no runtime loop.

Runtime loops normally use bounded control-flow exploration. A supported unit-step `usize` loop can use a symbolic header, prove stores into a slice or checked window, and establish counter equality to its stable bound at exit. An initialized reverse copy can use a positive counter guard, a checked unit decrement and a direct indexed assignment. Its exit counter is zero. The verifier checks the permitted upper-bound invariant at entry and on the symbolic back edge. The executable retains the loop and guard. The copy rules establish access obligations without proving quantified element equality. [Counted loop rules](SYMBOLIC_LOOPS.md)

`Disjoint(a, a_start, a_count, b, b_start, b_count)` compares two checked half-open storage ranges in backing-relative coordinates. The four-argument form uses two prefixes. Validity and range checks precede the disjointness proof. Distinct pointer bindings alone supply no evidence. [Checked memory predicates](CONTRACTS.md#memory-predicates)

## Trait contracts

```hue
trait Collection<T> {
    spec fn model_len(&self) -> usize;

    fn len(&self) -> usize
        ens: [result == self.model_len()];
}
```

Trait declarations use ordinary language syntax. Each declared method's contracts are part of its interface. Check an implementation after substituting its concrete `Self`, type arguments and method parameters. A trait caller proves the trait's preconditions and can use its verified postconditions. Concrete calls use verified effect summaries. Interface-only calls conservatively widen effects. The implementation can require only conditions implied by the trait requirements. Its guarantees must imply the trait guarantees.

For a concrete implementation, declare properties with `spec fn count(&self) -> u32;` and supply pure expressions in the implementation. An associated predicate such as `contract Valid(&self) { self.count() <= self.capacity() }` gives every implementation the same definition of validity over its own model values. An empty trait contract block, such as `contract Valid(&self) {}`, delegates the predicate to each implementation. Use `Valid(self)` in an executable method's `req` or `ens`. Derived models defined by the trait are sealed. Concrete callers establish the resulting requirements using the selected model. Abstract generic calls through these model interfaces are rejected until their proofs can be checked without a concrete implementation. See the [stack model example](../examples/valid/trait_models.hue).

The frontend checks explicit implementations for concrete receiver types and supported concrete trait arguments. A trait can be named by its full path, such as `impl pkg::rules::Convert<i32> for Sensor`, or through an import. Two traits with the same short name in different modules are distinct. A conflicting import reports both declarations and suggests `as` or a qualified path. An implementation's identity includes the resolved trait, its concrete type arguments, and its receiver type. Aliases resolve to the same identity. Two implementations of that identity conflict, while `Convert<i32>` and `Convert<bool>` can both be implemented for the same receiver.

Hue has no orphan rule. A package can implement a public trait from one package for a public type from another package. The complete source build checks coherence by resolved trait, concrete trait arguments and receiver type within the applicable implementation scope. Normalization compares structural types element by element and canonicalizes scalar aliases such as `usize` and `u64`. A repeated import or re-export refers to the defining declaration, including when two dependency paths reach it. Conflicts are based on resolved identities regardless of spelling. Ordinary traits still require concrete implementations. A trait with implementor-defined associated outputs declares up to eight unique output names in brackets, independently of caller input type names in angle brackets. For example:

```hue
trait Iterator[Item] { fn next(&self) -> Item; }
struct Counter { value: u32 }
impl Iterator[u32] for Counter { fn next(&self) -> u32 { self.value } }
fn first<I: Iterator>(value: &I) -> I[Item] { value.next() }
fn exact<I: Iterator[Item=u32]>(value: &I) -> I[Item] { value.next() }
```

A bracketed output constraint is matched to the declared trait by resolved identity. Positional outputs follow declaration order; named outputs can be provided in any order. A trait bound may constrain some or all outputs, or omit brackets entirely to leave outputs unconstrained. An implementation may specify outputs; an omitted output uses its declaration default, or is inferred from implementation method signatures. An explicit `_` requests signature inference. Output defaults are resolved in the trait declaration scope and may reference caller inputs or other outputs; cycles and insufficient or contradictory type evidence are errors. Declared output bounds such as `Item:Copy` or `Item:Tagged` validate each actual materialized output, using typed layouts for Copy and selected visible witnesses for trait bounds. Output names must not be specified twice, and two implementations of the same trait and caller input application for the same receiver cannot coexist merely by choosing different outputs. Distinct caller input applications such as `Graph<u32>[Node=u32]` and `Graph<u16>[Node=u16]` may coexist. `Type[Item]` in type position selects the output of the matching in-scope witness; two matching visible traits cause a diagnostic. It does not change expression indexing or leading `[T]` slice and fixed-array syntax. Mixed applications use caller input arguments and lexical implementation scope to select a witness before testing output constraints. Distinct concrete exported providers may coexist under existing scoped implementation rules; a caller can select one with `use impl Provider::Graph<u32> for Counter;`, or constrain that same selected witness with `use impl Provider::Graph<u32>[Node=u32] for Counter;`. Output equality never disambiguates competing visible providers. Open implementations remain unscoped. Two independent directly bound by-value receivers may each constrain concrete caller inputs and associated outputs, with separate lexical witness selection before either output equality is tested. Their bound outputs may be projected independently in signature and body types. Existing direct-receiver shape restrictions and bounded specialization demand still apply. Caller input declarations accept bounds and defaults, for example `trait Graph<Input:Copy=u32>[Node=Input]`. Caller inputs may be positional or named (`Graph<Input=u16>[Node=u16]`) in resolved trait references; omitted inputs require their declaration default, and input defaults cannot depend on Self or implementor outputs. Both input and output parameters validate actual concrete Copy/visible trait bounds. Concrete output-default projections resolve in the declaration scope; a direct parameter with a declared interface bound projects from that exact selected witness, never an unrelated caller-local interface with the same member name. Caller input default projections are not yet supported before witness discovery. Traits and trait implementations may declare `where Subject:Bound`; implementation type parameters may declare a bound or a default used only when receiver and caller input matching leave that parameter unbound. Each actual materialized witness validates Copy/trait constraints with the same authoritative checks as declared parameters. Conditional implementation trait obligations cannot establish their own witness through a dependency cycle. Structural overlap remains conservative even if where predicates differ; open implementation checks run at concrete specialization demand. Inherent and grouped variant where declarations and exported open implementation patterns remain outside this scope. See [independent associated bounds](../examples/pair_associated_bounds/). See [trait where constraints](../examples/trait_where_constraints/). See [caller input parameters](../examples/trait_input_parameters/). See [associated output constraints](../examples/associated_output_constraints/). See [the mixed input/output example](../examples/associated_mixed_witness/) and [the scoped associated witness example](../examples/associated_scoped_witness/).

Legacy body declarations such as `type Runtime; type Resources; type Input;`, implementation definitions such as `type Output = ...;` (including legacy CLayout definitions), and structural receiver patterns such as `impl<T> Project for Option<T>` remain supported for existing source. The resolver specializes the pattern at explicit concrete `Project<X>::Output` or `Project::<X>::method` uses. A generic function may also write `fn first<C: Collection>(items: &C) -> Option<Collection<C>::Item>` (or `Option<C::Item>`) when the trait has associated outputs. Each projection selects the declared member by name; the selected concrete receiver's visible implementation determines the projected return/parameter/local layout. Hue specializes each materialized receiver, retains the exact concrete witness and verifies the instantiated body and method contracts. A forwarded generic call uses that same receiver witness. For explicit qualified calls inside the helper, `Collection::<C>::method(items)` also selects the concrete implementation. This does not yet infer arbitrary associated implementation patterns for every newly inferred receiver: patterns must be materialized by the existing concrete projection rules. See [the generic collection example](../examples/associated_collection/). Supported non-direct `ffi export fn` returns also select the standard `CRepr` projection and apply its encoder at the native entry only. An array receiver `impl<T; N> Project for [T; N]` binds a concrete length from 1 through 256. Inside that implementation, `[first; N]` repeats a local value subject to the ordinary copy and expansion checks. A computed `[T; N * 2]` type and `[first; N * 2]` repetition may use checked nonnegative integer arithmetic (`+`, `-`, `*`, `/`, `%`) over the bound extent. Computed extents are limited to 1 through 4096 elements; overflow, underflow, division by zero, and unresolved names reject specialization. The immutable bound extent is available as an ordinary local value in method bodies, so `if N <= 4` uses normal type checking and known-constant optimization. A literal computed array extent such as `[i32; 2 + 2]` also works. See [computed array extents](../examples/computed_extents/). Ordinary synchronous functions with optional Copy generic types may declare up to eight named compile-time extents, for example `fn duplicate<T: Copy; N>(input: [T; N]) -> [T; N * 2]`. Call `duplicate::<2>(input)`; the type argument is inferred from the input. A value-only function may use `fn extent<; N>() -> usize`. Multiple parameters use `fn transpose_flat<T: Copy; Rows, Cols>(matrix: [[T; Cols]; Rows]) -> [T; Rows * Cols]`, called with `transpose_flat::<2,3>(input)` or inferred from the nested array type. Binding the same name more than once requires consistent dimensions. The complete ordered value vector identifies each instance, even when different shapes have equal total size. Each explicit value specializes the signature and array repetitions before normal checking. The value is an immutable usize binding in the body and a contextual integer constant in contracts. Ordinary well-typed branches can fold at compile time; the proof verifier still checks the code. The value may be supplied as a literal integer in the range 1 through 4096. If the first argument is a fixed array or a reference to one, its semantic type can infer the declaration's direct `N` extent: `duplicate(input)` or `at(&input, index)`. The compiler requests only the observed specialization and replays resolution before proof checking; returned fixed arrays can infer a subsequent call's extent as well. Inference is not a runtime length lookup. There are at most 256 value instances per project and repeated-local expansion is bounded. Value parameter names cannot be shadowed; cross-module import visibility is enforced. In a direct call, value arguments may also use checked arithmetic over literals or the enclosing value parameters, for example `duplicate::<N * 2>(doubled)` or `quadruple::<1 + 2>(input)`. The resolver materializes only requested concrete instances through a bounded worklist; a runtime local cannot select a value specialization. Ordinary branches still type-check both paths. Other trait bounds, explicit mixed type/value arguments, and arbitrary type-level evaluation remain separate work. See [symbolic forwarding](../examples/value_forwarding/). See [value generic functions](../examples/value_generics/). A nested `T::Output` in an associated layout requires the same trait for that child. Each output of a multi-associated implementation is specialized together, including distinct CLayout outputs; recursive projection cycles through the same receiver are rejected. A trait-bound call in a nongeneric body can demand a generic associated implementation from an explicitly typed local or parameter, a local inferred from a declared nongeneric procedure return, or a directly propagated reference, without a separate written associated projection. Associated outputs may appear inside a generic return record, e.g. `Context<T::Runtime,T::Resources>`. Discovery traverses ordinary lexical block, branch, loop, and callback scopes without evaluating expressions, and respects local shadowing and canonical cross-module identity. Demand discovery also propagates known tuple elements through product bindings and known `Option<T>` payloads through `Some` match arms. Every pattern binder shadows any outer local even when its type is not yet known. Ordinary Copy-generic record literals can infer type arguments from known field expression types, nested inferred constructors, and scalar literal defaults where no typed evidence provides context. Explicit expected types still take precedence. Inference only examines type evidence; field expressions are lowered once, in written order, and checked normally for type, ownership, visibility, and invariants. E.g. `let v:u16=42; let box=Boxed{value:v}; collect(&box)` selects `Boxed<u16>` statically. Phantom or unknown parameters require an annotation. Associated demand discovery can propagate these directly known constructors, including nested records, local identities and declared nongeneric returns. Known nominal field projections, named record destructuring, and tuple/named enum payload arms also contribute demand: the resolver matches the exact visible record or variant, substitutes the receiverâ€™s actual generic arguments, and resolves field names in their declaration module. Pattern binders shadow outer names independently of discovery. Ordinary Copy-generic factory return types also contribute demand when concrete argument shapes expose every type parameter, such as `wrap(value)`, `wrap(wrap(17))` or `first(&array)`. Discovery matches arguments left to right and substitutes the declaration return type without instantiating the entire generic call graph. Exact pointer/array shapes and nominal identities are preserved. See `examples/associated_factories`. Selected associated-call results also propagate through later calls, including qualified projections, direct receiver returns and nested Option payloads. Discovery reuses an exact previously selected witness and does not materialize arbitrary generic call graphs. See `examples/associated_chains`. Arbitrary expressions, staged control flow, slice-element bounds, and generic call graphs are still later work; the normal type checker selects the exact implementation. See `examples/associated_patterns`. See `examples/inferred_records`. See `examples/associated_inference`. See `examples/associated_context`. See [explicit value conversions](FFI.md#explicit-value-conversions).

`HUE-R009` lists the conflicting sources in a stable order. JSON includes the canonical trait path, arguments, receiver, and each implementation's package, module and source location. If two adapter packages conflict, assemble one of them or give the operations distinct trait arguments. Each implementation must satisfy the trait's checked interface. The [five-package coherence fixture](../tests/fixtures/coherence/) shows the conflict and a valid diamond.

### Scoped implementations

`&Trait` carries a borrowed concrete value and the implementation selected by the constructing scope. Arrays `[&Trait; N]` and `@[&Trait]` can mix these descriptors and supply a read-only slice `&[&Trait]`. A bare `Trait` captures a supported inline Copy payload in a move-only slot. Its supported positions are local bindings, plain Hue function parameters and results, and local `[Trait; N]` and `@[Trait]` elements. A local `@Trait` moves ownership from an existing concrete heap owner without allocating again. It can also be stored in `@[@Trait]`. Borrow its payload with `&*owner`. Iteration over an owning trait array borrows each element in index order. The executable subset proves each captured read-only method against its trait contract. Supported requirements describe scalar arguments. Supported guarantees describe those values and the result. Concrete families can use a statically dispatched `&[T]` with a supported bound. [Trait value and collection rules](TRAIT_COLLECTIONS.md)

Plain `impl` retains build-wide coherence. Write `pub impl Trait for Type` to provide an exported implementation owned by its declaring module. Different modules can export competing implementations. A module can declare one implementation for a resolved trait application and receiver within its scope. Exporting requires a public trait. Imports, re-exports and aliases preserve the implementation's defining identity.

```hue
use adapter_a::lib as A;
use adapter_b::lib as B;
use model::lib::Foo;

use impl A::Bar for Foo;

fn example(foo: &Foo) {
    let selected = foo.bar();
    let explicit = B::Bar::bar(foo);
}
```

For scoped calls, candidates include globally coherent implementations, exports in the current module, and exports from modules imported by name. A module's `use impl Provider::Trait for Type;` selects one candidate for that exact receiver and trait application. Include concrete arguments as `use impl Provider::Trait<i32> for Type;`. Selections stay in the declaring module. A consumer can import the provider or qualify it directly. Importing a module leaves that module's own selections in place and gives the consumer its own scope. `Provider::Trait::<i32>::Type::method(...)` chooses a provider explicitly. Providers can re-export a trait under a distinct name when they implement two traits with the same short name. Ambiguous calls identify the competing implementations and their source locations.

The supported generic bound passes a concrete implementation binding from the caller. Forwarding that receiver to a nested function with the same bound forwards the binding. Each instance checks against declared guarantees and conservative memory effects before concrete refinements are used. Declared requirements, allocation effects and actual verified callee dependencies remain in force. Generic calls keep one named type parameter and one trait bound in the current subset. Type checking still uses the concrete layout of each receiver. Staged expressions inside those functions require a separate abstract evaluation model. The [scoped package example](../examples/scoped_traits/) shows lexical selection, qualified calls and nested generic forwarding.

The compiler substitutes the type arguments and `Self` and matches parameter and return types. An implementation supplies a body for each method. Contracts omitted from a method are inherited. Explicit contracts can match structurally after parameter renaming, weaken supported total conjunctions and scalar integer bounds on entry, or strengthen supported guarantees. The body is checked under the inherited trait requirements, and it must prove both the inherited guarantees and any added ones. Changes outside this implication subset fail as unproven. Quantified clauses can match structurally after proof-binder renaming.

Call `Trait::method(args)` when one concrete implementation supplies that method, or qualify a supported named concrete receiver as in `Trait::i32::method(args)`. A qualified call can use a visible record name or alias as its receiver selector. Write `Trait::<Args>::Type::method(args)` to choose concrete trait arguments and a receiver, or `Trait::<Args>::method(args)` when those arguments identify one implementation. Inline-array implementations use the form without the receiver selector. If multiple implementations remain, the compiler reports an ambiguous call. The receiver is an ordinary first argument. The selected body and its contract use the usual call and verification rules, including the restricted writable signatures described in [ownership, pointers and cleanup](#ownership-pointers-and-cleanup). A trait method implementation must discharge every proof obligation. Concrete calls and statically specialized generic calls can use the extra verified guarantees of the selected implementation. Abstract generic proofs, expected-result selection, general owning trait collections, default method bodies, general implication checks and interface effect declarations remain planned.

The following implementation inherits its trait's postcondition. The call can use the verified guarantee.

```hue
trait Zero<T> {
    fn zero(&self) -> T ens: [result == 0];
}

impl Zero<i32> for i32 {
    fn zero(&self) -> i32 { 0 }
}

fn example() -> i32 {
    let value = 5;
    return Zero::i32::zero(&value);
}
```

## Compile-time programming

`#expression` requires a value during compilation. Prefix `#` binds like a unary operator. Parenthesize a larger expression. `#{ ... }` evaluates a block in its own scope and uses its result. Ordinary scalar and optional functions can be evaluated when their inputs and effects permit it. No separate `const fn` declaration is required. Calls check the declared preconditions and postconditions. A returned `None` is an ordinary compile-time value.

The staged function form `#function(...)` resolves an ordinary function and evaluates its arguments and typed body. Declarative macro invocation uses `#macro[...]`; the two delimiters are not interchangeable. Declarative macros match token trees and generate expression syntax, including syntax captured as a type or identifier. The generated expression enters the same checker as any authored expression. The supported evaluator includes ordinary calls, local statements and concrete trait methods. It rejects unavailable inputs, unsupported effects and exhausted evaluation budgets.

`macro fn`, `quote { ... }`, and custom attributes `#Name[]` and `#Name[value]` have parsing and name-resolution groundwork. Procedural evaluation, attribute transformations, registered trait derivation and generic staging remain planned. Built-in directives retain reserved semantics. The [metaprogramming specification](METAPROGRAMMING.md) defines pattern matching, evaluator limits, hygiene, syntax and semantic reflection, attribute order and dependency tracking.

## Verification outcomes

| Result | Meaning |
|---|---|
| `PROVEN` | The verifier established the obligation from the represented facts. |
| `VIOLATION` | The verifier established an invalid operation and a feasible path to it. |
| `UNPROVEN` | Facts, supported analysis or the verification budget were insufficient. |

Verification succeeds when all generated obligations are established and no errors remain. Accepted reports are `CONDITIONAL` when they depend on trusted foreign contracts or an explicit allocation-success assumption. An unknown path is explored conservatively. An apparent counterexample that depends on unconfirmed path feasibility is reported as `UNPROVEN`. JSON adds `contradiction: true` when the facts at that point contradict the obligation, even if the path lacks a concrete witness. The repair still addresses the contradiction. Diagnostic repairs change the program or its contract and face the same checks on the next run.

When an obligation exceeds the implemented analysis or its budget, JSON adds `analysis_limit` with `UNSUPPORTED_ANALYSIS` or `PROOF_BUDGET`. A concrete violation retains status `VIOLATION`. Bounds and presence errors can include the span of the last relevant write, including a write through an alias. A repair may transfer an obligation to callers with `requires` or publish a verified callee guarantee with `ensures`. Repairs are checked again on the next build.

## Proving bounds across calls

A function requirement defines what callers must prove. The checker verifies the callee body under that requirement. A caller that accepts a wider range of inputs can use a guard and handle the other branch explicitly. Reached calls to a rejected callee fail with `HUE-M012`.

```hue
fn read_at(items: &[i32], i: usize) -> i32
    req: [i < items.len()]
{
    items[i]
}

pub fn get(items: &[i32], i: usize) -> Option<i32> {
    if i < items.len() {
        #[assert(i < items.len())];
        return read_at(items, i);
    }
    None
}
```

The branch establishes the bound and handles out-of-range inputs. The assertion explicitly checks the fact. The contract carries that proof to the array indexing operation, so `get` accepts any index and returns `None` when it is out of bounds.

### Validated text equality

`string` values support `==` and `!=` as byte-content equality (case-sensitive, no Unicode normalization). Both operands evaluate once in source order, then the verifier checks that both validated views still have live backing and records their reads. The native backends first compare lengths, return immediately for equal empty views, then use `memcmp` for exactly the live byte extent. Embedded NUL and non-ASCII UTF-8 are ordinary bytes, not terminators. No allocation, additional UTF-8 validation or local trust is required for the comparison itself; literal byte facts can prove a Boolean stored from a comparison. Direct text literals in proof expression grammar remain outside its current subset. A method-level trait-bound inherent method may carry a fixed concrete validated `string` parameter outside its by-value generic witness and receiver slots, with a closed Copy result. The usual caller/callee text provenance rules remain in force; preserving a borrowed view across a trait projection requires its checked memory interface. This does not make text a generic Copy parameter, permit pointer or owner parameters, or extend trait method signatures. Compact and owned strings can compare their borrowed `as_string()` views. See `examples/text_equality`.

### Inferred value parameters across argument positions

For `fn f<T: Copy; N, M>(tag: u8, a: [T; N], b: [T; M])`, ordinary `f(tag, a, b)` can infer `N` and `M` from all known fixed-array argument shapes, including references, nested array literals, and statically known factory return layouts. Conflicting inferred extents reject before specialization. The actual arguments are lowered and evaluated once in source order; the ordinary type checker validates all shapes and Copy arguments. An unresolved extent still needs explicit numeric value arguments. Computed extent inference also solves fixed-array shape constraints when all but one referenced value are known, e.g. `[T; N * 2]` from six elements infers `N = 3`. Multiple equations for the same unknown are intersected; newly solved values can unlock other equations. It uses checked integer arithmetic and requires exactly one solution in the legal 1..4096 domain, with bounded search. Ambiguous, inconsistent, or still-coupled equations require explicit arguments; dynamic slices do not select a specialization. See `examples/inferred_extents`. Explicit mixed arguments use the same semicolon separator as the declaration, for example `fill::<u16; 3>(7)` or `fill::<T; N * 2>(value)` inside a generic value specialization. The selected value instance is monomorphized with the exact Copy type arguments; wrong counts, mismatched shapes and ownership-bearing explicit types reject. See `examples/mixed_generics`. See `examples/multivalue_arguments`.

User-defined records can declare one compile-time capacity, such as `struct Buffer<T; N> { data: [T; N] }` or `struct Workspace<; N> { data: [i32; N * 2] }`. Concrete types use `Buffer<i32; 3>` and `Workspace<4>`, with capacities in 1..4096 and the normal layout limits. Named-field construction uses the expected concrete type, including through a public imported record. The resolver gives each capacity a distinct nominal declaration identity; a capacity is not a hidden runtime field. Computed fixed-array fields use checked arithmetic, and capacity-dependent record invariants are verified at each specialization. Currently there is at most one Copy type argument and one capacity; field defaults and capacity inference at named-field construction remain future work. Direct generic associated constructors use `Buffer::<i32; 3>::new(value)` (including closed checked expressions such as `2 * 3`) and ordinary generic records use `Pair::<i32, u8>::new(a,b)`. Implementation type parameters must appear directly and exactly once in the receiver; other receiver arguments may be exact concrete types. For example, `impl<T> Pair<T,u8>` and `impl<T> Pair<T,u16>` can define separate `new` functions, and `impl Pair<i32,bool>` can define associated functions with their own independent type parameters. Calls select one disjoint implementation by the checked type identity; unresolved type parameters cannot select a concrete-only head. Overlapping heads reject; separate method type parameters may be inferred from runtime arguments after the explicit receiver type arguments (for example `Factory::<i32>::pair(42, true)` infers bool). Nongeneric receiver types can likewise use inferred generic static functions through `Plain::wrap(42)`. Independent method type arguments can also be explicit: `Factory::<i32>::pair::<u16>(42, 7)` or `Factory::<i32>::phantom::<u8>()` when a return-only type cannot be inferred. `Plain::wrap::<u16>(42)` and `direct::<u32>(42)` support explicit type selectors. A bare name such as `direct::<Item>(item)` or `direct::<T>(x)` is interpreted as a type argument when the resolved declaration is an ordinary generic function; a value-generic declaration such as `extent::<N>()` still receives a compile-time value. This works when forwarding type arguments in value-specialized functions and imported nominal types. Invalid names and counts reject. Value-generic functions may forward symbolic capacities in selectors (for example `Buffer::<T; N * 2>::new(value)`); the resolver materializes the exact record instance before lowering. A generic capacity method may use its own capacity in an associated selector or return another checked capacity type. A missing dependent record instance is requested when the method is selected by its exact visible receiver head. The compiler preserves the implementation parameter permutation, checks visibility and exact type/runtime argument counts, and specializes with no dispatch or hidden fields. See `examples/generic_associated`. Fixed-capacity implementations such as `impl<T> Buffer<T; 4>` or `impl Buffer<u8; 3>` support ordinary checked dot methods and exact nominal overlap checking. Value-only concrete records support associated functions such as `Workspace<4>::new()`; visibility is unchanged. See `examples/capacity_methods`. A general `impl<T; N> Buffer<T; N>` or `impl<; N> Counter<; N>` specializes for each requested nominal receiver capacity. Methods can use the bound capacity in bodies, contracts, array extents and repeated arrays. Capacity parameters cannot be shadowed. No capacity field or dynamic dispatch is introduced; ordinary proof, overlap and privacy checks apply. A dependent method can produce a new concrete capacity (for example `Buffer<T; N*2>`) in its return type or associated selector. The resolver defers methods requiring missing instances, then replays resolution for exact selected receiver heads; new dependent record shapes receive their ordinary implementations without unbounded eager growth. Overflowing dependent arithmetic fails when the method is requested, while unused dependent methods do not prevent valid receiver types. Overlapping declarations remain rejected. The existing 256 instance/32 replay and generated-method budgets bound recursive selection. Methods with no missing dependent record keep the existing eager checking behavior. See `examples/generic_capacity_impl` and `examples/dependent_capacity_methods`. The type argument may be a checked compile-time expression such as `Buffer<T; N * 2>` in a value-generic function or capacity record. Use `Workspace<; N + 1>` for symbolic value-only applications. Nested record fields may carry the enclosing capacity, and the bounded resolver specializes dependencies before layout verification. Runtime-local sizes and recursive or unbounded layouts reject. See `examples/symbolic_capacity`. A function such as `fn last<T: Copy; N>(b: &Buffer<T; N>) -> T` can infer both arguments from an existing concrete record or reference. The resolver matches the exact nominal defining record and specialization, traverses nested capacity/generic wrapper type arguments, and combines their dimensions with fixed-array shape constraints. Direct capacity parameters bind without search; computed relationships use unique checked inference. Distinct same-layout nominal types cannot substitute. See `examples/inferred_capacity_records`. See `examples/capacity_records`.

## Explicit struct member forwarding

Mark a named, embedded struct field with #[forward]. Its
fields and inherent instance methods become available through the parent:
the receiver is still the actual nested value, with the original visibility,
mutability and proof obligations. There is no new storage, base class,
implicit dereference coercion, virtual dispatch or implicit trait witness.
Unmarked fields remain explicit. Direct members win; the shortest forwarded
path wins; two paths at equal depth are an ambiguity requiring qualification.
Generic wrappers can forward members of their concrete embedded record.
Initializers and structural reflection still enumerate physical fields, not
aliases. Use an ordinary method or trait implementation for computed or customized behavior. Trait-specific delegation is separate from this directive.

See tests/fixtures/forwarded_members.hue and forwarded_generic.hue.
