import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

import { APP_VERSION, BUILD_CHANNEL, isAppVersion, isBuildChannel } from "@/app-info";

/** The version `vite.config.ts` inlines — read from package.json on disk. */
const packageJson = JSON.parse(
  readFileSync(new URL("../package.json", import.meta.url), "utf8"),
) as { version: string };

// The about section's build-time identity (T U.15): the version is the
// one `vite.config.ts` inlines from `package.json` (the field the release
// process keeps in step with the Tauri and Cargo manifests), and the
// channel follows the bundle's DEV flag. An unknown value is reported as
// unknown by the section — never replaced by a made-up one.

describe("the build-time app identity", () => {
  it("the version is package.json's, inlined by the Vite define", () => {
    expect(APP_VERSION).toBe(packageJson.version);
    expect(isAppVersion(APP_VERSION)).toBe(true);
  });

  it("vitest runs the DEV lane of the bundle", () => {
    expect(BUILD_CHANNEL).toBe("dev");
    expect(isBuildChannel(BUILD_CHANNEL)).toBe(true);
  });

  it("the version guard accepts semver shapes and refuses anything else", () => {
    for (const wellFormed of ["0.5.0", "1.2.3", "0.6.0-beta.1", "1.0.0+build.7"]) {
      expect(isAppVersion(wellFormed)).toBe(true);
    }
    for (const malformed of ["", "0.5", "v0.5.0", "latest", "0.5.0 extra"]) {
      expect(isAppVersion(malformed)).toBe(false);
    }
  });

  it("the channel guard accepts the two channels only", () => {
    expect(isBuildChannel("release")).toBe(true);
    expect(isBuildChannel("dev")).toBe(true);
    expect(isBuildChannel("beta")).toBe(false);
    expect(isBuildChannel(undefined)).toBe(false);
  });
});
