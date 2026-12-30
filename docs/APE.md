# Portable command-line builds

From an executable project with a `hue.toml`, run:

```text
hue bundle
```

The result is **one runnable file** for x86-64 Windows and Linux, not a
ZIP of separate builds. For a project named `demo` the output is
`target/hue/dev/demo.com`. Use `--release` for `target/hue/release/demo.com`
or `--out FILE.com` to choose the path. In a workspace, select one
executable with `hue bundle NAME` or `hue bundle --package NAME`.

The `.com` ending is the executable filename convention used here, not a
web address. Renaming a host executable does not make it portable. Hue
chooses the Actually Portable Executable (APE) target for this invocation
without changing the manifest. It verifies the program against the
Cosmopolitan LP64 model, lowers to temporary C, and runs the x86-64
Cosmopolitan compiler. Ship the `.com`; the generated C and build tools
stay behind. Applications can still require their own data files.

On Windows, run `.\demo.com` from the directory containing the file.
On Linux, run `/bin/bash ./demo.com` using the explicit path. No Hue
installation or VM is needed on the receiving host. The shell entry can
extract a small native loader, so Linux needs an executable, writable
temporary directory. A direct launch from WSL can silently use Windows
interop; use the Bash entry to test Linux behavior.

## First build

The optional SDK is not required for ordinary desktop builds or for
`hue check`. Building a bundle needs x86-64 Linux. The SDK cache manager
uses Bash and GNU core utilities. Installing the pinned archive also needs
`unzip`, and downloading it needs `curl`. A driver supplied through
`HUE_COSMOCC` skips the cache manager and installer. On Windows the
compiler and cache manager run in WSL. Hue selects the sole non-Docker distribution
automatically; set `HUE_APE_WSL_DISTRO` to choose one when needed.

If a matching SDK is available Hue reuses it without a prompt or network
access. Otherwise, after verification and lowering, a terminal asks:

```text
Portable builds need an optional SDK. Download Cosmopolitan 4.0.2 from cosmo.zip (442 MB) and install it in your Linux user cache? [y/N]
```

Only `y` or `yes` approves. Enter cancels without downloading or creating
build outputs. CI, redirected input, `--json` and `--all` never prompt.
To opt in for one executable in a noninteractive environment:

```text
hue bundle --install-ape
```

