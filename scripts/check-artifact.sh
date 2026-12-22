#!/usr/bin/env bash
# LumiCatch artifact fake-data gate (audit-r1, Must-4; v3 = rules 1-4 plus
# T 6.2's mobile-lane rules 5-7):
#   1-2  dist/assets/** and the release binary scanned for forbidden
#        dev/fake-data tokens (fixture.local, 样例, mock-, LUMICATCH_DEV_FIXTURES…)
#   3    build entry points carry no bench-fixture reference
#   4    lumicatch*.exe with tokens only under target/debug|target-bench
#   5    desktop lane dist/ free of mobile residue (FR-MD-02-A2)
#   6    Android APK/AAB naming + release size lines + release token scan
#   7    desktop-only plugins off the Android compile surface (FR-MD-02-A3)
#
# Thin wrapper so bash callers invoke it uniformly; scripts/check.sh adopts
# this gate as step 9/9 in its full chain. The logic lives in
# check-artifact.mjs (plain Node 18+, no npm dependencies; rule 7b uses
# cargo only when it is on PATH).
#
# Usage:
#   ./scripts/check-artifact.sh
#
# Split command (run from repo root):
#   node scripts/check-artifact.mjs
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"

exec node "$SCRIPT_DIR/check-artifact.mjs" "$@"
