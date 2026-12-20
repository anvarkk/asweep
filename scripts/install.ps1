#Requires -Version 5.1
<#
.SYNOPSIS
    Downloads a released asweep archive from GitHub Releases, verifies its SHA-256 and
    installs asweep.exe, agentsweep.exe and asweep-desktop.exe.

.DESCRIPTION
    The script does not need administrator rights and does not touch agent storage.
    Install directory defaults to %LOCALAPPDATA%\asweep\bin and is added to the user PATH
    unless -NoPath is given.

.PARAMETER Version
    Release version without the leading "v" (default: latest release, or $env:ASWEEP_VERSION).

.PARAMETER InstallDir
    Target directory (default: $env:LOCALAPPDATA\asweep\bin or $env:ASWEEP_INSTALL_DIR).

.PARAMETER NoPath
    Do not modify the user PATH.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\install.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\install.ps1 -Version 0.3.0 -InstallDir C:\Tools\asweep
#>
[CmdletBinding()]
param(
    [string]$Version = $env:ASWEEP_VERSION,
    [string]$InstallDir = $env:ASWEEP_INSTALL_DIR,
    [switch]$NoPath
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
try {
    [Net.ServicePointManager]::SecurityProtocol = [Net.SecurityProtocolType]::Tls12
} catch {
    # Older or newer runtimes may already default to a modern TLS stack.
}

$Repo = "anvarkk/asweep"
$Target = "x86_64-pc-windows-msvc"

function Write-Step([string]$Message) {
    Write-Host "==> $Message" -ForegroundColor Cyan
}

function Fail([string]$Message) {
    Write-Host "error: $Message" -ForegroundColor Red
    exit 1
}

# --- Platform checks -------------------------------------------------------------------------
if (-not [Environment]::Is64BitOperatingSystem) {
    Fail "32-bit Windows is not supported; asweep publishes x86_64 Windows builds only."
}
$arch = $env:PROCESSOR_ARCHITECTURE
if ($arch -and $arch -notin @("AMD64", "x64")) {
    Fail "Unsupported processor architecture '$arch'; asweep publishes x86_64 Windows builds only."
}

if (-not $InstallDir) {
    $base = $env:LOCALAPPDATA
    if (-not $base) { $base = Join-Path $env:USERPROFILE ".local\share" }
    $InstallDir = Join-Path $base "asweep\bin"
}

# --- Resolve version -------------------------------------------------------------------------
function Get-ReleaseVersion {
    $headers = @{ "User-Agent" = "asweep-installer"; "Accept" = "application/vnd.github+json" }
    $release = Invoke-RestMethod -Uri "https://api.github.com/repos/$Repo/releases/latest" -Headers $headers
    if (-not $release.tag_name) {
        Fail "Could not determine the latest release from GitHub API."
    }
    return ($release.tag_name -replace "^v", "")
}

if (-not $Version) {
    Write-Step "Looking up the latest asweep release"
    $Version = Get-ReleaseVersion
}
$Version = $Version -replace "^v", ""
if ($Version -notmatch '^\d+\.\d+\.\d+([-.+][0-9A-Za-z.-]+)?$') {
    Fail "Invalid version '$Version'. Expected something like 0.3.0."
}
$Tag = "v$Version"
$Asset = "asweep-$Version-$Target.zip"
$BaseUrl = "https://github.com/$Repo/releases/download/$Tag"

Write-Step "Installing asweep $Version ($Target) into $InstallDir"

$tempRoot = Join-Path ([IO.Path]::GetTempPath()) ("asweep-install-" + [Guid]::NewGuid().ToString("N").Substring(0, 8))
New-Item -ItemType Directory -Path $tempRoot -Force | Out-Null
try {
    $archivePath = Join-Path $tempRoot $Asset
    $sumsPath = Join-Path $tempRoot "SHA256SUMS.txt"

    Write-Step "Downloading $Asset"
    Invoke-WebRequest -Uri "$BaseUrl/$Asset" -OutFile $archivePath -UseBasicParsing
    Write-Step "Downloading SHA256SUMS.txt"
    Invoke-WebRequest -Uri "$BaseUrl/SHA256SUMS.txt" -OutFile $sumsPath -UseBasicParsing

    $expected = $null
    foreach ($line in Get-Content -LiteralPath $sumsPath) {
        if ($line -match '^\s*([0-9a-fA-F]{64})\s+\*?(.+?)\s*$') {
            $hash = $Matches[1]
            $name = $Matches[2]
            if ($name -eq $Asset -or $name.EndsWith("/$Asset")) {
                $expected = $hash.ToLowerInvariant()
                break
            }
        }
    }
    if (-not $expected) {
        Fail "SHA256SUMS.txt has no entry for $Asset; refusing to install an unverified archive."
    }
    $actual = (Get-FileHash -LiteralPath $archivePath -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
        Fail "Checksum mismatch for $Asset`n  expected: $expected`n  actual:   $actual"
    }
    Write-Step "SHA-256 verified"

    $extractDir = Join-Path $tempRoot "extract"
    Expand-Archive -LiteralPath $archivePath -DestinationPath $extractDir -Force
    $sourceDir = Get-ChildItem -LiteralPath $extractDir -Directory | Select-Object -First 1
    if (-not $sourceDir) { $sourceDir = Get-Item -LiteralPath $extractDir }

    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    $installed = @()
    foreach ($file in @("asweep.exe", "agentsweep.exe", "asweep-desktop.exe")) {
        $src = Join-Path $sourceDir.FullName $file
        if (Test-Path -LiteralPath $src) {
            $dst = Join-Path $InstallDir $file
            Copy-Item -LiteralPath $src -Destination $dst -Force
            $installed += $file
        }
    }
    if (-not ($installed -contains "asweep.exe")) {
        Fail "Archive $Asset does not contain asweep.exe."
    }

    # --- Update user PATH --------------------------------------------------------------------
    $installFull = [IO.Path]::GetFullPath($InstallDir).TrimEnd('\')
    $needsPath = $true
    if (-not $NoPath) {
        try {
            $userPath = [Environment]::GetEnvironmentVariable("Path", "User")
            $parts = @()
            if ($userPath) { $parts = $userPath -split ';' | Where-Object { $_ -ne "" } }
            $already = $false
            foreach ($p in $parts) {
                if ([IO.Path]::GetFullPath($p).TrimEnd('\').ToLowerInvariant() -eq $installFull.ToLowerInvariant()) {
                    $already = $true
                    break
                }
            }
            $processParts = $env:Path -split ';'
            $inProcess = $false
            foreach ($p in $processParts) {
                if ($p -and [IO.Path]::GetFullPath($p).TrimEnd('\').ToLowerInvariant() -eq $installFull.ToLowerInvariant()) {
                    $inProcess = $true
                    break
                }
            }
            if (-not $already) {
                $newPath = (@($parts) + $installFull) -join ';'
                [Environment]::SetEnvironmentVariable("Path", $newPath, "User")
                Write-Step "Added $installFull to the user PATH"
            } else {
                Write-Step "$installFull is already in the user PATH"
            }
            if ($inProcess) { $needsPath = $false }
        } catch {
            Write-Host "warning: could not update the user PATH automatically: $($_.Exception.Message)" -ForegroundColor Yellow
        }
    } else {
        $needsPath = $false
    }

    Write-Host ""
    Write-Host "Installed asweep $Version to $InstallDir" -ForegroundColor Green
    Write-Host "  binaries: $($installed -join ', ')"
    Write-Host "  desktop:  $(Join-Path $InstallDir 'asweep-desktop.exe')"
    if ($needsPath) {
        Write-Host ""
        Write-Host "Open a new terminal (or run: `$env:Path = `"$installFull;`$env:Path`") and check:"
    } else {
        Write-Host ""
        Write-Host "Check the installation:"
    }
    Write-Host "  asweep --version"
    Write-Host "  asweep doctor"
} finally {
    if (Test-Path -LiteralPath $tempRoot) {
        Remove-Item -LiteralPath $tempRoot -Recurse -Force -ErrorAction SilentlyContinue
    }
}
