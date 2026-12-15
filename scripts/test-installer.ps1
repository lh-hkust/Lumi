#Requires -Version 5.1
<#
.SYNOPSIS
LumiCatch installer L5 walk: silent install -> launch -> uninstall (keep
data) -> reinstall -> uninstall (delete data) with directory assertions.

.DESCRIPTION
Windows-only NSIS verification (T 4.3 / FR-SH-04). Runs the real, built
setup exe end to end in an isolated sandbox and asserts:

  - silent install to a custom directory (/S /D=<dir>) installs the app
    (lumicatch.exe + uninstall.exe) with no .secrets / *.seed entries in
    the installed tree (the dev activation seed must never ship);
  - the installed app launches (best effort - skipped when another
    lumicatch.exe is already running on the machine);
  - a silent uninstall KEEPS the data directory (default keep): the
    library-root marker inside the redirected data root survives;
  - a reinstall to the same directory works (install -> uninstall ->
    reinstall matrix);
  - a silent uninstall with /DELETEDATA deletes exactly the listed data
    root (the LUMICATCH_DATA_DIR redirect isolates the real %APPDATA%
    tree - that redirect mirrors app::resolve_data_dir and the
    nsis-hooks.nsh redirect lane), while the real
    %APPDATA%\com.lumicatch.app and %LOCALAPPDATA%\com.lumicatch.app are
    untouched;
  - pre-existing LumiCatch install state on this machine (the registry
    uninstall key, install-location bookkeeping key, and any shortcuts)
    is snapshotted before the walk and restored after it, so the walk is
    net-zero on machines that carry a real installation.

The script refuses to run while any lumicatch.exe process is live (it
would block the single-instance launch and the uninstaller's
running-app check, and it may be another worker's test instance).

.USAGE
powershell -ExecutionPolicy Bypass -File scripts/test-installer.ps1 [-Setup <path>] [-KeepTemp]

    -Setup     Path to the built setup exe; defaults to the newest
               LumiCatch_*_x64-setup.exe under src-tauri/target/release/bundle/nsis.
    -KeepTemp  Keep the sandbox directory (for debugging).

Split commands this script automates (each an NSIS convention):
    <setup> /S /D=<dir>                            # silent install to a custom dir
    <dir>\uninstall.exe /S _?=<dir>                # silent uninstall, data kept
    <dir>\uninstall.exe /S /DELETEDATA _?=<dir>     # silent uninstall, data deleted
#>
[CmdletBinding()]
param(
    [string]$Setup,
    [switch]$KeepTemp
)

$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = (Resolve-Path (Join-Path $ScriptDir '..')).Path

# --- assertion bookkeeping ---------------------------------------------------
$script:PassCount = 0
$script:FailCount = 0
function Write-Pass([string]$Name) {
    $script:PassCount++
    Write-Host ("    PASS  {0}" -f $Name)
}
function Write-Fail([string]$Name, [string]$Why) {
    $script:FailCount++
    Write-Host ("    FAIL  {0} - {1}" -f $Name, $Why)
}
function Assert-True([bool]$Condition, [string]$Name, [string]$Why) {
    if ($Condition) { Write-Pass $Name } else { Write-Fail $Name $Why }
}

# Runs reg.exe with all output discarded. On Windows PowerShell 5.1 reg.exe
# writes even its success message to stderr, and with $ErrorActionPreference
# 'Stop' plus a 2>$null redirect that stderr text becomes a terminating
# NativeCommandError - so relax EAP around the call (reg import/export still
# set the process exit code; a failure surfaces through the walk's asserts).
function Invoke-RegSafe([string[]]$RegArgs) {
    $previousEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        & reg.exe @RegArgs *> $null
    } finally {
        $ErrorActionPreference = $previousEap
    }
}

