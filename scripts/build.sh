#!/usr/bin/env bash
# LumiCatch production build: pnpm tauri build.
#
# Compiles the Rust core, bundles the Vite frontend, and packages the
# platform installer — NSIS on Windows, DMG on macOS. This is a
# long-running step; the script only needs to trigger it correctly, not
# run it to completion during CI.
#
# After the build it prints the artifact manifest and runs the release
# gates (release-process.md): artifact naming convention, NFR-RES-01
# installer size (< 15 MiB), and the release secret gate (no .secrets /
# *.seed entries in the bundle tree).
#
# Usage:
#   ./scripts/build.sh [--install]
#
#   --install  Auto-install missing dependencies (pnpm install +
#              rustup toolchain install 1.98.0) before the build.
#
# Split command (run from the repo root):
#   pnpm tauri build
#
# Prerequisites (checked up front; use --install to auto-install missing
# dependencies):
#   cargo  — Rust toolchain (this repo pins rustc 1.98; https://rustup.rs)
#   pnpm   — frontend package manager (Corepack: `corepack enable`,
#            or zero-install: `npx -y pnpm@10.28.2 <command>`)
#   node   — required by pnpm and the Vite build
#   node_modules/            — frontend dependencies
#   node_modules/.bin/tauri  — Tauri CLI (@tauri-apps/cli in devDependencies)
#   Rust toolchain 1.98.0    — verified via `rustup toolchain list` when rustup is present
set -euo pipefail

# --- argument parsing -------------------------------------------------
INSTALL=false
if [ "${1:-}" = "--install" ]; then
  INSTALL=true
fi

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"

# --- shared compile cache (sccache, optional) -------------------------
# Wrap rustc with sccache when it is installed and RUSTC_WRAPPER is not
# already set, so every worktree shares one content-addressed cache. No
# hard dependency: without sccache the build is unchanged. Escape hatch:
# set LUMICATCH_NO_SCCACHE=1 to disable the auto-detection.
if [ -z "${RUSTC_WRAPPER:-}" ] && [ -z "${LUMICATCH_NO_SCCACHE:-}" ] && command -v sccache >/dev/null 2>&1; then
  export RUSTC_WRAPPER=sccache
  echo "==> [sccache] RUSTC_WRAPPER=sccache (LUMICATCH_NO_SCCACHE=1 opts out)"
fi

# Run pnpm, falling back to the zero-install npx wrapper when pnpm is
# not on PATH (useful with --install on a fresh machine).
run_pnpm() {
  if command -v pnpm >/dev/null 2>&1; then
    pnpm "$@"
  else
    npx -y pnpm@10.28.2 "$@"
  fi
}

# --- Tauri npm/crate line parity --------------------------------------
# Tauri aborts the build when the npm packages and the Rust crate disagree
# on major.minor ("version mismatched Tauri packages"). A stale
# node_modules/ left over from a crate bump produces exactly that, and the
# error only surfaces mid-build. Detect it in preflight instead so
# --install repairs it and a plain run fails fast with the exact command.
major_minor() {
  printf '%s' "$1" | awk -F. 'NF >= 2 { print $1 "." $2; next } { print $0 }'
}

