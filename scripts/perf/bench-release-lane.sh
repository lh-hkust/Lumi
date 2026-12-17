#!/usr/bin/env bash
# bench-release-lane.sh — TODO-D-04 (RES-03/FLW-02 release-bench lane)
#
# Builds and runs the measurement-only bench binary: a release-profile
# build with the `bench-fixture` cargo feature ON, isolated under
# src-tauri/target-bench/ (never under the canonical target/release/).
#
# The bench binary is NOT a shipping artifact. It exists solely for
# offline RES-03/FLW-02 measurement (the fixture lane compiled into a
# release profile). check-artifact rule 4 enforces that token-bearing
# exes only live under target/debug/** or target-bench/** (with
# bench-manifest.json sidecar).
#
# Usage:
#   ./scripts/perf/bench-release-lane.sh [--build-only|--run-only|--clippy-only]
#
# Steps:
#   1) Build frontend assets (same dist the shipping release embeds)
#   2) Isolated cargo build --release --features bench-fixture
#      (CARGO_TARGET_DIR=src-tauri/target-bench)
#   3) Generate bench-manifest.json sidecar (sha256, feature set, rustc,
#      timestamp, NOT-FOR-DISTRIBUTION marker)
#   4) Run the bench binary in a sandbox data dir with CDP debugging port
#   5) Summary
#
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/../.." && pwd)"
BENCH_TARGET="$ROOT_DIR/src-tauri/target-bench"
BENCH_EXE="$BENCH_TARGET/release/lumicatch.exe"
MANIFEST="$BENCH_TARGET/bench-manifest.json"
SANDBOX_DIR="$BENCH_TARGET/sandbox-data"

MODE="${1:---full}"

cd "$ROOT_DIR"

verify_clippy() {
  echo "==> [bench-lane 0/5] clippy feature combination verification"
  CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}" \
  CARGO_TARGET_DIR="$BENCH_TARGET" \
    cargo clippy --all-targets --release --features bench-fixture -- -D warnings
  echo "    clippy: clean (feature combination verified)"
}

build_frontend() {
  echo "==> [bench-lane 1/5] frontend build (pnpm build)"
  pnpm build
  echo "    frontend: dist/ ready"
}

build_bench() {
  echo "==> [bench-lane 2/5] isolated cargo build --release --features bench-fixture"
  mkdir -p "$BENCH_TARGET"
  CARGO_BUILD_JOBS="${CARGO_BUILD_JOBS:-2}" \
  CARGO_TARGET_DIR="$BENCH_TARGET" \
    cargo build --release --features bench-fixture
  if [ ! -f "$BENCH_EXE" ]; then
    echo "ERROR: bench binary not found at $BENCH_EXE" >&2
    exit 1
  fi
  echo "    binary: $BENCH_EXE ($(du -h "$BENCH_EXE" | cut -f1))"
}

generate_manifest() {
  echo "==> [bench-lane 3/5] generating bench-manifest.json sidecar"
  local sha256 rustc_version timestamp
  sha256=$(sha256sum "$BENCH_EXE" | cut -d' ' -f1)
  rustc_version=$(rustc --version)
  timestamp=$(date -u +"%Y-%m-%dT%H:%M:%SZ")
  cat > "$MANIFEST" <<EOF
{
  "binary": "src-tauri/target-bench/release/lumicatch.exe",
  "sha256": "$sha256",
  "features": ["bench-fixture"],
  "build_command": "CARGO_TARGET_DIR=src-tauri/target-bench cargo build --release --features bench-fixture",
  "rustc": "$rustc_version",
  "timestamp": "$timestamp",
  "marker": "NOT-FOR-DISTRIBUTION",
  "note": "Measurement-only bench lane (TODO-D-04). Not a shipping artifact."
}
EOF
  echo "    manifest: $MANIFEST"
  cat "$MANIFEST"
}

run_bench() {
  echo "==> [bench-lane 4/5] launching bench binary (sandbox data dir + CDP)"
  mkdir -p "$SANDBOX_DIR"
  echo "    sandbox: $SANDBOX_DIR"
  echo "    CDP: http://localhost:9561/json"
  echo "    (press Ctrl+C to stop the bench binary when measurement is done)"
  LUMICATCH_DEV_FIXTURES=1 \
  LUMICATCH_DATA_DIR="$SANDBOX_DIR" \
  WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS="--remote-debugging-port=9561" \
    "$BENCH_EXE"
}

summary() {
  echo "==> [bench-lane 5/5] summary"
  echo "    binary: $BENCH_EXE"
  echo "    manifest: $MANIFEST"
  echo "    sandbox: $SANDBOX_DIR"
  echo "    CDP endpoint: http://localhost:9561/json"
  echo ""
  echo "    Next: run scripts/perf/res03-flw02-bench.mjs to collect"
  echo "    RES-03 (RSS peak) and FLW-02 (fps) measurements."
}

case "$MODE" in
  --build-only)
    build_frontend
    build_bench
    generate_manifest
    summary
    ;;
  --run-only)
    run_bench
    ;;
  --clippy-only)
    verify_clippy
    ;;
  --full|*)
    build_frontend
    build_bench
    generate_manifest
    summary
    echo ""
    echo "    Run --run-only to start the bench binary:"
    echo "    $0 --run-only"
    ;;
esac
