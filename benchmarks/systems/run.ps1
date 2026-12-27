param(
    [string]$BeforeCompiler,
    [string]$AfterCompiler,
    [string]$StdPath,
    [string]$StdLabel = 'std-23d240d',
    [string]$OutputDir,
    [string]$SummaryPath,
    [string]$BeforeLabel = 'before-23d240d',
    [string]$AfterLabel = 'after-bca05f3'
)

$ErrorActionPreference = 'Stop'

$root = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
if (-not $BeforeCompiler) { $BeforeCompiler = Join-Path $root 'target/mandate/baseline.exe' }
if (-not $AfterCompiler) { $AfterCompiler = Join-Path $root 'target/mandate/bca05f3.exe' }
if (-not $StdPath) { $StdPath = Join-Path $root 'target/mandate/source-23d240d/std' }

$BeforeCompiler = (Resolve-Path -LiteralPath $BeforeCompiler).Path
$AfterCompiler = (Resolve-Path -LiteralPath $AfterCompiler).Path
$StdPath = (Resolve-Path -LiteralPath $StdPath).Path
# Portable discovery precedes HUE_STD_PATH. A matching function count
# would still let different library contents pass the timing checks.
foreach ($compiler in @($BeforeCompiler, $AfterCompiler)) {
    $directory = Split-Path -Parent $compiler
    if ((Test-Path -LiteralPath (Join-Path $directory 'hue-portable.json') -PathType Leaf) -and
        ([IO.Path]::GetFullPath((Join-Path $directory 'std')) -ne $StdPath)) {
        throw "Portable compiler $compiler ignores the selected std. Stage a copy beside libexec in a directory without hue-portable.json."
    }
}
if ($SummaryPath) { $SummaryPath = [IO.Path]::GetFullPath($SummaryPath) }
$oldHue = $BeforeCompiler
$newHue = $AfterCompiler
$std = $StdPath
$representative = Join-Path $root 'examples/representative'
$nativeProject = Join-Path $root 'examples/native_proofs'
if ($OutputDir) {
    $outputRoot = [IO.Path]::GetFullPath($OutputDir)
} else {
    $outputRoot = Join-Path $PSScriptRoot ('runs/run-' + (Get-Date -Format 'yyyyMMdd-HHmmss-fff'))
}
if (Test-Path -LiteralPath $outputRoot) { throw "Select a fresh output directory for cold caches: $outputRoot" }
New-Item -ItemType Directory -Path $outputRoot | Out-Null

function Invoke-Captured {
    param(
        [string]$Name,
        [string]$Executable,
        [string[]]$Arguments,
        [string]$WorkingDirectory = $root,
        [string]$StdoutPath = (Join-Path $outputRoot ($Name + '.stdout')),
        [string]$StderrPath = (Join-Path $outputRoot ($Name + '.stderr')),
        [hashtable]$Environment = @{},
        [string]$CompilerLabel = '',
        [string]$Mode = ''
    )
    $psi = [System.Diagnostics.ProcessStartInfo]::new()
    $psi.FileName = $Executable
    $psi.Arguments = ($Arguments | ForEach-Object {
            if ($_ -match '[\s"]') { '"' + $_.Replace('"', '\"') + '"' } else { $_ }
        }) -join ' '
    $psi.WorkingDirectory = $WorkingDirectory
    $psi.UseShellExecute = $false
    $psi.CreateNoWindow = $true
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    foreach ($key in $Environment.Keys) { $psi.EnvironmentVariables[$key] = [string]$Environment[$key] }
    $p = [System.Diagnostics.Process]::new()
    $p.StartInfo = $psi
    $clock = [System.Diagnostics.Stopwatch]::StartNew()
    if (-not $p.Start()) { throw "could not start $Executable" }
    $stdoutTask = $p.StandardOutput.ReadToEndAsync()
    $stderrTask = $p.StandardError.ReadToEndAsync()
    $peak = [int64]0
    $sampleCount = 0
    while (-not $p.HasExited) {
        try {
            $p.Refresh()
            $sampleCount++
            $peak = [Math]::Max($peak, [Math]::Max($p.WorkingSet64, $p.PeakWorkingSet64))
        } catch { }
        [void]$p.WaitForExit(2)
    }
    try {
        $p.Refresh()
        $sampleCount++
        $peak = [Math]::Max($peak, [Math]::Max($p.WorkingSet64, $p.PeakWorkingSet64))
    } catch { }
    $p.WaitForExit()
    $clock.Stop()
    $stdout = $stdoutTask.Result
    $stderr = $stderrTask.Result
    [IO.File]::WriteAllText($StdoutPath, $stdout)
    [IO.File]::WriteAllText($StderrPath, $stderr)
    $json = $null
    try { if ($stdout.Trim()) { $json = $stdout | ConvertFrom-Json } } catch { }
    [pscustomobject]@{
        name = $Name
        executable = $Executable
        arguments = $Arguments
        exit_code = $p.ExitCode
        wall_ms = [Math]::Round($clock.Elapsed.TotalMilliseconds, 3)
        peak_working_set_bytes = if ($peak -gt 0) { $peak } else { $null }
        peak_sample_count = $sampleCount
        stdout = $StdoutPath
        stderr = $StderrPath
        compiler_label = $CompilerLabel
        mode = $Mode
        json = $json
    }
}

