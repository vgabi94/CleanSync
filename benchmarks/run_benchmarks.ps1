# CleanSync reproducible local benchmark suite (N29, Section 10)
# Runs strictly against disposable temporary directories with explicit write budgets.
# Usage: pwsh -File benchmarks/run_benchmarks.ps1 [-Repeats 5]

param(
    [int]$Repeats = 5,
    [string]$Binary = (Join-Path $PSScriptRoot "..\target\release\cleansync-cli.exe")
)

$ErrorActionPreference = "Stop"

if (-not (Test-Path $Binary)) {
    throw "Release binary not found at $Binary. Run: cargo build --locked --workspace --release"
}
$Binary = (Resolve-Path $Binary).Path

function Get-Stats([double[]]$Values) {
    $sorted = $Values | Sort-Object
    $n = $sorted.Count
    $median = if ($n % 2 -eq 1) { $sorted[[int]($n / 2)] } else { ($sorted[$n / 2 - 1] + $sorted[$n / 2]) / 2.0 }
    [pscustomobject]@{
        Median = [math]::Round($median, 2)
        Min    = [math]::Round($sorted[0], 2)
        Max    = [math]::Round($sorted[$n - 1], 2)
        Spread = [math]::Round(($sorted[$n - 1] - $sorted[0]), 2)
    }
}

function Measure-CommandMs([string]$Exe, [string[]]$ArgList) {
    $psi = [System.Diagnostics.ProcessStartInfo]::new($Exe)
    foreach ($a in $ArgList) { [void]$psi.ArgumentList.Add($a) }
    $psi.UseShellExecute = $false
    $psi.RedirectStandardOutput = $true
    $psi.RedirectStandardError = $true
    $psi.RedirectStandardInput = $true
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    $proc = [System.Diagnostics.Process]::Start($psi)
    $proc.StandardInput.Close()
    $peakMem = 0L
    while (-not $proc.HasExited) {
        try {
            $proc.Refresh()
            if ($proc.PeakWorkingSet64 -gt $peakMem) { $peakMem = $proc.PeakWorkingSet64 }
        } catch {}
        Start-Sleep -Milliseconds 10
    }
    $sw.Stop()
    try {
        $proc.Refresh()
        if ($proc.PeakWorkingSet64 -gt $peakMem) { $peakMem = $proc.PeakWorkingSet64 }
    } catch {}
    $stdout = $proc.StandardOutput.ReadToEnd()
    $stderr = $proc.StandardError.ReadToEnd()
    [pscustomobject]@{
        ExitCode   = $proc.ExitCode
        ElapsedMs  = $sw.Elapsed.TotalMilliseconds
        PeakMemMB  = [math]::Round($peakMem / 1MB, 2)
        Stdout     = $stdout
        Stderr     = $stderr
    }
}

$cpu = (Get-CimInstance Win32_Processor | Select-Object -First 1)
$os  = (Get-CimInstance Win32_OperatingSystem | Select-Object -First 1)
$ramGB = [math]::Round($os.TotalVisibleMemorySize / 1MB, 1)
$vol = Get-Volume -DriveLetter ([System.IO.Path]::GetPathRoot([System.IO.Path]::GetTempPath()).Substring(0,1))

Write-Host "=== Hardware & Environment ==="
Write-Host "OS: $($os.Caption) ($($os.Version)) $($os.OSArchitecture)"
Write-Host "CPU: $($cpu.Name) ($($cpu.NumberOfCores) cores / $($cpu.NumberOfLogicalProcessors) logical)"
Write-Host "RAM: $ramGB GB"
Write-Host "Temp Volume: $($vol.DriveLetter): $($vol.FileSystem) ($($vol.DriveType))"
Write-Host "Binary: $Binary ($([math]::Round((Get-Item $Binary).Length / 1MB, 2)) MB)"
Write-Host ""

