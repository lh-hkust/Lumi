#!/usr/bin/env node
// check-artifact — LumiCatch artifact fake-data gate (audit-r1, Must-4).
//
// Seven scans (v3 — rules 1/2 frozen from v1, rules 3/4 added by TODO-D-04,
// rules 5/6/7 added by Phase 6 T 6.2 / FR-MD-02-A2 + A3); any hit exits
// non-zero (1):
//
//   1. Frontend bundle: every file under dist/assets/** must not contain the
//      forbidden tokens (v1 word list): fixture.local, 样例, mock-.
//      These tokens indicate that dev-only fixture/platform/sample data or
//      mock-login wiring leaked into the production bundle.
//      T 6.3 (FR-MD-03 rider F-1) extends the same word list to the mobile
//      lane: dist-mobile/assets/** is scanned with the identical tokens
//      whenever it exists (the Tauri CLI builds it on the android lanes;
//      a desktop-only checkout skips it like rule 2's exe). The APK's own
//      frontend bytes are brotli-compressed inside liblumicatch_lib.so
//      (tauri's EmbeddedAssets), so they are not readable in the archive
//      image — the dist-mobile scan IS the offline-reproducible check of
//      the exact byte source the APK embeds, and rule 6's raw APK scan
//      (extended to DIST_TOKENS too, T 6.3) covers the uncompressed
//      surfaces (the staged assets/ entries and the native libs' strings)
//      as defense in depth.
//      [v1 word list FROZEN; the dist-mobile extension is T 6.3 / F-1]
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
//   5. Desktop bundle mobile-residue scan (T 6.2 / FR-MD-02-A2): the mobile
//      frontend lane builds into dist-mobile/ (vite.config.ts, T 6.1); the
//      desktop artifact lane dist/ must carry no mobile residue — none of
//      the T 6.1 mobile-shell markers ("data-mobile-tabbar" /
//      "data-mobile-tab") in dist/assets/**, and no mobile artifact file
//      (*.apk / *.aab / *.so / AndroidManifest.xml) anywhere under dist/.
//      The desktop shell's own marker ("data-app-sidebar") must still be
//      present when dist/assets has JS (the lane is the desktop build's).
//      [NEW — v3 rule 5]
//
//   6. Mobile artifact naming / size lines (T 6.2 / FR-MD-02-A2): every
//      APK/AAB under src-tauri/gen/android/app/build/outputs/** must match the
//      Gradle/Tauri naming scheme, and release artifacts must stay under the
//      registered size lines (first-run measurements in
//      phases/evidence/multi-device/6a/t6-2/; T 6.5 ratifies the NFR values).
//      The forbidden desktop tokens are also scanned inside every APK/AAB
//      that is not a debug build (the archive entries are scanned
//      uncompressed; a release package carrying the dev-fixture lane is the
//      same leak rule 2 guards on the desktop binary). [NEW — v3 rule 6]
//
//   7. Desktop-only plugin compile surface (T 6.2 / FR-MD-02-A3):
//      a. Cargo.toml declares tauri-plugin-single-instance,
//         tauri-plugin-autostart, tauri-plugin-updater and rfd ONLY under the
//         desktop target table (never under the unconditional [dependencies]);
//      b. when cargo is available, `cargo metadata --filter-platform
//         aarch64-linux-android --locked` must not list those crates in the
//         lumicatch resolve node, while keyring / rusqlite / reqwest / sysinfo
//         (the engine's cross-target crates) must still be there;
//      c. every Android liblumicatch_lib.so under src-tauri/target/<android
//         triple>/** must not embed the desktop-only crates' identity strings
//         (debug builds carry registry paths; release strips but panics keep
//         crate names where they occur).
//      "Desktop byte-identical" is the other half: the desktop resolve
//      (x86_64-pc-windows-gnu, when cargo runs) must still list them.
//      [NEW — v3 rule 7]
//
// The word list is intentionally narrow (v1): fixture.local / 样例 / mock-.
// The bare token "fixture" is NOT in v1 because serde JSON traces may appear
// in the Rust binary; it tightens to "fixture" after Must-2 lands.
//
// Standalone gate (plain Node — rule 7b uses cargo only when it is on PATH
// and reports "skipped" otherwise); scripts/check.sh adopts it as step 9/9.
// Usage: node scripts/check-artifact.mjs  (or: bash scripts/check-artifact.sh)

