#!/usr/bin/env node
// check-artifact — LumiCatch artifact fake-data gate (audit-r1, Must-4).
//
// Four scans (v2 — rules 1/2 frozen from v1, rules 3/4 added by TODO-D-04);
// any hit exits non-zero (1):
//
//   1. Frontend bundle: every file under dist/assets/** must not contain the
//      forbidden tokens (v1 word list): fixture.local, 样例, mock-.
//      These tokens indicate that dev-only fixture/platform/sample data or
//      mock-login wiring leaked into the production bundle.
//      [FROZEN — v1 rule 1, byte-identical]
//
//   2. Release binary: when src-tauri/target/release/lumicatch.exe exists,
//      scan its bytes for LUMICATCH_DEV_FIXTURES, LUMICATCH_MOCK_LOGIN,
//      fixture.local, and mock-sessionid. These should be eliminated by
//      #[cfg(debug_assertions)] compilation gates (audit-r1 Must-3).
//      This rule is also the structural assertion that the shipping binary
//      was NOT built with the bench-fixture feature: if the feature were
//      ON, the fixture module compiles, and its token bytes appear in the
//      binary — this rule catches them. [FROZEN — v1 rule 2, byte-identical;
//      comment升格: structural assertion for bench-fixture absence]
//
//   3. Build path zero-feature-reference (TODO-D-04): scan build entry
//      points (scripts/build.sh, scripts/build.ps1, src-tauri/tauri.conf.json)
//      for the string "bench-fixture" — any hit means the feature leaked
//      into the packaging chain. scripts/perf/** is the legitimate reference
//      zone and is excluded. [NEW — v2 rule 3]
//
//   4. Full-tree app-binary scan (TODO-D-04): recursively scan src-tauri/
//      (excluding .git) for files named lumicatch*.exe; for each, scan bytes
//      for EXE_TOKENS. Token-bearing exes are only allowed in:
//        (a) src-tauri/target/debug/** — dev build legitimate location
//        (b) src-tauri/target-bench/** — bench lane, REQUIRES bench-manifest.json
//            sidecar in the parent target-bench/ directory (missing = fail)
//      Any other location (repo root, dist/, canonical release path, etc.)
//      with token bytes = fail. [NEW — v2 rule 4]
//
// The word list is intentionally narrow (v1): fixture.local / 样例 / mock-.
// The bare token "fixture" is NOT in v1 because serde JSON traces may appear
// in the Rust binary; it tightens to "fixture" after Must-2 lands.
//
// Standalone gate; scripts/check.sh adopts it as step 8/8 (audit-r1).
// Usage: node scripts/check-artifact.mjs  (or: bash scripts/check-artifact.sh)

import { readFileSync, readdirSync, existsSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join, relative, sep, basename } from "node:path";

const SCRIPT_DIR = fileURLToPath(new URL(".", import.meta.url));
const ROOT_DIR = join(SCRIPT_DIR, "..");

const DIST_ASSETS_DIR = join(ROOT_DIR, "dist", "assets");
const RELEASE_EXE = join(
  ROOT_DIR,
  "src-tauri",
  "target",
  "release",
  "lumicatch.exe",
);
const SRC_TAURI_DIR = join(ROOT_DIR, "src-tauri");
const BENCH_TARGET_DIR = join(ROOT_DIR, "src-tauri", "target-bench");

// Build entry points scanned by rule 3 (the packaging chain — not scripts/perf/**)
const BUILD_ENTRY_FILES = [
  join(ROOT_DIR, "scripts", "build.sh"),
  join(ROOT_DIR, "scripts", "build.ps1"),
  join(ROOT_DIR, "src-tauri", "tauri.conf.json"),
];

// --- forbidden tokens ------------------------------------------------------
// v1 word list per audit-r1 门禁草案. [FROZEN]
const DIST_TOKENS = ["fixture.local", "样例", "mock-"];
const EXE_TOKENS = [
  "LUMICATCH_DEV_FIXTURES",
  "LUMICATCH_MOCK_LOGIN",
  "fixture.local",
  "mock-sessionid",
];

// The feature name scanned for in build entry points (rule 3)
const BENCH_FEATURE_NAME = "bench-fixture";

// --- helpers ---------------------------------------------------------------
function toPosix(path) {
  return path.split(sep).join("/");
}

function* walkFiles(dir) {
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    const full = join(dir, entry.name);
    if (entry.isDirectory()) yield* walkFiles(full);
    else if (entry.isFile()) yield full;
  }
}

/**
 * Scan a text file (UTF-8) for forbidden tokens. Returns an array of
 * `{ file, token, line, column }` hits.
 */
function scanTextFile(filePath, tokens) {
  const hits = [];
  const content = readFileSync(filePath, "utf8");
  const lines = content.split(/\r?\n/);
  for (let i = 0; i < lines.length; i++) {
    for (const token of tokens) {
      let col = lines[i].indexOf(token);
      while (col !== -1) {
        hits.push({
          file: toPosix(relative(ROOT_DIR, filePath)),
          token,
          line: i + 1,
          column: col + 1,
        });
        col = lines[i].indexOf(token, col + 1);
      }
    }
  }
  return hits;
}

/**
 * Scan a binary file for forbidden tokens. Reads the file as a Buffer and
 * searches for the UTF-8 byte sequence of each token.
 */
function scanBinaryFile(filePath, tokens) {
  const hits = [];
  const buf = readFileSync(filePath);
  for (const token of tokens) {
    const needle = Buffer.from(token, "utf8");
    let offset = buf.indexOf(needle);
    let count = 0;
    while (offset !== -1) {
      count++;
      offset = buf.indexOf(needle, offset + 1);
    }
    if (count > 0) {
      hits.push({
        file: toPosix(relative(ROOT_DIR, filePath)),
        token,
        count,
      });
    }
  }
  return hits;
}