tauri_parity_check() {
  local lock="${ROOT_DIR}/src-tauri/Cargo.lock"
  local api_pkg="${ROOT_DIR}/node_modules/@tauri-apps/api/package.json"
  local cli_pkg="${ROOT_DIR}/node_modules/@tauri-apps/cli/package.json"
  [ -f "$lock" ] && [ -f "$api_pkg" ] && [ -f "$cli_pkg" ] || return 0
  local crate api cli
  crate="$(awk '
    $0 == "[[package]]" { in_tauri = 0 }
    $0 == "name = \"tauri\"" { in_tauri = 1 }
    in_tauri && /^version = / { gsub(/^version = |"/, ""); print; exit }
  ' "$lock")"
  [ -n "$crate" ] || return 0
  api="$(node -p "require('./node_modules/@tauri-apps/api/package.json').version" 2>/dev/null || true)"
  cli="$(node -p "require('./node_modules/@tauri-apps/cli/package.json').version" 2>/dev/null || true)"
  if [ "$(major_minor "$crate")" != "$(major_minor "$api")" ] ||
     [ "$(major_minor "$crate")" != "$(major_minor "$cli")" ]; then
    echo "    Tauri version mismatch: crate ${crate}, @tauri-apps/api ${api}, @tauri-apps/cli ${cli}." >&2
    echo "    node_modules/ is stale against pnpm-lock.yaml; the npm packages must share the crate's major.minor." >&2
    return 1
  fi
  return 0
}

# --- build-environment bootstrap (MSVC / MinGW) ------------------------
# rust-toolchain.toml pins the channel but not the host triple, and neither
# linker environment is guaranteed when the script is launched from a bare
# shell. Prepare the session in place so the build behaves the same on an
# MSVC and on a MinGW host.
add_mingw_to_path() {
  local d
  # rustup's rust-mingw component ships dlltool alongside the gnu toolchain.
  for d in "${RUSTUP_HOME:-$HOME/.rustup}"/toolchains/*/lib/rustlib/x86_64-pc-windows-gnu/bin; do
    if [ -f "$d/dlltool.exe" ]; then
      export PATH="$d:$PATH"
      echo "    [toolchain] added '$d' to PATH for dlltool"
      return 0
    fi
  done
  for d in /c/msys64/mingw64/bin /c/msys64/ucrt64/bin /c/msys64/clang64/bin \
           /c/msys64/usr/bin /c/ProgramData/mingw64/mingw64/bin; do
    if [ -f "$d/dlltool.exe" ]; then
      case ":$PATH:" in
        *":$d:"*) ;;
        *) export PATH="$d:$PATH"; echo "    [toolchain] added '$d' to PATH for dlltool" ;;
      esac
      return 0
    fi
  done
  return 1
}

import_vcvars() {
  # Guarded so `set -e` never aborts on a missing link.exe.
  if command -v link.exe >/dev/null 2>&1; then return 0; fi
  local vswhere="" install vcvars dump k v
  for p in "/c/Program Files (x86)/Microsoft Visual Studio/Installer/vswhere.exe" \
           "/c/Program Files/Microsoft Visual Studio/Installer/vswhere.exe"; do
    if [ -f "$p" ]; then vswhere="$p"; break; fi
  done
  [ -n "$vswhere" ] || return 1
  install="$("$vswhere" -latest -products '*' \
      -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 \
      -property installationPath 2>/dev/null | head -n1)"
  [ -n "$install" ] || install="$("$vswhere" -latest -property installationPath 2>/dev/null | head -n1)"
  [ -n "$install" ] || return 1
  vcvars="$(cygpath -u "$install" 2>/dev/null || printf '%s' "$install")/VC/Auxiliary/Build/vcvars64.bat"
  [ -f "$vcvars" ] || return 1
  dump="$(cmd //c "\"$(cygpath -w "$vcvars" 2>/dev/null || printf '%s' "$vcvars")\" >nul 2>&1 && set" 2>/dev/null || true)"
  [ -n "$dump" ] || return 1
  while IFS='=' read -r k v; do
    case "$k" in
      PATH)
        export PATH="$(cygpath -p "$v" 2>/dev/null || printf '%s' "$v")" ;;
      INCLUDE|LIB|LIBPATH|VSINSTALLDIR|VCINSTALLDIR|UCRTVersion|WindowsSdkDir|WindowsSDKVersion|VCToolsInstallDir|VCToolsVersion)
        export "$k=$v" ;;
    esac
  done <<< "$dump"
  if command -v link.exe >/dev/null 2>&1; then return 0; fi
  return 1
}

echo "==> [build] preflight"

# cargo — always required
if ! command -v cargo >/dev/null 2>&1; then
  echo "    cargo not found. Install the Rust toolchain (rustup; this repo pins rustc 1.98) and retry." >&2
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

# Tauri npm/crate parity — a stale node_modules/ (an older @tauri-apps/api
# left behind by a crate bump) passes the existence check above but fails
# the build with the version-mismatch overlay, so treat it as a missing
# install and let --install run pnpm install.
if ! tauri_parity_check; then
  NEED_INSTALL=true
fi

# Rust toolchain 1.98.0 (only checked when rustup is present)
NEED_TOOLCHAIN=false
if command -v rustup >/dev/null 2>&1; then
  if ! rustup toolchain list 2>/dev/null | grep -q "1.98.0"; then
    echo "    Rust toolchain 1.98.0 not installed. Run 'rustup toolchain install 1.98.0' first." >&2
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
      if add_mingw_to_path; then
        echo "    [toolchain] dlltool resolved from the MinGW bin dir above."
      else
        echo "    WARNING: dlltool not found on PATH. MinGW (gnu) builds need it." >&2
        echo "    If the build fails with 'dlltool not found', either:" >&2
        echo "      (1) Add MinGW bin/ to PATH" >&2
        echo "      (2) Switch to MSVC: 'rustup default 1.98.0-x86_64-pc-windows-msvc'" >&2
        echo "    Or run this script with --install to auto-switch to MSVC." >&2
        NEED_MSWITCH=true
      fi
    fi
  elif printf '%s' "$HOST_TRIPLE" | grep -qi "windows-msvc"; then
    # MSVC host — verify the MSVC linker or VS Build Tools are reachable
    if ! command -v link.exe >/dev/null 2>&1 && ! command -v cl.exe >/dev/null 2>&1; then
      if import_vcvars; then
        echo "    [toolchain] imported vcvars64 (PATH/INCLUDE/LIB) for the MSVC linker."
      else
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
      echo "    --install: running rustup toolchain install 1.98.0 …"
      rustup toolchain install 1.98.0
    fi
    # Re-check tauri CLI after install
    if [ ! -x "${ROOT_DIR}/node_modules/.bin/tauri" ]; then
      echo "    tauri CLI still not found after pnpm install. Check @tauri-apps/cli in devDependencies." >&2
      exit 1
    fi
    # Re-check parity after install; a mismatch here means the manifest and
    # the crate really disagree (not just a stale node_modules).
    if ! tauri_parity_check; then
      echo "    Tauri npm/crate versions still disagree after pnpm install." >&2
      echo "    Align package.json + pnpm-lock.yaml with the crate, then re-run." >&2
      exit 1
    fi
    if [ "$NEED_MSWITCH" = true ]; then
      echo "    --install: switching to MSVC toolchain (x86_64-pc-windows-msvc) …"
      rustup toolchain install 1.98.0-x86_64-pc-windows-msvc
      rustup default 1.98.0-x86_64-pc-windows-msvc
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

echo "==> [build] starting pnpm tauri build (NSIS on Windows / DMG on macOS)"
cd "$ROOT_DIR"
run_pnpm tauri build

# --- T 4.4 / FR-SH-05: the portable zip artifact -----------------------
# The portable edition is a plain zip the user unpacks anywhere and runs:
# the release executable, the runtime DLL the exe links on this gnu host
# (the same OUT_DIR source tauri.conf.json's resources map uses — the
# DLL sits beside the exe, where the loader looks), the sign config the
# shipped file travels with, and the portable marker that pins the data
# directory beside the exe (the coexistence ruling: 标记优先). tauri's
# Windows bundler has no zip target (2.13.1: msi/nsis only), so the zip
# is assembled here from the same release build.
build_portable_zip() {
  local exe="${ROOT_DIR}/src-tauri/target/release/lumicatch.exe"
  local out_dir="${ROOT_DIR}/src-tauri/target/release/bundle/portable"
  local version
  version="$(node -p "require('./package.json').version")"
  local zip_name="LumiCatch_${version}_x64-portable.zip"
  local zip_path="${out_dir}/${zip_name}"

  if [ ! -f "$exe" ]; then
    echo "    FAILED: portable zip - release executable not found at ${exe#"$ROOT_DIR"/}" >&2
    return 1
  fi
  # The runtime DLL: same glob the resources map uses (webview2-com-sys
  # build script copies it unconditionally — machine-independent).
  local dll=""
  local hit
  while IFS= read -r -d '' hit; do dll="$hit"; break; done < <(
    find "${ROOT_DIR}/src-tauri/target/release/build" -path "*webview2-com-sys-*/out/x64/WebView2Loader.dll" -print0 2>/dev/null
  )
  if [ -z "$dll" ]; then
    echo "    FAILED: portable zip - WebView2Loader.dll not found under target/release/build (webview2-com-sys out dir)" >&2
    return 1
  fi

  rm -rf "$out_dir"
  mkdir -p "$out_dir/portable_root"
  cp "$exe" "$out_dir/portable_root/lumicatch.exe"
  cp "$dll" "$out_dir/portable_root/WebView2Loader.dll"
  cp "${ROOT_DIR}/sign_config.toml" "$out_dir/portable_root/sign_config.toml"
  # The portable marker: presence-only semantics (content never read by
  # the app); the shipped copy carries a short explanation.
  printf 'LumiCatch portable marker. Keep this file beside lumicatch.exe: it pins the data directory next to the program (FR-SH-05). Deleting it turns this copy into an installed-layout copy.\n' \
    > "$out_dir/portable_root/portable.marker"

  # Zip the four entries flat in the archive root. The zip CLI is absent
  # on a stock Git Bash, so the archive step falls back across the tools
  # every entry point can rely on: zip → Windows' bsdtar (System32, zip
  # via -a) → PowerShell's Compress-Archive.
  local archive_ok=false
  if command -v zip >/dev/null 2>&1; then
    ( cd "$out_dir/portable_root" && zip -q -r "$zip_path" \
        lumicatch.exe WebView2Loader.dll sign_config.toml portable.marker ) \
      && archive_ok=true
  elif [ -x "/c/windows/System32/tar.exe" ] || [ -f "/c/windows/System32/tar.exe" ]; then
    ( cd "$out_dir/portable_root" && /c/windows/System32/tar.exe -a -cf "$zip_path" \
        lumicatch.exe WebView2Loader.dll sign_config.toml portable.marker ) \
      && archive_ok=true
  elif command -v powershell >/dev/null 2>&1; then
    powershell -NoProfile -Command \
      "Compress-Archive -Path 'lumicatch.exe','WebView2Loader.dll','sign_config.toml','portable.marker' -DestinationPath '$(cygpath -w "$zip_path" 2>/dev/null || echo "$zip_path")' -Force" \
      >/dev/null && archive_ok=true
  fi
  if [ "$archive_ok" != true ] || [ ! -f "$zip_path" ]; then
    echo "    FAILED: portable zip - the archive step failed (no zip CLI, bsdtar, or Compress-Archive available)" >&2
    rm -rf "$out_dir/portable_root"
    return 1
  fi
  rm -rf "$out_dir/portable_root"

  # NFR-RES-01 applies to the portable zip the same way it applies to the
  # installers: the artifact stays under the 15 MiB budget.
  local size_bytes
  size_bytes="$(wc -c < "$zip_path" | tr -d '[:space:]')"
  echo "    ${zip_path#"$ROOT_DIR"/}  ${size_bytes} bytes"
  if [ "$size_bytes" -ge "$((15 * 1024 * 1024))" ]; then
    echo "    FAILED: NFR-RES-01 - the portable zip is over the 15 MiB limit" >&2
    return 1
  fi
}

echo "==> [build] assembling the portable zip (FR-SH-05)"
fail=0
# The portable zip is a Windows-only artifact (the exe and the gnu-host
# runtime DLL are Windows binaries; a macOS portable edition is not in
# the spec — see record.md's ASSUMPTION ledger). The gate below is the
# same build_platform branch the artifact-gates section uses: skip on
# macOS/Linux, build on Windows. Without this guard the step would fail
# the whole script on a macOS release build (no lumicatch.exe exists
# there — T 4.10's macOS gate would break).
case "$(uname -s)" in
  MINGW*|MSYS*|CYGWIN*) build_portable_zip || fail=1 ;;
  *)
    echo "    portable zip skipped (Windows-only artifact; this is $(uname -s))"
    ;;
