#!/usr/bin/env bash
# LumiCatch i18n gate (T 0.7): locale key parity + hardcoded-text scan.
#
# Thin wrapper so bash callers invoke it uniformly; scripts/check.sh adopts
# this gate into its full chain in T 0.8. The logic lives in check-i18n.mjs
# (plain Node 18+, no npm dependencies).
#
# Usage:
#   ./scripts/check-i18n.sh
#
# Split command (run from repo root):
#   node scripts/check-i18n.mjs
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

exec node "$SCRIPT_DIR/check-i18n.mjs" "$@"
