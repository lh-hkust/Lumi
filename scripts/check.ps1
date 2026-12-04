#Requires -Version 5.1
<#
.SYNOPSIS
LumiCatch pre-commit check chain - full chain (Phase 0 / T 0.8).

.DESCRIPTION
PowerShell twin of scripts/check.sh. Order: cargo fmt -> cargo clippy
-> cargo test -> cargo build -> pnpm build -> i18n gate. Every step
prints a pass/fail line with its duration; any failure stops the chain
with a non-zero exit. This is the local gate that stands in for CI
(the "clean clone runs green in one command" acceptance of T 0.8).

.USAGE
powershell -ExecutionPolicy Bypass -File scripts/check.ps1
# (or from PowerShell: ./scripts/check.ps1)

Split commands (each runnable alone):
    From src-tauri/:
        cargo fmt --check
        cargo clippy --all-targets -- -D warnings
        cargo test
        cargo build
    From the repo root:
        pnpm build              (tsc -b && vite build)
        ./scripts/check-i18n.ps1

Prerequisites (checked up front, never installed automatically):
    cargo  - Rust toolchain (this repo pins rustc 1.87; https://rustup.rs)
    pnpm   - frontend package manager (Corepack: `corepack enable`,
             or zero-install: `npx -y pnpm@10.28.2 <command>`)
    node   - required by pnpm and by the i18n gate script
    node_modules/ - frontend dependencies; when missing install them
             from the repo root with: npx -y pnpm@10.28.2 install
#>
[CmdletBinding()]
param()

$ErrorActionPreference = 'Stop'
# Make child-process output (cargo/pnpm/node) decode as UTF-8 where the
# console allows it; ignore consoles that reject the switch.
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = (Resolve-Path (Join-Path $ScriptDir '..')).Path

# Runs one step: Step <label> <description> <scriptblock>. Prints the
# pass/fail summary line with elapsed seconds; on failure the chain exits
# with the failing command's status. The scriptblock's last native
# command leaves its exit code in $LASTEXITCODE (PowerShell statements
# such as Pop-Location do not touch it).
function Step {
    param(
        [string]$Label,
        [string]$Description,
        [scriptblock]$Command
    )
    Write-Host "==> [check $Label] $Description"
    $sw = [System.Diagnostics.Stopwatch]::StartNew()
    & $Command
    $code = $LASTEXITCODE
    if ($code -ne 0) {
        Write-Host ("    FAILED ({0}s) - exit {1}" -f [int]$sw.Elapsed.TotalSeconds, $code)
        exit $code
    }
    Write-Host ("    ok ({0}s)" -f [int]$sw.Elapsed.TotalSeconds)
}

Write-Host "==> [check] preflight"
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

$runFmt = {
    Push-Location (Join-Path $RootDir 'src-tauri')
    cargo fmt --check
    Pop-Location
}
$runClippy = {
    Push-Location (Join-Path $RootDir 'src-tauri')
    cargo clippy --all-targets -- -D warnings
    Pop-Location
}
$runTest = {
    Push-Location (Join-Path $RootDir 'src-tauri')
    cargo test
    Pop-Location
}
$runBuild = {
    Push-Location (Join-Path $RootDir 'src-tauri')
    cargo build
    Pop-Location
}
$runWeb = {
    Push-Location $RootDir
    pnpm build
    Pop-Location
}
$runI18n = {
    & (Join-Path $ScriptDir 'check-i18n.ps1')
}

Step '1/6' 'cargo fmt --check' $runFmt
Step '2/6' 'cargo clippy --all-targets -- -D warnings' $runClippy
Step '3/6' 'cargo test' $runTest
Step '4/6' 'cargo build' $runBuild
Step '5/6' 'pnpm build (tsc -b && vite build)' $runWeb
Step '6/6' './scripts/check-i18n.ps1' $runI18n

Write-Host "==> [check] all steps passed"
exit 0
