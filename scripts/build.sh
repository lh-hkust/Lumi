#!/usr/bin/env bash
# LumiCatch production build: pnpm tauri build.
#
# Compiles the Rust core, bundles the Vite frontend, and packages the
# platform installer — NSIS on Windows, DMG on macOS, AppImage on Linux.
# This is a long-running step; the script only needs to trigger it
# correctly, not run it to completion during CI.
#
# Usage:
#   ./scripts/build.sh
#
# Split command (run from the repo root):
#   pnpm tauri build
#
# Prerequisites (checked up front, never installed automatically):
#   cargo  — Rust toolchain (this repo pins rustc 1.87; https://rustup.rs)
#   pnpm   — frontend package manager (Corepack: `corepack enable`,
#            or zero-install: `npx -y pnpm@10.28.2 <command>`)
#   node   — required by pnpm and the Vite build
#   node_modules/ — frontend dependencies; when missing install them
#            from the repo root with: npx -y pnpm@10.28.2 install
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

echo "==> [build] preflight"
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

echo "==> [build] starting pnpm tauri build (NSIS / DMG / AppImage)"
cd "$ROOT_DIR"
pnpm tauri build
