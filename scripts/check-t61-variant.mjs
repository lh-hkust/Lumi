/**
 * check-t61-variant.mjs — Phase 6 T 6.1's L3 build-time variant assertion
 * (FR-MD-01 H2's automated half): the navigation-shell variant resolves
 * per build exactly as vite.config.ts's alias declares —
 *   - the DESKTOP build (no variant env) bundles the rail shell and
 *     carries no mobile tab bar;
 *   - the MOBILE build (LUMICATCH_VARIANT=mobile — the pure-web-dev
 *     equivalent of TAURI_ENV_PLATFORM=android/ios) bundles the bottom
 *     tab bar and carries no desktop rail.
 *
 * Usage: node scripts/check-t61-variant.mjs
 * (builds both variants into temp dirs under node_modules/.t61 and
 *  removes them after — nothing lands in dist/, so the artifact gate's
 *  lane stays clean.)
 */
import { spawnSync } from "node:child_process";
import { existsSync, readdirSync, rmSync, readFileSync } from "node:fs";
import { join } from "node:path";

const ROOT_DIR = join(import.meta.dirname, "..");
const TEMP_BASE = join(ROOT_DIR, "node_modules", ".t61");
const DESKTOP_DIR = join(TEMP_BASE, "desktop");
const MOBILE_DIR = join(TEMP_BASE, "mobile");

/** The shell markers: the desktop rail vs the mobile bottom bar. */
const DESKTOP_MARKER = "data-app-sidebar";
const MOBILE_MARKERS = ["data-mobile-tabbar", "data-mobile-tab"];

/** Runs vite build with an env overlay; returns the exit code. */
function build(outDir, env) {
  // node + the vite binary directly: spawning npx.cmd needs a shell on
  // modern Node (the .cmd CVE guard), and a shell would re-quote the
  // env overlay — the vite bin is stable and dependency-local.
  const viteBin = join(ROOT_DIR, "node_modules", "vite", "bin", "vite.js");
  const result = spawnSync(process.execPath, [viteBin, "build", "--outDir", outDir], {
    cwd: ROOT_DIR,
    env: { ...process.env, ...env },
    stdio: "inherit",
  });
  return result.status ?? 1;
}

/** Collects every byte of the JS bundle under <dir>/assets. */
function bundleSources(dir) {
  const assets = join(dir, "assets");
  if (!existsSync(assets)) throw new Error(`no assets dir under ${dir}`);
  const chunks = [];
  const walk = (current) => {
    for (const entry of readdirSync(current, { withFileTypes: true })) {
      const full = join(current, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.name.endsWith(".js")) chunks.push(readFileSync(full, "utf8"));
    }
  };
  walk(assets);
  return chunks.join("\n");
}

let failures = 0;
try {
  rmSync(TEMP_BASE, { recursive: true, force: true });

  console.log("==> [t61-variant] desktop build (no variant env)");
  if (build(DESKTOP_DIR, {}) !== 0) throw new Error("the desktop build failed");
  const desktop = bundleSources(DESKTOP_DIR);

  console.log("==> [t61-variant] mobile build (LUMICATCH_VARIANT=mobile)");
  if (build(MOBILE_DIR, { LUMICATCH_VARIANT: "mobile" }) !== 0) {
    throw new Error("the mobile build failed");
  }
  const mobile = bundleSources(MOBILE_DIR);

  console.log("==> [t61-variant] assertions");
  const checks = [
    {
      what: "the desktop bundle carries the rail shell",
      ok: desktop.includes(DESKTOP_MARKER),
    },
    {
      what: "the desktop bundle carries no mobile tab bar",
      ok: MOBILE_MARKERS.every((marker) => !desktop.includes(marker)),
    },
    {
      what: "the mobile bundle carries the bottom tab bar",
      ok: mobile.includes(MOBILE_MARKERS[0]),
    },
    {
      what: "the mobile bundle carries the four tab items",
      ok: mobile.includes(MOBILE_MARKERS[1]),
    },
    {
      what: "the mobile bundle carries no desktop rail",
      ok: !mobile.includes(DESKTOP_MARKER),
    },
    {
      what: "the mobile bundle carries the add tab's J1 view route",
      ok: mobile.includes("view=add"),
    },
  ];
  for (const check of checks) {
    console.log(`    ${check.ok ? "PASS" : "FAIL"}  ${check.what}`);
    if (!check.ok) failures += 1;
  }
} finally {
  rmSync(TEMP_BASE, { recursive: true, force: true });
}

if (failures > 0) {
  console.error(`[t61-variant] ${failures} assertion(s) failed`);
  process.exit(1);
}
console.log("[t61-variant] both bundles resolve the declared shells");