/**
 * Check whether a posix path is under a given prefix.
 */
function isUnder(posixPath, prefix) {
  return posixPath === prefix || posixPath.startsWith(prefix + "/");
}

// --- main ------------------------------------------------------------------
function main() {
  const issues = [];
  let distFiles = 0;

  // === RULE 1 (FROZEN from v1) — frontend bundle scan ====================
  console.log("==> [artifact 1/4] frontend bundle scan (dist/assets/**)");
  if (!existsSync(DIST_ASSETS_DIR)) {
    console.log("    dist/assets/ not found — skipped (run pnpm build first)");
  } else {
    for (const filePath of walkFiles(DIST_ASSETS_DIR)) {
      distFiles++;
      const hits = scanTextFile(filePath, DIST_TOKENS);
      for (const hit of hits) {
        issues.push(
          `[dist] ${hit.file}:${hit.line}:${hit.column} forbidden token "${hit.token}"`,
        );
      }
    }
    console.log(`    files scanned: ${distFiles}`);
  }

  // === RULE 2 (FROZEN from v1) — canonical release binary scan ===========
  // Also the structural assertion that bench-fixture was NOT enabled:
  // feature ON → fixture module compiles → EXE_TOKENS bytes appear → caught.
  console.log("==> [artifact 2/4] release binary scan (lumicatch.exe)");
  if (!existsSync(RELEASE_EXE)) {
    console.log("    lumicatch.exe not found — skipped (run cargo build --release first)");
  } else {
    const sizeMB = (statSync(RELEASE_EXE).size / (1024 * 1024)).toFixed(1);
    const hits = scanBinaryFile(RELEASE_EXE, EXE_TOKENS);
    console.log(`    binary: ${sizeMB} MB`);
    if (hits.length === 0) {
      console.log("    no forbidden tokens found (bench-fixture structurally absent)");
    } else {
      for (const hit of hits) {
        issues.push(
          `[exe] ${hit.file} — forbidden token "${hit.token}" ×${hit.count}`,
        );
      }
    }
  }

  // === RULE 3 (NEW v2) — build path zero bench-fixture reference =========
  // Asserts that the packaging chain never enables the bench-fixture feature.
  // scripts/perf/** is the legitimate reference zone and is NOT scanned.
  console.log("==> [artifact 3/4] build path zero bench-fixture reference");
  let buildFilesScanned = 0;
  for (const buildFile of BUILD_ENTRY_FILES) {
    if (!existsSync(buildFile)) continue;
    buildFilesScanned++;
    const hits = scanTextFile(buildFile, [BENCH_FEATURE_NAME]);
    for (const hit of hits) {
      issues.push(
        `[build-path] ${hit.file}:${hit.line}:${hit.column} forbidden feature reference "${hit.token}"`,
      );
    }
  }
  console.log(`    build entry files scanned: ${buildFilesScanned}`);

  // === RULE 4 (NEW v2) — full-tree app-binary scan =======================
  // Recursively scan src-tauri/ for lumicatch*.exe; token-bearing exes
  // only allowed in target/debug/** or target-bench/** (with manifest).
  console.log("==> [artifact 4/4] full-tree app-binary scan (lumicatch*.exe)");
  let appBinsFound = 0;
  let appBinsWithTokens = 0;
  if (!existsSync(SRC_TAURI_DIR)) {
    console.log("    src-tauri/ not found — skipped");
  } else {
    for (const filePath of walkFiles(SRC_TAURI_DIR)) {
      const name = basename(filePath);
      // Match lumicatch*.exe (includes lumicatch.exe and deps/lumicatch-<hash>.exe)
      if (!name.startsWith("lumicatch") || !name.endsWith(".exe")) continue;
      appBinsFound++;
      const posixPath = toPosix(relative(ROOT_DIR, filePath));
      const tokenHits = scanBinaryFile(filePath, EXE_TOKENS);
      if (tokenHits.length === 0) continue; // clean binary, no concern
      appBinsWithTokens++;
      // Token-bearing exe: check if it's in an allowed location
      const inDebugDir = isUnder(posixPath, "src-tauri/target/debug");
      const inBenchDir = isUnder(posixPath, "src-tauri/target-bench");
      if (inDebugDir) {
        console.log(`    [ok] ${posixPath} — token-bearing exe in target/debug (dev build, allowed)`);
        continue;
      }
      if (inBenchDir) {
        // Require bench-manifest.json sidecar
        const manifestPath = join(BENCH_TARGET_DIR, "bench-manifest.json");
        if (existsSync(manifestPath)) {
          console.log(`    [ok] ${posixPath} — token-bearing exe in target-bench (bench lane, manifest present)`);
          continue;
        } else {
          issues.push(
            `[app-bin] ${posixPath} — token-bearing bench exe without bench-manifest.json sidecar`,
          );
          continue;
        }
      }
      // Not in any allowed location
      issues.push(
        `[app-bin] ${posixPath} — token-bearing exe outside allowed locations (target/debug or target-bench with manifest)`,
      );
    }
    console.log(`    app binaries found: ${appBinsFound} (with tokens: ${appBinsWithTokens})`);
  }

  if (issues.length > 0) {
    console.error(`\n[check-artifact] FAILED with ${issues.length} issue(s):`);
    for (const issue of issues) console.error(`  - ${issue}`);
    process.exitCode = 1;
  } else {
    console.log("[check-artifact] all checks passed");
  }
}

main();
