#!/usr/bin/env bash
# LumiCatch pre-commit check chain — full chain (Phase 0 / T 0.8, audit-r1).
#
# Order: cargo fmt → cargo clippy → cargo test → cargo build → frontend lint
# → pnpm build → pnpm test → i18n gate → artifact fake-data gate. Every step
# prints a
# pass/fail line with its duration; any failure stops the chain with a
# non-zero exit. This is the local gate that stands in for CI (the "clean
# clone runs green in one command" acceptance of T 0.8).
#
# Usage:
#   ./scripts/check.sh
#
# Split commands (each runnable alone):
#   From src-tauri/:
#     cargo fmt --check
#     cargo clippy --all-targets -- -D warnings
#     cargo test
#     cargo build
#   From the repo root:
#     pnpm lint               (eslint .)
#     pnpm build              (tsc -b && vite build)
#     pnpm test               (vitest run)
#     ./scripts/check-i18n.sh
#     ./scripts/check-artifact.sh
#
# Prerequisites (checked up front; use build.sh/dev.sh --install to
# auto-install missing dependencies):
#   cargo  — Rust toolchain (this repo pins rustc 1.98; https://rustup.rs)
#   pnpm   — frontend package manager (Corepack: `corepack enable`,
#            or zero-install: `npx -y pnpm@10.28.2 <command>`)
#   node   — required by pnpm and by the i18n gate script
#   node_modules/            — frontend dependencies
#   node_modules/.bin/tauri  — Tauri CLI (@tauri-apps/cli in devDependencies)
#   Rust toolchain 1.98.0    — verified via `rustup toolchain list` when rustup is present
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

# --- shared compile cache (sccache, optional) -------------------------
# Wrap rustc with sccache when it is installed and RUSTC_WRAPPER is not
# already set, so every worktree shares one content-addressed cache. No
# hard dependency: without sccache the chain is unchanged. Escape hatch:
# set LUMICATCH_NO_SCCACHE=1 to disable the auto-detection.
if [ -z "${RUSTC_WRAPPER:-}" ] && [ -z "${LUMICATCH_NO_SCCACHE:-}" ] && command -v sccache >/dev/null 2>&1; then
  export RUSTC_WRAPPER=sccache
  echo "==> [sccache] RUSTC_WRAPPER=sccache (LUMICATCH_NO_SCCACHE=1 opts out)"
fi

# Runs one step: `step <label> <description> <command...>`. Prints the
# pass/fail summary line with elapsed seconds; on failure the chain exits
# with the failing command's status.
step() {
  local label="$1" description="$2"
  shift 2
  echo "==> [check ${label}] ${description}"
  local start=$SECONDS
  if "$@"; then
    echo "    ok ($((SECONDS - start))s)"
  else
    local status=$?
    echo "    FAILED ($((SECONDS - start))s) — exit ${status}" >&2
    exit "${status}"
  fi
}

echo "==> [check] preflight"
if ! command -v cargo >/dev/null 2>&1; then
  echo "    cargo not found. Install the Rust toolchain (rustup; this repo pins rustc 1.98) and retry." >&2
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
  exit 1
fi
if [ ! -x "${ROOT_DIR}/node_modules/.bin/tauri" ]; then
  echo "    tauri CLI not found in node_modules. Run 'pnpm install' first." >&2
  exit 1
fi
if command -v rustup >/dev/null 2>&1; then
  if ! rustup toolchain list 2>/dev/null | grep -q "1.98.0"; then
    echo "    Rust toolchain 1.98.0 not installed. Run 'rustup toolchain install 1.98.0' first." >&2
    exit 1
  fi
fi

