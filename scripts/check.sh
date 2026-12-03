#!/usr/bin/env bash
# LumiCatch pre-commit check chain — Phase 0 / T 0.1 minimal chain.
#
# Full chain (fmt + clippy + test + build) is completed in T 0.8.
# Each step can be run separately; commands are split below.
#
# Usage:
#   ./scripts/check.sh
#
# Split commands (run from src-tauri/):
#   cargo fmt --check
#   cargo clippy -- -D warnings
# T 0.8 adds: cargo test, pnpm test, pnpm tauri build.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$SCRIPT_DIR/.."

echo "==> [check 1/2] cargo fmt --check"
(cd "$ROOT_DIR/src-tauri" && cargo fmt --check)
echo "    ok"

echo "==> [check 2/2] cargo clippy -- -D warnings"
(cd "$ROOT_DIR/src-tauri" && cargo clippy -- -D warnings)
echo "    ok"

echo "==> [check] all steps passed"
