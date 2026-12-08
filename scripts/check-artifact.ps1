#Requires -Version 5.1
<#
.SYNOPSIS
LumiCatch artifact fake-data gate (audit-r1, Must-4).

.DESCRIPTION
PowerShell twin of scripts/check-artifact.sh - a thin wrapper so Windows
PowerShell callers invoke it uniformly; scripts/check.ps1 adopts this
gate as step 8/8 in its full chain. The logic lives in check-artifact.mjs
(plain Node 18+, no npm dependencies).

Scans dist/assets/** and the release binary (lumicatch.exe) for forbidden
dev/fake-data tokens: fixture.local, 样例, mock-, LUMICATCH_DEV_FIXTURES,
LUMICATCH_MOCK_LOGIN, mock-sessionid.

.USAGE
powershell -File scripts/check-artifact.ps1
# (or from PowerShell: ./scripts/check-artifact.ps1)

Split command (run from the repo root):
    node scripts/check-artifact.mjs
#>
[CmdletBinding()]
param(
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$RemainingArgs
)

$ErrorActionPreference = 'Stop'
$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path

& node (Join-Path $ScriptDir 'check-artifact.mjs') @RemainingArgs
exit $LASTEXITCODE
