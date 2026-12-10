// Build-time application identity (T U.15 — the settings page's about
// section). The two facts the section states are the ones the bundle can
// know without a backend round trip; nothing here guesses: an unknown
// value is reported as unknown, never replaced by a made-up one.

/** The build channel a bundle belongs to. */
export type BuildChannel = "dev" | "release";

/**
 * The app version, inlined at build time from `package.json` by
 * `vite.config.ts` (`__APP_VERSION__`). The release process keeps that
 * field in step with `src-tauri/tauri.conf.json` and `src-tauri/Cargo.toml`
 * (docs/explanation/release-process.md, the version-sync table), so the version shown
 * here is the version the installer and the updater see.
 */
export const APP_VERSION: string = __APP_VERSION__;

/**
 * The build channel: `dev` for `tauri dev` and the Vite dev server,
 * `release` for bundled builds (Vite replaces `import.meta.env.DEV` with
 * a constant, so the other branch is tree-shaken away).
 */
export const BUILD_CHANNEL: BuildChannel = import.meta.env.DEV ? "dev" : "release";

export function isBuildChannel(value: unknown): value is BuildChannel {
  return value === "dev" || value === "release";
}

/** True when the version string is present and well-formed (`major.minor.patch`). */
export function isAppVersion(value: string): boolean {
  return /^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(value);
}
