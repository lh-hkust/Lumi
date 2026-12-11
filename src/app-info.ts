// Build-time application identity (T U.15 — the settings page's about
// section) + the build-scope label the about section states (T 4.6 /
// FR-SH-09 ACT-02). The facts the section states come from the bundle
// and the activation status API; nothing here guesses: an unknown value
// is reported as unknown, never replaced by a made-up one.

/**
 * The app version, inlined at build time from `package.json` by
 * `vite.config.ts` (`__APP_VERSION__`). The release process keeps that
 * field in step with `src-tauri/tauri.conf.json` and `src-tauri/Cargo.toml`
 * (docs/explanation/release-process.md, the version-sync table), so the version shown
 * here is the version the installer and the updater see.
 */
export const APP_VERSION: string = __APP_VERSION__;

/** The activation scopes a build can belong to (ACT-02's three, as the status API serializes them). */
export type BuildScopeName = "preview" | "beta" | "stable";

/**
 * The about section's build-scope locale key (T 4.6 / FR-SH-09 ACT-02):
 * the data comes from the activation status API — a dev bundle (the Vite
 * dev server, always a debug build) states the dev label; a bundled build
 * states its own scope (pre-release / beta / stable); a scope that could
 * not be read is unknown, never guessed. Pure — table-tested in
 * app-info.test.
 */
export function buildScopeKey(
  isDev: boolean,
  scope: BuildScopeName | null,
):
  | "settings.about.build_scope.dev"
  | "settings.about.build_scope.preview"
  | "settings.about.build_scope.beta"
  | "settings.about.build_scope.stable"
  | "settings.about.version_unknown" {
  if (isDev) return "settings.about.build_scope.dev";
  switch (scope) {
    case "preview":
      return "settings.about.build_scope.preview";
    case "beta":
      return "settings.about.build_scope.beta";
    case "stable":
      return "settings.about.build_scope.stable";
    default:
      return "settings.about.version_unknown";
  }
}

/** True when the version string is present and well-formed (`major.minor.patch`). */
export function isAppVersion(value: string): boolean {
  return /^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(value);
}
