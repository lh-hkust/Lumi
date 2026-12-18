#Requires -Version 5.1
<#
.SYNOPSIS
LumiCatch worktree cleanup helper (T D.5).

.DESCRIPTION
PowerShell twin of scripts/clean-worktrees.sh - same behaviour, same safety
boundary.

Purpose
    Rust debug/test output is the disk hog per worktree:
    <worktree>/src-tauri/target alone is GB-sized (36G measured on this
    repo's main checkout). This script reports that footprint for every
    worktree and, with -Targets, reclaims it for worktrees that have no
    uncommitted changes.

Safety boundary
    * Dry run by default: without -Targets nothing is deleted.
    * -Targets is scoped. Pass -Only <name> to touch a single worktree (its
      .worktrees/ directory name or its branch name - either matches).
      Without -Only the script lists the targets it would delete and asks for
      a typed confirmation; -Yes answers it up front for automation. When
      stdin is not a terminal and -Yes is absent, it refuses and deletes
      nothing (exit 1).
    * Only <worktree>/src-tauri/target is ever removed. Worktree bodies,
      branches, commits, untracked files and the main checkout are never
      touched.
    * A worktree with uncommitted changes is skipped with the reason.
    * -Only with a missing or empty value is a usage error: exit 2 with the
      same one-line message the .sh twin prints. It is never treated as "no
      -Only" -- an empty value on -Targets would silently widen the delete
      scope from one worktree to every clean one.
    * `git worktree remove` stays a manual decision: this script prints the
      command instead of running it.

Manual spot check of one worktree (same measurement):
    du -sh .worktrees/<name>/src-tauri/target

.EXAMPLE
powershell -ExecutionPolicy Bypass -File scripts/clean-worktrees.ps1
    Report only (dry run).

.EXAMPLE
powershell -ExecutionPolicy Bypass -File scripts/clean-worktrees.ps1 -Targets -Only wt-a
    Delete that one worktree's src-tauri/target.

.EXAMPLE
powershell -ExecutionPolicy Bypass -File scripts/clean-worktrees.ps1 -Targets -Yes
    Delete every clean worktree's src-tauri/target without prompting.
#>
# No param() block on purpose (T D.8). PowerShell's binder claims `--only` as
# `-Only` and answers a missing value with a *binder* error -- exit 1, with a
# localized message the script cannot control -- while the .sh twin answers
# exit 2 from its own argument loop. Parsing $args here puts both entry points
# on one code path, so every spelling of the flag answers exit 2 with one
# usage line. The -Targets / -Only / -Yes spellings stay supported (parsed
# below), only the common -Verbose/-ErrorAction parameters are gone: no caller
# or doc used them.
$ErrorActionPreference = 'Stop'
Set-StrictMode -Version 3.0
# Make child-process output (git) decode as UTF-8 where the console allows
# it; ignore consoles that reject the switch.
try { [Console]::OutputEncoding = [System.Text.Encoding]::UTF8 } catch { }

$ScriptDir = Split-Path -Parent $MyInvocation.MyCommand.Path
$RootDir = (Resolve-Path (Join-Path $ScriptDir '..')).Path

function Show-Usage {
    Write-Host @'
LumiCatch worktree cleanup helper.

Usage:
  ./scripts/clean-worktrees.ps1                          report only (dry run)
  ./scripts/clean-worktrees.ps1 -Targets -Only <name>     delete that worktree's
                                                          src-tauri/target
  ./scripts/clean-worktrees.ps1 -Targets -Yes             delete every clean
                                                          worktree's target
  ./scripts/clean-worktrees.ps1 -h|--help                 show this help

-Only <name>  scope -Targets to one worktree, matched against its
              .worktrees/<name> directory name or its branch name
-Yes          answer the confirmation prompt of unscoped -Targets
              (automation); an unscoped run without a terminal refuses

A -Only (or --only) without a value, or with an empty one, is a usage
error: exit 2.

Safety: only src-tauri/target is ever removed, and only for worktrees with
no uncommitted changes. Worktree bodies and branches are never touched.
'@
}

# Both spellings of every flag are accepted (-Targets / --targets), so the two
# entry points read alike; matching is case-insensitive like the .sh's case
# arms. Flags and their values are two tokens, or one with `=`/`:` between.
$Targets = $false
$Only = ''
$Yes = $false
# The one usage-error line both entry points print, byte for byte.
$OnlyNeedsValue = '--only needs a value (usage: --only <name>)'
$argList = @($args)
for ($i = 0; $i -lt $argList.Count; $i++) {
    $a = [string]$argList[$i]
    $lower = $a.ToLowerInvariant()
    if ($lower -eq '-targets' -or $lower -eq '--targets') { $Targets = $true; continue }
    if ($lower -eq '-yes' -or $lower -eq '--yes' -or $lower -eq '-y') { $Yes = $true; continue }
    if ($lower -eq '-h' -or $lower -eq '--help' -or $lower -eq '-help') { Show-Usage; exit 0 }
    if ($lower -eq '-only' -or $lower -eq '--only') {
        # Missing or empty: a usage error (exit 2), never "unscoped" -- see
        # the header note; same message and code as the .sh twin.
        if (($i + 1) -ge $argList.Count -or [string]::IsNullOrEmpty([string]$argList[$i + 1])) {
            [Console]::Error.WriteLine($OnlyNeedsValue)
            exit 2
        }
        $i++
        $Only = [string]$argList[$i]
        continue
    }
    if ($lower.StartsWith('-only=') -or $lower.StartsWith('--only=') -or
        $lower.StartsWith('-only:') -or $lower.StartsWith('--only:')) {
        $value = $a.Substring($a.IndexOfAny([char[]]@('=', ':')) + 1)
        if ([string]::IsNullOrEmpty($value)) {
            [Console]::Error.WriteLine($OnlyNeedsValue)
            exit 2
        }
        $Only = $value
        continue
    }
    [Console]::Error.WriteLine("unknown argument: $a")
    Show-Usage
    exit 2
}

# Human-readable size from a KB count - same thresholds as the .sh twin, so
# both entry points print the same figure for the same tree.
function Format-FromKb {
    param([long]$Kb)
    if ($Kb -ge 1048576) { return ('{0:0.0}G' -f ($Kb / 1048576)) }
    if ($Kb -ge 1024) { return ('{0:0.0}M' -f ($Kb / 1024)) }
    return ('{0}K' -f $Kb)
}

# Recursive sum for one directory, in KB; $null when it does not exist.
function Get-TargetSizeKb {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) { return $null }
    $m = Get-ChildItem -LiteralPath $Path -Recurse -File -Force -ErrorAction SilentlyContinue |
        Measure-Object -Property Length -Sum
    if ($null -eq $m.Sum) { return 0 }
    return [long][math]::Floor($m.Sum / 1KB)
}

