#Requires -Version 5.1
<#
.SYNOPSIS
LumiCatch production build: pnpm tauri build.

.DESCRIPTION
PowerShell twin of scripts/build.sh. Compiles the Rust core, bundles the
Vite frontend, and packages the platform installer — NSIS on Windows,
DMG on macOS. This is a long-running step; the script only needs to
trigger it correctly, not run it to completion during CI.

After the build it prints the artifact manifest and runs the release
gates (release-process.md): artifact naming convention, NFR-RES-01
installer size (< 15 MiB), and the release secret gate (no .secrets /
*.seed entries in the bundle tree).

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

Write-Host "==> [build] starting pnpm tauri build (NSIS on Windows / DMG on macOS)"
Push-Location $RootDir
Invoke-Pnpm tauri build
$code = $LASTEXITCODE
Pop-Location
if ($code -ne 0) { exit $code }

# --- T 4.3 / FR-SH-04: artifact manifest + release gates -----------------
# release-process.md 制品命名规范 + NFR-RES-01 size gate (each installer
# < 15 MiB) + the release secret gate (no `.secrets` entry and no `*.seed`
# entry anywhere under the bundle tree — the dev activation seed must never
# ship). Gates skip only when no bundle output exists at all; anything
# built must pass every gate. PowerShell twin of the tail of build.sh.
Write-Host "==> [build] artifact manifest + release gates"
$bundleDir = Join-Path $RootDir 'src-tauri\target\release\bundle'
$sizeLimitBytes = 15 * 1024 * 1024
$fail = 0

if (-not (Test-Path $bundleDir)) {
    Write-Host "    no bundle output at src-tauri/target/release/bundle - gates skipped"
} else {
    $version = (Get-Content (Join-Path $RootDir 'package.json') -Raw | ConvertFrom-Json).version
    $expectedNsis = "LumiCatch_${version}_x64-setup.exe"
    $expectedDmgAarch64 = "LumiCatch_${version}_aarch64.dmg"
    $expectedDmgX64 = "LumiCatch_${version}_x64.dmg"
    $buildPlatform = if ([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) { 'windows' } else {
        $uname = & uname -s 2>$null
        if ($uname -eq 'Darwin') { 'macos' } else { 'other' }
    }

    # 1) existence + naming convention (release-process.md 制品命名规范):
    #    the current platform's installer must exist, and every installer
    #    file in the tree must carry one of the expected names (stale
    #    artifacts of other versions fail the gate — clean before releasing).
    if ($buildPlatform -eq 'windows') {
        if (-not (Test-Path (Join-Path $bundleDir "nsis\$expectedNsis"))) {
            Write-Host "    FAILED: expected NSIS installer '$expectedNsis' not found under bundle/nsis/"
            $fail = 1
        }
    } elseif ($buildPlatform -eq 'macos') {
        $dmgFound = 0
        foreach ($n in @($expectedDmgAarch64, $expectedDmgX64)) {
            if (Test-Path (Join-Path $bundleDir "dmg\$n")) { $dmgFound = 1 }
        }
        if ($dmgFound -eq 0) {
            Write-Host "    FAILED: expected DMG '$expectedDmgAarch64' or '$expectedDmgX64' not found under bundle/dmg/"
            $fail = 1
        }
    }

    # 2) manifest + NFR-RES-01 size gate (< 15 MiB per installer).
    $installers = @(Get-ChildItem -Path $bundleDir -Recurse -File -Include *.exe, *.dmg -ErrorAction SilentlyContinue)
    foreach ($f in $installers) {
        if ($f.Name -notin @($expectedNsis, $expectedDmgAarch64, $expectedDmgX64)) {
            Write-Host "    FAILED: naming convention - unexpected artifact name '$($f.Name)' (expected one of: $expectedNsis / $expectedDmgAarch64 / $expectedDmgX64)"
            $fail = 1
        }
        $sizeMib = [math]::Round($f.Length / 1MB, 2)
        Write-Host ("    {0}  {1} MiB ({2} bytes)" -f $f.FullName.Substring($RootDir.Length + 1), $sizeMib, $f.Length)
        if ($f.Length -ge $sizeLimitBytes) {
            Write-Host "    FAILED: NFR-RES-01 - $($f.Name) is $sizeMib MiB, the limit is 15 MiB"
            $fail = 1
        }
    }

    # 3) release secret gate: no `.secrets` entries and no `*.seed` entries.
    #    -Force is required for hidden entries such as .secrets/.
    $secretHits = @(Get-ChildItem -Path $bundleDir -Recurse -Force |
        Where-Object { $_.Name -eq '.secrets' -or $_.Name -like '*.seed' })
    foreach ($s in $secretHits) {
        Write-Host "    FAILED: release secret gate - forbidden entry in the bundle tree: $($s.FullName.Substring($RootDir.Length + 1))"
        $fail = 1
    }
}

if ($fail -ne 0) {
    Write-Host "==> [build] artifact gates FAILED"
    exit 1
}
Write-Host "==> [build] artifact gates passed"
exit 0
