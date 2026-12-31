# Hue projects and packages

Put one `hue.toml` at the project root. A single-package project uses its project name as its package name and infers the entry from `src/main.hue` or `src/lib.hue`.

```toml
name = "my_game"
version = "0.1.0"
```

Run `hue build` or `hue run` from the project. Hue can also find the manifest from a subdirectory. [Single-package example](../examples/project_hello/)

## Several packages in one project

List packages by name under `[packages]`. Each value can be a directory string or a table with options.

```toml
name = "perro"
version = "0.1.0"
default = "editor"

[packages]
engine = "engine"
physics = "physics"
editor = { path = "editor", deps = ["engine", "physics"] }
```

Here `engine/src/lib.hue` and `physics/src/lib.hue` are libraries. The executable starts at `editor/src/main.hue`. The root only needs the project manifest. To grow an existing project without moving its sources, list its original package with `path = "."`. [Runnable example](../examples/modules_and_packages/)

Hue selects the explicit `default`, the only executable, or the only package. If several packages could be the default, select one by name or set `default` in the manifest.

```powershell
hue build
hue build engine
hue build --all
hue check editor
hue run editor -- --input scene.hue
hue check ./another-project --package editor
```

`build` checks the selected package and its transitive dependencies. With `--all`, Hue starts each package as soon as its build dependencies succeed. Independent branches can run in parallel. If a package fails, Hue skips its dependents and continues building independent branches. JSON reports follow deterministic dependency order and name the dependency that blocked each skipped target. `run` builds an executable, forwards the arguments after `--`, and returns its exit status.

### Package options

Set `kind` to `"exe"` or `"lib"` to choose explicitly. Hue prefers a conventional `main.hue` over `lib.hue` when both are available in the same source root. Set `entry` or `source_root` to select among conventional entries at the package root and under `src`. A custom entry can be declared as follows.

```toml
[packages.physics]
path = "simulation"
kind = "lib"
source_root = "code"
entry = "code/physics.hue"
version = "0.2.0"
```

`entry` and `source_root` are relative to the package directory. With a custom entry and no `source_root`, its containing directory is the source root. The package version inherits the project's version and is recorded with the package in the lockfile.

### Dependencies and visibility