# --- locate the setup exe ----------------------------------------------------
if (-not $Setup) {
    $nsisDir = Join-Path $RootDir 'src-tauri\target\release\bundle\nsis'
    if (Test-Path $nsisDir) {
        $found = @(Get-ChildItem -Path $nsisDir -Filter 'LumiCatch_*_x64-setup.exe' -File |
            Sort-Object LastWriteTime -Descending)
        if ($found.Count -gt 0) { $Setup = $found[0].FullName }
    }
}
if (-not $Setup -or -not (Test-Path $Setup)) {
    Write-Host "    setup exe not found. Build it first (./scripts/build.sh) or pass -Setup <path>."
    exit 1
}
$Setup = (Resolve-Path $Setup).Path
$AppName = Split-Path $Setup -Leaf
$AppVersion = if ($AppName -match '^LumiCatch_(\d+\.\d+\.\d+)_x64-setup\.exe$') { $Matches[1] } else { '' }
if (-not $AppVersion) {
    Write-Host "    setup name '$AppName' does not follow the release-process.md naming convention (LumiCatch_<version>_x64-setup.exe)."
    exit 1
}

# --- sandbox -----------------------------------------------------------------
$Stamp = Get-Date -Format 'yyyyMMdd-HHmmss'
$Scratch = Join-Path ([IO.Path]::GetTempPath()) "LumiCatch-installer-test-$Stamp"
$InstallDir = Join-Path $Scratch 'install'
$DataRoot = Join-Path $Scratch 'appdata'
$StateBackup = Join-Path $Scratch 'state-backup'
$RealAppData = Join-Path $env:APPDATA 'com.lumicatch.app'
$RealLocalAppData = Join-Path $env:LOCALAPPDATA 'com.lumicatch.app'
$UninstKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\LumiCatch'
$ManuKey = 'HKCU:\Software\LumiCatch\LumiCatch'
$UninstKeyReg = 'HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\LumiCatch'
$ManuKeyReg = 'HKCU\Software\LumiCatch\LumiCatch'
$DesktopLink = Join-Path ([Environment]::GetFolderPath('Desktop')) 'LumiCatch.lnk'
$StartMenuLink = Join-Path ([Environment]::GetFolderPath('Programs')) 'LumiCatch.lnk'

Write-Host "==> [installer-test] setup   : $Setup"
Write-Host "==> [installer-test] version : $AppVersion"
Write-Host "==> [installer-test] sandbox : $Scratch"

# --- preflight guard: never run over a live lumicatch.exe -------------------
Write-Host "==> [installer-test] preflight guard"
if (@(Get-Process -Name lumicatch -ErrorAction SilentlyContinue).Count -gt 0) {
    Write-Host "    a lumicatch.exe process is running - refusing to run (it would block the single-instance launch and the uninstaller's running-app check; it may be another worker's instance)."
    exit 1
}
Write-Pass 'no lumicatch.exe process running'

# --- snapshot any pre-existing install state (restored after the walk) ------
New-Item -ItemType Directory -Path $StateBackup -Force | Out-Null
$script:PreUninstKey = Test-Path $UninstKey
$script:PreInstallLocation = ''
if ($script:PreUninstKey) {
    $script:PreInstallLocation = [string](Get-ItemProperty $UninstKey -ErrorAction SilentlyContinue).InstallLocation
    Invoke-RegSafe @('export', $UninstKeyReg, (Join-Path $StateBackup 'uninstall.reg'), '/y')
    Write-Host "    snapshotted pre-existing install state: registry uninstall key (InstallLocation $($script:PreInstallLocation))"
}
$script:PreManuKey = Test-Path $ManuKey
if ($script:PreManuKey) {
    Invoke-RegSafe @('export', $ManuKeyReg, (Join-Path $StateBackup 'manu.reg'), '/y')
    Write-Host '    snapshotted pre-existing install state: install-location bookkeeping key'
}
$script:PreDesktopLink = Test-Path $DesktopLink
if ($script:PreDesktopLink) { Copy-Item $DesktopLink (Join-Path $StateBackup 'desktop.lnk') -Force }
$script:PreStartMenuLink = Test-Path $StartMenuLink
if ($script:PreStartMenuLink) { Copy-Item $StartMenuLink (Join-Path $StateBackup 'startmenu.lnk') -Force }
if ($script:PreDesktopLink -or $script:PreStartMenuLink) {
    Write-Host '    snapshotted pre-existing install state: shortcuts'
} else {
    Write-Host '    no pre-existing install state (net-zero assertions apply)'
}

