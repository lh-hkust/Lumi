#!/usr/bin/env bash
# LumiCatch worktree cleanup helper (T D.5).
#
# Purpose
#   Rust debug/test output is the disk hog per worktree:
#   <worktree>/src-tauri/target alone is GB-sized (36G measured on this
#   repo's main checkout). This script reports that footprint for every
#   worktree and, with --targets, reclaims it for worktrees that have no
#   uncommitted changes.
#
# Safety boundary
#   * Dry run by default: without --targets nothing is deleted.
#   * --targets is scoped. Pass --only <name> to touch a single worktree
#     (its .worktrees/ directory name or its branch name -- either matches).
#     Without --only the script lists the targets it would delete and asks
#     for a typed confirmation; --yes answers it up front for automation.
#     When stdin is not a terminal and --yes is absent, it refuses and
#     deletes nothing (exit 1).
#   * Only <worktree>/src-tauri/target is ever removed. Worktree bodies,
#     branches, commits, untracked files and the main checkout are never
#     touched.
#   * A worktree with uncommitted changes is skipped with the reason.
#   * `--only` with a missing or empty value is a usage error: exit 2 with
#     the same one-line message the .ps1 twin prints. It is never treated
#     as "no --only" -- an empty value on --targets would silently widen
#     the delete scope from one worktree to every clean one.
#   * `git worktree remove` stays a manual decision: this script prints the
#     command instead of running it.
#
# Usage
#   ./scripts/clean-worktrees.sh                          report only (dry run)
#   ./scripts/clean-worktrees.sh --targets --only wt-a    reclaim one worktree
#   ./scripts/clean-worktrees.sh --targets --yes          reclaim every clean one
#   ./scripts/clean-worktrees.sh -h|--help
#
# Manual spot check of one worktree (same measurement, sub-second):
#   du -sh .worktrees/<name>/src-tauri/target
#
# Twin: scripts/clean-worktrees.ps1 (same behaviour).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

usage() {
  cat <<'EOF'
LumiCatch worktree cleanup helper.

Usage:
  ./scripts/clean-worktrees.sh                          report only (dry run)
  ./scripts/clean-worktrees.sh --targets --only <name>  delete that worktree's
                                                        src-tauri/target
  ./scripts/clean-worktrees.sh --targets --yes          delete every clean
                                                        worktree's target
  ./scripts/clean-worktrees.sh -h|--help                show this help

--only <name>  scope --targets to one worktree, matched against its
               .worktrees/<name> directory name or its branch name
--yes          answer the confirmation prompt of an unscoped --targets
               (automation); an unscoped run without a terminal refuses

A --only without a value (or with an empty one) is a usage error: exit 2.

Safety: only src-tauri/target is ever removed, and only for worktrees with
no uncommitted changes. Worktree bodies and branches are never touched.
EOF
}

TARGETS=false
ONLY=""
ASSUME_YES=false
# The one usage-error line both entry points print, byte for byte.
ONLY_NEEDS_VALUE="--only needs a value (usage: --only <name>)"
while [ "$#" -gt 0 ]; do
  case "$1" in
    --targets) TARGETS=true; shift ;;
    --only)
      # Missing or empty: a usage error (exit 2), never "unscoped" -- an
      # empty scope on --targets would widen the delete to every clean
      # worktree. The .ps1 twin answers this spelling with the same
      # message and the same code.
      if [ "$#" -lt 2 ] || [ -z "$2" ]; then
        echo "${ONLY_NEEDS_VALUE}" >&2
        exit 2
      fi
      ONLY="$2"
      shift 2
      ;;
    --only=*)
      ONLY="${1#--only=}"
      if [ -z "${ONLY}" ]; then
        echo "${ONLY_NEEDS_VALUE}" >&2
        exit 2
      fi
      shift
      ;;
    --yes|-y) ASSUME_YES=true; shift ;;
    -h|--help) usage; exit 0 ;;
    *)
      echo "unknown argument: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

