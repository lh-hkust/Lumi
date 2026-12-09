#Requires -Version 5.1
<#
.SYNOPSIS
LumiCatch dev launcher: tauri dev (Vite HMR + Rust rebuild).

.DESCRIPTION
PowerShell twin of scripts/dev.sh.

.USAGE
powershell -ExecutionPolicy Bypass -File scripts/dev.ps1
# (or from PowerShell: ./scripts/dev.ps1)

Split command (run from the repo root):
    pnpm tauri dev

Requires node_modules (pnpm install) and the Rust toolchain.
The dev server binds http://localhost:1420 (not 127.0.0.1).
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

Write-Host "==> [dev] preflight"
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

Write-Host "==> [dev] starting tauri dev (main window 960x640, min 800x560)"
Push-Location $RootDir
pnpm tauri dev
$code = $LASTEXITCODE
Pop-Location
exit $code