# Restores the snapshotted pre-existing install state (idempotent; called
# both on the success tail and from the finally block).
$script:StateRestored = $false
function Restore-PreexistingState {
    if ($script:StateRestored) { return }
    $script:StateRestored = $true
    foreach ($regPath in @($UninstKey, $ManuKey)) {
        if (Test-Path $regPath) { Remove-Item -Path $regPath -Recurse -Force -ErrorAction SilentlyContinue }
    }
    if ($script:PreUninstKey) {
        Invoke-RegSafe @('import', (Join-Path $StateBackup 'uninstall.reg'))
    }
    if ($script:PreManuKey) {
        Invoke-RegSafe @('import', (Join-Path $StateBackup 'manu.reg'))
    }
    if ($script:PreDesktopLink) { Copy-Item (Join-Path $StateBackup 'desktop.lnk') $DesktopLink -Force }
    if ($script:PreStartMenuLink) { Copy-Item (Join-Path $StateBackup 'startmenu.lnk') $StartMenuLink -Force }
    # Drop a bookkeeping key the walk may have left when no pre-walk state existed
    # (upstream NSIS ties it to the delete-data choice; it is not user data).
    if (-not $script:PreManuKey -and (Test-Path $ManuKey)) {
        Remove-Item -Path $ManuKey -Recurse -Force
        $manuParent = Split-Path $ManuKey
        if ((Test-Path $manuParent) -and -not (Get-ChildItem $manuParent)) { Remove-Item $manuParent -Force }
        Write-Host '    NOTE  removed the NSIS install-location bookkeeping key (no pre-walk state; upstream ties it to the delete-data choice)'
    }
}

# --- sandbox data root (the app's own LUMICATCH_DATA_DIR redirect) -----------
New-Item -ItemType Directory -Path (Join-Path $DataRoot 'logs') -Force | Out-Null
New-Item -ItemType Directory -Path (Join-Path $DataRoot 'collections') -Force | Out-Null
Set-Content -Path (Join-Path $DataRoot 'collections\library-root-marker.txt') -Value 'lumicatch installer walk - library root marker' -Encoding ASCII
Set-Content -Path (Join-Path $DataRoot 'logs\uninstall-walk-marker.log') -Value 'lumicatch installer walk - log marker' -Encoding ASCII

$OldDataDirEnv = $env:LUMICATCH_DATA_DIR
$env:LUMICATCH_DATA_DIR = $DataRoot

# Waits until no lumicatch.exe is running (up to $TimeoutSeconds). Returns
# $true when the machine is free. Both the NSIS installer and uninstaller
# abort while a lumicatch.exe is live (CheckIfAppIsRunning, exit code 2 in
# silent mode), and a shared dev machine can carry another worker's
# transient test instance at any moment.
function Wait-LumiProcessFree([int]$TimeoutSeconds = 120) {
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while ((Get-Date) -lt $deadline) {
        if (@(Get-Process -Name lumicatch -ErrorAction SilentlyContinue).Count -eq 0) { return $true }
        Start-Sleep -Seconds 3
    }
    return (@(Get-Process -Name lumicatch -ErrorAction SilentlyContinue).Count -eq 0)
}

