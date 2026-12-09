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
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

echo "==> [dev] preflight"
if ! command -v cargo >/dev/null 2>&1; then
  echo "    cargo not found. Install the Rust toolchain (rustup; this repo pins rustc 1.87) and retry." >&2
  exit 1
fi
if ! command -v pnpm >/dev/null 2>&1; then
  echo "    pnpm not found. Enable Corepack or use the zero-install fallback: npx -y pnpm@10.28.2 <command>." >&2
  exit 1
fi
if ! command -v node >/dev/null 2>&1; then
  echo "    node not found. Install Node.js (LTS) and retry." >&2
  exit 1
fi
if [ ! -d "${ROOT_DIR}/node_modules" ]; then
  echo "    node_modules/ is missing. Install the frontend dependencies first (from the repo root):" >&2
  echo "        npx -y pnpm@10.28.2 install" >&2
  echo "    This script never installs dependencies automatically." >&2
  exit 1
fi
echo "    ok"

echo "==> [dev] starting tauri dev (main window 960x640, min 800x560)"
cd "$ROOT_DIR"
pnpm tauri dev
