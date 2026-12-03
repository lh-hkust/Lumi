#!/usr/bin/env bash
# LumiCatch dev launcher: tauri dev (Vite HMR + Rust rebuild).
#
# Usage:
#   ./scripts/dev.sh
#
# Split command (run from repo root):
#   pnpm tauri dev
# Requires node_modules (pnpm install) and the Rust toolchain.
# The dev server binds http://localhost:1420 (not 127.0.0.1).
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$SCRIPT_DIR/.."

echo "==> [dev] starting tauri dev (main window 960x640, min 800x560)"
cd "$ROOT_DIR"
pnpm tauri dev