For a prebuilt static or dynamic C ABI library, use a [`.huelib` path dependency](HUELIB.md) instead of a Hue source module. By default this only adds linker inputs. For a reviewed scalar, effect-free interface, `trusted = true` on that dependency also exposes a virtual `lib.hue`. See the [trust requirements and import example](HUELIB.md#3-import-a-generated-hue-interface).

Internal `deps` entries refer to other names under `[packages]` or to external names under `[dependencies]`. An external dependency can name a directory or its `hue.toml`. Paths are relative to the manifest that declares them. To select a package from an external multi-package project, use a table containing `path` and `package`.

```toml
[dependencies]
geometry = "../geometry"
units = { path = "../measurements/hue.toml", package = "units" }
```

Dependency keys match the declaring package names. A single-package project that omits `deps` can use all of its external dependencies. In a multi-package project, each package lists the dependencies it uses in `deps`. Define project-level `deps` for a shared default list. Hue validates unknown names, cycles, conflicting package locations, and duplicate package names before checking source.

To restrict an external dependency, add a nonempty list of lowercase OS names
to its existing entry. Omit the field for shared dependencies. A single OS
still uses a list. Supported source-host filters are windows, linux and macos, without duplicates.

```toml
[dependencies]
geometry = "../geometry"
wayland = { path = "../wayland", target = ["linux"] }
desktop = { path = "../desktop", target = ["windows", "linux"] }
```

An inactive dependency's directory need not exist. Match its imports and
declarations with `#[target(Linux)]` or `#[target(Windows)]` before each item,
or `#[target(MacOS)]`, or group them under `#[target(Linux)] { ... }`. Groups share their containing
scope. You can also target a method or a group of methods inside one impl.
Inactive items still need valid syntax; their names and paths are not resolved. [Portable builds](APE.md) validate each host independently.

Modules follow each package's source tree. `pkg::` starts at the current package's source root. `pkg` visibility stops at the package boundary, including between members of the same project. `pub` exposes a declaration to dependents. The app can use `geometry::lib::Vec2` or `dep::geometry::lib::Vec2`. `dep::` resolves ambiguity with a package-local module of the same name. `use`, `pkg use`, and `pub use` preserve the defining declaration's identity and contracts.

When updating older Hue source, replace the visibility modifier `export` with `pub`. Combine `use model::Value as PublicValue;` followed by `reexport PublicValue;` into `pub use model::Value as PublicValue;`. Keep `ffi export` unchanged. The same visibility rules apply in `lib.hue` and every other module.

Without a manifest, pass an entry file or a directory with a conventional entry. Use `--extern NAME=FILE` to supply a source dependency to that invocation. A direct source build takes an explicit `--out`.

## Builds and caches

Installed Hue shares function proofs and supported native objects across projects by default. Use `--shared-cache DIR` or `HUE_CACHE_DIR` to override the per-user location. See [centralized build cache](BUILD_CACHE.md) for isolation, limits, and cache hit reporting.

Native executables built by `hue build` and `hue run` go in the project root's `.output/dev` or `.output/release`. `target/hue` still holds libraries, firmware, portable bundles, and build caches. Set `target_dir` at the project root to put all of them under a custom directory instead. When shared caching is unavailable, each selected package keeps its own proof snapshot in the project cache directory. `--clean` bypasses persisted proofs and foreign C object reuse. A source or contract edit invalidates affected proofs, including those for dependent calls.

An executable gets its package name as its filename and the platform executable suffix. A library build emits `libNAME.a` with its native `ffi export` definitions. A native consumer links the archive and any native libraries the archive calls. Ordinary Hue `pub` declarations cross package boundaries as checked source and are specialized when a consumer builds. A source-only library can produce an empty native archive.

Put shared defaults in `[build]`. To override them for one target, declare the package as a table and add `[packages.<name>.build]`.

```toml
[build]
backend = "cranelift"
profile = "dev"
jobs = 4

[packages.editor]
path = "editor"
deps = ["engine", "physics"]

[packages.editor.build]
profile = "release"
```

The backend can be `"c"` or `"cranelift"`. If omitted, ordinary builds use Cranelift on x86-64 Windows and Linux, and C on other hosts. The profile can be `"dev"` or `"release"`. The C options are `c_includes`, `c_library_paths`, `c_defines`, `c_cache` and the `[build.c_contracts]` table of reviewed effects for automatically generated declarations. Relative project paths resolve from the root manifest, and package override paths resolve from the package directory. `--backend` and `--release` apply to the selected build. C imports in dependencies resolve beside the declaring Hue module and use the selected target's build settings. Hue verifies foreign interfaces and applies the ordinary build trust policy. [Native build options](NATIVE_BUILD.md) Â· [Mixed C project](../examples/package_c/) Â· [External toolchains and C++ bridges](EXTERNAL_TARGETS.md)

Explicit compile-time byte assets also have entry-package limits: `asset_files` (default 64, maximum 4096) and `asset_bytes` (default 1048576, maximum 268435456) in `[build]` or `[packages.<name>.build]`. These limit distinct canonical file snapshots and their aggregate bytes, not CTFE evaluation; dependencies cannot authorize additional inputs. Direct standalone `.hue` checks and `hue lib build FILE.hue` retain the default limits; an embedded library check can supply an explicit `AssetLimits` in its selected `PackageGraph`. A prebuilt `.huelib` dependency does not expose or extend the consumer package’s source-input budget. See [static inclusion](METAPROGRAMMING.md#whole-file-static-inclusion).

`hue build --all` shares a worker budget across package builds, C compilation, and Memory Checker work. The default is the number of logical CPUs available to Hue. Set `--jobs N` or project `[build].jobs` to use a different budget. The command-line count takes precedence. A package's configured count can limit its own share when the command line leaves the count to the manifest. Use `--jobs 1` to run one job at a time.


### Freestanding and heapless checks

```toml
[build]
environment = "freestanding"
heap = "forbid"
```

`environment` is the project's hosted or freestanding capability profile. A
source `#target` selection must agree with an explicit manifest environment.
`heap = "forbid"` checks reached heap requests, growth and release, including
effects from dependency calls. It also rejects reachable foreign operations
whose heap behavior is not certified. The diagnostic traces a reachable call
chain when the checker has one. For a library, its runtime functions are
eligible for use by consumers, so its own functions are checked conservatively.

`preset = "embedded"` sets both `environment = "freestanding"` and
`heap = "forbid"`; explicit options override the preset. A hosted build may
forbid heap use, and a freestanding build may permit a suitable non-hosted
provider. Inline and caller-backed storage are available independently of the
heap policy. These settings check source capabilities; freestanding native
linking requires a supported target and startup/linker integration.

Use `target = "x86_64-qemu"` under `[build]` for a firmware executable,
or under `[packages.NAME.build]` for one executable member of a mixed
workspace. The target implies a freestanding environment (a hosted
override is rejected), independently of whether heap use is allowed. It
selects the board's `sysv64` ABI and uses the C backend. Use QEMU to run the
resulting image rather than `hue run`. See [freestanding firmware](NATIVE_BUILD.md#freestanding-firmware-x86_64-qemu).

Run `hue bundle` for a hosted x86-64 command-line executable with a
single `.com` output for Windows and Linux. It selects the portable target
for just this build, without editing your manifest. To make this the
default for `hue build`, set `target = "ape"` under `[build]`. This experimental target uses
the C backend with Cosmopolitan, not the host ABI or host C compiler.
Set it on an executable member for mixed workspaces. See [APE setup and limits](APE.md).

## Pin the project graph

```powershell
hue lock
hue build --locked
hue build --all --locked
```

`hue lock` records the whole project graph in one root `hue.lock`, with relative paths and deterministic package order. `--locked` compares the resolved graph to that file before checking or building. Source edits keep the graph lock valid and are checked independently by the proof cache.

Manifest and lock diagnostics use `HUE-PKG001`. `--timings --json` includes `manifest_ms` for graph discovery. [Filesystem module rules](SPEC.md#source-and-modules)


## Named external targets

Declare `[targets]` in the root `hue.toml` to map explicitly selected names to
local external target manifests. For example, `windows-sdk = "targets/windows-sdk.toml"`
selects `hue build --target windows-sdk` from the workspace, or
`hue build PROJECT --target windows-sdk` from another directory. Names are
ASCII letters (either case)/digits/hyphens/underscores, up to 64 characters, and
must match the target file's name exactly. Names differing only by case are
rejected for portable artifact namespace isolation. An explicit `--target ./file.toml`
remains supported. An unavailable or absent unselected target is harmless;
its configuration is not evaluated on a normal build. Target configuration
files are protected from build-output overwrites. See [external target manifests](EXTERNAL_TARGETS.md#target-format-1).

## Desktop application icon

Declare one image beside an executable's root entry source, for example in
`main.hue`:

~~~hue
#[icon("assets/icon.png")]

fn main() -> i32 {
    0
}
~~~

The compiler checks the file at build time: it must be a non-animated square
PNG (at most 2048 Ã— 2048 and 16 MiB), inside the entry file's directory.
A transparent square 1024 Ã— 1024 source is recommended. Resolution and alpha
are handled automatically; the developer does not create platform-specific
resource files. The PNG's digest is reported in `--json` build and check
reports. Changes are read on the next build even when code objects are cached.

- Windows x64: the executable contains genuine PE icon resources in seven
  common resolutions, including 256 Ã— 256 PNG.
- macOS: a sibling `<executable>.app` contains the executable, generated
  Info.plist, ICNS icon family, and a local ad-hoc signature. The original
  executable and `hue run` workflow stay available. Distribution signing
  and notarization remain separate.
- Linux: a sibling `<executable>.desktop-entry/` contains a desktop launcher
  (with the absolute executable path) and a PNG icon. No global launcher
  installation occurs; this is not an icon embedded in ELF. For local launcher
  creation, executable paths must be ASCII and exclude percent signs,
  equals signs and control characters. Rebuild after moving the output.

This directive applies to ordinary native hosted desktop executable builds,
not library, freestanding, APE, firmware, or external custom target builds.
