import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { APP_VERSION, buildScopeKey, isAppVersion } from "@/app-info";

/** The version `vite.config.ts` inlines — read from package.json on disk. */
const packageJson = JSON.parse(
  readFileSync(new URL("../package.json", import.meta.url), "utf-8"),
) as { version: string };

// The about section's build-time identity (T U.15) + the build-scope
// label (T 4.6 / FR-SH-09 ACT-02): the version is the one
// `vite.config.ts` inlines from `package.json` (the field the release
// process keeps in step with the Tauri and Cargo manifests), and the
// scope label follows the activation status API's build scope — a dev
// bundle is always a debug build. An unknown value is reported as
// unknown by the section — never replaced by a made-up one.

describe("the build-time app identity", () => {
  it("the version is package.json's, inlined by the Vite define", () => {
    expect(APP_VERSION).toBe(packageJson.version);
    expect(isAppVersion(APP_VERSION)).toBe(true);
  });

  it("the version guard accepts semver shapes and refuses anything else", () => {
    for (const wellFormed of ["0.5.0", "1.2.3", "0.6.0-beta.1", "1.0.0+build.7"]) {
      expect(isAppVersion(wellFormed)).toBe(true);
    }
    for (const malformed of ["", "0.5", "v0.5.0", "latest", "0.5.0 extra"]) {
      expect(isAppVersion(malformed)).toBe(false);
    }
  });
});

describe("the build-scope label (T 4.6 / FR-SH-09 ACT-02)", () => {
  it("a dev bundle states the dev label whatever the status says — it is always a debug build", () => {
    expect(buildScopeKey(true, null)).toBe("settings.about.build_scope.dev");
    expect(buildScopeKey(true, "stable")).toBe("settings.about.build_scope.dev");
  });

  it("a bundled build states the activation status's own scope", () => {
    expect(buildScopeKey(false, "preview")).toBe("settings.about.build_scope.preview");
    expect(buildScopeKey(false, "beta")).toBe("settings.about.build_scope.beta");
    expect(buildScopeKey(false, "stable")).toBe("settings.about.build_scope.stable");
  });

  it("a scope that could not be read is unknown, never guessed", () => {
    expect(buildScopeKey(false, null)).toBe("settings.about.version_unknown");
  });
});
