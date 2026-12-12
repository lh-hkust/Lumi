#!/usr/bin/env bash
# LumiCatch installer L5 walk — Windows-only (T 4.3, FR-SH-04).
#
# Thin wrapper so bash callers invoke it uniformly: on Windows (Git Bash)
# it delegates to scripts/test-installer.ps1 (the real walk — silent
# install to a temp dir via /S /D=, launch, keep-data uninstall, reinstall,
# /DELETEDATA uninstall, and the directory-existence assertions); on every
# other platform NSIS is not applicable, so it prints a skip note and
# exits 0.
#
# Usage:
#   ./scripts/test-installer.sh [--setup <path>] [--keep-temp]
#
# Split command (run on Windows):
#   powershell -ExecutionPolicy Bypass -File scripts/test-installer.ps1
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*)
    ARGS=()
    while [ $# -gt 0 ]; do
      case "$1" in
        --setup)
          if [ $# -lt 2 ]; then echo "--setup needs a value" >&2; exit 1; fi
          ARGS+=("-Setup" "$2"); shift 2 ;;
        --keep-temp) ARGS+=("-KeepTemp"); shift ;;
        *) echo "unknown argument: $1" >&2; exit 1 ;;
      esac
    done
    if command -v powershell >/dev/null 2>&1; then
      exec powershell -NoProfile -ExecutionPolicy Bypass -File "$(cygpath -w "$SCRIPT_DIR/test-installer.ps1")" "${ARGS[@]}"
    fi
    echo "powershell not found - run scripts/test-installer.ps1 from PowerShell." >&2
    exit 1
    ;;
  *)
    echo "==> [installer-test] skipped: NSIS install/uninstall walk is Windows-only"
    exit 0
    ;;
esac