function Invoke-InstallerExe([string]$Path, [string]$Arguments, [string]$StepName) {
    # A single ArgumentList string is passed verbatim; /D= and _?= take the
    # remainder of the command line, so unquoted paths with spaces still work.
    # Both the installer and the uninstaller abort (exit 2) while any
    # lumicatch.exe is running (another worker's transient test instance can
    # appear mid-walk), and the corporate endpoint security on this machine
    # intermittently blocks a freshly-written exe's NSIS self-extraction the
    # same way - so wait for the machine to be process-free first, and retry
    # a failed invocation up to twice with a growing backoff (30s, 60s). The
    # installer's and uninstaller's operations are idempotent, so a retry
    # after a partial run is safe.
    if (-not (Wait-LumiProcessFree)) {
        throw "$StepName skipped: a lumicatch.exe process is still running (another worker's instance)"
    }
    $p = Start-Process -FilePath $Path -ArgumentList $Arguments -Wait -PassThru
    $code = if ($null -eq $p) { -1 } else { $p.ExitCode }
    $attempt = 0
    while ($code -ne 0 -and $attempt -lt 4) {
        $backoff = 30 * ($attempt + 1)
        Write-Host ("    {0} failed with exit code {1} - waiting {2}s, then retrying (attempt {3}/4)" -f $StepName, $code, $backoff, ($attempt + 1))
        Start-Sleep -Seconds $backoff
        if (-not (Wait-LumiProcessFree)) {
            throw "$StepName retry blocked: a lumicatch.exe process is still running"
        }
        $p = Start-Process -FilePath $Path -ArgumentList $Arguments -Wait -PassThru
        $code = if ($null -eq $p) { -1 } else { $p.ExitCode }
        $attempt++
    }
    if ($code -ne 0) {
        throw "$StepName failed with exit code $code (after $attempt retries)"
    }
}

