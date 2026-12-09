#!/usr/bin/env bash
# LumiCatch production build: pnpm tauri build.
#
# Compiles the Rust core, bundles the Vite frontend, and packages the
# platform installer — NSIS on Windows, DMG on macOS, AppImage on Linux.
# This is a long-running step; the script only needs to trigger it
# correctly, not run it to completion during CI.
#
# Usage:
#   ./scripts/build.sh [--install]
#
#   --install  Auto-install missing dependencies (pnpm install +
#              rustup toolchain install 1.87.0) before the build.
#
# Split command (run from the repo root):
#   pnpm tauri build
#
# Prerequisites (checked up front; use --install to auto-install missing
# dependencies):
#   cargo  — Rust toolchain (this repo pins rustc 1.87; https://rustup.rs)
#   pnpm   — frontend package manager (Corepack: `corepack enable`,
#            or zero-install: `npx -y pnpm@10.28.2 <command>`)
#   node   — required by pnpm and the Vite build
#   node_modules/            — frontend dependencies
#   node_modules/.bin/tauri  — Tauri CLI (@tauri-apps/cli in devDependencies)
#   Rust toolchain 1.87.0    — verified via `rustup toolchain list` when rustup is present
set -euo pipefail

# --- argument parsing -------------------------------------------------
INSTALL=false
if [ "${1:-}" = "--install" ]; then
  INSTALL=true
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

# Run pnpm, falling back to the zero-install npx wrapper when pnpm is
# not on PATH (useful with --install on a fresh machine).
run_pnpm() {
  if command -v pnpm >/dev/null 2>&1; then
    pnpm "$@"
  else
    npx -y pnpm@10.28.2 "$@"
  fi
}

echo "==> [build] preflight"

# cargo — always required
if ! command -v cargo >/dev/null 2>&1; then
  echo "    cargo not found. Install the Rust toolchain (rustup; this repo pins rustc 1.87) and retry." >&2
  exit 1
fi

# node — always required
if ! command -v node >/dev/null 2>&1; then
  echo "    node not found. Install Node.js (LTS) and retry." >&2
  exit 1
fi

# pnpm (or npx fallback) — required to run the build
if ! command -v pnpm >/dev/null 2>&1; then
  if ! command -v npx >/dev/null 2>&1; then
    echo "    pnpm not found and npx unavailable. Enable Corepack or install Node.js (LTS) and retry." >&2
    exit 1
  fi
  if [ "$INSTALL" = false ]; then
    echo "    pnpm not found. Enable Corepack or use the zero-install fallback: npx -y pnpm@10.28.2 <command>." >&2
    echo "    Or run this script with --install to install dependencies automatically." >&2
    exit 1
  fi
fi

# node_modules + .bin/tauri
NEED_INSTALL=false
if [ ! -d "${ROOT_DIR}/node_modules" ]; then
  echo "    node_modules/ is missing. Run 'pnpm install' first." >&2
  NEED_INSTALL=true
elif [ ! -x "${ROOT_DIR}/node_modules/.bin/tauri" ]; then
  echo "    tauri CLI not found in node_modules. Run 'pnpm install' first." >&2
  NEED_INSTALL=true
fi

# Rust toolchain 1.87.0 (only checked when rustup is present)
NEED_TOOLCHAIN=false
if command -v rustup >/dev/null 2>&1; then
  if ! rustup toolchain list 2>/dev/null | grep -q "1.87.0"; then
    echo "    Rust toolchain 1.87.0 not installed. Run 'rustup toolchain install 1.87.0' first." >&2
    NEED_TOOLCHAIN=true
  fi
fi

# --- handle missing deps ----------------------------------------------
if [ "$NEED_INSTALL" = true ] || [ "$NEED_TOOLCHAIN" = true ]; then
  if [ "$INSTALL" = true ]; then
    if [ "$NEED_INSTALL" = true ]; then
      echo "    --install: running pnpm install …"
      cd "$ROOT_DIR"
      run_pnpm install
    fi
    if [ "$NEED_TOOLCHAIN" = true ]; then
      echo "    --install: running rustup toolchain install 1.87.0 …"
      rustup toolchain install 1.87.0
    fi
    # Re-check tauri CLI after install
    if [ ! -x "${ROOT_DIR}/node_modules/.bin/tauri" ]; then
      echo "    tauri CLI still not found after pnpm install. Check @tauri-apps/cli in devDependencies." >&2
      exit 1
    fi
  else
    echo "    Or run this script with --install to install dependencies automatically." >&2
    exit 1
  fi
fi

echo "    ok"

echo "==> [build] starting pnpm tauri build (NSIS / DMG / AppImage)"
cd "$ROOT_DIR"
run_pnpm tauri build
