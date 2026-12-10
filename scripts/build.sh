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

# --- toolchain completeness (host triple / dlltool / MSVC) -----------
# rust-toolchain.toml pins the channel but cannot force a host triple.
# If the default host is MinGW (gnu), cargo needs dlltool from MinGW
# binutils; if it is MSVC, the VS Build Tools linker must be reachable.
NEED_MSWITCH=false
if command -v rustc >/dev/null 2>&1; then
  HOST_TRIPLE="$(rustc -vV 2>/dev/null | sed -n 's/^host: //p' || true)"
  if printf '%s' "$HOST_TRIPLE" | grep -qi "windows-gnu"; then
    # MinGW host — requires dlltool from MinGW binutils
    if ! command -v dlltool >/dev/null 2>&1; then
      echo "    WARNING: dlltool not found on PATH. MinGW (gnu) builds need it." >&2
      echo "    If the build fails with 'dlltool not found', either:" >&2
      echo "      (1) Add MinGW bin/ to PATH" >&2
      echo "      (2) Switch to MSVC: 'rustup default 1.87.0-x86_64-pc-windows-msvc'" >&2
      echo "    Or run this script with --install to auto-switch to MSVC." >&2
      NEED_MSWITCH=true
    fi
  elif printf '%s' "$HOST_TRIPLE" | grep -qi "windows-msvc"; then
    # MSVC host — verify the MSVC linker or VS Build Tools are reachable
    if ! command -v link.exe >/dev/null 2>&1 && ! command -v cl.exe >/dev/null 2>&1; then
      VSWHERE=""
      for p in \
        "/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe" \
        "/c/Program Files/Microsoft Visual Studio/Installer/vswhere.exe"; do
        if [ -f "$p" ]; then VSWHERE="$p"; break; fi
      done
      if [ -z "$VSWHERE" ] || ! "$VSWHERE" -latest -property installationPath >/dev/null 2>&1; then
        echo "    WARNING: MSVC host detected but Visual Studio Build Tools not found on PATH." >&2
        echo "    If the build fails, install VS Build Tools (C++ workload) or run" >&2
        echo "    'vcvarsall.bat x64' to set up the MSVC environment." >&2
      fi
    fi
  fi
fi

# --- handle missing deps ----------------------------------------------
if [ "$NEED_INSTALL" = true ] || [ "$NEED_TOOLCHAIN" = true ] || [ "$NEED_MSWITCH" = true ]; then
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
    if [ "$NEED_MSWITCH" = true ]; then
      echo "    --install: switching to MSVC toolchain (x86_64-pc-windows-msvc) …"
      rustup toolchain install 1.87.0-x86_64-pc-windows-msvc
      rustup default 1.87.0-x86_64-pc-windows-msvc
    fi
  else
    # NEED_INSTALL / NEED_TOOLCHAIN are hard requirements — exit.
    # NEED_MSWITCH (toolchain completeness) is advisory (warn-only);
    # let cargo surface a precise error if the tool is truly missing.
    if [ "$NEED_INSTALL" = true ] || [ "$NEED_TOOLCHAIN" = true ]; then
      echo "    Or run this script with --install to install dependencies automatically." >&2
      exit 1
    fi
  fi
fi

echo "    ok"

echo "==> [build] starting pnpm tauri build (NSIS / DMG / AppImage)"
cd "$ROOT_DIR"
run_pnpm tauri build
