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
            rustup toolchain install 1.98.0) before the build.

Split command (run from the repo root):
    pnpm tauri build

Prerequisites (checked up front; use -Install to auto-install missing
dependencies):
    cargo  - Rust toolchain (this repo pins rustc 1.98; https://rustup.rs)
    pnpm   - frontend package manager (Corepack: `corepack enable`,
             or zero-install: `npx -y pnpm@10.28.2 <command>`)
    node   - required by pnpm and the Vite build
    node_modules/             - frontend dependencies
    node_modules/.bin/tauri   - Tauri CLI (@tauri-apps/cli in devDependencies)
    Rust toolchain 1.98.0     - verified via `rustup toolchain list` when rustup is present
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
# hard dependency: without sccache the build is unchanged. Escape hatch:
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

# --- Tauri npm/crate line parity --------------------------------------
# Tauri aborts the build when the npm packages and the Rust crate disagree
# on major.minor ("version mismatched Tauri packages"). A stale
# node_modules/ left over from a crate bump produces exactly that, and the
# error only surfaces mid-build. Detect it in preflight instead so
# -Install repairs it and a plain run fails fast with the exact command.
function Get-MajorMinor {
    param([string]$Version)
    if ([string]::IsNullOrWhiteSpace($Version)) { return '' }
    $parts = $Version.Split('.')
    if ($parts.Length -lt 2) { return $Version }
    return "$($parts[0]).$($parts[1])"
}

function Get-TauriParity {
    param([string]$Root)
    $lock = Join-Path $Root 'src-tauri\Cargo.lock'
    $apiPkg = Join-Path $Root 'node_modules\@tauri-apps\api\package.json'
    $cliPkg = Join-Path $Root 'node_modules\@tauri-apps\cli\package.json'
    if (-not (Test-Path $lock) -or -not (Test-Path $apiPkg) -or -not (Test-Path $cliPkg)) {
        return $null
    }
    $raw = Get-Content $lock -Raw
    $crate = ''
    if ($raw -match '(?ms)^\[\[package\]\]\s*\r?\nname = "tauri"\r?\nversion = "([^"]+)"') {
        $crate = $Matches[1]
    }
    if ([string]::IsNullOrWhiteSpace($crate)) { return $null }
    $api = (Get-Content $apiPkg -Raw | ConvertFrom-Json).version
    $cli = (Get-Content $cliPkg -Raw | ConvertFrom-Json).version
    return [pscustomobject]@{ Crate = $crate; Api = $api; Cli = $cli }
}

# --- build-environment bootstrap (MSVC / MinGW) ------------------------
# rust-toolchain.toml pins the channel but not the host triple, and neither
# linker environment is guaranteed when the script is launched from a bare
# shell. Prepare the session in place so the build behaves the same on an
# MSVC and on a MinGW host:
#   * MSVC host: import vcvars64.bat (PATH/INCLUDE/LIB) when link.exe is
#     missing, so Visual Studio need not be opened first.
#   * MinGW host: put a dlltool-bearing bin dir on PATH — rustup's
#     rust-mingw component first, then common system MinGW installs.
function Import-VcVars {
    param([string]$Arch = '64')
    if (Get-Command link.exe -ErrorAction SilentlyContinue) { return $true }
    $vswhere = "${env:ProgramFiles(x86)}\Microsoft Visual Studio\Installer\vswhere.exe"
    if (-not (Test-Path $vswhere)) {
        $vswhere = "${env:ProgramFiles}\Microsoft Visual Studio\Installer\vswhere.exe"
    }
    if (-not (Test-Path $vswhere)) { return $false }
    $install = (& $vswhere -latest -products * `
        -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 `
        -property installationPath 2>$null) | Select-Object -First 1
    if (-not $install) {
        $install = (& $vswhere -latest -property installationPath 2>$null) | Select-Object -First 1
    }
    if (-not $install) { return $false }
    $vcvars = Join-Path $install "VC\Auxiliary\Build\vcvars$Arch.bat"
    if (-not (Test-Path $vcvars)) { return $false }
    $dump = & cmd.exe /c "`"$vcvars`" >nul 2>&1 && set"
    if (-not $dump) { return $false }
    foreach ($line in $dump) {
        if ($line -match '^([A-Za-z_][A-Za-z0-9_]*)=(.*)$') {
            $name = $Matches[1]
            $value = $Matches[2]
            if ($name -in @('PROMPT', 'CMDCMDLINE', 'COMSPEC', 'CMDEXTVERSION', 'ERRORLEVEL')) { continue }
            Set-Item -Path "Env:$name" -Value $value
        }
    }
    return [bool](Get-Command link.exe -ErrorAction SilentlyContinue)
}

function Add-MinGWToPath {
    $candidates = @()
    $rustupHome = if ($env:RUSTUP_HOME) { $env:RUSTUP_HOME } else { Join-Path $env:USERPROFILE '.rustup' }
    $toolchains = Join-Path $rustupHome 'toolchains'
    if (Test-Path $toolchains) {
        $candidates += Get-ChildItem -Path $toolchains -Directory -ErrorAction SilentlyContinue |
            ForEach-Object { Join-Path $_.FullName 'lib\rustlib\x86_64-pc-windows-gnu\bin' }
    }
    $candidates += @(
        'C:\msys64\mingw64\bin',
        'C:\msys64\ucrt64\bin',
        'C:\msys64\clang64\bin',
        'C:\msys64\usr\bin',
        'C:\ProgramData\mingw64\mingw64\bin',
        'C:\ProgramData\chocolatey\bin'
    )
    foreach ($dir in $candidates) {
        if (Test-Path (Join-Path $dir 'dlltool.exe')) {
            if ($env:PATH -notlike "*$dir*") {
                $env:PATH = "$dir;$env:PATH"
                Write-Host "    [toolchain] added '$dir' to PATH for dlltool"
            }
            return $true
        }
    }
    return $false
}

Write-Host "==> [build] preflight"

# cargo — always required
if (-not (Get-Command cargo -ErrorAction SilentlyContinue)) {
    Write-Host "    cargo not found. Install the Rust toolchain (rustup; this repo pins rustc 1.98) and retry."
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

# Tauri npm/crate parity — a stale node_modules/ (an older @tauri-apps/api
# left behind by a crate bump) passes the existence check above but fails
# the build with the version-mismatch overlay, so treat it as a missing
# install and let -Install run pnpm install.
$Parity = Get-TauriParity -Root $RootDir
if ($null -ne $Parity) {
    $crateLine = Get-MajorMinor $Parity.Crate
    $apiLine = Get-MajorMinor $Parity.Api
    $cliLine = Get-MajorMinor $Parity.Cli
    if ($crateLine -ne $apiLine -or $crateLine -ne $cliLine) {
        Write-Host "    Tauri version mismatch: crate $($Parity.Crate), @tauri-apps/api $($Parity.Api), @tauri-apps/cli $($Parity.Cli)."
        Write-Host "    node_modules/ is stale against pnpm-lock.yaml; the npm packages must share the crate's major.minor."
        $NeedInstall = $true
    }
}

# Rust toolchain 1.98.0 (only checked when rustup is present)
$NeedToolchain = $false
if (Get-Command rustup -ErrorAction SilentlyContinue) {
    $toolchains = (rustup toolchain list 2>$null) -join "`n"
    if ($toolchains -notmatch '1\.98\.0') {
        Write-Host "    Rust toolchain 1.98.0 not installed. Run 'rustup toolchain install 1.98.0' first."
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
            if (Add-MinGWToPath) {
                Write-Host "    [toolchain] dlltool resolved from the MinGW bin dir above."
            } else {
                Write-Host "    WARNING: dlltool not found on PATH. MinGW (gnu) builds need it."
                Write-Host "    If the build fails with 'dlltool not found', either:"
                Write-Host "      (1) Add MinGW bin/ to PATH"
                Write-Host "      (2) Switch to MSVC: 'rustup default 1.98.0-x86_64-pc-windows-msvc'"
                Write-Host "    Or run this script with -Install to auto-switch to MSVC."
                $NeedMSwitch = $true
            }
        }
    } elseif ($HostTriple -match 'windows-msvc') {
        # MSVC host — verify the MSVC linker or VS Build Tools are reachable
        if (-not (Get-Command link.exe -ErrorAction SilentlyContinue) -and
            -not (Get-Command cl.exe -ErrorAction SilentlyContinue)) {
            if (Import-VcVars) {
                Write-Host "    [toolchain] imported vcvars64 (PATH/INCLUDE/LIB) for the MSVC linker."
            } else {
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
            Write-Host "    -Install: running rustup toolchain install 1.98.0 …"
            rustup toolchain install 1.98.0
        }
        # Re-check tauri CLI after install
        if (-not (Test-Path (Join-Path $RootDir 'node_modules\.bin\tauri.CMD'))) {
            Write-Host "    tauri CLI still not found after pnpm install. Check @tauri-apps/cli in devDependencies."
            exit 1
        }
        # Re-check parity after install; a mismatch here means the manifest
        # and the crate really disagree (not just a stale node_modules).
        $Parity = Get-TauriParity -Root $RootDir
        if ($null -ne $Parity -and
            ((Get-MajorMinor $Parity.Crate) -ne (Get-MajorMinor $Parity.Api) -or
             (Get-MajorMinor $Parity.Crate) -ne (Get-MajorMinor $Parity.Cli))) {
            Write-Host "    Tauri npm/crate versions still disagree after pnpm install:"
            Write-Host "      crate $($Parity.Crate), @tauri-apps/api $($Parity.Api), @tauri-apps/cli $($Parity.Cli)."
            Write-Host "    Align package.json + pnpm-lock.yaml with the crate, then re-run."
            exit 1
        }
        if ($NeedMSwitch) {
            Write-Host "    -Install: switching to MSVC toolchain (x86_64-pc-windows-msvc) …"
            rustup toolchain install 1.98.0-x86_64-pc-windows-msvc
            rustup default 1.98.0-x86_64-pc-windows-msvc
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

# --- T 4.4 / FR-SH-05: the portable zip artifact -------------------------
# PowerShell twin of build.sh's portable step: the release executable,
# the runtime DLL the exe links on a gnu host (the same OUT_DIR source
# tauri.conf.json's resources map uses), the sign config, and the
# portable marker that pins the data directory beside the exe
# (coexistence ruling: 标记优先). tauri's Windows bundler has no zip
# target (2.13.1: msi/nsis only), so the zip is assembled here from the
# same release build.
$fail = 0

Write-Host "==> [build] assembling the portable zip (FR-SH-05)"
function Build-PortableZip {
    $exe = Join-Path $RootDir 'src-tauri\target\release\lumicatch.exe'
    $outDir = Join-Path $RootDir 'src-tauri\target\release\bundle\portable'
    $version = (Get-Content (Join-Path $RootDir 'package.json') -Raw | ConvertFrom-Json).version
    $zipName = "LumiCatch_${version}_x64-portable.zip"
    $zipPath = Join-Path $outDir $zipName
    $sizeLimitBytes = 15 * 1024 * 1024

    if (-not (Test-Path $exe)) {
        Write-Host "    FAILED: portable zip - release executable not found at $($exe.Substring($RootDir.Length + 1))"
        return 1
    }
    # The runtime DLL: same glob the resources map uses (webview2-com-sys
    # build script copies it unconditionally — machine-independent).
    $dll = Get-ChildItem -Path (Join-Path $RootDir 'src-tauri\target\release\build') `
        -Recurse -Filter 'WebView2Loader.dll' -ErrorAction SilentlyContinue |
        Where-Object { $_.DirectoryName -match 'webview2-com-sys-.*\\out\\x64$' } |
        Select-Object -First 1
    if ($null -eq $dll) {
        Write-Host "    FAILED: portable zip - WebView2Loader.dll not found under target/release/build (webview2-com-sys out dir)"
        return 1
    }

    if (Test-Path $outDir) { Remove-Item -Recurse -Force $outDir }
    New-Item -ItemType Directory -Path (Join-Path $outDir 'portable_root') -Force | Out-Null
    Copy-Item $exe (Join-Path $outDir 'portable_root\lumicatch.exe')
    Copy-Item $dll.FullName (Join-Path $outDir 'portable_root\WebView2Loader.dll')
    Copy-Item (Join-Path $RootDir 'sign_config.toml') (Join-Path $outDir 'portable_root\sign_config.toml')
    # The portable marker: presence-only semantics (content never read by
    # the app); the shipped copy carries a short explanation.
    $markerText = 'LumiCatch portable marker. Keep this file beside lumicatch.exe: it pins the data directory next to the program (FR-SH-05). Deleting it turns this copy into an installed-layout copy.'
    # The trailing newline keeps this byte-identical with build.sh's
    # printf '...\n' marker (182 bytes) — the two entry points lay down
    # the same file.
    Set-Content -Path (Join-Path $outDir 'portable_root\portable.marker') -Value "$markerText`n" -NoNewline

    Push-Location (Join-Path $outDir 'portable_root')
    try {
        Compress-Archive -Path 'lumicatch.exe', 'WebView2Loader.dll', 'sign_config.toml', 'portable.marker' `
            -DestinationPath $zipPath -Force
    } finally {
        Pop-Location
    }
    Remove-Item -Recurse -Force (Join-Path $outDir 'portable_root')

    if (-not (Test-Path $zipPath)) {
        Write-Host "    FAILED: portable zip - the archive step failed"
        return 1
    }
    $sizeBytes = (Get-Item $zipPath).Length
    Write-Host ("    {0}  {1} bytes" -f $zipPath.Substring($RootDir.Length + 1), $sizeBytes)
    if ($sizeBytes -ge $sizeLimitBytes) {
        Write-Host "    FAILED: NFR-RES-01 - the portable zip is over the 15 MiB limit"
        return 1
    }
    return 0
}

# The portable zip is a Windows-only artifact (the exe and the gnu-host
# runtime DLL are Windows binaries; a macOS portable edition is not in
# the spec — see record.md's ASSUMPTION ledger). The guard below uses
# the same platform detection the artifact-gates section uses (line ~277
# in this file): skip on macOS/Linux, build on Windows. Without it the
# step would fail the whole script on a macOS release build (no
# lumicatch.exe exists there — T 4.10's macOS gate would break).
$portableBuildPlatform = if ([Environment]::OSVersion.Platform -eq [PlatformID]::Win32NT) { 'windows' } else {
    $uname = & uname -s 2>$null
    if ($uname -eq 'Darwin') { 'macos' } else { 'other' }
}
$portable = 0
if ($portableBuildPlatform -eq 'windows') {
    $portable = Build-PortableZip
} else {
    Write-Host "    portable zip skipped (Windows-only artifact; this is $portableBuildPlatform)"
}
if ($portable -ne 0) { $fail = 1 }

# --- T 4.3 / FR-SH-04: artifact manifest + release gates -----------------
# release-process.md 制品命名规范 + NFR-RES-01 size gate (each installer
# < 15 MiB) + the release secret gate (no `.secrets` entry and no `*.seed`
# entry anywhere under the bundle tree — the dev activation seed must never
# ship). Gates skip only when no bundle output exists at all; anything
# built must pass every gate. PowerShell twin of the tail of build.sh.
Write-Host "==> [build] artifact manifest + release gates"
$bundleDir = Join-Path $RootDir 'src-tauri\target\release\bundle'
$sizeLimitBytes = 15 * 1024 * 1024

if (-not (Test-Path $bundleDir)) {
    Write-Host "    no bundle output at src-tauri/target/release/bundle - gates skipped"
} else {
    $version = (Get-Content (Join-Path $RootDir 'package.json') -Raw | ConvertFrom-Json).version
    $expectedNsis = "LumiCatch_${version}_x64-setup.exe"
    $expectedDmgAarch64 = "LumiCatch_${version}_aarch64.dmg"
    $expectedDmgX64 = "LumiCatch_${version}_x64.dmg"
    $expectedPortable = "LumiCatch_${version}_x64-portable.zip"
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
        if (-not (Test-Path (Join-Path $bundleDir "portable\$expectedPortable"))) {
            Write-Host "    FAILED: expected portable zip '$expectedPortable' not found under bundle/portable/"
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
    $installers = @(Get-ChildItem -Path $bundleDir -Recurse -File -Include *.exe, *.dmg, *-portable.zip -ErrorAction SilentlyContinue)
    foreach ($f in $installers) {
        if ($f.Name -notin @($expectedNsis, $expectedDmgAarch64, $expectedDmgX64, $expectedPortable)) {
            Write-Host "    FAILED: naming convention - unexpected artifact name '$($f.Name)' (expected one of: $expectedNsis / $expectedDmgAarch64 / $expectedDmgX64 / $expectedPortable)"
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
