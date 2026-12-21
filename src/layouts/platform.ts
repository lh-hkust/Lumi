/**
 * The platform face of the CJK font refinement (M6 T6.5, design-language
 * §2.3): the boot-time `data-platform` value on <html>, derived from the
 * user agent. Pure and table-tested; the CSS `:lang()` + `[data-platform]`
 * rules in index.css pick the installed CJK face from it. No font is ever
 * downloaded (PB-7).
 *
 * Phase 6 T 6.1's mobile bucket ruling (the task's CJK font ruling): mobile
 * user agents FOLD INTO the existing three font buckets — Android →
 * linux, iPhone/iPad → darwin — no new buckets. The font buckets are a
 * font-resolution fact, not a variant selection (which is build-time,
 * TAURI_ENV_PLATFORM/LUMICATCH_VARIANT in vite.config.ts): an Android
 * WebView's system stack is exactly what the linux bucket names
 * (system-ui = Roboto, the CJK face = Noto Sans CJK), and iOS's is
 * darwin's (-apple-system + PingFang). A duplicate android/ios bucket
 * would carry byte-identical stacks — a copy, not an extension. The
 * Android pattern below is explicit (documented + table-tested) so a
 * future regex reshuffle cannot let an Android UA land anywhere else.
 */

export type PlatformId = "win32" | "darwin" | "linux";

/**
 * Classify a user agent into the three platform buckets the font rules
 * know. Apple agents (desktop and iPhone/iPad alike) count as darwin —
 * the same installed faces; Android agents are explicit linux-bucket
 * members per the ruling above; anything unrecognized falls back to
 * linux — the generic free-desktop stack, which is also the safe
 * default for an unknown WebView host.
 */
export function platformOf(userAgent: string): PlatformId {
  if (/Windows/i.test(userAgent)) return "win32";
  if (/Macintosh|Mac OS X|iPhone|iPad|iPod/i.test(userAgent)) return "darwin";
  // Android UAs (both shapes: "Linux; Android 14; …" and the slim
  // "Android 14; Mobile") are linux by ruling — listed here so the
  // intent is pinned by tests, not by the fall-through's goodwill.
  if (/Linux|Android|CrOS/i.test(userAgent)) return "linux";
  return "linux";
}
