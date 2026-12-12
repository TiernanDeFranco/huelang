# Hue metaprogramming

Hue uses the same staging marker for compile-time values and macro invocations. The result type of the operation determines what goes back into the program.

| Form | Current frontend behavior |
| --- | --- |
| `#expression` | Evaluate a supported typed expression and substitute its value |
| `#{ ... }` | Evaluate an isolated typed block and substitute its result |
| `#assert[condition];` | Prove a condition using the verifier's facts about the current program state |
| `#name[...]` | Resolve the name. Expand a declarative macro or evaluate an ordinary function call |
| `macro name { ... }` | Define a token-tree pattern macro that expands to one expression |
| `macro fn`, `quote { ... }` | Execute the bounded record attribute subset. Other procedural forms parse |
| `#Name[name]` | Run a supported record attribute and add one function |
| `#Name[]` | Parse and resolve a parameterless attribute. Execution is planned |
| `#derive[Serialize]` | Generate a normal `std::serialize::Serialize` implementation for a compatible record |

The phases are module discovery, declaration generation against resolved record shapes, final import resolution, declarative expression expansion, trait resolution and semantic lowering, typed value evaluation, then project verification. An earlier import lookup is used by record attributes. Generated names participate in the final import pass. A typed compile-time value can replace its staged site. All generated syntax goes through ordinary semantic and memory checking.

Built-in proof, target and allocator directives retain their compiler semantics. Names of built-in directives including `derive` are reserved in macro declarations.

## Compile-time values

```hue
fn double(n: i32) -> i32
    req: [n >= -1073741824 && n <= 1073741823]
{
    n * 2
}

fn example() -> i32 {
    let constant = #double[16];
    #{
        let extra = 1;
        double(16) + extra
    } + constant
}
```

Use-site `#` requests staging without a special declaration on the callee. A call to an `@fn` interface still spells its postfix marker, such as `#helper@(false)`. The evaluator supports scalar paths and rejects reached heap operations. The folded site contributes no runtime allocation effect. The evaluator executes the typed control-flow graph with exact signed and unsigned integers, booleans, characters, unit and supported optional values. It supports local mutation, branches, loops, ordinary helper calls and resolved concrete trait methods with eligible signatures. It checks arithmetic, initialization and contracts with the compiler's existing verification rules. A normal `None` is a value. Runtime locals cannot be captured. Create a binding inside the compile-time block or pass a literal or another staged value.

Use `#assert` for symbolic reasoning about runtime data. A `contract` or `spec fn` can depend on a runtime parameter inside a proof. A staged computation needs an available concrete value and cannot directly call a specification declaration. Staged code can check inlined predicate clauses. A reached named proof application requires a completed symbolic proof and is rejected during concrete evaluation. See [proof contracts](CONTRACTS.md).

A compile-time block owns its local scope. Its value is its tail expression or unit. Only functions support `return`. Stage sites in unreachable runtime code still require evaluation. A nested stage site inside staged code executes when its enclosing evaluation reaches it. The frontend checks every ordinary function independently for its supported runtime inputs. Staging a call with one valid argument does not establish safety for other inputs.

The initial evaluator excludes pointers, heap allocation, text and array operations, ownership transfers and external effects. Stage sites are supported in ordinary function bodies. Evaluation in proof predicates and type expressions, generalized generic calls, and runtime-local capture remain unsupported. Evaluation uses at most 10,000 steps, 32 call frames and 4,096 local slots per frame. A resource limit or failed proof becomes a compiler diagnostic.

Successful sites are cached by their exact typed expression and the typed bodies of functions actually called. Import and macro changes enter the typed input through normal resolution. A callee body edit invalidates its evaluated dependents even when the ordinary call contract is unchanged.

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

Macros share a module namespace with functions and use `pkg`, `export` and `use`, including supported aliases and reexports. A local binding shadows an unqualified staged name. Captured syntax uses the caller's names. A template-written `pkg::` path starts at the macro's defining package root. A `std::` path starts at the standard library root. Unqualified paths, `self::` and `super::` use the definition's module context. Ordinary path visibility still applies. Definition-written bindings and declarations are refused pending full hygienic generation. A generated expression must establish its own memory proof.

Compiled patterns and results are cached in the checking session. A result key includes the selected definition, invocation token trees and definition module path. Expanded code still resolves all its dependencies against the current project. Matching is limited to 1,024 definition trees, 512 argument trees, 256 live match states, 24,000 work units, and 4,096 output trees or 64 KiB. A project allows up to 4,096 invocations, 32 nested expansions and 2 MiB of generated text. Repeating one definition with the same input in an active expansion reports a cycle. Combined expression nesting is also bounded. `hue expand` shows generated expressions, and `--json` includes source ranges and token origins. Errors in generated code include a trace to the invocation and definition.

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