function Add-CheckerRun {
    param([string]$Label, [string]$Hue, [string]$Mode, [string]$CompilerLabel)
    $arguments = @('verify', $representative, '--assume-allocation-success', '--timings', '--json', '--repeat', '11')
    if ($Mode -eq 'clean') { $arguments += '--clean' }
    Invoke-Captured -Name $Label -Executable $Hue -Arguments $arguments -Environment @{ HUE_STD_PATH = $std } -CompilerLabel $CompilerLabel -Mode $Mode
}

function Add-NativeRun {
    param([string]$Label, [string]$Hue, [string]$Cache, [string]$Out, [string]$CompilerLabel)
    $arguments = @('build', $nativeProject, '--backend', 'cranelift', '--proof-cache', $Cache, '--timings', '--json', '--out', $Out)
    Invoke-Captured -Name $Label -Executable $Hue -Arguments $arguments -Environment @{ HUE_STD_PATH = $std } -CompilerLabel $CompilerLabel -Mode 'build'
}

$runs = [System.Collections.Generic.List[object]]::new()

# AB and BA keep the process order visible in the collected data.
foreach ($pairIndex in 0..1) {
    $pair = @(
        @([pscustomobject]@{ key = 'before'; hue = $oldHue }, [pscustomobject]@{ key = 'after'; hue = $newHue }),
        @([pscustomobject]@{ key = 'after'; hue = $newHue }, [pscustomobject]@{ key = 'before'; hue = $oldHue })
    )[$pairIndex]
    $order = if ($pairIndex -eq 0) { 'AB' } else { 'BA' }
    foreach ($variant in $pair) {
        $runs.Add((Add-CheckerRun -Label ("checker-{0}-{1}-{2}" -f $order, $variant.key, 'clean') -Hue $variant.hue -Mode 'clean' -CompilerLabel $(if ($variant.key -eq 'before') { $BeforeLabel } else { $AfterLabel })))
        $runs.Add((Add-CheckerRun -Label ("checker-{0}-{1}-{2}" -f $order, $variant.key, 'warm') -Hue $variant.hue -Mode 'warm' -CompilerLabel $(if ($variant.key -eq 'before') { $BeforeLabel } else { $AfterLabel })))
    }
}