esac

# --- T 4.3 / FR-SH-04: artifact manifest + release gates -----------------
# release-process.md 制品命名规范 + NFR-RES-01 size gate (each installer
# < 15 MiB) + the release secret gate (no `.secrets` entry and no `*.seed`
# entry anywhere under the bundle tree — the dev activation seed must never
# ship). Gates skip only when no bundle output exists at all; anything
# built must pass every gate.
echo "==> [build] artifact manifest + release gates"
bundle_dir="${ROOT_DIR}/src-tauri/target/release/bundle"
size_limit_bytes=$((15 * 1024 * 1024))

if [ ! -d "$bundle_dir" ]; then
  echo "    no bundle output at src-tauri/target/release/bundle - gates skipped"
else
  version="$(node -p "require('./package.json').version")"
  expected_nsis="LumiCatch_${version}_x64-setup.exe"
  expected_dmg_aarch64="LumiCatch_${version}_aarch64.dmg"
  expected_dmg_x64="LumiCatch_${version}_x64.dmg"
  expected_portable="LumiCatch_${version}_x64-portable.zip"
  case "$(uname -s)" in
    MINGW*|MSYS*|CYGWIN*) build_platform="windows" ;;
    Darwin) build_platform="macos" ;;
    *) build_platform="other" ;;
  esac

  # 1) existence + naming convention (release-process.md 制品命名规范):
  #    the current platform's installer must exist, and every installer
  #    file in the tree must carry one of the expected names (stale
  #    artifacts of other versions fail the gate — clean before releasing).
  #    T 4.4: the portable zip is an expected Windows artifact under
  #    bundle/portable/ (release-process.md's 命名规范 names it).
  if [ "$build_platform" = "windows" ]; then
    if [ ! -f "${bundle_dir}/nsis/${expected_nsis}" ]; then
      echo "    FAILED: expected NSIS installer '${expected_nsis}' not found under bundle/nsis/" >&2
      fail=1
    fi
    if [ ! -f "${bundle_dir}/portable/${expected_portable}" ]; then
      echo "    FAILED: expected portable zip '${expected_portable}' not found under bundle/portable/" >&2
      fail=1
    fi
  elif [ "$build_platform" = "macos" ]; then
    dmg_found=0
    for name in "$expected_dmg_aarch64" "$expected_dmg_x64"; do
      if [ -f "${bundle_dir}/dmg/${name}" ]; then dmg_found=1; fi
    done
    if [ "$dmg_found" = "0" ]; then
      echo "    FAILED: expected DMG '${expected_dmg_aarch64}' or '${expected_dmg_x64}' not found under bundle/dmg/" >&2
      fail=1
    fi
  fi

  # 2) manifest + NFR-RES-01 size gate (< 15 MiB per artifact — the
  #    installers and the portable zip alike; the portable step already
  #    enforced its own budget, the manifest line is the record).
  while IFS= read -r -d '' f; do
    case "$(basename "$f")" in
      "$expected_nsis"|"$expected_dmg_aarch64"|"$expected_dmg_x64"|"$expected_portable") ;;
      *)
        echo "    FAILED: naming convention - unexpected artifact name '$(basename "$f")' (expected one of: ${expected_nsis} / ${expected_dmg_aarch64} / ${expected_dmg_x64} / ${expected_portable})" >&2
        fail=1
        ;;
    esac
    size_bytes="$(wc -c < "$f" | tr -d '[:space:]')"
    size_mib="$(awk -v b="$size_bytes" 'BEGIN{printf "%.2f", b/1048576}')"
    echo "    ${f#"$ROOT_DIR"/}  ${size_mib} MiB (${size_bytes} bytes)"
    if [ "$size_bytes" -ge "$size_limit_bytes" ]; then
      echo "    FAILED: NFR-RES-01 - $(basename "$f") is ${size_mib} MiB, the limit is 15 MiB" >&2
      fail=1
    fi
  done < <(find "$bundle_dir" -type f \( -name "*.exe" -o -name "*.dmg" -o -name "*-portable.zip" \) -print0)

  # 3) release secret gate: no `.secrets` entries and no `*.seed` entries.
  while IFS= read -r -d '' s; do
    echo "    FAILED: release secret gate - forbidden entry in the bundle tree: ${s#"$ROOT_DIR"/}" >&2
    fail=1
  done < <(find "$bundle_dir" \( -name ".secrets" -o -name "*.seed" \) -print0)
fi

if [ "$fail" != "0" ]; then
  echo "==> [build] artifact gates FAILED" >&2
  exit 1
fi
echo "==> [build] artifact gates passed"
