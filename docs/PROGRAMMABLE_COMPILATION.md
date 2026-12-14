# Programmable compilation

The goal is a Hue build program that can configure a compilation workspace,
react to typed compiler output, and add generated source back into the same
build. This is the capability illustrated by [Jonathan Blow's Jai compiler
message-loop demo](https://www.youtube.com/watch?v=IdpD5QIVOKQ), not merely a
way to embed files or run a separate source generator.

## Available now

```sh
hue verify examples/typed_staging --events
```

This emits newline-delimited JSON with schema version 1:

1. `started`: entry path.
2. `resolved`: loaded modules and their source files, after successful resolution.
3. `typed`: typed function signatures, concrete staged instances, call edges,
   and record fields, before the project's runtime memory verification.
4. `finished`: final status and located diagnostics, including memory failures.

A source resolution or type error skips phases that did not complete. A
memory error can still follow a valid `typed` event. IDs are local to one
check, and the stream is read-only. The Rust host API
`Session::set_compiler_events` also exposes the compiler's borrowed typed IR,
rather than stabilizing internal IR through a JSON format. The integration
test shows a host discovering a typed function, generating a registration
entry, and submitting it through a second check.

Inline typed metaprogramming is separate: the [typed staging
example](../examples/typed_staging/) uses compile-time type branches, field
iteration and assertions in ordinary developer-written functions.

## Next along the parity path

1. Add a workspace driver that can be written in Hue: select entry sources,
   target, options, and which compiler events to receive.
2. Allow it to queue generated source at a deterministic phase boundary.
   Track declared inputs, give generated code source locations, and parse,
   type-check and verify it before native emission. Start with source that
   tools and debuggers can inspect, then expose a typed syntax builder.
3. Prove the full workflow with a project-defined annotation: discover
   annotated console commands after type checking, generate a registration
   table in the same compilation, and reject a generated call whose argument
   or memory contract does not match.

The event stream does not run Hue callbacks, supply imports, or submit code
during the same compilation yet. In particular it grants no way to skip
verification, reinterpret private fields as public, or inject unchecked IR.