# True when the worktree has no uncommitted changes (tracked or untracked).
# @(...) wraps the *command*, not the variable: an empty result is 0 elements
# and a single porcelain line is 1 element. A scalar string's .Count throws
# PropertyNotFoundException under Set-StrictMode 3.0, and @($null).Count is 1,
# so wrapping the call is the only form that is right for both cases.
function Test-WorktreeClean {
    param([string]$Path)
    $statusOut = @(& git -C $Path status --porcelain 2>$null)
    if ($LASTEXITCODE -ne 0) { return $false }
    return ($statusOut.Count -eq 0)
}

# Selected worktrees for -Targets: clean, with a src-tauri/target, and
# matching -Only when it is set.
function Get-Selected {
    $out = @()
    for ($k = 1; $k -lt @($Worktrees).Count; $k++) {
        $wt = $Worktrees[$k]
        $name = Split-Path -Leaf $wt.Path
        if ($Only -and ($name -ne $Only) -and ($wt.Ref -ne $Only)) { continue }
        $target = Join-Path (Join-Path $wt.Path 'src-tauri') 'target'
        if (-not (Test-Path -LiteralPath $target)) { continue }
        if (-not (Test-WorktreeClean -Path $wt.Path)) { continue }
        $out += [pscustomobject]@{ Name = $name; Ref = $wt.Ref; Path = $wt.Path }
    }
    return $out
}

