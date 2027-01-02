# Hue metaprogramming

Hue uses the same staging marker for compile-time values and macro invocations. The result type of the operation determines what goes back into the program.

| Form | Current frontend behavior |
| --- | --- |
| `#expression` | Evaluate a supported typed expression and substitute its value |
| `#{ ... }` | Evaluate an isolated typed block and substitute its result |
| `#[assert(condition)];` | Prove a condition using the verifier's facts about the current program state |
| `#function(...)` | Evaluate a resolved ordinary function call at compile time |
| `#macro[...]` | Expand a resolved declarative macro or designated compiler intrinsic |
| `macro name { ... }` | Define a token-tree pattern macro that expands to one expression |
| `macro fn`, `quote { ... }` | Execute the bounded record attribute subset. Other procedural forms parse |
| `#[Name(name)]` | Run a supported record attribute and add one function |
| `#[Name]` | Run a supported parameterless record attribute returning a list of checked declarations |
| `#[derive(Serialize)]` | Generate a normal `std::serialize::Serialize` implementation for a compatible record |

The phases are module discovery, declaration generation against resolved record shapes, final import resolution, declarative expression expansion, trait resolution and semantic lowering, typed value evaluation, then project verification. An earlier import lookup is used by record attributes. Generated names participate in the final import pass. A typed compile-time value can replace its staged site. All generated syntax goes through ordinary semantic and memory checking.

Directives and declaration attributes use `#[name]` or `#[name(arguments)]`. Expression and declaration-block macro calls use `#name[...]`. Ordinary function calls use parentheses: `function(...)` at runtime or `#function(...)` at compile time. The delimiters are not interchangeable. Qualified paths place the hash before the whole path, for example `#module::function(...)`. The previous declaration-attribute spelling `#Name[]` is rejected with a diagnostic pointing to `#[Name]`; it is not an alternative spelling for attributes. Built-in proof, target and allocator directives retain their compiler semantics. Names of built-in directives including `derive` are reserved in macro declarations.

## Compile-time values

```hue
fn double(n: i32) -> i32
    req: [n >= -1073741824 && n <= 1073741823]
{
    n * 2
}

fn example() -> i32 {
    let constant = #double(16);
    #{
        let extra = 1;
        double(16) + extra
    } + constant
}
```

Use-site `#` requests staging without a special declaration on the callee. A call to an `@fn` interface still spells its postfix marker, such as `#helper@(false)`. The evaluator supports exact scalar and bounded aggregate paths and rejects reached heap operations. The folded site contributes no runtime allocation effect. The evaluator executes the typed control-flow graph with exact signed and unsigned integers, booleans, characters, unit, supported optional values, bounded nested fixed arrays, plain records, and Copy enums. It supports local mutation, branches, loops, ordinary helper calls, resolved concrete trait methods, and ordinary Copy-generic functions specialized with concrete scalar, eligible optional, bounded fixed-array, plain record, or Copy enum types. A generic call evaluates the specialized contracts and CFG, including nested generic calls and value specialization, without emitting a runtime call. It checks arithmetic, initialization and contracts with the compiler's existing verification rules. A normal `None` is a value. Runtime locals cannot be captured. Create a binding inside the compile-time block or pass a literal or another staged value.

Use `#[assert(condition)];` for symbolic reasoning about runtime data. A `contract` or `spec fn` can depend on a runtime parameter inside a proof. A staged computation needs an available concrete value and cannot directly call a specification declaration. Staged code can check inlined predicate clauses. A reached named proof application requires a completed symbolic proof and is rejected during concrete evaluation. See [proof contracts](CONTRACTS.md).

Scalar `f32` and `f64` are also supported in staged calls, local values,
fixed arrays, and plain records. Arithmetic `+`, `-`, `*`, `/` evaluates
at the operand precision (no f64 intermediate for f32), with exact bits
substituted at the stage site. Comparisons, unary negation, absolute value,
square root, fractional part, truncation/floor/ceil/round/ties-even and
classification are supported. Arithmetic producing NaN is diagnosed rather
than inventing a target-dependent NaN payload. Signed zero, subnormal and
infinity behavior are exercised against native C/Cranelift on Windows.
This is concrete compile-time evaluation, not a new general symbolic theorem
prover for runtime floating-point computations. Vector intrinsics and
unimplemented floating operations remain unsupported at stage sites.

For example, an array computed by a staged floating-point loop can become
an ordinary constant array; the immutable scalar-table promotion may then
place dynamic index-only reads in read-only data on either native backend.

