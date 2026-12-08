#!/usr/bin/env node
// check-artifact — LumiCatch artifact fake-data gate (audit-r1, Must-4).
//
// Two scans; any hit exits non-zero (1):
//   1. Frontend bundle: every file under dist/assets/** must not contain the
//      forbidden tokens (v1 word list): fixture.local, 样例, mock-.
//      These tokens indicate that dev-only fixture/platform/sample data or
//      mock-login wiring leaked into the production bundle.
//   2. Release binary: when src-tauri/target/release/lumicatch.exe exists,
//      scan its bytes for LUMICATCH_DEV_FIXTURES, LUMICATCH_MOCK_LOGIN,
//      fixture.local, and mock-sessionid. These should be eliminated by
//      #[cfg(debug_assertions)] compilation gates (audit-r1 Must-3).
//
// The word list is intentionally narrow (v1): fixture.local / 样例 / mock-.
// The bare token "fixture" is NOT in v1 because serde JSON traces may appear
// in the Rust binary; it tightens to "fixture" after Must-2 lands.
//
// Standalone gate; scripts/check.sh adopts it as step 8/8 (audit-r1).
// Usage: node scripts/check-artifact.mjs  (or: bash scripts/check-artifact.sh)

import { readFileSync, readdirSync, existsSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join, relative, sep } from "node:path";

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

// --- forbidden tokens ------------------------------------------------------
// v1 word list per audit-r1 门禁草案.
const DIST_TOKENS = ["fixture.local", "样例", "mock-"];
const EXE_TOKENS = [
  "LUMICATCH_DEV_FIXTURES",
  "LUMICATCH_MOCK_LOGIN",
  "fixture.local",
  "mock-sessionid",
];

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

// --- main ------------------------------------------------------------------
function main() {
  const issues = [];
  let distFiles = 0;

  console.log("==> [artifact 1/2] frontend bundle scan (dist/assets/**)");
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

  console.log("==> [artifact 2/2] release binary scan (lumicatch.exe)");
  if (!existsSync(RELEASE_EXE)) {
    console.log("    lumicatch.exe not found — skipped (run cargo build --release first)");
  } else {
    const sizeMB = (statSync(RELEASE_EXE).size / (1024 * 1024)).toFixed(1);
    const hits = scanBinaryFile(RELEASE_EXE, EXE_TOKENS);
    console.log(`    binary: ${sizeMB} MB`);
    if (hits.length === 0) {
      console.log("    no forbidden tokens found");
    } else {
      for (const hit of hits) {
        issues.push(
          `[exe] ${hit.file} — forbidden token "${hit.token}" ×${hit.count}`,
        );
      }
    }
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