# --- toolchain completeness (host triple / dlltool / MSVC) -----------
# rust-toolchain.toml pins the channel but cannot force a host triple.
# If the default host is MinGW (gnu), cargo needs dlltool from MinGW
# binutils; if it is MSVC, the VS Build Tools linker must be reachable.
if command -v rustc >/dev/null 2>&1; then
  HOST_TRIPLE="$(rustc -vV 2>/dev/null | sed -n 's/^host: //p' || true)"
  if printf '%s' "$HOST_TRIPLE" | grep -qi "windows-gnu"; then
    # MinGW host — requires dlltool from MinGW binutils
    if ! command -v dlltool >/dev/null 2>&1; then
      echo "    WARNING: dlltool not found on PATH. MinGW (gnu) builds need it." >&2
      echo "    If the build fails with 'dlltool not found', either:" >&2
      echo "      (1) Add MinGW bin/ to PATH" >&2
      echo "      (2) Switch to MSVC: 'rustup default 1.98.0-x86_64-pc-windows-msvc'" >&2
      echo "    Or run build.sh / dev.sh with --install to auto-switch to MSVC." >&2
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
echo "    ok"

# --- low-memory window (os error 1455) single retry --------------------
# Observed twice on this repo: too many parallel rustc processes mmap-ing
# large rlibs exceed the host's commit limit (~43 GB with an ~11.5 GB page
# file here) — on cargo test (progress-2026-12-17 audit §三) and on
# clippy during the v1.0.0 L1 walk (EV/releases/v1.0.0
# v1.0.0-l1-check.attempt1.log). The recorded practice is a
# CARGO_BUILD_JOBS=2 rerun (EV/m5 gate logs). Here that retry is
# automated: when a cargo step fails AND its output carries the
# locale-independent fingerprint "os error 1455", the step is retried
# ONCE with CARGO_BUILD_JOBS=2 (no retry when it is already set to <= 2;
# never a third attempt). Any other failure fails the step immediately.
# Enlarging the page file (user-side system setting) removes the need.
cargo_step() {
  # cargo_step <cargo-args...> — cargo with one 1455-fingerprint retry.
  local tmp status
  tmp="$(mktemp)"
  set +e
  (cd "${ROOT_DIR}/src-tauri" && cargo "$@") 2>&1 | tee "${tmp}"
  status="${PIPESTATUS[0]}"
  set -e
  if [ "${status}" -eq 0 ]; then
    rm -f "${tmp}"
    return 0
  fi
  if grep -q "os error 1455" "${tmp}"; then
    rm -f "${tmp}"
    case "${CARGO_BUILD_JOBS:-}" in
      '0'|'1'|'2')
        echo "    note: os error 1455 with CARGO_BUILD_JOBS=${CARGO_BUILD_JOBS} already <= 2 — not retrying"
        return "${status}"
        ;;
      *)
        echo "    note: os error 1455 (page file too small) — retrying once with CARGO_BUILD_JOBS=2"
        (
          export CARGO_BUILD_JOBS=2
          cd "${ROOT_DIR}/src-tauri" && cargo "$@"
        )
        return $?
        ;;
    esac
  fi
  rm -f "${tmp}"
  return "${status}"
}

run_fmt() { (cd "${ROOT_DIR}/src-tauri" && cargo fmt --check); }
run_clippy() { cargo_step clippy --all-targets -- -D warnings; }
run_test() { cargo_step test; }
run_build() { cargo_step build; }
run_lint() { (cd "${ROOT_DIR}" && pnpm lint); }
run_web() { (cd "${ROOT_DIR}" && pnpm build); }
run_vitest() { (cd "${ROOT_DIR}" && pnpm test); }
run_i18n() { "${SCRIPT_DIR}/check-i18n.sh"; }
run_artifact() { "${SCRIPT_DIR}/check-artifact.sh"; }

step "1/9" "cargo fmt --check" run_fmt
step "2/9" "cargo clippy --all-targets -- -D warnings" run_clippy
step "3/9" "cargo test" run_test
step "4/9" "cargo build" run_build
step "5/9" "pnpm lint (eslint .)" run_lint
step "6/9" "pnpm build (tsc -b && vite build)" run_web
step "7/9" "pnpm test (vitest run)" run_vitest
step "8/9" "./scripts/check-i18n.sh" run_i18n
step "9/9" "./scripts/check-artifact.sh" run_artifact

echo "==> [check] all steps passed"