# True when any non-main worktree matches -Only, clean or not: a typo in
# -Only must not silently succeed.
function Test-OnlyMatchAny {
    for ($k = 1; $k -lt @($Worktrees).Count; $k++) {
        $wt = $Worktrees[$k]
        if (((Split-Path -Leaf $wt.Path) -eq $Only) -or ($wt.Ref -eq $Only)) { return $true }
    }
    return $false
}

Write-Host "==> [clean-worktrees] repo root: $RootDir"

# --- stale metadata ---------------------------------------------------
Write-Host "==> [worktree prune]"
& git -C $RootDir worktree prune
$pruneCode = $LASTEXITCODE
if ($pruneCode -ne 0) {
    Write-Host "    failed - not a git repository? (git exit $pruneCode)"
    exit 1
}
Write-Host "    ok"

# --- enumerate worktrees ---------------------------------------------
# `git worktree list --porcelain` emits one block per worktree, the main
# checkout first: "worktree <path>", then "branch refs/heads/<name>" or
# "detached", then "HEAD <sha>".
$porcelain = @(& git -C $RootDir worktree list --porcelain 2>$null)
if ($LASTEXITCODE -ne 0) {
    Write-Host "    git worktree list failed"
    exit 1
}
$Worktrees = @()
$curPath = ''
$curRef = ''
foreach ($line in $porcelain) {
    if ($line -like 'worktree *') {
        if ($curPath) {
            $Worktrees += [pscustomobject]@{
                Path = $curPath
                Ref  = $(if ($curRef) { $curRef } else { 'detached' })
            }
        }
        $curPath = $line.Substring('worktree '.Length).Trim()
        $curRef = ''
    } elseif ($line -like 'branch *') {
        $curRef = $line.Substring('branch '.Length).Trim()
        $curRef = $curRef -replace '^refs/heads/', ''
    } elseif ($line -eq 'detached') {
        $curRef = 'detached'
    }
}
if ($curPath) {
    $Worktrees += [pscustomobject]@{
        Path = $curPath
        Ref  = $(if ($curRef) { $curRef } else { 'detached' })
    }
}

Write-Host "==> [worktrees]"
if (@($Worktrees).Count -le 1) {
    Write-Host "    (none besides the main checkout)"
}

# Index 0 is the main checkout: reported as such, never touched.
$totalKb = 0L
$cleanCount = 0
for ($i = 1; $i -lt @($Worktrees).Count; $i++) {
    $wt = $Worktrees[$i]
    $path = $wt.Path
    $name = Split-Path -Leaf $path
    $target = Join-Path (Join-Path $path 'src-tauri') 'target'

    $sizeKb = Get-TargetSizeKb -Path $target
    if ($null -eq $sizeKb) {
        $sizeKb = 0L
        $sizeText = '-'
    } else {
        $sizeText = Format-FromKb -Kb $sizeKb
    }

    if (Test-WorktreeClean -Path $path) {
        $state = 'clean'
        $cleanCount++
        $totalKb += $sizeKb
    } else {
        $state = 'dirty'
    }

    Write-Host ("  [{0}] {1} ({2})" -f $state.PadRight(5), $name, $wt.Ref)
    Write-Host ("          {0}" -f $path)
    Write-Host ("          src-tauri/target: {0}" -f $sizeText)
}

