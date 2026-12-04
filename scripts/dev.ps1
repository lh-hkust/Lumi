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
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = (Resolve-Path (Join-Path $ScriptDir '..')).Path

Write-Host "==> [dev] starting tauri dev (main window 960x640, min 800x560)"
Set-Location $RootDir
pnpm tauri dev
exit $LASTEXITCODE
