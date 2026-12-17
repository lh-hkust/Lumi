#Requires -Version 5.1
<#
.SYNOPSIS
LumiCatch dev launcher: tauri dev (Vite HMR + Rust rebuild).

.DESCRIPTION
PowerShell twin of scripts/dev.sh.

.USAGE
powershell -ExecutionPolicy Bypass -File scripts/dev.ps1 [-Install]
# (or from PowerShell: ./scripts/dev.ps1 [-Install])

  -Install  Auto-install missing dependencies (pnpm install +
            rustup toolchain install 1.89.0) before launching dev.

Split command (run from the repo root):
    pnpm tauri dev

Prerequisites (checked up front; use -Install to auto-install missing
dependencies):
    node_modules/             - frontend dependencies (pnpm install)
    node_modules/.bin/tauri   - Tauri CLI (@tauri-apps/cli in devDependencies)
    Rust toolchain 1.89.0     - this repo pins rustc 1.89; https://rustup.rs

The dev server binds http://localhost:1420 (not 127.0.0.1).
#>
[CmdletBinding()]
param([switch]$Install)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
# Make child-process output (cargo/pnpm/node) decode as UTF-8 where the
# console allows it; ignore consoles that reject the switch.
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = (Resolve-Path (Join-Path $ScriptDir '..')).Path

# --- shared compile cache (sccache, optional) -------------------------
# Wrap rustc with sccache when it is installed and RUSTC_WRAPPER is not
# already set, so every worktree shares one content-addressed cache. No
# hard dependency: without sccache the launch is unchanged. Escape hatch:
# set LUMICATCH_NO_SCCACHE=1 to disable the auto-detection.
if (-not $env:RUSTC_WRAPPER -and -not $env:LUMICATCH_NO_SCCACHE -and (Get-Command sccache -ErrorAction SilentlyContinue)) {
    $env:RUSTC_WRAPPER = 'sccache'
    Write-Host "==> [sccache] RUSTC_WRAPPER=sccache (LUMICATCH_NO_SCCACHE=1 opts out)"
}

# Run pnpm, falling back to the zero-install npx wrapper when pnpm is
# not on PATH (useful with -Install on a fresh machine).
function Invoke-Pnpm {
    param([Parameter(ValueFromRemainingArguments = $true)][string[]]$PnpmArgs = @())
    if (Get-Command pnpm -ErrorAction SilentlyContinue) {
        & pnpm @PnpmArgs
    } else {
        & npx -y pnpm@10.28.2 @PnpmArgs
    }
}

Write-Host "==> [dev] preflight"

# cargo — always required
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host "    cargo not found. Install the Rust toolchain (rustup; this repo pins rustc 1.89) and retry."
    exit 1
}

# node — always required
if (-not (Get-Command node -ErrorAction SilentlyContinue)) {
    Write-Host "    node not found. Install Node.js (LTS) and retry."
    exit 1
}

# pnpm (or npx fallback) — required to run the dev server
if (-not (Get-Command pnpm -ErrorAction SilentlyContinue)) {
    if (-not (Get-Command npx -ErrorAction SilentlyContinue)) {
        Write-Host "    pnpm not found and npx unavailable. Enable Corepack or install Node.js (LTS) and retry."
        exit 1
    }
    if (-not $Install) {
        Write-Host "    pnpm not found. Enable Corepack or use the zero-install fallback: npx -y pnpm@10.28.2 <command>."
        Write-Host "    Or run this script with -Install to install dependencies automatically."
        exit 1
    }
}

# node_modules + .bin/tauri
$NeedInstall = $false
if (-not (Test-Path (Join-Path $RootDir 'node_modules'))) {
    Write-Host "    node_modules/ is missing. Run 'pnpm install' first."
    $NeedInstall = $true
} elseif (-not (Test-Path (Join-Path $RootDir 'node_modules\.bin\tauri.CMD'))) {
    Write-Host "    tauri CLI not found in node_modules. Run 'pnpm install' first."
    $NeedInstall = $true
}