# --- act or report ----------------------------------------------------
if ($Targets) {
    Write-Host "==> [targets]"
    if ($Only -and -not (Test-OnlyMatchAny)) {
        Write-Host ("    no worktree matches --only {0} (expected a .worktrees/ directory or a branch name)" -f $Only)
        exit 1
    }

    # What is skipped, and why -- reported before anything is touched.
    $skipped = 0
    for ($i = 1; $i -lt @($Worktrees).Count; $i++) {
        $wt = $Worktrees[$i]
        $name = Split-Path -Leaf $wt.Path
        $target = Join-Path (Join-Path $wt.Path 'src-tauri') 'target'
        if ($Only -and ($name -ne $Only) -and ($wt.Ref -ne $Only)) {
            Write-Host "    skip ${name}: does not match --only $Only"
            $skipped++
            continue
        }
        if (-not (Test-Path -LiteralPath $target)) {
            Write-Host "    skip ${name}: no src-tauri/target"
            $skipped++
            continue
        }
        if (-not (Test-WorktreeClean -Path $wt.Path)) {
            Write-Host "    skip ${name}: uncommitted changes ($($wt.Path))"
            $skipped++
            continue
        }
    }

    $selected = @(Get-Selected)
    $removed = 0
    $reclaimedKb = 0L
    if ($selected.Count -eq 0) {
        Write-Host "    nothing to delete"
    } else {
        # An unscoped -Targets can take out a sibling agent's build directory:
        # list the targets first and require an explicit yes.
        if (-not $Only -and -not $Yes) {
            Write-Host "==> [confirm] --targets without --only would remove the targets of:"
            foreach ($s in $selected) {
                Write-Host ("    - {0} ({1}) {2}" -f $s.Name, $s.Ref, (Join-Path (Join-Path $s.Path 'src-tauri') 'target'))
            }
            if ([Console]::IsInputRedirected) {
                Write-Host "    refused: stdin is not a terminal. Re-run with --only <name> or --yes."
                exit 1
            }
            $answer = Read-Host '    Type "yes" to continue'
            if ($answer -ne 'yes') {
                Write-Host "    aborted - nothing was deleted"
                exit 1
            }
        }

        foreach ($s in $selected) {
            $target = Join-Path (Join-Path $s.Path 'src-tauri') 'target'
            $leaf = Split-Path -Leaf $target
            $leafParent = Split-Path -Leaf (Split-Path -Parent $target)
            if ($leaf -ne 'target' -or $leafParent -ne 'src-tauri') {
                Write-Host "    skip $($s.Name): unexpected target path ($target)"
                continue
            }
            $sizeKb = Get-TargetSizeKb -Path $target
            if ($null -eq $sizeKb) { $sizeKb = 0L }
            Write-Host ("    remove {0} ({1})" -f $target, (Format-FromKb -Kb $sizeKb))
            Remove-Item -LiteralPath $target -Recurse -Force
            $reclaimedKb += $sizeKb
            $removed++
        }
    }
    Write-Host ("==> [targets] removed {0}, skipped {1}, reclaimed {2}" -f $removed, $skipped, (Format-FromKb -Kb $reclaimedKb))
} else {
    Write-Host "==> [dry run] nothing was deleted"
    Write-Host ("    clean worktrees besides main: {0}, their src-tauri/target: {1}" -f $cleanCount, (Format-FromKb -Kb $totalKb))
    Write-Host "    next: ./scripts/clean-worktrees.ps1 --targets --only <name>   # reclaim one worktree"
}

Write-Host @'
    hint: git worktree remove .worktrees/<name>   # after the branch is merged
          git worktree prune                      # drop stale metadata
    metric: this script sums file sizes per name; the .sh twin uses du, which
            counts a hard-linked file once, so the two measure differently (no
            size order is guaranteed: cargo hard-links target/debug/<bin> to
            target/debug/deps/<bin>-<hash>).
    safety: only src-tauri/target of clean worktrees is touched; never the
            worktree body, its branch or its uncommitted changes.
'@