#Width[packet_words]
#Serialize[encode_packet]
struct Packet {
    entity: i32,
    health: i32,
}
```

The evaluator accepts immutable local bindings, Boolean branches, scalar comparisons, record queries, and a final declaration result. It has a 256-step limit per invocation. The record supports `field_count()`, `field_is_i32(index)`, and `field_name(index)` in declaration order. An index outside the record is a compilation error. An alias type that resolves to i32 counts as i32.

`quote` inserts integer and Boolean values, the supplied output identifier, a field identifier, or a field's wire name as one string literal through `$(expression)`. Quoted declarations are restricted to attributes defined in the record's module, so definition and invocation share a module scope. A generated function owns its local scope. Wire names are escaped as literal data. The result adds one function with the supplied name. The source record remains intact. Expansion records preserve the quote, attribute invocation, input record, and source field tokens.

The Hue-source `std::syntax::Serialize` macro uses the compiler's `i32_writer` syntax builder. It works across packages. Its function takes a record by value and a caller-owned writable i32 slice. One i32 word is written per retained field in declaration order. A short slice returns a `std::result::WriteResult` capacity error before any store. The checker infers writes to `out` in the allocation-free `fn` body. Byte encoding and representation of other retained field types are future work.

Ordinary code can query `#std::syntax::field_count[Packet]` and `#std::syntax::field_is_i32[Packet, 0]`. These expand to an integer or Boolean literal. From outside the declaring module and its descendants, the queries count and index public fields only. The targeted `hue query` CLI uses the same resolved field table.

## Attributes and derivation

`#Name[]` parses a custom attribute with no explicit argument payload. The executable record form is `#Name[identifier]`. Multiple supported attributes add functions in source order. Each sees the same declared record shape.

The proposed attribute protocol threads one primary declaration through attributes in source order from top to bottom. A result may preserve or replace the primary declaration and include an ordered sequence of additional declarations. Suppressing the primary declaration is an explicit result and cannot leave later attributes without a target. Extra declarations enter expansion in emitted order. Reserved directives and proof obligations on a surviving primary declaration stay attached and must still be checked. Shapes that cannot preserve them require a diagnostic. See the planned [script registration attribute](../examples/planned/script_registration.hue).

`derive` requests a trait implementation. The compiler registers one generator for the resolved trait `std::serialize::Serialize`. Import that trait or name it directly in the directive. An import alias resolves to the same generator. The current directive takes one registered trait and applies to a concrete record whose retained fields resolve to `i32`.

```hue
use std::serialize::Serialize;

#derive[Serialize]
struct Player { hp: i32, gold: i32, }
```

`player.serialize(&mut words)` uses the same method dispatch as a handwritten `impl Serialize for Player`. The generator emits an ordinary implementation that undergoes coherence, trait signature checking and memory verification. A second implementation for the same trait and receiver must satisfy ordinary coherence rules. The derived method writes one word per retained field in declaration order and leaves a short buffer untouched. It takes the record by value and writes to the caller's slice without allocating. [Derived and handwritten example](../examples/serialize_trait/main.hue)

#### Field settings

```hue
#derive[std::serialize::Serialize]
struct Player {
    #serialize[rename("health")]
    hp: i32,
    #serialize[skip]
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

An entry file can declare `#asset[level = "data/level.txt"]`. The path is relative to the entry file's directory. Absolute paths, parent traversal, files resolving outside that directory, and nonregular files are rejected. A project can declare up to 64 assets and read at most 1 MiB in total. Dependencies cannot declare build assets or query the entry package's assets from their own bodies.

`#std::syntax::asset_len[level]` and `#std::syntax::asset_byte[level, 0]` fold to integer literals. `asset_byte` takes a literal index and rejects reads past the declared input. These compiler queries expose a snapshot of bytes. Ordinary compile-time assertions can prove properties of the resulting values. No runtime input or validation code is emitted for the query. The asset manifest in JSON check output includes the path, byte count, SHA-256, and declaration location. Each check reads fresh bytes and semantic proof keys reflect the staged values observed by a function, so unobserved edits need not discard its proof.

The [verified game example](../examples/verified_game/main.hue) verifies two digit fields for a spawn count and exit count. Directory traversal, arbitrary file I/O from Hue, and general structured asset loading are future capabilities. Runtime inputs must establish their own contracts.
