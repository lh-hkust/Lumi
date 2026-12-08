#!/usr/bin/env bash
# LumiCatch artifact fake-data gate (audit-r1, Must-4):
# scan dist/assets/** and the release binary for forbidden dev/fake-data
# tokens (fixture.local, 样例, mock-, LUMICATCH_DEV_FIXTURES, …).
#
# Thin wrapper so bash callers invoke it uniformly; scripts/check.sh adopts
# this gate as step 8/8 in its full chain. The logic lives in
# check-artifact.mjs (plain Node 18+, no npm dependencies).
#
# Usage:
#   ./scripts/check-artifact.sh
#
# Split command (run from repo root):
#   node scripts/check-artifact.mjs
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

exec node "$SCRIPT_DIR/check-artifact.mjs" "$@"
