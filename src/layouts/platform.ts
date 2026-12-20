/**
 * The platform face of the CJK font refinement (M6 T6.5, design-language
 * §2.3): the boot-time `data-platform` value on <html>, derived from the
 * user agent. Pure and table-tested; the CSS `:lang()` + `[data-platform]`
 * rules in index.css pick the installed CJK face from it. No font is ever
 * downloaded (PB-7).
 */

export type PlatformId = "win32" | "darwin" | "linux";

/**
 * Classify a user agent into the three platform buckets the font rules
 * know. Apple mobile agents count as darwin (the same installed faces);
 * anything unrecognized falls back to linux — the generic free-desktop
 * stack, which is also the safe default for an unknown WebView host.
 */
export function platformOf(userAgent: string): PlatformId {
  if (/Windows/i.test(userAgent)) return "win32";
  if (/Macintosh|Mac OS X|iPhone|iPad|iPod/i.test(userAgent)) return "darwin";
  return "linux";
}