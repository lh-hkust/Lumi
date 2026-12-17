#Requires -Version 5.1
<#
.SYNOPSIS
LumiCatch pre-commit check chain - full chain (Phase 0 / T 0.8, audit-r1).

.DESCRIPTION
PowerShell twin of scripts/check.sh. Order: cargo fmt -> cargo clippy
-> cargo test -> cargo build -> frontend lint (pnpm lint) -> pnpm build
-> pnpm test -> i18n gate -> artifact fake-data gate. Every step prints
a pass/fail line with its duration; any failure stops the chain with a
non-zero exit. This is the local gate that stands in for CI (the "clean
clone runs green in one command" acceptance of T 0.8).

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
        pnpm lint               (eslint .)
        pnpm build              (tsc -b && vite build)
        pnpm test               (vitest run)
        ./scripts/check-i18n.ps1
        ./scripts/check-artifact.ps1

Prerequisites (checked up front; use build.ps1/dev.ps1 -Install to
auto-install missing dependencies):
    cargo  - Rust toolchain (this repo pins rustc 1.98; https://rustup.rs)
    pnpm   - frontend package manager (Corepack: `corepack enable`,
             or zero-install: `npx -y pnpm@10.28.2 <command>`)
    node   - required by pnpm and by the i18n gate script
    node_modules/             - frontend dependencies
    node_modules/.bin/tauri   - Tauri CLI (@tauri-apps/cli in devDependencies)
    Rust toolchain 1.98.0     - verified via `rustup toolchain list` when rustup is present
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

# --- shared compile cache (sccache, optional) -------------------------
# Wrap rustc with sccache when it is installed and RUSTC_WRAPPER is not
# already set, so every worktree shares one content-addressed cache. No
# hard dependency: without sccache the chain is unchanged. Escape hatch:
# set LUMICATCH_NO_SCCACHE=1 to disable the auto-detection.
if (-not $env:RUSTC_WRAPPER -and -not $env:LUMICATCH_NO_SCCACHE -and (Get-Command sccache -ErrorAction SilentlyContinue)) {
    $env:RUSTC_WRAPPER = 'sccache'
    Write-Host "==> [sccache] RUSTC_WRAPPER=sccache (LUMICATCH_NO_SCCACHE=1 opts out)"
}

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
    Write-Host "    cargo not found. Install the Rust toolchain (rustup; this repo pins rustc 1.98) and retry."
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
    if ($toolchains -notmatch '1\.98\.0') {
        Write-Host "    Rust toolchain 1.98.0 not installed. Run 'rustup toolchain install 1.98.0' first."
        exit 1
    }
}
# --- toolchain completeness (host triple / dlltool / MSVC) -----------
# rust-toolchain.toml pins the channel but cannot force a host triple.
# If the default host is MinGW (gnu), cargo needs dlltool from MinGW
# binutils; if it is MSVC, the VS Build Tools linker must be reachable.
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
            Write-Host "      (2) Switch to MSVC: 'rustup default 1.98.0-x86_64-pc-windows-msvc'"
            Write-Host "    Or run build.ps1 / dev.ps1 with -Install to auto-switch to MSVC."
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
Write-Host "    ok"

# --- low-memory window (os error 1455) single retry ---------------------
# PowerShell twin of check.sh's cargo_step note: on that fingerprint
# (locale-independent "os error 1455") a failed cargo step is retried
# once with CARGO_BUILD_JOBS=2; never a third attempt; other failures
# fail the step immediately.
function Invoke-CargoStep {
    param(
        [Parameter(Mandatory = $true)]
        [string[]]$CargoArgs
    )
    $tmp = [System.IO.Path]::GetTempFileName()
    # PS 5.1 trap: with $ErrorActionPreference = 'Stop' a native command's
    # redirected stderr (2>&1) can surface as a terminating
    # NativeCommandError — relax the preference around the redirected run.
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    Push-Location (Join-Path $RootDir 'src-tauri')
    & cargo @CargoArgs 2>&1 | Tee-Object -FilePath $tmp
    $code = $LASTEXITCODE
    $ErrorActionPreference = $prevEap
    Pop-Location
    if ($code -eq 0) {
        Remove-Item -Path $tmp -ErrorAction SilentlyContinue
        return
    }
    # Tee-Object wrote the file as UTF-16 (Out-File semantics); Select-String
    # is BOM-aware, so the ASCII fingerprint still matches.
    $hit = Select-String -Path $tmp -Pattern 'os error 1455' -Quiet
    Remove-Item -Path $tmp -ErrorAction SilentlyContinue
    if ($hit -and $env:CARGO_BUILD_JOBS -notmatch '^[0-2]$') {
        Write-Host "    note: os error 1455 (page file too small) - retrying once with CARGO_BUILD_JOBS=2"
        Push-Location (Join-Path $RootDir 'src-tauri')
        $prevJobs = $env:CARGO_BUILD_JOBS
        $env:CARGO_BUILD_JOBS = '2'
        try {
            & cargo @CargoArgs
        } finally {
            if ($null -ne $prevJobs) { $env:CARGO_BUILD_JOBS = $prevJobs }
            else { Remove-Item Env:\CARGO_BUILD_JOBS -ErrorAction SilentlyContinue }
            Pop-Location
        }
        return
    }
    if ($hit) {
        Write-Host "    note: os error 1455 with CARGO_BUILD_JOBS already <= 2 - not retrying"
    }
    # Non-zero code propagates via $LASTEXITCODE (the Step function's
    # existing contract): the last native command in this function was
    # cargo itself.
}

$runFmt = {
    Push-Location (Join-Path $RootDir 'src-tauri')
    cargo fmt --check
    Pop-Location
}
$runClippy = { Invoke-CargoStep @('clippy', '--all-targets', '--', '-D', 'warnings') }
$runTest   = { Invoke-CargoStep @('test') }
$runBuild  = { Invoke-CargoStep @('build') }
$runLint = {
    Push-Location $RootDir
    pnpm lint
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

Step '1/9' 'cargo fmt --check' $runFmt
Step '2/9' 'cargo clippy --all-targets -- -D warnings' $runClippy
Step '3/9' 'cargo test' $runTest
Step '4/9' 'cargo build' $runBuild
Step '5/9' 'pnpm lint (eslint .)' $runLint
Step '6/9' 'pnpm build (tsc -b && vite build)' $runWeb
Step '7/9' 'pnpm test (vitest run)' $runVitest
Step '8/9' './scripts/check-i18n.ps1' $runI18n
Step '9/9' './scripts/check-artifact.ps1' $runArtifact

Write-Host "==> [check] all steps passed"
exit 0