import { spawnSync } from "node:child_process";
import { readFileSync, readdirSync, existsSync, statSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { join, relative, sep, basename } from "node:path";

const SCRIPT_DIR = fileURLToPath(new URL(".", import.meta.url));
const ROOT_DIR = join(SCRIPT_DIR, "..");

const DIST_ASSETS_DIR = join(ROOT_DIR, "dist", "assets");
// The mobile frontend lane's assets (T 6.3 / F-1): scanned with the same
// DIST_TOKENS whenever a mobile build produced it.
const DIST_MOBILE_ASSETS_DIR = join(ROOT_DIR, "dist-mobile", "assets");
const RELEASE_EXE = join(
  ROOT_DIR,
  "src-tauri",
  "target",
  "release",
  "lumicatch.exe",
);
const SRC_TAURI_DIR = join(ROOT_DIR, "src-tauri");
const BENCH_TARGET_DIR = join(ROOT_DIR, "src-tauri", "target-bench");
const GEN_ANDROID_DIR = join(SRC_TAURI_DIR, "gen", "android");
const ANDROID_OUTPUTS_DIR = join(GEN_ANDROID_DIR, "app", "build", "outputs");
const CARGO_MANIFEST = join(SRC_TAURI_DIR, "Cargo.toml");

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

// --- rule 5: desktop lane free of mobile residue ----------------------------
// The shell markers are T 6.1's (scripts/check-t61-variant.mjs keeps the
// variant resolution itself honest; this rule keeps the two lanes apart).
const DESKTOP_SHELL_MARKER = "data-app-sidebar";
const MOBILE_SHELL_MARKERS = ["data-mobile-tabbar", "data-mobile-tab"];
const MOBILE_ARTIFACT_SUFFIXES = [".apk", ".aab", ".so", "AndroidManifest.xml"];

// --- rule 6: mobile artifact naming / size lines -----------------------------
const APK_NAME = /^app-(universal|arm64|arm|x86|x86_64)-(debug|release)(-unsigned)?\.apk$/;
// AGP names a bundle after its build type plus the variant dimension when
// one exists (`universalRelease` -> app-universal-release.aab); a project
// without that dimension emits the bare form. Both are the registered
// scheme (first-run measurement: T 6.2 release build, 2026-12-22).
const AAB_NAME = /^app-(universal-)?(debug|release)(-unsigned)?\.aab$/;
// Size lines (MB). The Windows installer line is <15 MB (NFR-RES-01); the
// mobile lines are T 6.2's first-run ceilings (first release measurements
// with headroom, phases/evidence/multi-device/6a/t6-2/), to be tightened to
// the ratified mobile NFR values by T 6.5 (phase-6 §4.7).
const RELEASE_APK_MAX_MB = 120;
const RELEASE_AAB_MAX_MB = 120;

// --- rule 7: desktop-only crates off the Android compile surface -------------
const DESKTOP_ONLY_CRATES = [
  "tauri-plugin-single-instance",
  "tauri-plugin-autostart",
  "tauri-plugin-updater",
  "rfd",
];
// The registry directory spelling of each crate — what a debug build's panic
// and path strings embed (`<registry>/tauri-plugin-updater-2.14.1/src/...`).
const DESKTOP_ONLY_CRATE_TOKENS = DESKTOP_ONLY_CRATES.map((crate) => `/${crate}-`);
const ENGINE_CROSS_TARGET_CRATES = ["keyring", "rusqlite", "reqwest", "sysinfo"];
const ANDROID_FILTER_TRIPLE = "aarch64-linux-android";
const DESKTOP_FILTER_TRIPLE = "x86_64-pc-windows-gnu";
const DESKTOP_TARGET_TABLE_HEADER =
  `[target.'cfg(not(any(target_os = "android", target_os = "ios")))'.dependencies]`;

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

  // === RULE 1 (FROZEN from v1; mobile lane added T 6.3 / F-1) =============
  // Frontend bundle scan: the desktop lane dist/assets/** (v1, frozen)
  // plus the mobile lane dist-mobile/assets/** with the identical word
  // list (F-1: the mobile bundle is the byte source the APK embeds, so
  // this scan is the release gate's offline-reproducible check of the
  // APK's frontend JS).
  console.log("==> [artifact 1/7] frontend bundle scan (dist/assets/** + dist-mobile/assets/**)");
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
    console.log(`    desktop files scanned: ${distFiles}`);
  }
  let mobileFiles = 0;
  if (!existsSync(DIST_MOBILE_ASSETS_DIR)) {
    console.log("    dist-mobile/assets/ not found — skipped (mobile build not run)");
  } else {
    for (const filePath of walkFiles(DIST_MOBILE_ASSETS_DIR)) {
      mobileFiles++;
      const hits = scanTextFile(filePath, DIST_TOKENS);
      for (const hit of hits) {
        issues.push(
          `[dist-mobile] ${hit.file}:${hit.line}:${hit.column} forbidden token "${hit.token}"`,
        );
      }
    }
    console.log(`    mobile files scanned: ${mobileFiles}`);
  }

  // === RULE 2 (FROZEN from v1) — canonical release binary scan ===========
  // Also the structural assertion that bench-fixture was NOT enabled:
  // feature ON → fixture module compiles → EXE_TOKENS bytes appear → caught.
  console.log("==> [artifact 2/7] release binary scan (lumicatch.exe)");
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
  console.log("==> [artifact 3/7] build path zero bench-fixture reference");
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
  console.log("==> [artifact 4/7] full-tree app-binary scan (lumicatch*.exe)");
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

  // === RULE 5 (NEW v3, T 6.2) — desktop lane free of mobile residue =========
  // FR-MD-02-A2: the mobile frontend builds into dist-mobile/ (T 6.1); the
  // desktop lane dist/ must carry no mobile shell marker and no mobile
  // artifact file, and must still be the desktop build's (its shell marker).
  console.log("==> [artifact 5/7] desktop lane mobile-residue scan (dist/)");
  {
    const distDir = join(ROOT_DIR, "dist");
    if (!existsSync(distDir)) {
      console.log("    dist/ not found — skipped (run pnpm build first)");
    } else {
      let filesScanned = 0;
      let jsSeen = false;
      let desktopShellSeen = false;
      for (const filePath of walkFiles(distDir)) {
        filesScanned++;
        const posixPath = toPosix(relative(ROOT_DIR, filePath));
        if (MOBILE_ARTIFACT_SUFFIXES.some((suffix) => posixPath.endsWith(suffix))) {
          issues.push(
            `[dist-mobile-residue] ${posixPath} — mobile artifact file inside the desktop lane dist/`,
          );
        }
        if (!posixPath.startsWith("dist/assets/") || !posixPath.endsWith(".js")) continue;
        const text = readFileSync(filePath, "utf8");
        jsSeen = true;
        if (text.includes(DESKTOP_SHELL_MARKER)) desktopShellSeen = true;
        for (const marker of MOBILE_SHELL_MARKERS) {
          if (text.includes(marker)) {
            issues.push(
              `[dist-mobile-residue] ${posixPath} — mobile shell marker "${marker}" in the desktop bundle`,
            );
          }
        }
      }
      // The converse half: a desktop lane that lost its own shell is just
      // as wrong as one that gained the mobile shell.
      if (jsSeen && !desktopShellSeen) {
        issues.push(
          `[dist-mobile-residue] dist/assets/*.js — desktop shell marker "${DESKTOP_SHELL_MARKER}" missing (the desktop lane must stay the desktop build's)`,
        );
      }
      console.log(`    files scanned: ${filesScanned} (mobile shell markers: ${MOBILE_SHELL_MARKERS.length}, mobile artifact suffixes: ${MOBILE_ARTIFACT_SUFFIXES.length})`);
    }
  }

  // === RULE 6 (NEW v3, T 6.2) — mobile artifact naming / size lines =========
  // FR-MD-02-A2: every APK/AAB Gradle produced must follow the naming scheme,
  // stay under the registered release lines, and (release) carry none of the
  // dev-fixture tokens. The token scan is a raw byte scan: AGP stores native
  // libraries uncompressed in the APK (extractNativeLibs=false, the default
  // since minSdk 23), so the Rust library's bytes — where the fixture lane
  // would live — are visible in the archive image.
  console.log("==> [artifact 6/7] mobile artifact naming / size lines (APK/AAB)");
  {
    let mobileArtifacts = 0;
    if (!existsSync(ANDROID_OUTPUTS_DIR)) {
      console.log("    no Android build outputs — skipped (tauri android build first)");
    } else {
      for (const filePath of walkFiles(ANDROID_OUTPUTS_DIR)) {
        const name = basename(filePath);
        const isApk = name.endsWith(".apk");
        const isAab = name.endsWith(".aab");
        if (!isApk && !isAab) continue;
        mobileArtifacts++;
        const posixPath = toPosix(relative(ROOT_DIR, filePath));
        const naming = isApk ? APK_NAME : AAB_NAME;
        if (!naming.test(name)) {
          issues.push(`[mobile-artifact] ${posixPath} — name outside the registered scheme (${naming})`);
        }
        const release = /release/.test(name);
        const sizeMB = statSync(filePath).size / (1024 * 1024);
        const line = isApk ? RELEASE_APK_MAX_MB : RELEASE_AAB_MAX_MB;
        console.log(`    ${posixPath} — ${sizeMB.toFixed(1)} MB${release ? ` (release line ${line} MB)` : ""}`);
        if (!release) continue;
        if (sizeMB > line) {
          issues.push(`[mobile-artifact] ${posixPath} — ${sizeMB.toFixed(1)} MB exceeds the registered ${line} MB line`);
        }
        for (const hit of scanBinaryFile(filePath, EXE_TOKENS)) {
          issues.push(`[mobile-artifact] ${posixPath} — forbidden token "${hit.token}" ×${hit.count}`);
        }
        // T 6.3 / F-1: the v1 frontend word list over the raw archive
        // image too — defense in depth for the uncompressed surfaces
        // (the staged assets/ entries, the native libs' path strings).
        // The APK's embedded frontend JS itself is brotli-compressed
        // inside liblumicatch_lib.so and invisible to a raw scan; the
        // dist-mobile/assets scan (rule 1's mobile lane) is that byte
        // source's own gate.
        for (const hit of scanBinaryFile(filePath, DIST_TOKENS)) {
          issues.push(`[mobile-artifact] ${posixPath} — forbidden frontend token "${hit.token}" ×${hit.count}`);
        }
      }
      console.log(`    mobile artifacts found: ${mobileArtifacts}`);
    }
  }

  // === RULE 7 (NEW v3, T 6.2) — desktop-only plugin compile surface =========
  // FR-MD-02-A3: the desktop-exclusive crates are gated off the Android
  // target by (a) the manifest's target table, (b) the resolved dependency
  // graph for the Android triple, and (c) the built Android library's bytes;
  // the desktop resolve must still list them (byte-identical desktop set).
  console.log("==> [artifact 7/7] desktop-only plugin compile surface (cfg(desktop) gates)");
  {
    // 7a — manifest tables
    if (!existsSync(CARGO_MANIFEST)) {
      issues.push("[compile-surface] src-tauri/Cargo.toml not found");
    } else {
      const tablesOf = new Map(DESKTOP_ONLY_CRATES.map((crate) => [crate, new Set()]));
      let table = null;
      for (const rawLine of readFileSync(CARGO_MANIFEST, "utf8").split(/\r?\n/)) {
        const line = rawLine.trim();
        if (line.startsWith("[")) {
          table = line.replace(/\s+/g, " ");
          continue;
        }
        if (table === null || line.startsWith("#") || line === "") continue;
        const match = /^([A-Za-z0-9_-]+)\s*=/.exec(line);
        if (!match || !tablesOf.has(match[1])) continue;
        tablesOf.get(match[1]).add(table);
      }
      for (const [crate, tables] of tablesOf) {
        const onlyDesktopTable = tables.size === 1 && tables.has(DESKTOP_TARGET_TABLE_HEADER);
        if (!onlyDesktopTable) {
          issues.push(
            `[compile-surface] src-tauri/Cargo.toml: "${crate}" is declared under {${[...tables].join(", ") || "no table"}} — it must appear only under ${DESKTOP_TARGET_TABLE_HEADER}`,
          );
        }
      }
      console.log(`    manifest crates asserted: ${DESKTOP_ONLY_CRATES.length} (desktop target table only)`);
    }

    // 7b — resolved graph per platform (cargo only when it is available)
    const cargoVersion = spawnSync("cargo", ["--version"], { encoding: "utf8" });
    if (cargoVersion.error || cargoVersion.status !== 0) {
      console.log("    cargo not available — resolve-graph assertion skipped");
    } else {
      const resolveDeps = (triple) => {
        const result = spawnSync(
          "cargo",
          ["metadata", "--format-version", "1", "--locked", "--filter-platform", triple],
          { cwd: SRC_TAURI_DIR, encoding: "utf8", maxBuffer: 256 * 1024 * 1024 },
        );
        if (result.status !== 0) {
          const reason = (result.stderr || "").trim().split("\n").slice(-2).join(" | ");
          throw new Error(`cargo metadata --filter-platform ${triple} failed: ${reason}`);
        }
        const metadata = JSON.parse(result.stdout);
        const pkg = metadata.packages.find((entry) => entry.name === "lumicatch");
        const node = metadata.resolve.nodes.find((entry) => entry.id === pkg.id);
        // cargo spells resolve names with underscores (the extern-crate
        // spelling); normalize to the manifest's hyphenated names.
        return new Set(node.deps.map((dep) => dep.name.replace(/_/g, "-")));
      };
      try {
        const android = resolveDeps(ANDROID_FILTER_TRIPLE);
        const desktop = resolveDeps(DESKTOP_FILTER_TRIPLE);
        for (const crate of DESKTOP_ONLY_CRATES) {
          if (android.has(crate)) {
            issues.push(`[compile-surface] ${ANDROID_FILTER_TRIPLE} resolve lists desktop-only crate "${crate}"`);
          }
          if (!desktop.has(crate)) {
            issues.push(`[compile-surface] ${DESKTOP_FILTER_TRIPLE} resolve lost desktop crate "${crate}" (the desktop dependency set must stay unchanged)`);
          }
        }
        for (const crate of ENGINE_CROSS_TARGET_CRATES) {
          if (!android.has(crate)) {
            issues.push(`[compile-surface] ${ANDROID_FILTER_TRIPLE} resolve lost the engine crate "${crate}"`);
          }
        }
        console.log(
          `    resolve asserted: ${DESKTOP_ONLY_CRATES.length} desktop-only crates absent on ${ANDROID_FILTER_TRIPLE} and present on ${DESKTOP_FILTER_TRIPLE}; ${ENGINE_CROSS_TARGET_CRATES.length} engine crates present on both`,
        );
      } catch (error) {
        issues.push(`[compile-surface] ${error.message}`);
      }
    }

    // 7c — built Android libraries carry no desktop-only crate identity
    const targetDir = join(SRC_TAURI_DIR, "target");
    if (existsSync(targetDir)) {
      let libs = 0;
      for (const filePath of walkFiles(targetDir)) {
        if (basename(filePath) !== "liblumicatch_lib.so") continue;
        libs++;
        const posixPath = toPosix(relative(ROOT_DIR, filePath));
        for (const hit of scanBinaryFile(filePath, DESKTOP_ONLY_CRATE_TOKENS)) {
          issues.push(`[compile-surface] ${posixPath} — desktop-only crate identity "${hit.token}" ×${hit.count}`);
        }
      }
      console.log(`    Android libraries scanned: ${libs}`);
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