try {
    # --- 1) silent install to a custom directory (/S /D=) -------------------
    Write-Host "==> [installer-test] 1/5 silent install to a custom directory (/S /D=)"
    New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null
    Invoke-InstallerExe $Setup "/S /D=$InstallDir" 'silent install'
    Write-Pass 'silent install exit code 0'

    Assert-True (Test-Path (Join-Path $InstallDir 'lumicatch.exe')) 'installed tree content: lumicatch.exe' 'lumicatch.exe missing after silent install'
    Assert-True (Test-Path (Join-Path $InstallDir 'uninstall.exe')) 'installed tree content: uninstall.exe' 'uninstall.exe missing after silent install'
    # T4.3 defect fix (user report): the windows-gnu build dynamically links
    # WebView2Loader.dll (webview2-com-sys lib.rs links WebView2Loader.dll on
    # non-msvc targets), and the npm prebuilt tauri CLI cannot detect the gnu
    # host (its cfg!-based target_triple is msvc) so the bundler never packs
    # the DLL - the installed app then dies with 0xC0000135 / the
    # "找不到 WebView2Loader.dll" dialog. The config now bundles it next to
    # the exe; assert every runtime file per file.
    Assert-True (Test-Path (Join-Path $InstallDir 'WebView2Loader.dll')) 'installed tree content: WebView2Loader.dll (next to the exe)' 'WebView2Loader.dll missing from the installed tree (user-reported defect regression)'
    Assert-True (Test-Path (Join-Path $InstallDir '_up_\sign_config.toml')) 'installed tree content: _up_\sign_config.toml' 'sign_config.toml missing from the installed tree'

    $secretHits = @(Get-ChildItem -Path $InstallDir -Recurse -Force -ErrorAction SilentlyContinue |
        Where-Object { $_.Name -eq '.secrets' -or $_.Name -like '*.seed' })
    Assert-True ($secretHits.Count -eq 0) 'installed tree has no .secrets / *.seed entries' `
        ('found: ' + (($secretHits | ForEach-Object { $_.FullName }) -join ', '))

    Assert-True (Test-Path $DesktopLink) 'desktop shortcut created (silent install)' 'desktop LumiCatch.lnk not created'
    Assert-True (Test-Path $StartMenuLink) 'start menu shortcut created (silent install)' 'start menu LumiCatch.lnk not created'

    # --- 2) launch the installed app (real-startup evidence, clean environment) --
    # The 6-seconds-alive check once passed the DLL-missing defect: the native
    # "找不到 WebView2Loader.dll" error dialog keeps the process alive, so
    # aliveness cannot tell a running app from a dialog waiting for a click.
    # The launch now must prove the app actually came up, from a clean
    # environment (a minimal PATH, so no dev-tree DLL pollution can hide a
    # missing runtime file):
    #   * the main window exists with the product title (an error dialog
    #     instead - e.g. "lumicatch.exe - 系统错误" - is a hard FAIL), and
    #   * the app's own log file (under the redirected data root) was written
    #     - the tracing layer initializes inside the Tauri setup callback,
    #     so a non-empty log means the app core ran.
    # The WebView2 child-process chain is recorded as supporting evidence.
    Write-Host "==> [installer-test] 2/5 launch installed app (real-startup evidence, minimal PATH)"
    $launchOk = $false
    $launchAttempts = 0
    $lastTitle = ''
    $lastLogWritten = $false
    while (-not $launchOk -and $launchAttempts -le 4) {
        if ($launchAttempts -gt 0) {
            Write-Host ("    launch attempt did not reach a running main window (title '{0}', log written: {1}) - waiting {2}s, then retrying (attempt {3}/4)" -f $lastTitle, $lastLogWritten, (30 * $launchAttempts), $launchAttempts)
            Start-Sleep -Seconds (30 * $launchAttempts)
            # L4 rounds 1/3/4 (2026-12-15, three full release-ladder rounds
            # of evidence): the prior attempt's process can still be running
            # when its window just missed the sample below. Stop THIS test's
            # own prior instance - scoped to its PID, never by process name:
            # a name-wide kill could take out another worker's transient
            # instance on this shared machine (the preflight guard only
            # guarantees the machine was process-free at the walk's START,
            # not that it stays that way). The leftover own instance is
            # exactly what aborted the uninstall guard below (the
            # launch-retry self-defeat).
            if ($app -and -not $app.HasExited) {
                Stop-Process -Id $app.Id -Force -ErrorAction SilentlyContinue
                Start-Sleep -Seconds 2
            }
        }
        $savedPath = $env:PATH
        $env:PATH = "$env:SystemRoot\System32;$env:SystemRoot"
        $app = Start-Process -FilePath (Join-Path $InstallDir 'lumicatch.exe') -PassThru
        $env:PATH = $savedPath
        # L4 round 4 evidence: a single 8s sample races the webview's async
        # readiness - the window title and the first flushed log bytes can
        # land just past the sample (round 4 saw both good only moments
        # after the sample missed, on a machine the webview demonstrably
        # initializes on). Poll the condition for up to 30s, sampling every
        # 2s; an error-dialog title fails fast into the retry ladder below.
        $pollDeadline = (Get-Date).AddSeconds(30)
        $lastTitle = ''
        $lastLogWritten = $false
        while (-not $app.HasExited -and (Get-Date) -lt $pollDeadline) {
            $proc = Get-Process -Id $app.Id -ErrorAction SilentlyContinue
            $lastTitle = if ($proc) { [string]$proc.MainWindowTitle } else { '' }
            $logFiles = @(Get-ChildItem -Path (Join-Path $DataRoot 'logs') -Filter 'app-*.log' -ErrorAction SilentlyContinue)
            $lastLogWritten = ($logFiles.Count -gt 0) -and (($logFiles | Measure-Object -Property Length -Sum).Sum -gt 0)
            if ($lastTitle -match '错误|系统错误|Error') { break }
            if (($lastTitle -eq '拾光 LumiCatch') -and $lastLogWritten) { break }
            Start-Sleep -Seconds 2
        }
        if ($app.HasExited) {
            if (@(Get-Process -Name lumicatch -ErrorAction SilentlyContinue).Count -gt 0) {
                Write-Host '    SKIP  launch check - another lumicatch.exe appeared while the test ran (single-instance)'
                $launchAttempts = 99   # skip: single-instance interference, not a launch failure
            } else {
                $lastTitle = '<exited: ' + $app.ExitCode + '>'
                $launchAttempts++
            }
        } else {
            $proc = Get-Process -Id $app.Id -ErrorAction SilentlyContinue
            $lastTitle = if ($proc) { [string]$proc.MainWindowTitle } else { '' }
            $logFiles = @(Get-ChildItem -Path (Join-Path $DataRoot 'logs') -Filter 'app-*.log' -ErrorAction SilentlyContinue)
            $lastLogWritten = ($logFiles.Count -gt 0) -and (($logFiles | Measure-Object -Property Length -Sum).Sum -gt 0)
            if ($lastTitle -match '错误|系统错误|Error') {
                # a native error dialog (e.g. a missing-DLL box) hosting the process
                $launchAttempts++
            } elseif (($lastTitle -eq '拾光 LumiCatch') -and $lastLogWritten) {
                $webviewChildren = @(Get-CimInstance Win32_Process -Filter "Name='msedgewebview2.exe'" -ErrorAction SilentlyContinue |
                    Where-Object { $_.CommandLine -like '*--webview-exe-name=lumicatch.exe*' })
                Write-Host ("    launch evidence: main window '{0}', app log written ({1} bytes), WebView2 child processes: {2}" -f $lastTitle, (($logFiles | Measure-Object -Property Length -Sum).Sum), $webviewChildren.Count)
                Write-Pass 'installed app reaches a running main window and writes its log (real startup, minimal PATH)'
                Stop-Process -Id $app.Id -Force
                Wait-Process -Id $app.Id -Timeout 15 -ErrorAction SilentlyContinue
                $launchOk = $true
            } else {
                $launchAttempts++
            }
        }
    }
    if (-not $launchOk -and $launchAttempts -lt 99) {
        Write-Fail 'installed app reaches a running main window and writes its log' ("last attempt after 4 retries: window title '$lastTitle', app log written: $lastLogWritten (expected title '拾光 LumiCatch' with a written log)")
    }

    # Snapshot the real data dirs AFTER the launch (a launch may create the
    # WebView cache dir) - the uninstalls must not change this existence state.
    $RealAppDataBefore = Test-Path $RealAppData
    $RealLocalAppDataBefore = Test-Path $RealLocalAppData

    # --- 3) silent uninstall, data KEPT (default) ----------------------------
    Write-Host "==> [installer-test] 3/5 silent uninstall - data kept (default)"
    Invoke-InstallerExe (Join-Path $InstallDir 'uninstall.exe') "/S _?=$InstallDir" 'silent uninstall (keep data)'
    Write-Pass 'silent uninstall exit code 0 (keep branch)'

    Assert-True (Test-Path (Join-Path $DataRoot 'collections\library-root-marker.txt')) `
        'keep branch: library root marker survives (library_root not deleted)' 'data root marker deleted by the keep-branch uninstall'
    Assert-True (Test-Path (Join-Path $DataRoot 'logs\uninstall-walk-marker.log')) `
        'keep branch: logs survive' 'logs deleted by the keep-branch uninstall'
    Assert-True (-not (Test-Path (Join-Path $InstallDir 'lumicatch.exe'))) `
        'keep branch: app exe removed from install dir' 'lumicatch.exe still present after uninstall'
    Assert-True (-not (Test-Path $DesktopLink)) 'keep branch: desktop shortcut removed' 'desktop LumiCatch.lnk still present after uninstall'
    Assert-True (-not (Test-Path $StartMenuLink)) 'keep branch: start menu shortcut removed' 'start menu LumiCatch.lnk still present after uninstall'
    Assert-True (-not (Test-Path $UninstKey)) 'keep branch: uninstall registry key removed' 'HKCU uninstall key still present after uninstall'

    # --- 4) reinstall to the same directory (install/uninstall/reinstall) -----
    Write-Host "==> [installer-test] 4/5 silent reinstall to the same directory"
    Invoke-InstallerExe $Setup "/S /D=$InstallDir" 'silent reinstall'
    Write-Pass 'silent reinstall exit code 0'
    Assert-True (Test-Path (Join-Path $InstallDir 'lumicatch.exe')) 'reinstalled app present' 'lumicatch.exe missing after reinstall'
    Assert-True (Test-Path (Join-Path $DataRoot 'collections\library-root-marker.txt')) `
        'reinstall does not touch the data root' 'data root marker gone after reinstall'

    # --- 5) silent uninstall with /DELETEDATA (delete branch) ----------------
    Write-Host "==> [installer-test] 5/5 silent uninstall - data deleted (/DELETEDATA)"
    Invoke-InstallerExe (Join-Path $InstallDir 'uninstall.exe') "/S /DELETEDATA _?=$InstallDir" 'silent uninstall (delete data)'
    Write-Pass 'silent uninstall exit code 0 (delete branch)'

    Assert-True (-not (Test-Path $DataRoot)) `
        'delete branch: the listed data root is deleted' 'data root still present after the delete-branch uninstall'
    Assert-True ((Test-Path $RealAppData) -eq $RealAppDataBefore) `
        'delete branch: real %APPDATA%\com.lumicatch.app untouched' 'real APPDATA data dir existence changed'
    Assert-True ((Test-Path $RealLocalAppData) -eq $RealLocalAppDataBefore) `
        'delete branch: real %LOCALAPPDATA%\com.lumicatch.app untouched' 'real LOCALAPPDATA dir existence changed'

    # --- restore the pre-existing install state, then net-zero asserts --------
    Write-Host "==> [installer-test] restore pre-existing install state"
    Restore-PreexistingState
    Assert-True ((Test-Path $UninstKey) -eq $script:PreUninstKey) `
        'net-zero: pre-walk uninstall registry key state restored' 'uninstall key state differs from the pre-walk snapshot'
    if ($script:PreUninstKey) {
        $now = [string](Get-ItemProperty $UninstKey -ErrorAction SilentlyContinue).InstallLocation
        Assert-True ($now -eq $script:PreInstallLocation) `
            'net-zero: pre-walk InstallLocation value restored' "InstallLocation is '$now', snapshot was '$($script:PreInstallLocation)'"
    }
    Assert-True ((Test-Path $DesktopLink) -eq $script:PreDesktopLink) `
        'net-zero: pre-walk desktop shortcut state restored' 'desktop shortcut state differs from the pre-walk snapshot'
    Assert-True ((Test-Path $StartMenuLink) -eq $script:PreStartMenuLink) `
        'net-zero: pre-walk start menu shortcut state restored' 'start menu shortcut state differs from the pre-walk snapshot'
} finally {
    # Restore the environment and the pre-walk system state no matter how the
    # walk ends (Restore-PreexistingState is idempotent).
    if ($null -eq $OldDataDirEnv) { Remove-Item Env:\LUMICATCH_DATA_DIR -ErrorAction SilentlyContinue }
    else { $env:LUMICATCH_DATA_DIR = $OldDataDirEnv }
    Restore-PreexistingState
    if (-not $KeepTemp -and (Test-Path $Scratch)) {
        Remove-Item -Path $Scratch -Recurse -Force -ErrorAction SilentlyContinue
        Write-Host "==> [installer-test] sandbox removed: $Scratch"
    } elseif (Test-Path $Scratch) {
        Write-Host "==> [installer-test] sandbox kept: $Scratch"
    }
}

Write-Host ("==> [installer-test] done: {0} passed, {1} failed" -f $script:PassCount, $script:FailCount)
if ($script:FailCount -gt 0) { exit 1 }
exit 0
