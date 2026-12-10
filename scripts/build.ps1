#Requires -Version 5.1
<#
.SYNOPSIS
LumiCatch production build: pnpm tauri build.

.DESCRIPTION
PowerShell twin of scripts/build.sh. Compiles the Rust core, bundles the
Vite frontend, and packages the platform installer — NSIS on Windows,
DMG on macOS, AppImage on Linux. This is a long-running step; the script
only needs to trigger it correctly, not run it to completion during CI.

.USAGE
powershell -ExecutionPolicy Bypass -File scripts/build.ps1 [-Install]
# (or from PowerShell: ./scripts/build.ps1 [-Install])

  -Install  Auto-install missing dependencies (pnpm install +
            rustup toolchain install 1.87.0) before the build.

Split command (run from the repo root):
    pnpm tauri build

Prerequisites (checked up front; use -Install to auto-install missing
dependencies):
    cargo  - Rust toolchain (this repo pins rustc 1.87; https://rustup.rs)
    pnpm   - frontend package manager (Corepack: `corepack enable`,
             or zero-install: `npx -y pnpm@10.28.2 <command>`)
    node   - required by pnpm and the Vite build
    node_modules/             - frontend dependencies
    node_modules/.bin/tauri   - Tauri CLI (@tauri-apps/cli in devDependencies)
    Rust toolchain 1.87.0     - verified via `rustup toolchain list` when rustup is present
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

Write-Host "==> [build] preflight"

# cargo — always required
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host "    cargo not found. Install the Rust toolchain (rustup; this repo pins rustc 1.87) and retry."
    exit 1
}

# node — always required
if (-not (Get-Command node -ErrorAction SilentlyContinue)) {
    Write-Host "    node not found. Install Node.js (LTS) and retry."
    exit 1
}

# pnpm (or npx fallback) — required to run the build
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

# Rust toolchain 1.87.0 (only checked when rustup is present)
$NeedToolchain = $false
if (Get-Command rustup -ErrorAction SilentlyContinue) {
    $toolchains = (rustup toolchain list 2>$null) -join "`n"
    if ($toolchains -notmatch '1\.87\.0') {
        Write-Host "    Rust toolchain 1.87.0 not installed. Run 'rustup toolchain install 1.87.0' first."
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
            Write-Host "      (2) Switch to MSVC: 'rustup default 1.87.0-x86_64-pc-windows-msvc'"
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
            Write-Host "    -Install: running rustup toolchain install 1.87.0 …"
            rustup toolchain install 1.87.0
        }
        # Re-check tauri CLI after install
        if (-not (Test-Path (Join-Path $RootDir 'node_modules\.bin\tauri.CMD'))) {
            Write-Host "    tauri CLI still not found after pnpm install. Check @tauri-apps/cli in devDependencies."
            exit 1
        }
        if ($NeedMSwitch) {
            Write-Host "    -Install: switching to MSVC toolchain (x86_64-pc-windows-msvc) …"
            rustup toolchain install 1.87.0-x86_64-pc-windows-msvc
            rustup default 1.87.0-x86_64-pc-windows-msvc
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

Write-Host "==> [build] starting pnpm tauri build (NSIS / DMG / AppImage)"
Push-Location $RootDir
Invoke-Pnpm tauri build
$code = $LASTEXITCODE
Pop-Location
exit $code
