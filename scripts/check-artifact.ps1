#Requires -Version 5.1
<#
.SYNOPSIS
LumiCatch artifact fake-data gate (audit-r1, Must-4, v2).

.DESCRIPTION
PowerShell twin of scripts/check-artifact.sh - a thin wrapper so Windows
PowerShell callers invoke it uniformly; scripts/check.ps1 adopts this
gate as step 9/9 in its full chain. The logic lives in check-artifact.mjs
(plain Node 18+, no npm dependencies; rule 7b calls cargo only when it is
on PATH).

v3 scans (rules 1/2 frozen from v1, rules 3/4 added by TODO-D-04, rules
5/6/7 added by Phase 6 T 6.2 - FR-MD-02-A2 + A3):
  1. dist/assets/** text scan for fixture.local, sample, mock- (FROZEN)
  2. canonical release exe byte scan for LUMICATCH_DEV_FIXTURES, etc. (FROZEN)
  3. Build entry points (build.sh, build.ps1, tauri.conf.json) zero
     bench-fixture reference assertion (NEW)
  4. Full-tree lumicatch*.exe scan - token-bearing exes only allowed
     in target/debug/** or target-bench/** with bench-manifest.json (NEW)
  5. Desktop lane dist/ free of mobile residue (T 6.1 shell markers,
     *.apk / *.aab / *.so / AndroidManifest.xml)
  6. Android APK/AAB naming scheme + release size lines + release token
     scan (src-tauri/gen/android/app/build/outputs/**)
  7. Desktop-only plugin compile surface: Cargo.toml target table,
     cargo metadata --filter-platform resolve, built liblumicatch_lib.so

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
