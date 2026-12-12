# Variant method build and code generation

## Clean release builds

Windows x64, Intel i9-9900K, portable Hue CLI from a debug compiler build. Three builds of [the variant methods example](../examples/variant_methods/) per backend used `--release --clean`, distinct output files, and ordinary OS caches. Wall time covers each Hue invocation through linking. All six executables exited 0.

| Backend | Wall time, ms | Median, ms | Executable bytes |
| --- | ---: | ---: | ---: |
| C | 264.6 / 224.4 / 215.3 | 224.4 | 54,784 |
| Cranelift | 135.6 / 136.8 / 136.8 | 136.8 | 55,296 |

## Generated code

| Case | Result |
| --- | --- |
| Exact `Event<T>::Data::inner` and `Event<T>::Move::x` | One payload load each in Cranelift IR. |
| `read(Event<i32>)` with a `Data` precondition | Payload copied to the variant slot and passed directly to `inner` in Cranelift IR. No tag branch. |
| `position(Signal)` with `Forward` or `Reverse` proven | One conditional tag branch and two direct call targets in both executables. The proof excludes `Disconnected`. |
| Exact `Option<i32>::Some` extraction | The C executable returns the payload register. The Cranelift executable loads at offset 0. |
| `Option<i32>` extraction with a presence precondition | The C executable shifts the argument register by 32 bits. The Cranelift executable loads the payload at offset 4. Both Option probes have no tag test, conditional branch, or panic path. |

Removing the Option precondition produced `HUE-M006`. Layout reporting showed a one-byte tag and four-byte alignment for both parent types, with strides of 12 bytes for `Event<i32>` and 8 bytes for `Signal`. A C ABI export taking an exact payload variant produced `HUE-F002`. A scalar export passed the same check.

## Reproduce

Set `$hue` to the executable in a portable Hue installation containing its toolchain and standard library. Run from the repository root.

```powershell
$out = 'target/tmp/variant-methods-benchmark'
New-Item -ItemType Directory -Force $out | Out-Null
foreach ($backend in 'c', 'cranelift') {
    foreach ($sample in 1..3) {
        $exe = Join-Path $out "$backend-$sample.exe"
        $timer = [Diagnostics.Stopwatch]::StartNew()
        & $hue build examples/variant_methods --release --clean --backend $backend --out $exe --timings --json
        $timer.Stop()
        if ($LASTEXITCODE -ne 0) { throw 'Build failed' }
        $timer.Elapsed.TotalMilliseconds
        (Get-Item $exe).Length
        & $exe
        if ($LASTEXITCODE -ne 0) { throw 'Fixture failed' }
    }
}
& $hue ir examples/variant_methods --release --clean --cranelift
& $hue symbols examples/variant_methods --clean --json
```

Save this as `option-probe.hue` and substitute its path for the example project to inspect extraction from function parameters. Disassemble the executables with `objdump -d`.

```hue
fn exact(value: Option<i32>::Some) -> i32 { value.inner() }
fn checked(value: Option<i32>) -> i32 req: [value != None] { value.inner() }

fn main() -> i32 {
    let exact_value: Option<i32>::Some = Option::Some(5);
    let checked_value: Option<i32> = Option::Some(7);
    let a = exact(exact_value);
    let b = checked(checked_value);
    if a == 5 && b == 7 { 0 } else { 1 }
}
```
