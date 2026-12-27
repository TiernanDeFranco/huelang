<img src="docs/hue-logo.svg" width="340" alt="Hue">

I started Hue because I was tired of waiting for my Rust game engine to build. I wanted a faster edit-build-run loop without giving up the memory checks I'd gotten used to.

The memory checker came from a specific bit of engine code. It used `unsafe`, but I knew why it was safe: the build generated that function for one script, and the engine only called it with that script's state. I wanted the compiler to check that assumption instead of leaving it in a comment.

That's what I'm building Hue around. You can tell the compiler what has to be true at a call, or what a function guarantees when it returns. That matters even more when an agent is the one changing the code.

## What the code looks like

```hue
fn copy_prefix(src: &[i32], dst: &mut [i32]) -> usize
    req: [dst.len() <= src.len()]
    req: [Disjoint(src, src.len(), dst, dst.len())]
    req: [Writable(dst, dst.len()), Uninitialized(dst, dst.len())]
    ens: [result == dst.len(), Initialized(dst, result)]
{
    let mut i: usize = 0;
    while i < dst.len() inv: [i <= dst.len()] {
        dst[i] = src[i];
        i += 1;
    }
    i
}
```

Pass in the first two slots of a four-slot array and Hue knows those two slots are readable after the call. Try reading the third and it won't compile. The index is in bounds. The slot just hasn't been written to.

[`copy_prefix` example](examples/memory_relationships/copy_prefix.hue) · [Contracts](docs/CONTRACTS.md) · [Memory model](docs/MEMORY_MODEL.md)

## One executable for Windows and Linux

`hue bundle` builds one x86-64 `.com` you can run on both. Neither machine needs Hue installed to run it. If that's what you ship, set `target = "ape"` under `[build]` and ordinary `hue build` makes the bundle.

[Bundle docs](docs/APE.md) · [Example with different code for each OS](examples/bundle_hosts/)

## Embedded

The firmware example still starts with an ordinary `fn main()`. It uses four bytes of scratch storage that you supply, and the embedded preset rejects heap use in anything the program calls. The target in `hue.toml` is what makes `hue build` produce firmware:

```toml
[build]
preset = "embedded"
target = "x86_64-qemu"
```

That's the x86-64 QEMU target. You can build a desktop tool and a separate firmware image from the same workspace with `hue build --all`.

[Boot the example](examples/firmware_qemu/) · [Build targets and toolchain requirements](docs/NATIVE_BUILD.md#freestanding-firmware-x86_64-qemu)

[Import C headers and build C++ adapters](docs/EXTERNAL_TARGETS.md) · [Mock vendor SDK](examples/vendor_sdk/)

[Get Hue running](docs/NATIVE_BUILD.md) · [Windows package](docs/PORTABLE_WINDOWS.md) · [Examples](examples/) · [Benchmarks](benchmarks/RESULTS.md) · [License](LICENSE)
