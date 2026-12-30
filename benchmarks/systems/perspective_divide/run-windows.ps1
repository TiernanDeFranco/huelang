param(
 [string]$Hue=(Join-Path $PSScriptRoot '../../../target/debug/hue.exe'),
 [string]$Clang=(Join-Path $PSScriptRoot '../../../target/debug/libexec/llvm-mingw/bin/clang.exe'),
 [string]$Output=(Join-Path $PSScriptRoot '../../../target/perf-probes/perspective-divide')
)
$ErrorActionPreference='Stop'
$Hue=(Resolve-Path $Hue).Path;$Clang=(Resolve-Path $Clang).Path
$Output=(New-Item -ItemType Directory -Force $Output).FullName
$env:Path=(Split-Path $Clang)+';'+$env:Path
$env:HUE_STD_PATH=(Resolve-Path (Join-Path $PSScriptRoot '../../../std')).Path
function Checked([string]$Exe,[string[]]$Arguments){& $Exe @Arguments;if($LASTEXITCODE -ne 0){throw "$Exe exited $LASTEXITCODE"}}
foreach($backend in @('cranelift','c')){Checked $Hue @('build',$PSScriptRoot,'--release','--clean','--backend',$backend,'--target-cpu','native','--out',(Join-Path $Output "$backend.exe"))}
$lib=Join-Path $Output 'rust-checked.a'
Checked 'rustc' @('--edition=2021','--crate-type=staticlib','--target','x86_64-pc-windows-gnu','-C','opt-level=3','-C','target-cpu=native','-C','panic=abort',(Join-Path $PSScriptRoot 'projection_bench.rs'),'-o',$lib)
Checked $Clang @('--target=x86_64-w64-windows-gnu','-O3','-march=native','-ffp-contract=off','-DSTANDALONE',(Join-Path $PSScriptRoot 'projection_bench.c'),$lib,'-o',(Join-Path $Output 'rust-checked.exe'))
foreach($name in @('cranelift','c','rust-checked')){Checked (Join-Path $Output "$name.exe") @() | Tee-Object (Join-Path $Output "$name.csv")}