# Human-readable size from a `du -sk` value (KB) -- one walk per directory,
# formatted like `du -sh` would print it.
human_kb() {
  awk -v k="$1" 'BEGIN {
    if (k >= 1048576) printf "%.1fG", k / 1048576;
    else if (k >= 1024) printf "%.1fM", k / 1024;
    else printf "%dK", k
  }'
}

# True when the worktree has no uncommitted changes (tracked or untracked).
is_clean() {
  local path="$1" status
  if status="$(git -C "${path}" status --porcelain 2>/dev/null)"; then
    [ -z "${status}" ]
  else
    return 1
  fi
}

# Selected worktrees for --targets, one "name<TAB>ref<TAB>path" line each:
# clean, with a src-tauri/target, and matching --only when it is set.
selected() {
  local i path name ref target
  for ((i = 1; i < ${#WT_PATHS[@]}; i++)); do
    path="${WT_PATHS[i]}"
    name="$(basename "${path}")"
    ref="${WT_REFS[i]}"
    target="${path}/src-tauri/target"
    [ -d "${target}" ] || continue
    if [ -n "${ONLY}" ] && [ "${name}" != "${ONLY}" ] && [ "${ref}" != "${ONLY}" ]; then
      continue
    fi
    is_clean "${path}" || continue
    printf '%s\t%s\t%s\n' "${name}" "${ref}" "${path}"
  done
}

# True when any non-main worktree matches --only, clean or not: a typo in
# --only must not silently succeed.
only_matches_any() {
  local i name
  for ((i = 1; i < ${#WT_PATHS[@]}; i++)); do
    name="$(basename "${WT_PATHS[i]}")"
    if [ "${name}" = "${ONLY}" ] || [ "${WT_REFS[i]}" = "${ONLY}" ]; then
      return 0
    fi
  done
  return 1
}

echo "==> [clean-worktrees] repo root: ${ROOT_DIR}"

# --- stale metadata ---------------------------------------------------
echo "==> [worktree prune]"
if git -C "${ROOT_DIR}" worktree prune; then
  echo "    ok"
else
  echo "    failed - not a git repository? (git exit $?)" >&2
  exit 1
fi

# --- enumerate worktrees ---------------------------------------------
# `git worktree list --porcelain` emits one block per worktree, the main
# checkout first: "worktree <path>", then "branch refs/heads/<name>" or
# "detached", then "HEAD <sha>".
WT_PATHS=()
WT_REFS=()
cur_path=""
cur_ref=""
flush_wt() {
  if [ -n "${cur_path}" ]; then
    WT_PATHS+=("${cur_path}")
    WT_REFS+=("${cur_ref:-detached}")
    cur_path=""
    cur_ref=""
  fi
}
while IFS= read -r line; do
  case "${line}" in
    'worktree '*) flush_wt; cur_path="${line#worktree }" ;;
    'branch '*) cur_ref="${line#branch }"; cur_ref="${cur_ref#refs/heads/}" ;;
    'detached') cur_ref="detached" ;;
  esac
done < <(git -C "${ROOT_DIR}" worktree list --porcelain; echo)
flush_wt

echo "==> [worktrees]"
if [ "${#WT_PATHS[@]}" -le 1 ]; then
  echo "    (none besides the main checkout)"
fi

# Index 0 is the main checkout: reported as such, never touched.
total_kb=0
clean_count=0
for ((i = 1; i < ${#WT_PATHS[@]}; i++)); do
  path="${WT_PATHS[i]}"
  ref="${WT_REFS[i]}"
  name="$(basename "${path}")"
  target="${path}/src-tauri/target"

  if [ -d "${target}" ]; then
    size_k="$(du -sk "${target}" 2>/dev/null | awk '{print $1}')"
    [ -n "${size_k}" ] || size_k=0
    size_h="$(human_kb "${size_k}")"
  else
    size_k=0
    size_h="-"
  fi

  if is_clean "${path}"; then
    state="clean"
    clean_count=$((clean_count + 1))
    total_kb=$((total_kb + size_k))
  else
    state="dirty"
  fi

  printf '  [%-5s] %s (%s)\n' "${state}" "${name}" "${ref}"
  printf '          %s\n' "${path}"
  printf '          src-tauri/target: %s\n' "${size_h}"
done

# --- act or report ----------------------------------------------------
if [ "${TARGETS}" = true ]; then
  echo "==> [targets]"
  if [ -n "${ONLY}" ] && ! only_matches_any; then
    echo "    no worktree matches --only ${ONLY} (expected a .worktrees/ directory or a branch name)" >&2
    exit 1
  fi

  # What is skipped, and why -- reported before anything is touched.
  skipped=0
  for ((i = 1; i < ${#WT_PATHS[@]}; i++)); do
    path="${WT_PATHS[i]}"
    ref="${WT_REFS[i]}"
    name="$(basename "${path}")"
    target="${path}/src-tauri/target"
    if [ -n "${ONLY}" ] && [ "${name}" != "${ONLY}" ] && [ "${ref}" != "${ONLY}" ]; then
      echo "    skip ${name}: does not match --only ${ONLY}"
      skipped=$((skipped + 1))
      continue
    fi
    if [ ! -d "${target}" ]; then
      echo "    skip ${name}: no src-tauri/target"
      skipped=$((skipped + 1))
      continue
    fi
    if ! is_clean "${path}"; then
      echo "    skip ${name}: uncommitted changes (${path})"
      skipped=$((skipped + 1))
      continue
    fi
  done

  selected_count=0
  while IFS=$'\t' read -r name ref path; do
    [ -n "${name}" ] || continue
    selected_count=$((selected_count + 1))
  done < <(selected)

  removed=0
  reclaimed_kb=0
  if [ "${selected_count}" -eq 0 ]; then
    echo "    nothing to delete"
  else
    # An unscoped --targets can take out a sibling agent's build directory:
    # list the targets first and require an explicit yes.
    if [ -z "${ONLY}" ] && [ "${ASSUME_YES}" != true ]; then
      echo "==> [confirm] --targets without --only would remove the targets of:"
      while IFS=$'\t' read -r name ref path; do
        [ -n "${name}" ] || continue
        echo "    - ${name} (${ref}) ${path}/src-tauri/target"
      done < <(selected)
      if [ ! -t 0 ]; then
        echo "    refused: stdin is not a terminal. Re-run with --only <name> or --yes." >&2
        exit 1
      fi
      printf '    Type "yes" to continue: '
      answer=""
      read -r answer || answer=""
      if [ "${answer}" != "yes" ]; then
        echo "    aborted - nothing was deleted" >&2
        exit 1
      fi
    fi

    while IFS=$'\t' read -r name ref path; do
      [ -n "${name}" ] || continue
      target="${path}/src-tauri/target"
      case "${target}" in
        */src-tauri/target) ;;
        *)
          echo "    skip ${name}: unexpected target path (${target})" >&2
          continue
          ;;
      esac
      size_k="$(du -sk "${target}" 2>/dev/null | awk '{print $1}')"
      [ -n "${size_k}" ] || size_k=0
      echo "    remove ${target} ($(human_kb "${size_k}"))"
      rm -rf -- "${target:?}"
      reclaimed_kb=$((reclaimed_kb + size_k))
      removed=$((removed + 1))
    done < <(selected)
  fi
  echo "==> [targets] removed ${removed}, skipped ${skipped}, reclaimed $(human_kb "${reclaimed_kb}")"
else
  echo "==> [dry run] nothing was deleted"
  echo "    clean worktrees besides main: ${clean_count}, their src-tauri/target: $(human_kb "${total_kb}")"
  echo "    next: ./scripts/clean-worktrees.sh --targets --only <name>   # reclaim one worktree"
fi

cat <<'EOF'
    hint: git worktree remove .worktrees/<name>   # after the branch is merged
          git worktree prune                      # drop stale metadata
    metric: du counts a hard-linked file once; the .ps1 twin sums file sizes per
            name, so the two measure differently (no size order is guaranteed:
            cargo hard-links target/debug/<bin> to target/debug/deps/<bin>-<hash>).
    safety: only src-tauri/target of clean worktrees is touched; never the
            worktree body, its branch or its uncommitted changes.
EOF
