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
powershell -ExecutionPolicy Bypass -File scripts/build.ps1
# (or from PowerShell: ./scripts/build.ps1)

Split command (run from the repo root):
    pnpm tauri build

Prerequisites (checked up front, never installed automatically):
    cargo  - Rust toolchain (this repo pins rustc 1.87; https://rustup.rs)
    pnpm   - frontend package manager (Corepack: `corepack enable`,
             or zero-install: `npx -y pnpm@10.28.2 <command>`)
    node   - required by pnpm and the Vite build
    node_modules/ - frontend dependencies; when missing install them
             from the repo root with: npx -y pnpm@10.28.2 install
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
# Make child-process output (cargo/pnpm/node) decode as UTF-8 where the
# console allows it; ignore consoles that reject the switch.
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = (Resolve-Path (Join-Path $ScriptDir '..')).Path

Write-Host "==> [build] preflight"
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host "    cargo not found. Install the Rust toolchain (rustup; this repo pins rustc 1.87) and retry."
    exit 1
}
if (-not (Get-Command pnpm -ErrorAction SilentlyContinue)) {
    Write-Host "    pnpm not found. Enable Corepack or use the zero-install fallback: npx -y pnpm@10.28.2 <command>."
    exit 1
}
if (-not (Get-Command node -ErrorAction SilentlyContinue)) {
    Write-Host "    node not found. Install Node.js (LTS) and retry."
    exit 1
}
if (-not (Test-Path (Join-Path $RootDir 'node_modules'))) {
    Write-Host "    node_modules/ is missing. Install the frontend dependencies first (from the repo root):"
    Write-Host "        npx -y pnpm@10.28.2 install"
    Write-Host "    This script never installs dependencies automatically."
    exit 1
}
Write-Host "    ok"

Write-Host "==> [build] starting pnpm tauri build (NSIS / DMG / AppImage)"
Push-Location $RootDir
pnpm tauri build
$code = $LASTEXITCODE
Pop-Location
exit $code
