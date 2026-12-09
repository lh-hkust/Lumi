#Requires -Version 5.1
<#
.SYNOPSIS
LumiCatch pre-commit check chain - full chain (Phase 0 / T 0.8, audit-r1).

.DESCRIPTION
PowerShell twin of scripts/check.sh. Order: cargo fmt -> cargo clippy
-> cargo test -> cargo build -> pnpm build -> pnpm test -> i18n gate
-> artifact fake-data gate. Every step prints a pass/fail line with its
duration; any failure stops the chain with a non-zero exit. This is the
local gate that stands in for CI (the "clean clone runs green in one
command" acceptance of T 0.8).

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
        pnpm test               (vitest run)
        ./scripts/check-i18n.ps1
        ./scripts/check-artifact.ps1

Prerequisites (checked up front; use build.ps1/dev.ps1 -Install to
auto-install missing dependencies):
    cargo  - Rust toolchain (this repo pins rustc 1.87; https://rustup.rs)
    pnpm   - frontend package manager (Corepack: `corepack enable`,
             or zero-install: `npx -y pnpm@10.28.2 <command>`)
    node   - required by pnpm and by the i18n gate script
    node_modules/             - frontend dependencies
    node_modules/.bin/tauri   - Tauri CLI (@tauri-apps/cli in devDependencies)
    Rust toolchain 1.87.0     - verified via `rustup toolchain list` when rustup is present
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
    # $LASTEXITCODE is captured immediately — PowerShell cmdlets like
    # Pop-Location (often the last statement in $Command) do NOT overwrite
    # it; only native executables (cargo/pnpm) set $LASTEXITCODE.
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
    exit 1
}
if (-not (Test-Path (Join-Path $RootDir 'node_modules\.bin\tauri.CMD'))) {
    Write-Host "    tauri CLI not found in node_modules. Run 'pnpm install' first."
    exit 1
}
if (Get-Command rustup -ErrorAction SilentlyContinue) {
    $toolchains = (rustup toolchain list 2>$null) -join "`n"
    if ($toolchains -notmatch '1\.87\.0') {
        Write-Host "    Rust toolchain 1.87.0 not installed. Run 'rustup toolchain install 1.87.0' first."
        exit 1
    }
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
$runVitest = {
    Push-Location $RootDir
    pnpm test
    Pop-Location
}
$runI18n = {
    & (Join-Path $ScriptDir 'check-i18n.ps1')
}
$runArtifact = {
    & (Join-Path $ScriptDir 'check-artifact.ps1')
}

Step '1/8' 'cargo fmt --check' $runFmt
Step '2/8' 'cargo clippy --all-targets -- -D warnings' $runClippy
Step '3/8' 'cargo test' $runTest
Step '4/8' 'cargo build' $runBuild
Step '5/8' 'pnpm build (tsc -b && vite build)' $runWeb
Step '6/8' 'pnpm test (vitest run)' $runVitest
Step '7/8' './scripts/check-i18n.ps1' $runI18n
Step '8/8' './scripts/check-artifact.ps1' $runArtifact

Write-Host "==> [check] all steps passed"
exit 0
