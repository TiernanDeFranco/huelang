# Recoverable heap ownership

`try_alloc@(value)` evaluates one initialized scalar and requests enough suitably aligned hosted heap storage for it. `None` reports allocator refusal. On success the returned `Option<@T>` contains the only owner of the initialized object. The supported payloads are integers, `bool`, `char`, and the C ABI float scalars.

Test presence before calling `.inner()`. Extracting an owner consumes the option. Moving the owner between local bindings preserves the allocation, and moving it into a function transfers cleanup responsibility. The verifier rejects access through an earlier alias after that transfer unless a supported proof establishes the access. This example reads and writes the payload through a writable reference while the owner remains live.

At lexical scope exit or early `~`, a remaining owner frees its payload once. Allocation failure and moved-from slots have no payload to free. Native code uses a nullable pointer for this owner option, hosted `malloc`/`free`, and no reference count. Return expressions are evaluated before their scopes are cleaned up.

```
hue check examples/recoverable_heap
hue build examples/recoverable_heap --backend cranelift --out recoverable_heap.exe
```

The new intrinsic requires an allocation-capable `@fn`. A `perm` declaration must allow allocation or release when the corresponding operation is reachable. The compiler verifies both branches of the allocation result without an allocation-success premise. The runtime allocator is responsible for returning either a suitable block or null and honoring the matching release operation.

The current native subset covers hosted unique scalar ownership. Heap arrays, relocation, aggregate ownership, custom allocator selection, and custom `Drop` require additional verifier and backend support. The older `@value` allocation form still requires a frontend allocation-success premise, which native builds reject.

The native ownership tests run this example on both backends. A separate controlled allocator test returns null on the first request and counts the matching releases for the successful requests.