A compile-time block owns its local scope. Its value is its tail expression or unit. Only functions support `return`. Stage sites in unreachable runtime code still require evaluation. A nested stage site inside staged code executes when its enclosing evaluation reaches it. The frontend checks every ordinary function independently for its supported runtime inputs. Staging a call with one valid argument does not establish safety for other inputs.

The evaluator excludes pointers, heap allocation, text, ownership-bearing record/enum operations, ownership transfers and external effects. Fixed arrays may be constructed, passed and returned by value, and local arrays support bounds-checked reads, writes, nesting and length queries. Each concrete value is limited to 1,024 aggregate-tree nodes, counting elements and their containers. A returned array, plain record, or Copy enum is substituted as a constant aggregate expression, not a runtime computation. Plain records can contain other eligible records, arrays and options; local field mutation uses the same declared-invariant verification and adjacent direct-store repair rules as ordinary runtime code. Copy enums may be constructed, matched, narrowed with a verified active tag, passed to generic functions and returned as constants: only the active payload and exact discriminant are emitted. Owning sums, ownership-bearing records, pointer payloads, uninitialized prefixes, and scheduled task state are excluded. Runtime local aggregates and unchecked accesses remain unavailable. Stage sites are supported in ordinary function bodies. Evaluation in proof predicates and type expressions, generic calls with unsupported payload types, embedded staged blocks in generic callees, and runtime-local capture remain unsupported. Evaluation uses at most 10,000 steps, 32 call frames and 4,096 local slots per frame and at most 256 distinct concrete generic instances per evaluation. Concrete bodies are reused inside the evaluation; the stage cache records original callee identities. A resource limit or failed proof becomes a compiler diagnostic.

Successful sites are cached by their exact typed expression and the typed bodies of functions actually called. Import and macro changes enter the typed input through normal resolution. A callee body edit invalidates its evaluated dependents even when the ordinary call contract is unchanged.

A staged conditional can also appear within a runtime expression, for
example on an assignment's right-hand side or in a call argument:

```hue
fn accept(value:u8)->u8 {value}
fn example()->u8 {
    let mut value:u8=0;
    value=accept(#if target_os("windows") {17} #else {23});
    value
}
```

The condition must be known at compile time and the selected branch must
have a statement-free tail expression; an explicit `#else` is required in
this nested value context. Chained `#else #if` uses the same rules. The
selected tail is lowered exactly once by the ordinary runtime expression
checker with the surrounding expected type. There is no runtime branch or
hoisted temporary; ordinary evaluation order, contracts and allocation
markers still apply. A statement-containing branch still belongs in a
binding initializer or return value, which retain their existing semantics.
A nested conditional does not become an implicit assignment, address-of or
receiver place; select an explicit reference and dereference it when an
addressable place is needed. Ordinary runtime `if`, proof predicates and
isolated compile-time blocks do not gain new expression rules here.

### Concrete type property predicates

`is_copy::<T>()`, `needs_drop::<T>()`, and `has_native_layout::<T>()` produce Boolean constants derived from a resolved concrete Hue type. Use them in ordinary expressions, `#assert`, or `#if` in specialized bodies:

```hue
fn storage_kind<T: Copy>(value: T) -> i32 {
    #if is_copy::<T>() && has_native_layout::<T>() { 1 } #else { 2 }
}
fn validate_owner() {
    #[assert(needs_drop::<@u8>())];
}
```

`is_copy` reflects the compiler's Copy classification; `needs_drop` reflects compiler-managed destruction, not external C-resource cleanup. `has_native_layout` is the non-diagnostic predicate for whether `size_of`/`align_of` expose a concrete native value layout. A true result is not permission to reinterpret bytes, ignore invariants, or establish ABI compatibility. The predicates inspect types without evaluating values or performing allocation. `#if` selects only the concrete branch before normal proof and native lowering. Ordinary `if` retains ordinary type checking; explicit staging remains appropriate when only the selected branch is valid. Generic argument restrictions are unchanged.

`has_field::<T>(name)` asks whether a concrete named struct has the named field and that field is accessible from the current source module. A missing or inaccessible field, tuple, enum, pointer, or other non-struct type returns false. Invalid type expressions still diagnose normally. For example:

```hue
fn points<T: Copy>(item: T) -> i32 {
    #if has_field::<T>(value) {
        item.value
    } #else {
        0
    }
}
```

Only the selected branch is checked after specialization; the field itself must still have the appropriate type. `has_field` does not grant access to private fields or prove the type of a field. Ordinary runtime `if` does not relax type checking. Cached bodies track record identity and positive and negative visibility results.

