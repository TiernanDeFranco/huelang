# Hue keyword reference

Reserved words have a meaning throughout Hue. Contextual words such as `pub`, `req`, and `System` get their meaning where the grammar expects them. Native C inside `trusted C` uses C syntax.

## Declarations

| Word | Meaning and use |
| --- | --- |
| `let` | Binds a local value. Write `let n = 1;` or `let mut n = 1;`. |
| `fn` | Declares a function or a function type. Write `fn zero() -> i32 { 0 }`. |
| `const` | Declares an evaluated scalar constant. Write `const LIMIT: usize = 8;`. |
| `static` | Declares process-lifetime scalar storage. Write `static mut hits: u32 = 0;` for mutable storage. |
| `struct` | Declares an inline record with named fields. Write `struct Point { x: i32, y: i32 }`. |
| `enum` | Declares a nominal sum type. Variants may be unit, positional, or named. Write `enum Event { Quit, Damage(u32), Move { x: f32, y: f32 } }`. |
| `type` | Declares a transparent type alias. Write `type Index = usize;`. |
| `trait` | Declares shared behavior and its contracts. Write `trait Score { fn score(&self) -> i32; }`. |
| `provider` | Declares a target-independent capability namespace. Write `provider Clock { fn now() -> u64; }`. No receiver or object; the selected implementation is called directly. |
| `unavailable` | Inside a selected provider implementation, explicitly declines a method: `unavailable open;`. A reachable call fails; no executable stub is created. Elsewhere this is an ordinary identifier. |
| `impl` | Adds inherent methods with `impl Type { ... }` or implements a trait with `impl Score for Player { ... }`. An inherent block can target a generic variant with `impl<T> Event<T>::Quit { ... }`. `use impl` selects a scoped trait implementation. |
| `contract` | Declares a Boolean predicate or a named proof. Write `contract Positive(n: i32) { n > 0 }`. |
| `spec` | Declares a pure specification value or helper. Write `spec fn Capacity() -> usize = 8;`. |
| `macro` | Declares a pattern macro or a procedural `macro fn`. Use `#name[...]` at an expansion site. |
| `quote` | Constructs syntax inside a procedural macro. Write `quote { $(expression) }` to splice syntax. |
| `ffi` | Declares a foreign interface. Write `ffi fn rand() -> i32;`. Put `export` after `ffi` to emit a native symbol. |
| `syscall` | Reserved for raw kernel interfaces. The compiler rejects it as a declaration today. |

## Visibility

| Word | Meaning and use |
| --- | --- |
| `pkg` | Makes a declaration visible in its own package. Write `pkg fn helper() {}` or `pkg use util::Item;`. |
| `pub` | Makes a declaration visible to dependent packages. Write `pub fn run() {}` or `pub use util::Item;`. |

## Imports

| Word | Meaning and use |
| --- | --- |
| `use` | Binds a path in the current file. Write `use geometry::lib::{Point, origin};`. `use C` imports a C file. |
| `as` | Renames an import. Write `use geometry::lib::Point as Position;`. |
| `from` | Selects the native library for an FFI group. Write `ffi from "user32.dll" { ... }`. |

## Modifiers

| Word | Meaning and use |
| --- | --- |
| `export` | After `ffi`, publishes a native linker symbol. For Hue visibility, use `pub`. |
| `mut` | Permits mutation through a binding, reference, or raw pointer. Write `let mut n = 0;` or `&mut i32`. |
| `async` | Declares a lazy task-producing function. Write `async fn load() -> i32 { ... }`. |
| `trusted` | Marks a foreign interface or C body as an explicit trust boundary. Write `trusted ffi fn ...` or `trusted C { ... }`. |

## Control flow

| Word | Meaning and use |
| --- | --- |
| `if` | Takes a branch when a Boolean condition holds. Write `if ready { run(); }`. |
| `else` | Supplies the other branch. Write `if ready { 1 } else { 0 }` to produce a value. |
| `match` | Selects an arm by pattern. Write `match value { Some(n) => n, None => 0 }`. |
| `while` | Repeats while a condition holds. Write `while i < limit inv: [i <= limit] { i += 1; }`. |
| `loop` | Repeats until control leaves the loop. Write `loop { break; }`. |
| `for` | Iterates a range or supported collection. In a proof, `for i in 0..n { predicate(i) }` checks every member. |
| `in` | Separates a `for` binding from its range or collection. Write `for i in 0..n { ... }`. |
| `break` | Exits the innermost loop. Write `break;`. |
| `continue` | Proceeds to the next iteration of the innermost loop. Write `continue;`. |
| `return` | Returns from the current function. Write `return value;` or `return;`. |
| `await` | Suspends an async task until a timer or scoped child is ready. Write `await sleep(5);` or `let value = await child(input);`. |