foreach ($variant in @(
        [pscustomobject]@{ key = 'before'; hue = $oldHue },
        [pscustomobject]@{ key = 'after'; hue = $newHue }
    )) {
    $cache = Join-Path $outputRoot ("proof-{0}.json" -f $variant.key)
    $outCold = Join-Path $outputRoot ("native-{0}-cold.exe" -f $variant.key)
    $outWarm = Join-Path $outputRoot ("native-{0}-warm.exe" -f $variant.key)
    $compilerLabel = if ($variant.key -eq 'before') { $BeforeLabel } else { $AfterLabel }
    $runs.Add((Add-NativeRun -Label ("native-{0}-cold" -f $variant.key) -Hue $variant.hue -Cache $cache -Out $outCold -CompilerLabel $compilerLabel))
    $runs.Add((Add-NativeRun -Label ("native-{0}-warm" -f $variant.key) -Hue $variant.hue -Cache $cache -Out $outWarm -CompilerLabel $compilerLabel))
    foreach ($run in $runs | Where-Object { $_.name -in @(("native-{0}-cold" -f $variant.key), ("native-{0}-warm" -f $variant.key)) }) {
        $artifact = if ($run.name.EndsWith('cold')) { $outCold } else { $outWarm }
        $run | Add-Member -NotePropertyName artifact -NotePropertyValue $artifact
        $run | Add-Member -NotePropertyName artifact_bytes -NotePropertyValue ((Get-Item -LiteralPath $artifact -ErrorAction SilentlyContinue).Length)
        if ($run.exit_code -eq 0) {
            $samples = [System.Collections.Generic.List[object]]::new()
            foreach ($sample in 1..5) {
                $samples.Add((Invoke-Captured -Name ("{0}-run-{1}" -f $run.name, $sample) -Executable $artifact -Arguments @() -CompilerLabel $run.name -Mode 'run'))
            }
            $run | Add-Member -NotePropertyName execution_samples -NotePropertyValue $samples
        }
    }
}

$summaryRuns = foreach ($run in $runs) {
    $summary = [ordered]@{
        name = $run.name
        compiler_label = $run.compiler_label
        mode = $run.mode
        exit_code = $run.exit_code
        wall_ms = $run.wall_ms
        peak_working_set_bytes = $run.peak_working_set_bytes
        peak_sample_count = $run.peak_sample_count
        peak_metric = 'sampled lower bound; Process peak and working-set reads'
    }
    if ($run.json) {
        $summary.status = $run.json.status
        $summary.ok = $run.json.ok
        $summary.diagnostics_count = @($run.json.diagnostics).Count
        $summary.assume_allocation_success = [bool]$run.json.assume_allocation_success
        $summary.assumes_foreign_contracts = [bool]$run.json.assumes_foreign_contracts
        $conditional = @($run.json.verification | Where-Object { $_.summary.status -eq 'CONDITIONAL' })
        $foreignConditional = @($conditional | Where-Object { $_.summary.assumes_foreign_contracts })
        $summary.conditional_function_count = $conditional.Count
        $summary.foreign_contract_function_count = $foreignConditional.Count
        $summary.status_reason = if ($run.json.status -eq 'CONDITIONAL' -and $run.json.assume_allocation_success) {
            'allocation-success assumption requested'
        } elseif ($foreignConditional.Count -gt 0) {
            'foreign contract dependency'
        } elseif ($run.json.status -eq 'CONDITIONAL') {
            'conditional status reported by compiler; inspect raw JSON'
        } else {
            'verified'
        }
        $summary.timings = @($run.json.timings | ForEach-Object {
                [ordered]@{
                    cache_hits = $_.cache_hits
                    cache_misses = $_.cache_misses
                    load_ms = $_.load_ms
                    resolve_ms = $_.resolve_ms
                    type_ms = $_.type_ms
                    verify_ms = $_.verify_ms
                    cache_ms = $_.cache_ms
                    persistent_cache = $_.persistent_cache
                }
            })
        if ($run.json.native) {
            $summary.native = [ordered]@{
                backend = $run.json.native.backend
                object_bytes = $run.json.native.object_bytes
                output_bytes = $run.json.native.output_bytes
                codegen_ms = $run.json.native.codegen_ms
                link_ms = $run.json.native.link_ms
                functions = $run.json.native.functions
            }
        }
    }
    if ($run.artifact) {
        $summary.artifact_bytes = $run.artifact_bytes
    }
    if ($run.execution_samples) {
        $summary.execution_samples = @($run.execution_samples | ForEach-Object {
                [ordered]@{ exit_code = $_.exit_code; wall_ms = $_.wall_ms; peak_working_set_bytes = $_.peak_working_set_bytes; peak_sample_count = $_.peak_sample_count }
            })
    }
    [pscustomobject]$summary
}

