#Requires -Version 5.1
<#
.SYNOPSIS
LumiCatch i18n gate (T 0.7): locale key parity + hardcoded-text scan.

.DESCRIPTION
PowerShell twin of scripts/check-i18n.sh - a thin wrapper so Windows
PowerShell callers invoke it uniformly; scripts/check.ps1 adopts this
gate into its full chain. The logic lives in check-i18n.mjs (plain
Node 18+, no npm dependencies).

.USAGE
powershell -File scripts/check-i18n.ps1
# (or from PowerShell: ./scripts/check-i18n.ps1)

Split command (run from the repo root):
    node scripts/check-i18n.mjs
#>
[CmdletBinding()]
param(
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$RemainingArgs
)

$ErrorActionPreference = 'Stop'
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path

& node (Join-Path $ScriptDir 'check-i18n.mjs') @RemainingArgs
exit $LASTEXITCODE