## Compile-time control

`#if condition { ... } #else { ... }` chooses a body before type checking.
`#match value { case => expression, _ => fallback }` selects a scalar or
type case. `#for index in start..end { ... }` emits one copy of the body per
compile-time index. `#for field in #fields_of[T]` uses a concrete struct's
fields. Its binder supports compile-time `name()`, `index()`, `is_copy()`,
`needs_drop()` and typed `get(value)`. Use `field.type_of() == Type` in
`#if` to select a branch for the resolved field type. The resulting code is checked normally. See the
[runnable generic examples](../examples/typed_staging/) for supported inputs
and the current limits.

## Proof words

| Word | Meaning and use |
| --- | --- |
| `assert` | Requests proof at the current program point. Write `#[assert(n <= LIMIT)];`. |
| `assert_eq` | Proves equality at the current point. Write `#[assert_eq(actual, expected)];`. |
| `assert_fail` | Checks an isolated negative test block in `hue test`. Write `#[assert_fail("HUE-M001", { ... })]`, or omit the code with `#[assert_fail({ ... })]`. |
| `assert_ne` | Proves inequality at the current point. Write `#[assert_ne(actual, unexpected)];`. |
| `requires` | Long form of a precondition. Write `#[requires(n > 0)]` before the declaration, or use `req: [n > 0]`. |
| `ensures` | Long form of a postcondition. Write `#[ensures(result == 1)]` before the declaration, or use `ens: [result == 1]`. |
| `invariant` | Write `#[invariant(len <= capacity)]` before a struct, or `#[invariant(i <= limit)]` before a loop. A loop also accepts `inv: [i <= limit]` on its header. |
| `implies` | Expresses lazy implication in a proof. Write `ready implies n > 0`. The right side matters when the left side is true. |
| `is` | Tests an enum variant in expressions, guards, and proof clauses. Write `event is Event::Damage`. |

## Clauses

| Word | Meaning and use |
| --- | --- |
| `req` | Preconditions that a checked call must prove, or entry guards with an explicit fallback. Write `req: [n <= LIMIT]` for a proof, or `req: [n <= LIMIT] else panic` / `else { ... }` for a [checked entry](../examples/runtime_requirements/README.md). |
| `ens` | Postconditions the body must prove on return. Write `ens: [result == n]` to describe the returned value. |
| `inv` | A loop invariant proved at first entry and each reached back edge. Write `inv: [i <= n]`. |

## Invariant checkpoints

| Word | Meaning and use |
| --- | --- |
| `cancel` | Selects the successful cancellation checkpoint in `inv cancel: [condition]`. |

## Compiler and foreign metadata

| Word | Meaning and use |
| --- | --- |
| `effects` | Audited memory and resource metadata on a trusted foreign boundary. |
| `cost` | States a checked resource bound. Write `cost: [Iterations <= items.len()]`. |
| `abi` | Selects a calling convention on an FFI declaration or in a group. Write `abi: System`. |
| `symbol` | Sets the native linker name on an FFI declaration. Write `symbol: "hue_ready"`. |

## Path roots

| Word | Meaning and use |
| --- | --- |
| `pkg` | Starts a path at the current package's source root. Write `pkg::lib::run`. |
| `self` | Starts a path in the current module. Write `self::helper`. |
| `super` | Starts a path in the parent namespace. Write `super::types::Point`. |
| `std` | Starts a path in the standard library. Write `std::array::get`. |
| `dep` | Explicitly selects a direct dependency namespace. Write `dep::geometry::lib::Point`. |

## Literal words

| Word | Meaning and use |
| --- | --- |
| `true` | The Boolean true value. |
| `false` | The Boolean false value. |
| `None` | The empty option value. Use `Some(value)` for a present value. |

## ABI names

| Word | Meaning and use |
| --- | --- |
| `C` | Selects the C ABI in `abi: C`. It also marks `use C "api.h";` imports and `trusted C { ... }` bodies. |
| `System` | Selects the platform system ABI. Write `abi: System`. |

## Compiler directives

Use `#[name(arguments)]` or `#[name]` for declaration attributes and compiler directives, and `#name[arguments]` for staged macro calls. Use `#function(arguments)` for ordinary compile-time function calls, including `#module::function(arguments)` and the explicit allocation marker `#function@(arguments)` when required. The old directive spelling is rejected with a repair hint. A block payload goes inside the brackets: `#name[: { ... }]`. To pin a negative test to one diagnostic, use `#[assert_fail("HUE-M009", { ... })]`. Use brackets for macro invocation arguments; use parentheses inside declaration attributes.