$checkerRuns = @($runs | Where-Object { $_.name -like 'checker-*' })
$nativeBuildRuns = @($runs | Where-Object { $_.name -like 'native-*' -and $_.mode -eq 'build' })
foreach ($run in $runs) {
    if ($run.exit_code -ne 0 -or -not $run.json) { throw "benchmark process failed: $($run.name)" }
}
foreach ($run in $checkerRuns) {
    $timings = @($run.json.timings)
    if ($run.json.status -ne 'CONDITIONAL' -or -not $run.json.assume_allocation_success -or $run.json.assumes_foreign_contracts -or
        $timings.Count -ne 11 -or $run.json.ok -ne $true -or @($run.json.diagnostics).Count -ne 0) {
        throw "checker result failed: $($run.name)"
    }
    if ($run.name.EndsWith('-clean')) {
        if (@($timings | Where-Object { $_.cache_hits -ne 0 -or $_.cache_misses -ne 304 }).Count -ne 0) {
            throw "clean cache result failed: $($run.name)"
        }
    } else {
        if ($timings[0].cache_hits -ne 0 -or $timings[0].cache_misses -ne 304 -or
            @($timings | Select-Object -Skip 1 | Where-Object { $_.cache_hits -ne 304 -or $_.cache_misses -ne 0 }).Count -ne 0) {
            throw "warm cache result failed: $($run.name)"
        }
    }
}
foreach ($run in $nativeBuildRuns) {
    $timing = @($run.json.timings)[0]
    if ($run.json.status -ne 'BUILT' -or $run.json.ok -ne $true -or
        -not $run.artifact_bytes -or @($run.execution_samples).Count -ne 5 -or
        @($run.execution_samples | Where-Object { $_.exit_code -ne 0 }).Count -ne 0) {
        throw "native result failed: $($run.name)"
    }
    if ($run.name.EndsWith('-cold') -and ($timing.cache_hits -ne 0 -or $timing.cache_misses -ne 3)) {
        throw "cold proof cache result failed: $($run.name)"
    }
    if ($run.name.EndsWith('-warm') -and ($timing.cache_hits -ne 3 -or $timing.cache_misses -ne 0)) {
        throw "warm proof cache result failed: $($run.name)"
    }
}

$summary = [ordered]@{
    schema = 1
    generated_utc = [DateTime]::UtcNow.ToString('o')
    workload = [ordered]@{ checker = 'examples/representative'; native = 'examples/native_proofs'; checker_repeats = 11; execution_samples = 5; allocation_success_assumption = $true }
    compilers = @(
        [ordered]@{ label = $BeforeLabel; role = 'before'; sha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $oldHue).Hash },
        [ordered]@{ label = $AfterLabel; role = 'after'; sha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath $newHue).Hash }
    )
    standard_library = [ordered]@{ label = $StdLabel; src_lib_sha256 = (Get-FileHash -Algorithm SHA256 -LiteralPath (Join-Path $std 'src/lib.hue')).Hash }
    measurement = [ordered]@{ wall_time = 'child process startup through exit'; peak_working_set = 'sampled lower bound from Refresh plus PeakWorkingSet64 and WorkingSet64; sample count is recorded'; uncontrolled = 'active concurrent builds, Windows scheduler, and filesystem cache' }
    checks = [ordered]@{ all_processes_exit_zero = $true; checker_clean_cache_counts = '11 x 0 hit / 304 miss'; checker_warm_cache_counts = 'first 0 hit / 304 miss, next 10 x 304 hit / 0 miss'; native_cold_cache_counts = '0 hit / 3 miss'; native_warm_cache_counts = '3 hit / 0 miss'; native_execution_exit_zero = $true }
    runs = $summaryRuns
}
if ($SummaryPath) { $summary | ConvertTo-Json -Depth 10 -Compress | Set-Content -Encoding utf8 $SummaryPath }
$summary | ConvertTo-Json -Depth 10 -Compress | Set-Content -Encoding utf8 (Join-Path $outputRoot 'summary.json')
Write-Output $outputRoot
