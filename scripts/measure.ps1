# measure.ps1 — resource measurements for asweep against the SPEC §12 budget (Windows).
# Usage:  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\measure.ps1
#         [-BinPath target\release\asweep.exe] [-Reps 5] [-ScanHarness opencode] [-Session last]
# Reports cold start time, peak RSS for --help / scan, idle RSS+CPU of `run`, and binary size.
# Compatible with Windows PowerShell 5.1 (no ArgumentList API).

param(
    [string]$BinPath = (Join-Path $PSScriptRoot "..\target\release\asweep.exe"),
    [int]$Reps = 5,
    [string]$ScanHarness = "opencode",
    [string]$Session = "last"
)

$ErrorActionPreference = "Stop"
$bin = (Resolve-Path $BinPath).Path

function Quote-Arg([string]$s) {
    if ($s -match '[\s"]') { return '"' + $s + '"' }
    return $s
}

function New-MeasuredProcess([string[]]$Arguments, [hashtable]$ExtraEnv) {
    $psi = New-Object System.Diagnostics.ProcessStartInfo
    $psi.FileName = $bin
    $psi.Arguments = (@($Arguments) | ForEach-Object { Quote-Arg $_ }) -join " "
    $psi.UseShellExecute = $false
    if ($ExtraEnv) { foreach ($k in $ExtraEnv.Keys) { $psi.EnvironmentVariables[$k] = $ExtraEnv[$k] } }
    return [System.Diagnostics.Process]::Start($psi)
}

function Get-PeakRssMB([System.Diagnostics.Process]$p) {
    # Poll PeakWorkingSet64 while the process lives.
    $max = 0
    try {
        while (-not $p.HasExited) {
            $p.Refresh()
            if ($p.PeakWorkingSet64 -gt $max) { $max = $p.PeakWorkingSet64 }
            Start-Sleep -Milliseconds 5
        }
        $p.WaitForExit()
    } catch { }
    return $max / 1MB
}

function Invoke-Measured([string[]]$Arguments) {
    $p = New-MeasuredProcess $Arguments $null
    $t0 = Get-Date
    $peakMB = Get-PeakRssMB $p
    $wall = ((Get-Date) - $t0).TotalMilliseconds
    [pscustomobject]@{
        ExitCode  = $p.ExitCode
        WallMs    = [math]::Round($wall, 1)
        PeakRssMb = [math]::Round($peakMB, 2)
    }
}

Write-Host "=== asweep resource measurements (SPEC 12 budget) ==="
Write-Host ("binary: {0}" -f $bin)
$sizeMB = [math]::Round((Get-Item $bin).Length / 1MB, 2)
Write-Host ("{0,-38} {1,8} MB   (budget <= 7 target / 10 cap)" -f "release binary size", $sizeMB)

# --- Cold start: asweep --help -------------------------------------------------
$starts = @()
for ($i = 0; $i -lt $Reps; $i++) { $starts += Invoke-Measured @("--help") }
$coldMs = ($starts | Measure-Object WallMs -Minimum).Minimum   # best-of: closest to cold start
$avgMs = [math]::Round(($starts | Measure-Object WallMs -Average).Average, 1)
$rssHelp = ($starts | Measure-Object PeakRssMb -Maximum).Maximum
Write-Host ("{0,-38} {1,8} ms   (budget <= 15 target / 40 cap; avg of {2}: {3} ms)" -f "cold start --help", $coldMs, $Reps, $avgMs)
Write-Host ("{0,-38} {1,8} MB   (budget <= 5 target / 10 cap)" -f "peak RSS --help", $rssHelp)

# --- scan on a real harness ----------------------------------------------------
if ($ScanHarness) {
    try {
        # Warm-up run so the measurement below is not polluted by first-touch page cache misses.
        & $bin scan --harness $ScanHarness --session $Session --json *> $null
        $scan = Invoke-Measured @("scan", "--harness", $ScanHarness, "--session", $Session, "--json")
        Write-Host ("{0,-38} {1,8} ms   (budget <= 700 target / 2000 cap)" -f "scan $($ScanHarness) --session $Session time", $scan.WallMs)
        Write-Host ("{0,-38} {1,8} MB   (budget <= 25 typical / 40 cap; worst-case budget 70/120)" -f "peak RSS scan", $scan.PeakRssMb)
    } catch {
        Write-Host ("scan measurement skipped: {0}" -f $_.Exception.Message)
    }
}

# --- run idle: RSS + CPU while waiting for a sleeping agent --------------------
$idleDir = Join-Path ([System.IO.Path]::GetTempPath()) ("asweep-idle-" + [guid]::NewGuid().ToString("N"))
New-Item -ItemType Directory -Path $idleDir | Out-Null
$env_map = @{ "ASWEEP_HOME" = (Join-Path $idleDir "home") }
$p = New-MeasuredProcess @("run", "--harness", "none", "--auto", "--json", "--", "ping", "-n", "6") $env_map
# Sample RSS/CPU of the wrapper while the agent sleeps.
$samples = @()
$t0 = Get-Date
while (-not $p.HasExited -and ((Get-Date) - $t0).TotalSeconds -lt 5) {
    try {
        $p.Refresh()
        $samples += [pscustomobject]@{
            Ts  = (Get-Date).Tick
            Cpu = $p.TotalProcessorTime.TotalSeconds
            Rss = $p.WorkingSet64 / 1MB
        }
    } catch { break }
    Start-Sleep -Milliseconds 500
}
$p.WaitForExit()
Remove-Item -Recurse -Force $idleDir -ErrorAction SilentlyContinue
if ($samples.Count -ge 2) {
    $first = $samples[0]; $last = $samples[$samples.Count - 1]
    $wallS = ($last.Ts - $first.Ts) / 1e7
    $cpuPct = if ($wallS -gt 0) { [math]::Round((($last.Cpu - $first.Cpu) / $wallS) * 100, 3) } else { 0 }
    $idleRss = ($samples | Measure-Object Rss -Maximum).Maximum
    Write-Host ("{0,-38} {1,8} MB   (budget <= 8 target / 15 cap)" -f "run idle peak RSS", [math]::Round($idleRss, 2))
    Write-Host ("{0,-38} {1,8} %    (budget ~= 0 target / 0.3 cap; {2} samples)" -f "run idle avg CPU", $cpuPct, $samples.Count)
} else {
    Write-Host "run idle measurement: not enough samples"
}