`same_type::<T,U>()` compares resolved concrete type identity (not layout equivalence). `field_is::<T,U>(name)` additionally checks whether an accessible named field in `T` has exactly type `U`. It returns false if the field is inaccessible, missing, or has a different type. For instance:

```hue
fn points<T: Copy>(item: T) -> i32 {
    #if field_is::<T,i32>(value) { item.value } #else { 0 }
}
```

This prevents selecting a branch for a same-named field with a different type. A type alias compares equal to its resolved type; different nominal records with identical layouts do not. Both type operands participate in generic specialization and cache dependency tracking. Invalid type operands are errors, even when the field is absent. This is not a cast: the selected branch still undergoes normal type, visibility and proof checks. Pattern macros may write the reserved unqualified layout-query head directly, for example `#if same_type::<$state,Expected>()`. The captured type resolves at the invocation and the template-written type follows definition-site qualification and ordinary visibility. For a dependency type in a same-module macro, define a type alias outside the macro (such as `type Expected = dep::state::State;`). The alias retains its resolved nominal identity; the query does not compare type names or layout strings. Ordinary calls and qualified names are not converted into layout queries.

`implements::<T>(Trait<Args>)` queries the exact concrete receiver and explicit trait arguments using normal scoped implementation selection. It folds to a Boolean constant, without runtime dispatch. For example, where `Marker<i32>` is a declared trait:

```hue
fn choose<T: Copy>(value: T) -> i32 {
    #if implements::<T>(Marker<i32>) { 13 } #else { 29 }
}
```

No visible implementation yields `false`; ambiguous providers are diagnosed. Module-qualified traits and an explicit `use impl` selection follow the same rules as ordinary trait calls. Every selected branch remains subject to normal type and memory checking. The query supports resolved concrete implementation identities (not arbitrary unmaterialized associated-output projections); use `is_copy::<T>()` for the compiler's built-in Copy classification. Both positive and negative lookup dependencies are revalidated during warm and persistent cache reuse.

## Declarative syntax

```hue
macro query_arity {
    ($a: type) => { 1 }
    ($a: type, $b: type) => { 2 }
}

macro packed {
    ($($values: expr),+) => {
        [$($values),*]
    }
}

fn example() -> i32 {
    let count = #query_arity[Player, Health];
    let values = #packed[count, 3, 4];
    values[0]
}
```

A pattern sees the invocation's token trees, including nested delimiter groups. `$name: expr`, `type`, `ident` and `tt` capture a complete expression, type, identifier or token tree. Expression and type captures use ordinary syntax parsing. A capture does not evaluate its argument. Literal tokens and nested groups can distinguish argument forms. Repetition uses `$ ( pattern ) sep *` or `+`, with an optional single token separator. Templates repeat over captured sequences. Participating sequences must have equal lengths, and a repeated capture is used inside a repetition. One repetition depth is supported. Nested delimiter patterns are supported independently of repetition depth.

A call must match exactly one arm and one capture partition. Source order makes search and diagnostics deterministic. Multiple successful matches are errors. Arm order cannot silently select an ambiguous result. Literal template tokens and captured trees are emitted with their origins. Expression captures keep their grouping so substitution does not change precedence. The generated expression passes through the ordinary parser, resolver, type checker and Memory Checker. Templates can construct records with named fields. Field labels belong to the record and keep their spelling, while the type path uses ordinary template name resolution.

Macros use a separate terminal name namespace from ordinary definitions. `#double(value)` resolves an ordinary function and `#double[value]` resolves a macro, even when both have the same name. Module path prefixes still use ordinary module resolution. Both namespaces use `pkg`, `pub` and `use`, including aliases and reexports. One import exposes both visible definitions of that spelling, and imports of different kinds can share an alias; duplicate names within the same namespace are errors. A runtime local shadows an unqualified ordinary staged call, not a module-scope macro invocation. An explicit block-scoped import still requires a different alias from a local binding in an overlapping lexical range, as before. Two block-scoped imports of different kinds may share a name within that scope. Captured syntax uses the caller's names. A template-written `pkg::` path starts at the macro's defining package root. A `std::` path starts at the standard library root. Unqualified paths, `self::` and `super::` use the definition's module context. Ordinary path visibility still applies. Definition-written inferred `let name = expr;` and `let mut name = expr;` bindings are supported within explicit brace groups. Their identifiers are fresh per expansion, lexical, and visible only after the initializer and semicolon. Captured caller syntax is not renamed; nested template scopes may shadow template locals. Typed or destructured template bindings, definition-written loops with binders, and other declaration forms remain unsupported. A generated expression must establish its own memory proof.