$benchRoot = Join-Path ([System.IO.Path]::GetTempPath()) ("cleansync-bench-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $benchRoot | Out-Null

try {
    $dataDir = Join-Path $benchRoot "data"
    New-Item -ItemType Directory -Path $dataDir | Out-Null

    # 1. Startup latency (--version & doctor)
    $verTimes = @(); $docTimes = @(); $docMem = @()
    for ($i = 0; $i -lt 10; $i++) {
        $r = Measure-CommandMs $Binary @("--version")
        if ($r.ExitCode -ne 0) { throw "version failed" }
        $verTimes += $r.ElapsedMs

        $d = Measure-CommandMs $Binary @("--data-dir", $dataDir, "doctor", "--json")
        if ($d.ExitCode -ne 0) { throw "doctor failed" }
        $docTimes += $d.ElapsedMs
        $docMem += $d.PeakMemMB
    }
    $verStats = Get-Stats $verTimes
    $docStats = Get-Stats $docTimes
    $memStats = Get-Stats $docMem
    Write-Host "Startup (--version, 10 runs): median=$($verStats.Median) ms (min=$($verStats.Min), max=$($verStats.Max))"
    Write-Host "Startup (doctor --json, 10 runs): median=$($docStats.Median) ms (min=$($docStats.Min), max=$($docStats.Max)), peakMem=$($memStats.Median) MB"

    # Build disposable fixtures (explicit write budget: ~100 MiB total source fixtures)
    $tinySrc  = Join-Path $benchRoot "tiny_src"
    $largeSrc = Join-Path $benchRoot "large_src"
    $mixedSrc = Join-Path $benchRoot "mixed_src"
    New-Item -ItemType Directory -Path $tinySrc, $largeSrc, $mixedSrc | Out-Null

    # Tiny: 500 x 2 KiB + ignored node_modules (200 files)
    [System.IO.File]::WriteAllText((Join-Path $tinySrc ".gitignore"), "node_modules/`n")
    $nmDir = Join-Path $tinySrc "node_modules"
    New-Item -ItemType Directory -Path $nmDir | Out-Null
    $tinyBuf = [byte[]]::new(2048)
    for ($i = 0; $i -lt 2048; $i++) { $tinyBuf[$i] = [byte]($i % 251) }
    for ($i = 0; $i -lt 500; $i++) {
        $sub = Join-Path $tinySrc ("dir_{0:D2}" -f ($i % 10))
        if (-not (Test-Path $sub)) { New-Item -ItemType Directory -Path $sub | Out-Null }
        [System.IO.File]::WriteAllBytes((Join-Path $sub ("f_{0:D4}.txt" -f $i)), $tinyBuf)
    }
    for ($i = 0; $i -lt 200; $i++) {
        [System.IO.File]::WriteAllBytes((Join-Path $nmDir ("pkg_{0:D3}.js" -f $i)), $tinyBuf)
    }

    # Large: 8 x 8 MiB = 64 MiB
    $largeBuf = [byte[]]::new(8 * 1024 * 1024)
    $rng = [System.Random]::new(42)
    $rng.NextBytes($largeBuf)
    for ($i = 0; $i -lt 8; $i++) {
        [System.IO.File]::WriteAllBytes((Join-Path $largeSrc ("blob_{0:D2}.bin" -f $i)), $largeBuf)
    }

    # Mixed: 200 x 4 KiB + 4 x 8 MiB (~32.8 MiB)
    $smallBuf = [byte[]]::new(4096)
    $rng.NextBytes($smallBuf)
    for ($i = 0; $i -lt 200; $i++) {
        [System.IO.File]::WriteAllBytes((Join-Path $mixedSrc ("s_{0:D3}.dat" -f $i)), $smallBuf)
    }
    for ($i = 0; $i -lt 4; $i++) {
        [System.IO.File]::WriteAllBytes((Join-Path $mixedSrc ("big_{0:D2}.bin" -f $i)), $largeBuf)
    }

    # 2. Cancellation feedback latency (scan --timeout 0)
    $cancelTimes = @()
    for ($i = 0; $i -lt 10; $i++) {
        $c = Measure-CommandMs $Binary @("--data-dir", $dataDir, "scan", $tinySrc, "--timeout", "0", "--json")
        if ($c.ExitCode -ne 8) { throw "expected exit 8 on timeout 0, got $($c.ExitCode)" }
        $cancelTimes += $c.ElapsedMs
    }
    $cancelStats = Get-Stats $cancelTimes
    Write-Host "Cancel latency (scan --timeout 0, 10 runs): median=$($cancelStats.Median) ms (min=$($cancelStats.Min), max=$($cancelStats.Max))"

    # 3. Scan latency (tinySrc with 500 included + 200 pruned ignored)
    $scanTimes = @()
    for ($i = 0; $i -lt $Repeats; $i++) {
        $sc = Measure-CommandMs $Binary @("--data-dir", $dataDir, "scan", $tinySrc, "--json")
        if ($sc.ExitCode -ne 0) { throw "scan failed" }
        $scanTimes += $sc.ElapsedMs
    }
    $scanStats = Get-Stats $scanTimes
    Write-Host "Scan (500 files + 200 pruned ignored, $Repeats runs): median=$($scanStats.Median) ms (min=$($scanStats.Min), max=$($scanStats.Max))"
    Write-Host ""

    # 4. Transfer workloads across concurrency modes in randomized order
    $modes = @("1", "2", "4", "8", "auto")
    $workloads = @(
        @{ Name = "Tiny (500 x 2 KiB)"; Src = $tinySrc; BytesMB = 0.98; Files = 501 },
        @{ Name = "Large (8 x 8 MiB = 64 MiB)"; Src = $largeSrc; BytesMB = 64.0; Files = 8 },
        @{ Name = "Mixed (200 x 4 KiB + 4 x 8 MiB)"; Src = $mixedSrc; BytesMB = 32.78; Files = 204 }
    )

    foreach ($wl in $workloads) {
        Write-Host "=== Workload: $($wl.Name) ($Repeats repeats/mode, randomized order) ==="
        $byMode = @{}
        $memByMode = @{}
        foreach ($m in $modes) { $byMode[$m] = @(); $memByMode[$m] = @() }
        for ($rep = 0; $rep -lt $Repeats; $rep++) {
            $order = $modes | Sort-Object { Get-Random }
            foreach ($m in $order) {
                $dst = Join-Path $benchRoot ("dst_" + [guid]::NewGuid().ToString("N"))
                New-Item -ItemType Directory -Path $dst | Out-Null
                $r = Measure-CommandMs $Binary @("--data-dir", $dataDir, "sync", $wl.Src, $dst, "--copy-concurrency", $m, "--json")
                if ($r.ExitCode -ne 0) { throw "sync failed mode=$m exit=$($r.ExitCode): $($r.Stderr)" }
                $byMode[$m] += $r.ElapsedMs
                $memByMode[$m] += $r.PeakMemMB
                Remove-Item -Recurse -Force $dst
            }
        }
        foreach ($m in $modes) {
            $st = Get-Stats $byMode[$m]
            $ms = Get-Stats $memByMode[$m]
            $sec = [math]::Max($st.Median / 1000.0, 0.001)
            $mibps = [math]::Round($wl.BytesMB / $sec, 1)
            $fps = [math]::Round($wl.Files / $sec, 0)
            Write-Host ("  mode={0,-4} | median={1,7} ms (spread={2,6} ms) | {3,6} MiB/s | {4,5} files/s | peakMem={5} MB" -f $m, $st.Median, $st.Spread, $mibps, $fps, $ms.Median)
        }
        Write-Host ""
    }
}
finally {
    Remove-Item -Recurse -Force $benchRoot -ErrorAction SilentlyContinue
}
