# Hue for Windows x64

## Portable ZIP

Download `hue-windows-x64.zip`, extract it, and open PowerShell in the extracted directory. This is the complete Hue toolchain. It works offline after extraction. Keep the included folders beside `hue.exe`.

```powershell
.\hue.exe build examples/hello --out hello.exe
.\hello.exe
```

Use the executable's full path from other projects. The package includes the Hue standard library in `std` and the C compiler, linker, archiver, and Windows target files in `libexec`. The Windows build and header-generation commands select their bundled tools automatically. The only runtime platform requirement is a compatible x64 Windows installation. The supported native Hue subset is described in [Host builds](NATIVE_BUILD.md).

Pass `--linker PATH` to `hue build` to choose another compatible LLD build for that invocation. [Linker selection](NATIVE_BUILD.md#linker-selection)

### Checking an upgrade

Run `hue --version --json` for the compiler version, build fingerprint
and bundled std content ID. Format 2 packages store the matching files
under `std/<std_sha256>/src`. The directory name comes from the compiler.
On a std import the compiler checks the three values against
`hue-portable.json`. A mismatch or missing entry produces `HUE-R011`.
Reinstall the whole matching package. Leaving an older std directory
in place cannot satisfy a missing version. Legacy format 1 packages
continue to use `std/src`.

The build script and ZIP writer identify the same sorted set of source,
native and notice files by relative path and exact bytes. The installer
builder checks the extracted contents before invoking Inno Setup.
This detects mismatched packaging inputs. It does not authenticate a
publisher or scan every library file on every command. Treat installed
resources as read-only. Keep the [per-user cache](BUILD_CACHE.md)
separate from the installation.

## Optional PATH setup

Run `hue-windows-x64-setup.exe` if you want Windows to install Hue for your account and register the `hue` command on your user `PATH`. Setup uses `%LOCALAPPDATA%\Programs\Hue`. Open a new PowerShell window from Start to use the command. Setup works offline and does not require admin rights.

Uninstall Hue from Windows Settings. Uninstall removes the PATH entry added by Setup and preserves existing entries. Running Setup again in the same location does not duplicate its entry.

## Produce a release

From the repository on a Windows x64 release build machine, run the packaging tools from source with a Rust toolchain installed. Those are maintainer tools. Using the extracted ZIP requires only Windows.

```powershell
cargo run --locked --manifest-path tools/Cargo.toml --bin package_windows --
cargo run --locked --manifest-path tools/Cargo.toml --bin test_portable_windows -- target/dist/hue-windows-x64.zip
cargo run --locked --manifest-path tools/Cargo.toml --bin package_windows_installer -- --iscc C:\tools\InnoSetup\ISCC.exe
```

The packaging script builds `hue.exe` with a static CRT and verifies the pinned upstream native tool archive before copying the x64 C toolchain and its notices. The final ZIP contains the CLI, the matching Hue `std`, native build dependencies, and a small example. `--offline` uses a local vendor archive and cached Cargo inputs. `--archive` specifies the local archive path. The output is published only after the ZIP is complete. [Upstream tool archive](https://github.com/mstorsjo/llvm-mingw/releases/tag/20261202)

The smoke test extracts the ZIP to a directory with spaces and checks a project outside the source tree with a Windows-only `PATH`. It builds and runs both profiles, parses a C header against the bundled includes, and checks the missing-std error. The executable import audit and smoke test were performed on Windows 10 x64. A separate clean Windows VM remains a release validation step.

The installer tool packages that same ZIP into `target/dist/hue-windows-x64-setup.exe`. Inno Setup is a release build tool. To test installation without changing your actual user PATH, build a test installer with a unique scratch key and pass that same key to the smoke test:

```powershell
$key = 'Software\HueInstallerTest\my-unique-test-id'
cargo run --locked --manifest-path tools/Cargo.toml --bin package_windows_installer -- --iscc C:\tools\InnoSetup\ISCC.exe --test-key $key
cargo run --locked --manifest-path tools/Cargo.toml --bin test_windows_installer -- target/dist/hue-windows-x64-setup-test.exe $key
```

The test covers reinstall, uninstall, an existing PATH entry, and a missing PATH value. It also builds and runs the shipped sample via the process-only test PATH. [Inno Setup environment notifications](https://jrsoftware.org/inno-setup/documentation/topic_setup_changesenvironment.htm)

### Crypto isolation smoke

`test_portable_windows <ZIP> --crypto-only` checks the extracted package
with Windows-only PATH and deliberately missing external tool/stdlib
overrides. It builds baseline, unused-crypto-import and active CNG SHA-256
plus portable C BLAKE2b programs with both native backends. Baseline and
unused import must have identical release executable sizes and PE import
tables; only active CNG use may introduce bcrypt.dll.

Dec 29 Windows developer-candidate ZIP: 9,216-byte baseline and
9,216-byte unused import on C and Cranelift; matching PE import tables,
byte-exact digest checks and all executables exited successfully. This
validates the package layout and source/provider discovery, but is not a
published signed release or APE/macOS/Linux verification.