The [pinned 4.0.2 archive](https://cosmo.zip/pub/cosmocc/cosmocc-4.0.2.zip)
is checked against SHA-256
`85b8c37a406d862e656ad4ec14be9f6ce474c1b436b9615e91a55208aced3f44`
before extraction. Allow about 2 GB of free disk space for staging.
The installer prepares native Linux versions of the SDK's own APE build
tools with its [supplied converter](https://github.com/jart/cosmopolitan/blob/master/tool/cosmocc/README.md#assimilate),
then publishes the prepared SDK by renaming the staging directory.
It does not convert the app, change PATH or register a system loader.

- The default cache is `$XDG_CACHE_HOME/hue/cosmocc/4.0.2-x86_64` or
  `~/.cache/hue/cosmocc/4.0.2-x86_64` inside Linux. Set `HUE_APE_CACHE`
  to override the cache root with an absolute Linux path without spaces.
- For offline installation, set `HUE_APE_ARCHIVE` to the absolute Linux
  path of the pinned archive, then approve the local installation. The
  same hash check applies. No online fallback occurs if the file is invalid.
- To manage the SDK yourself, set `HUE_COSMOCC` to the absolute Linux path
  ending in `/bin/x86_64-unknown-cosmo-cc`. It takes precedence over the
  cache. The generic multi-architecture `cosmocc` wrapper is not this driver.

## Make portable output the default

For an executable, put this in the project manifest or use
`[packages.NAME.build]` for one workspace member:

```toml
[build]
target = "ape"
```

Now `hue check` uses the same ABI as the bundle and `hue build` produces
the portable executable. An incompatible explicit backend, a freestanding
target or a library package is rejected instead of silently overridden.

Try the [proof and record layout example](../examples/ape_cli/main.hue).
The caller proves the index precondition. The callee proves the result
bound. Hue checks the record layout and the generated C independently
checks it against the target compiler. Exit zero means the selected value
was 42. Change the call to `next_slot(3)` and `hue check` must reject it.

## Select a host implementation

[Run the host-marker example](../examples/bundle_hosts/app/main.hue) from a writable scratch directory.
Build it with `hue bundle PATH/TO/examples/bundle_hosts/app --clean --out marker.com`.
Run `.\marker.com` on Windows and `bash ./marker.com` on Linux. Both exit zero.
The program creates or replaces `hue-host.txt` in the current directory with one byte:
`W` on Windows or `L` on Linux.

```toml
[dependencies]
windows_marker = { path = "../windows_marker", target = ["windows"] }
linux_marker = { path = "../linux_marker", target = ["linux"] }
```

```hue
#[target(Windows)] {
    use windows_marker::lib::marker as windows_byte;
    fn expected() -> u8 { 87 }
}

#[target(Linux)] {
    use linux_marker::lib::marker as linux_byte;
    fn expected() -> u8 { 76 }
}

struct Host { expected: u8 }

impl Host {
    #[target(Windows)]
    fn open(&self) -> u8 { windows_byte() }

    #[target(Linux)]
    fn open(&self) -> u8 { linux_byte() }

    fn matches(&self, byte: u8) -> bool { self.expected == byte }
}
```

The short form selects the next declaration or method. A target block selects
several declarations together, in the same scope as their neighbors. In this
example, each host gets one import, one `expected` function, one `open` method and
the shared `matches` method. A block works inside an impl too:

```hue
impl Host {
    #[target(Windows)] {
        fn open(&self) -> u8 { windows_byte() }
        fn is_windows(&self) -> bool { true }
    }
    #[target(Linux)] {
        fn open(&self) -> u8 { linux_byte() }
        fn is_windows(&self) -> bool { false }
    }

    fn matches(&self, byte: u8) -> bool { self.expected == byte }
}
```

This is an alternative to the first impl. If both implementations of a method
match the same host, Hue reports both source locations. Every required trait
method must be present on each selected host.
Nested blocks intersect: a Linux declaration inside a Windows block is never
active. Syntax is checked even in inactive code. Select whole declarations or
members of trait, impl (including variant impl) and FFI lists, not individual
fields or executable statements. Project directives such as `#[target(freestanding)]`
stay outside the blocks. Source selection never grants permission to use an
unsupported native API in a bundle.

An ordinary build resolves only the matching dependency and import. A bundle
checks two independent package graphs, both with the Cosmopolitan ABI. A Windows
declaration cannot use the Linux-only package, even in a bundle. Both paths must
pass checking before linking. The generated executable uses Cosmopolitan's
runtime host test once at startup to call the appropriate native entry. These
are separate C translation units, so shared Hue code can occur twice.
The second graph is checked afresh; proof cache counts describe the primary host.
An existing single-graph lockfile can be used with --locked only when both
graphs match it. An unlocked bundle does not rewrite the lock.

## Current boundary

- Executables only, hosted, C backend, x86-64 SysV LP64. APE proof cache
  entries are separate from ordinary hosted entries even with the same ABI.
  On Windows, `CLong` here is eight bytes, not the Win64 host's four.
- In addition to pure Hue, the audited file boundary is
  `std::fs::File::read_all@` and `write_all@` with the matching bundled
  standard library. These are trusted native operations, not verified C.
  [Integration tests](../tests/ape.rs) check exact byte I/O and malformed input.
- A reachable `trusted ffi` C-ABI import can be implemented in a `.c` file
  attached to the same module with `use C "bridge.c";`. Hue checks the Hue
  signature and its call sites; the C implementation and its effects remain
  trusted. The pinned Cosmopolitan SDK compiles the source with its own headers
  and includes it in the executable. A source shared by both projections is
  compiled once. Separate host sources must define distinct global symbols.
- For optional runtime DLL or `.so` loading, see the
  [native library example](../examples/bundle_library/README.md). Loose
  external libraries are not bundled. A [dynamic .huelib](HUELIB.md) path
  dependency instead embeds the enabled Windows and Linux payloads. It needs
  an [explicit trusted bridge](../examples/ape_huelib/README.md) and temporary
  storage, not the ordinary native link declaration. On Linux, Cosmopolitan
  4.0.2 may require native `cc` when initializing dynamic loading.
- Header imports, inline C, native library/link directives, direct std::fs
  handle calls, unresolved indirect calls, host toolchain flags and incompatible
  backends are rejected. No promise of game, graphics, ARM, macOS, signing or
  store support.
- Use zero for success and nonzero for failure. The SDK's Windows and Linux
  paths can expose [different numeric exit codes](https://github.com/jart/cosmopolitan/issues/1504)
  for the same nonzero result.
- `hue build --json` reports `native.target`, `native.backend`, and
  `native.c_abi`. The single SDK invocation includes linking in
  `c_compile_ms`; a separate link duration is not available.

Set `HUE_COSMOCC` to an existing driver for the real-link cases in
`cargo test --test ape --test bundle`. Without it, those cases return early;
the remaining tests cover proofs, cache isolation, CLI conflicts, failure
diagnostics, noninteractive behavior and output preservation.
