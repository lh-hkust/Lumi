#Requires -Version 5.1
<#
.SYNOPSIS
LumiCatch production build - Phase 0 placeholder.

.DESCRIPTION
PowerShell twin of scripts/build.sh. M4 produces the release
artifacts: NSIS installer (Windows) and DMG (macOS) via
`pnpm tauri build`. Implementation lands with the release milestone;
see docs/explanation/release-process.md.
#>
[CmdletBinding()]
param()

Write-Host "build.ps1 is a placeholder in Phase 0 (T 0.1)."
Write-Host "M4 will produce NSIS / DMG artifacts via: pnpm tauri build"
exit 0