| Word | Meaning and use |
| --- | --- |
| `feature` | Compile-time target feature selection: `#[feature(keyboard_mouse)]` or `#[feature(!keyboard_mouse)]` before a declaration, or a grouped selector with `#[feature(name)] { ... }`. |
| `target` | Selects the project environment (`#[target(freestanding)]` or `#[target(hosted)]`). Use `#[target(Windows)]` or `#[target(Linux)]` before one declaration, import or method, or `#[target(Linux)] { ... }` for a [group in the same scope](APE.md#select-a-host-implementation). |
| `allocator` | Selects the allocation provider. Write `#[allocator(std::alloc::Refuse)]`. |
| `asset` | Declares an input for compile-time asset reads. Write `#[asset(blob = "data.bin")]`. |
| `icon` | Declares a project application icon. Write `#[icon("assets/icon.png")]`. |
| `include_source` | Includes ordinary Hue declarations from a relative .hue source file in the current module, retaining source locations. |
| `derive` | Requests a generated implementation. Write `#[derive(Serialize)]` above a record. |
| `default` | Supplies a field default expression for a generated verified constructor. Write `#[default(5)]`. |
| `forward` | Promotes accessible members of an embedded struct. Write `#[forward]` on its field. |
| `serialize` | Configures a field in a generated writer. Use `#[serialize(skip)]` or `#[serialize(rename("hp"))]`. |
| `align` | Raises the minimum alignment of a Hue-layout record. Write `#[align(16)]`. |
| `layout` | Selects C field layout on a record. Write `#[layout(C)]`. |
| `abi` | Selects C layout for a record. Write `#[abi(C)]`. |
| `c_abi` | Sets the project's C ABI. Use `#[c_abi(win64)]` or `#[c_abi(sysv64)]`. |
| `link` | Requests a native library link. Write `#[link(dynamic("user32"))]`. |
| `c_include` | Adds a C header search path. Write `#[c_include("vendor/include")]`. |
| `c_library_path` | Adds a native library search path. Write `#[c_library_path("vendor/lib")]`. |
| `c_define` | Defines a C preprocessor name. Write `#[c_define("FEATURE=1")]`. |
| `check` | Requests an explicit local runtime guard. Write `#[check(i < values.len())];`. Failure terminates execution. |
| `trust` | Declares an audited contract. On an FFI import, `#[trust(read_noalloc(data, count))]` records its trusted premise. In a function body, `#[trust(condition, reason = "...")];` records a scoped premise and its required nonblank reason. |
| `unchecked` | Marks a narrow unchecked bounds read with an audit reason. Write `#[unchecked(bounds, reason = "caller validated")]; let value = data[i];`. The form rejects `mut` bindings and type annotations. |

## Compiler-provided names

- `result` is the function's returned value inside a postcondition. Write `ens: [result == n]`.
- `old(x)` observes a supported scalar at function entry. Write `ens: [new_value >= old(previous)]` with names in scope.
- `self` is a method's receiver. `Self` is the implementing type. Write `fn read(&self) -> i32` in a trait.
- `Some(value)` makes a present option. The verifier checks memory predicates such as `Readable` and `Initialized`, and foreign effect names such as `Read` and `Write`.

Compiler-backed highlighting colors a constant declaration and its same-file references by their parsed roles, even when the constant name is lowercase. The parser distinguishes a clause such as `req:` from a parameter or field named `req`. A reference to `result` in a postcondition uses the theme's special-variable color. See the [contract reference](CONTRACTS.md), [access authority and effects](PERMISSIONS.md), and [language specification](SPEC.md) for full rules.

## Proof functions and foreign effects

| Name | Meaning |
| --- | --- |
| `old` | Reads a supported scalar as it was at function entry. |
| `Allocated` | Checks that the backing storage is live. |
| `Aligned` | Checks alignment from tracked provenance. |
| `Readable` | Checks whether a range may be read. |
| `Writable` | Checks whether a range may be written. |
| `Initialized` | Checks whether a range has an initialized value. |
| `Uninitialized` | Checks whether a range still needs initialization. |
| `Disjoint` | Proves that two ranges do not overlap. |
| `Read` | Declares a read at a trusted foreign boundary. |
| `Write` | Declares a write at a trusted foreign boundary. |
| `Call` | Allows a synchronous, non-retaining foreign callback. |
| `Lend` | Synchronous native callback lends a valid, disjoint typed object and caller-owned environment. |
| `Spawn` | Allows a scoped worker. `Spawn(job, items)` gives each invocation a distinct mutable element or chunk. |
| `Start` | Starts a worker with copied scalars and returns a thread handle. |
| `Acquire` | Pairs a newly acquired handle with its closing function. |
| `Release` | Consumes a live handle. |
| `BorrowHandle` | Uses a live handle without consuming it. |