# Rust toolchain 1.89.0 (only checked when rustup is present)
$NeedToolchain = $false
if (Get-Command rustup -ErrorAction SilentlyContinue) {
    $toolchains = (rustup toolchain list 2>$null) -join "`n"
    if ($toolchains -notmatch '1\.87\.0') {
        Write-Host "    Rust toolchain 1.89.0 not installed. Run 'rustup toolchain install 1.89.0' first."
        $NeedToolchain = $true
    }
}

# --- toolchain completeness (host triple / dlltool / MSVC) -----------
# rust-toolchain.toml pins the channel but cannot force a host triple.
# If the default host is MinGW (gnu), cargo needs dlltool from MinGW
# binutils; if it is MSVC, the VS Build Tools linker must be reachable.
$NeedMSwitch = $false
if (Get-Command rustc -ErrorAction SilentlyContinue) {
    $rustcVV = (rustc -vV 2>$null) -join "`n"
    if ($rustcVV -match '(?m)^host:\s*(.+)$') {
        $HostTriple = $Matches[1].Trim()
    } else {
        $HostTriple = ''
    }
    if ($HostTriple -match 'windows-gnu') {
        # MinGW host — requires dlltool from MinGW binutils
        if (-not (Get-Command dlltool -ErrorAction SilentlyContinue)) {
            Write-Host "    WARNING: dlltool not found on PATH. MinGW (gnu) builds need it."
            Write-Host "    If the build fails with 'dlltool not found', either:"
            Write-Host "      (1) Add MinGW bin/ to PATH"
            Write-Host "      (2) Switch to MSVC: 'rustup default 1.89.0-x86_64-pc-windows-msvc'"
            Write-Host "    Or run this script with -Install to auto-switch to MSVC."
            $NeedMSwitch = $true
        }
    } elseif ($HostTriple -match 'windows-msvc') {
        # MSVC host — verify the MSVC linker or VS Build Tools are reachable
        if (-not (Get-Command link.exe -ErrorAction SilentlyContinue) -and
            -not (Get-Command cl.exe -ErrorAction SilentlyContinue)) {
            $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
            if (-not (Test-Path $vswhere)) {
                $vswhere = "${env:ProgramFiles}\Microsoft Visual Studio\Installer\vswhere.exe"
            }
            if (-not (Test-Path $vswhere) -or -not (& $vswhere -latest -property installationPath 2>$null)) {
                Write-Host "    WARNING: MSVC host detected but Visual Studio Build Tools not found on PATH."
                Write-Host "    If the build fails, install VS Build Tools (C++ workload) or run"
                Write-Host "    'vcvarsall.bat x64' to set up the MSVC environment."
            }
        }
    }
}

# --- handle missing deps ----------------------------------------------
if ($NeedInstall -or $NeedToolchain -or $NeedMSwitch) {
    if ($Install) {
        if ($NeedInstall) {
            Write-Host "    -Install: running pnpm install …"
            Push-Location $RootDir
            Invoke-Pnpm install
            Pop-Location
        }
        if ($NeedToolchain) {
            Write-Host "    -Install: running rustup toolchain install 1.89.0 …"
            rustup toolchain install 1.89.0
        }
        # Re-check tauri CLI after install
        if (-not (Test-Path (Join-Path $RootDir 'node_modules\.bin\tauri.CMD'))) {
            Write-Host "    tauri CLI still not found after pnpm install. Check @tauri-apps/cli in devDependencies."
            exit 1
        }
        if ($NeedMSwitch) {
            Write-Host "    -Install: switching to MSVC toolchain (x86_64-pc-windows-msvc) …"
            rustup toolchain install 1.89.0-x86_64-pc-windows-msvc
            rustup default 1.89.0-x86_64-pc-windows-msvc
        }
    } else {
        # $NeedInstall / $NeedToolchain are hard requirements — exit.
        # $NeedMSwitch (toolchain completeness) is advisory (warn-only);
        # let cargo surface a precise error if the tool is truly missing.
        if ($NeedInstall -or $NeedToolchain) {
            Write-Host "    Or run this script with -Install to install dependencies automatically."
            exit 1
        }
    }
}

Write-Host "    ok"

Write-Host "==> [dev] starting tauri dev (main window 960x640, min 800x560)"
Push-Location $RootDir
Invoke-Pnpm tauri dev
$code = $LASTEXITCODE
Pop-Location
exit $code