Compiled patterns and results are cached in the checking session. A result key includes the selected definition, invocation token trees and definition module path. Expanded code still resolves all its dependencies against the current project. Matching is limited to 1,024 definition trees, 512 argument trees, 256 live match states, 24,000 work units, and 4,096 output trees or 64 KiB. A project allows up to 4,096 invocations, 32 nested expansions and 2 MiB of generated text. Repeating one definition with the same input in an active expansion reports a cycle. Combined expression nesting is also bounded. `hue expand` shows generated expressions, and `--json` includes source ranges and token origins. Errors in generated code include a trace to the invocation and definition.

The hosted standard-library `print` and `println` pattern macros use the
compiler's bounded `std::syntax::format_output` expression syntax builder.
It resolves literal format placeholders during expansion and emits ordinary,
verified typed output calls. It is not a general procedural expression
evaluator; see [formatted stdout](STANDARD_LIBRARY.md#compile-time-formatted-stdout).

## Procedural syntax and quotation

```hue
use std::syntax::*;

macro fn query(types: ...TypeSyntax) -> ExprSyntax {
    let tuple = TypeSyntax::tuple(types);
    return quote {
        Query::<$(tuple)>::new()
    };
}
```

This expression macro is planned. The frontend resolves its `std::syntax` names and checks parameter uniqueness and variadic placement. The supported procedural form takes a record and one output identifier.

### Implemented record attributes

```hue
use std::syntax::*;

macro fn Width(item: StructSyntax, name: IdentSyntax) -> DeclSyntax {
    let count = item.field_count();
    quote { fn $(name)() -> usize { $(count) } }
}

#[Width(packet_words)]
#[Serialize(encode_packet)]
struct Packet {
    entity: i32,
    health: i32,
}
```

The evaluator accepts immutable local bindings, Boolean branches, scalar comparisons, record queries, and a final declaration result. It has a 256-step limit per invocation. The record supports `name()` (a record identifier), `field_count()`, `field_is_i32(index)`, and `field_name(index)` in declaration order. An index outside the record is a compilation error. An alias type that resolves to i32 counts as i32.

`quote` inserts integer and Boolean values, the supplied output identifier, a field identifier, or a field's wire name as one string literal through `$(expression)`. Quoted declarations are restricted to attributes defined in the record's module, so definition and invocation share a module scope. A generated function owns its local scope. Wire names are escaped as literal data. The result adds one function with the supplied name. The source record remains intact. Expansion records preserve the quote, attribute invocation, input record, and source field tokens.

The Hue-source `std::syntax::Serialize` macro uses the compiler's `i32_writer` syntax builder. It works across packages. Its function takes a record by value and a caller-owned writable i32 slice. One i32 word is written per retained field in declaration order. A short slice returns a `std::result::WriteResult` capacity error before any store. The checker infers writes to `out` in the allocation-free `fn` body. Byte encoding and representation of other retained field types are future work.

Ordinary code can query `#std::syntax::field_count[Packet]` and `#std::syntax::field_is_i32[Packet, 0]`. These expand to an integer or Boolean literal. From outside the declaring module and its descendants, the queries count and index public fields only. The targeted `hue query` CLI uses the same resolved field table.

## Attributes and derivation

`#[Name(identifier)]` executes the named single-function form, while `#[Name]` can execute a parameterless local record generator returning `DeclListSyntax`. Each sees the same declared record shape; the original record is preserved and generated functions are inserted in declaration order. The list may add up to 32 ordinary function, struct, trait, inherent implementation or trait implementation declarations, including verified ABI exports, with the regular source/output budgets. It cannot introduce foreign declarations, imports, statements at module scope or recursively applied attributes.

```hue
use std::syntax::*;

macro fn Bind(item: StructSyntax) -> DeclListSyntax {
    let state = item.name();
    let first = item.field_name(0);
    quote {
        pub fn script_value(state: $(state)) -> i32 { state.$(first) }
        pub ffi export fn script_step(state: $(state)) -> $(state) {
            start(state)
        }
    }
}

#[Bind]
#[abi(C)]
pub struct Counter { pub points: i32 }
```

The generated functions resolve and verify exactly as handwritten code, retain quote/input origins, and may call other functions in the same module. The complete [native example](../examples/attribute_functions/main.hue) supplies `start` and invokes both generated functions. Quote expansion still deliberately requires the macro and record to be in the same module; general cross-package quotation hygiene and function-targeted code generation remain future work. In addition to functions, a generator can create a behavior object, trait and both kinds of implementation in one additive expansion. See the [generated behavior example](../examples/generated_behavior/main.hue); the generated lifecycle implementation and inherent method work on independently initialized state instances and undergo ordinary coherence and proof checks.

### Typed metadata attributes

An external library can publish typed, parameterless declaration markers:

```hue
use std::syntax::*;
pub macro fn State(item: StructSyntax) -> DeclListSyntax { quote {} }
pub macro fn Lifecycle(item: FunctionSyntax) -> DeclListSyntax { quote {} }
pub macro fn Method(item: FunctionSyntax) -> DeclListSyntax { quote {} }
```

The exact empty quotation (or `return quote {};`) deliberately produces no declarations, while the compiler retains the resolved annotation on its target. Users can import these macros and write `#[State]` on a concrete record or `#[Lifecycle]` / `#[Method]` on an ordinary function. No runtime work or code-generation trust is introduced. Wrong declaration kind, arguments, duplicate annotations and unsupported nonempty function quotation are diagnostics. Both `hue query` and `hue symbols --json` report each marker's qualified name and definition/invocation locations in the declaration's `markers` array, enabling external build generators to consume compiler-validated metadata. An empty quotation is a marker, not an arbitrary ignored macro body.

### Generated record defaults

### Typed field iteration

The original `#for field in fields_of[T]` spelling stays accepted. The explicit
`#fields_of[T]` spelling marks this as a typed compile-time intrinsic, not a
runtime function or ordinary user-defined macro.

Inside a concrete named-struct `#for field in #fields_of[T]` loop, the binder
is compile-time metadata, not a runtime descriptor:

```hue
use std::io::printing::println;

fn describe<T: Copy>(value: T) -> i32 {
    #for field in #fields_of[T] {
        #if field.is_copy() && !field.needs_drop() {
            let status = #println["{}: {} = {}", field.index(), field.name(), field.get(value)];
            if status != 0 { return status; }
        }
    }
    0
}
```

`name()` emits a static string literal; `index()` emits the zero-based
declaration-order `usize`; `is_copy()` and `needs_drop()` emit Boolean type
properties and can select staged branches. `get(value)` remains a typed
field projection, with normal access, ownership and proof checks. The index
is not a byte offset. This expansion creates no runtime reflection table,
field iterator, or dynamic type dispatch. All fields must be accessible
from the expansion scope; a private field is not silently enumerated or
exposed. Tuple and enum iteration remain unsupported.

Within a staged condition, `field.type_of() == i32` (or `!=`) compares
the actual resolved field type with a named type, alias, generic type
parameter, or another reflected field type. Only the selected branch
is checked, so a single generic loop can implement different typed
operations without casts or runtime type tests:

```hue
fn describe<T: Copy>(value: T) {
    #for field in #fields_of[T] {
        #if field.type_of() == bool {
            #println["{} = boolean {}", field.name(), field.get(value)];
        } #else {
            #println["{} = {}", field.name(), field.get(value)];
        }
    }
}
```

A type alias matches its resolved type. Nominal records with identical
layout remain distinct. This is a compile-time type operand, not a runtime
value, and is currently restricted to `#if` equality/inequality against
named types (including generic parameters) or another field type. Ordinary
runtime conditions or attempts to store the type operand are rejected.


The generic standard-library `#[Defaults]` attribute (or a user macro calling `std::syntax::default_constructor(item)`) generates an ordinary verified `default_RecordName()` function in the record's own module. It can therefore initialize private fields without exposing them. Annotate a field using `#[default(expression)]`; integer, float, Boolean, unit and optional fields have a zero/false/none fallback, while other types initially require an explicit expression. The expression is checked with the same type, initialization, arithmetic and record invariants as authored constructor code. A field default without a constructor generator is rejected rather than ignored.

```hue
use std::syntax::Defaults;
#[Defaults]
struct Counter {
    #[default(5)]
    points: i32,
    ready: bool,
}

fn example() -> i32 {
    let counter = default_Counter();
    counter.points
}
```

An external API may instead publish `pub macro fn State(item: StructSyntax) -> DeclListSyntax { std::syntax::default_constructor(item) }`. The generated function and the resolved State marker are both visible to the compiler's tooling. Field-level `#[default(...)]` and `#[serialize(...)]` can coexist; `hue query` exposes each explicit default expression's source text as metadata. This does not change normal explicit record literals or impose a runtime initialization policy. See the [field defaults example](../examples/field_defaults/main.hue).

### Verified scalar C representation

`std::syntax::CReprRecord` (or the generic builder `std::syntax::c_repr_record(item)`) generates a distinct C-layout mirror `Native_RecordName`, typed conversion helpers, and an ordinary implementation of `std::ffi::CRepr`. The authored record keeps its original Hue layout and access modifiers. The generator supports concrete records of integer, floating-point and Boolean fields without record invariants. Booleans use an explicit `u8` mirror; decoding rejects other values rather than reinterpreting invalid representations. Other field types and invariant-bearing values require a verified custom decoder.

The `std::syntax::concat_declarations(a, b)` builder composes two additive declaration lists before normal checking, for example defaults plus a C representation. Input declaration, expansions, traits, and layouts are independently verified. See [the executable mixed scalar example](../examples/record_crepr/main.hue) and its [C ABI oracle](../examples/record_crepr/oracle.c). This is a field-value conversion, not a claim of equal native layouts or unchecked transmutation.

The proposed attribute protocol threads one primary declaration through attributes in source order from top to bottom. A result may preserve or replace the primary declaration and include an ordered sequence of additional declarations. Suppressing the primary declaration is an explicit result and cannot leave later attributes without a target. Extra declarations enter expansion in emitted order. Reserved directives and proof obligations on a surviving primary declaration stay attached and must still be checked. Shapes that cannot preserve them require a diagnostic. See the planned [script registration attribute](../examples/planned/script_registration.hue).

`derive` requests a trait implementation. The compiler registers one generator for the resolved trait `std::serialize::Serialize`. Import that trait or name it directly in the directive. An import alias resolves to the same generator. The current directive takes one registered trait and applies to a concrete record whose retained fields resolve to `i32`.

```hue
use std::serialize::Serialize;

#[derive(Serialize)]
struct Player { hp: i32, gold: i32, }
```

`player.serialize(&mut words)` uses the same method dispatch as a handwritten `impl Serialize for Player`. The generator emits an ordinary implementation that undergoes coherence, trait signature checking and memory verification. A second implementation for the same trait and receiver must satisfy ordinary coherence rules. The derived method writes one word per retained field in declaration order and leaves a short buffer untouched. It takes the record by value and writes to the caller's slice without allocating. [Derived and handwritten example](../examples/serialize_trait/main.hue)

#### Field settings

```hue
#[derive(std::serialize::Serialize)]
struct Player {
    #[serialize(rename("health"))]
    hp: i32,
    #[serialize(skip)]
    menu_open: bool,
    gold: i32,
}
```

`skip` removes a field from generated encoding. Retained fields keep their order and take consecutive word positions. The compiler sizes and emits the writer from those fields, with no per-field runtime skip tests. A record with every field skipped writes zero words. A skipped field keeps its ordinary storage and ownership rules.

`rename("health")` changes the field's wire name in compile-time reflection and `hue query`. Hue source still accesses `hp`. The current i32 word format stores positions, so the name adds no bytes or runtime work to that writer. Named codecs can use the wire name for emitted keys. Duplicate names among retained fields are rejected, including a renamed field that collides with another field's default name.

The bounded attribute evaluator can query `item.field_is_serialized(index)` and `item.field_wire_name(index)` using the original record field index. The latter requires a retained field and can splice the wire name as a string literal. The query output's `serialization.index` is the compact word index. Fields with `skip` have neither a wire name nor a word index.

These settings apply to generated writers. A handwritten implementation controls its own representation and failure behavior within the trait's allocation and memory rules. JSON, TOML, and decode-side options await general codecs.

General registration, multiple derives per directive, and other built-in derives are future work. The separate source `std::syntax::Serialize` attribute still generates a named function. Import its syntax types individually or use the qualified trait in the derive when a syntax glob makes both names relevant. See the planned [custom derivation](../examples/planned/custom_derive.hue).

## Effects and dependencies

Stages have no ambient filesystem, environment, clock or network access. Declared asset queries are the supported external input capability. Record attributes re-evaluate against the current resolved shape. The ordinary type and proof caches key on the resulting declarations and their dependencies. Expansion cannot query facts about the proof of its own generated code.

## Declared byte assets

An entry file can declare `#[asset(level = "data/level.txt")]`. The path is relative to the entry file's directory. Absolute paths, parent traversal, files resolving outside that directory, and nonregular files are rejected. By default an entry package can declare up to 64 distinct canonical files and read at most 1 MiB in total. For larger explicit static packs, set `build.asset_files` and `build.asset_bytes` in its `hue.toml`, up to hard limits of 4096 distinct files and 268435456 bytes (256 MiB). The selected entry package controls the budget; dependencies cannot raise it. Repeated canonical paths count once against both budgets (at most 4096 input aliases). Dependencies cannot declare build assets or query the entry package's assets from their own bodies.

`#std::syntax::asset_len[level]` and `#std::syntax::asset_byte[level, 0]` fold to integer literals. `asset_byte` takes a literal index and rejects reads past the declared input. These compiler queries expose a snapshot of bytes. Ordinary compile-time assertions can prove properties of the resulting values. No runtime input or validation code is emitted for the query. The asset manifest in JSON check output includes the path, byte count, SHA-256, and declaration location. Each check reads fresh bytes and semantic proof keys reflect the staged values observed by a function, so unobserved edits need not discard its proof.

The [verified game example](../examples/verified_game/main.hue) verifies two digit fields for a spawn count and exit count. Directory traversal, arbitrary file I/O from Hue, and general structured asset loading are future capabilities. Runtime inputs must establish their own contracts.

### Canonical generated record aliases

A declaration macro can retain the user's record name while giving generated adapters a stable, module-local type name. `std::syntax::record_alias(record, "Alias")` emits a private alias for one ordinary concrete, nongeneric struct. `std::syntax::record_default_alias(record, "Alias")` emits a private `default_Alias()` forwarding to the ordinary `default_Original()` constructor from the standard default builder. Compose the two using `concat_declarations`; they do not replace or duplicate the original record. When the requested alias already matches the original name, the builders emit no extra declarations. The resulting aliases and constructor calls pass the same resolver, type checks, and verifier as handwritten code. A missing constructor, name collision or nonconcrete record is rejected. A macro from another package resolves the actual type in the invocation module; the original record's canonical marker and layout remain unchanged.

```hue
macro fn State(block: DeclListSyntax) -> DeclListSyntax {
    let record = block.single_struct();
    let typed = std::syntax::annotate_record(std::syntax::c_layout_record(record), pkg::lib::StateDefaults);
    let alias = std::syntax::record_alias(record, "ScriptState");
    let ctor = std::syntax::record_default_alias(record, "ScriptState");
    std::syntax::concat_declarations(typed, std::syntax::concat_declarations(alias, ctor))
}
```

Here `StateDefaults` is a normal public procedural attribute built with `std::syntax::default_constructor`, not a hard-coded engine feature. Generated adapter bodies can use `ScriptState` without requiring the actual script type to have that name. The concrete state still determines both proof and native layout.

### One procedural macro name, two declaration roles

A package can define one record-attribute and one declaration-block macro with the same name, provided both have identical visibility, exactly one nonvariadic input and return `DeclListSyntax`. The compiler resolves the actual `std::syntax::StructSyntax` versus `std::syntax::DeclListSyntax` types (including imported aliases). The invocation form selects the role; no runtime overload or dispatch is generated. A name has one exported public binding, and expansion records retain the exact selected definition span.

```hue
macro fn State(item: StructSyntax) -> DeclListSyntax {
    std::syntax::default_constructor(item)
}
macro fn State(block: DeclListSyntax) -> DeclListSyntax {
    std::syntax::annotate_record(std::syntax::c_layout_record(block.single_struct()), pkg::main::State)
}
#[State]
struct Old { #[default(40)] hits:i32 }
#State[{ struct New { #[default(2)] bonus:i32 } }]
```

The `annotate_record` builder explicitly selects the attribute role, including when called by the same-name block role. Reversing declaration order does not change behavior. Duplicate roles, third overloads, mismatched visibility, pattern/procedural combinations and fake syntax types are rejected. This is a narrowly defined source metaprogramming feature, not general value-based function overloading. Binary native libraries expose ABI interfaces, not procedural macro source.

The method declaration builders also accept an optional literal receiver mode: `inherent_methods(block, "State", "mut")` inserts `&mut self`; `"shared"` inserts `&self`; `"value"` or omission retains the existing by-value receiver. For `trait_methods(block, trait, "State", "mut", ConcreteAPI)` the receiver mode precedes the concrete trait type arguments. The generated reference receivers are ordinary typed method receivers and must satisfy the selected trait and normal verifier rules. No state copy or allocation is implied. A private alias resolving to the actual nominal record can serve as the adapter receiver name.

### Whole-file static inclusion

Use `#include["path"]` directly in entry-package source; the path is itself an explicit build-input declaration relative to the entry file directory. `#include[name]` selects an existing root `#[asset(name = "path")]` declaration. Generated macro code may include an already declared input but cannot silently introduce new filesystem reads. Duplicate literal paths (including named aliases) reuse their first snapshot throughout a check, even if the path later changes. Newly encountered paths are validated and share a snapshot when they resolve to an already known canonical file. `#include[name, text]` and the equivalent literal-path form yield a `string` view after strict compile-time UTF-8 validation. Byte mode returns `&[u8]`, preserving arbitrary bytes including embedded NUL. The same entry package budgets apply; all bytes observed by `include` participate in proof and native code cache identities. For example, a package explicitly allowing up to 1024 files and 64 MiB of input sets:

```toml
[build]
asset_files = 1024
asset_bytes = 67108864
```

Each new canonical file is read from one opened regular-file handle into a bounded immutable snapshot, hashing the bytes as they are read. The compiler checks the path and metadata around this read and diagnoses detected changes; this is not a file lock or an adversarial filesystem-race guarantee. A new check rereads inputs, including equal-length edits. C source export still embeds a portable escaped literal; very large inputs can therefore cost more host memory and native C compile time than their byte size. The Cranelift backend emits read-only object data directly.

The compiler records a single immutable blob expression, not a generated array of byte expressions. Native lowering pools equal blobs in read-only data and constructs only a pointer/length descriptor. Its extent is known to the verifier; an asset byte is not modeled as a compile-time scalar unless explicitly queried with `asset_byte`. Pass the view into verified parser functions; general bare slice return lifetime inference remains restricted. Neither runtime file I/O nor heap storage is needed. These views do not themselves prove an asset format, alignment, offsets or internal references. Parse and validate before interpreting layout; use typed build-time transforms only when a later build stage verifies the record/wire representation.

```hue
fn first(bytes: &[u8]) -> u8 req: [bytes.len() >= 1] { bytes[0] }
fn main() -> i32 {
    let data = #include["data/level.bin"];
    #[assert(data.len() > 0)];
    if first(data) == 0 { return 1; }
    0
}
```

### Authored import metadata before resolution

`hue imports FILE.hue --json` returns schema 1 JSON from the real parser without
loading dependencies, consulting package manifests, resolving names, or expanding
macros. This is a standalone source-entry query, not a package graph or proof
that an import exists. Use `--target FILE.toml` to select an explicit external
target profile, or `--firmware x86_64-qemu` for the built-in freestanding target.
The normal shader selection flags also apply. The response records the effective
target projection, including source-entry target directives.

`imports` is in authored source order. Ordinary group leaves have full path
segments, nullable authored alias, nullable binding (glob imports have no
single binding), visibility, scope (`module` or `block`), zero-based UTF-8 byte
span (end exclusive) and the compiler's one-based source location. Both value
and macro namespaces are *candidates* until resolution; a single import can
legitimately bring both into scope. Block imports retain the authored spelling,
not internal synthesized aliases. The lexical visibility and alias-chain
resolution of block imports require ordinary resolution; do not treat them as
module-level declarations or independently resolvable absolute paths.

C imports are represented separately with their quoted file, and `use impl`
selections with their authored trait and receiver type spelling. Neither is an
ordinary Hue module import. Imports manufactured by macro execution are
outside this authored query: the response explicitly marks macro expansion and
name resolution as not performed, and reports whether parser staging is
present. Comments, strings and unexpanded token-tree templates are not imports.
A lexing or parsing error returns a nonzero status and an empty imports array
rather than a potentially incomplete graph. Use `hue symbols FILE --json`
for resolved, compiler-validated symbols and declaration markers.

#### Batch authored imports

`hue imports --files-list LIST.json --json` accepts an explicit UTF-8 JSON array
of 1 to 4096 source path strings. Relative paths are interpreted against the
invocation's working directory, not against the list file's directory.
No globbing, directory scanning or dependent package loading occurs. All
entries must be readable regular `.hue` files, with valid UTF-8 contents and
distinct canonical paths. On Windows case-folded canonical collisions are
also refused. A symlink alias to an already listed source is a duplicate.

The result is schema 1 `{"schema":1,"ok":true,"files":[...],"diagnostics":[]}`.
Each file row is the ordinary single-file import report, in the supplied order,
plus `canonical_source` and lowercase hexadecimal `content_sha256`: the SHA-256
of the exact bytes decoded and passed to the parser, without a second file
read or line-ending normalization. Each file projects independently using
the shared standalone target selection and its own root directives.

Batch failure is atomic and fail-fast: `ok:false`, `files:[]`, the first
failing diagnostic (with a zero-based input index for source-specific errors),
and exit status 1. No partial successful graph is emitted. The input list
is limited to 4 MiB, each source to 2 MiB, total source bytes to 128 MiB,
and aggregate encoded metadata to 64 MiB. Exceeding a limit is an explicit
error, not a truncated graph. The single-file command is unchanged.
