import { describe, expect, it } from "vitest";

import { platformOf } from "@/layouts/platform";

// The platform face of the CJK font refinement (M6 T6.5, design-language
// §2.3): user agent → the three data-platform buckets the CSS knows.

const CASES = [
  {
    name: "Windows WebView2",
    ua: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0",
    platform: "win32",
  },
  {
    name: "macOS desktop",
    ua: "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15",
    platform: "darwin",
  },
  {
    name: "iPhone counts as darwin",
    ua: "Mozilla/5.0 (iPhone; CPU iPhone OS 17_0 like Mac OS X) AppleWebKit/605.1.15",
    platform: "darwin",
  },
  {
    name: "Linux desktop",
    ua: "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36",
    platform: "linux",
  },
  {
    // Phase 6 T 6.1's ruling: Android folds into the linux font bucket
    // (system-ui = Roboto, the CJK face = Noto Sans CJK — exactly the
    // stack the linux bucket names). Explicit so a regex reshuffle
    // cannot let an Android UA land anywhere else.
    name: "Android WebView (full UA)",
    ua: "Mozilla/5.0 (Linux; Android 14; Pixel 8) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36",
    platform: "linux",
  },
  {
    name: "Android WebView (slim UA)",
    ua: "Mozilla/5.0 (Android 14; Mobile) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Mobile Safari/537.36",
    platform: "linux",
  },
  { name: "empty agent falls back to linux", ua: "", platform: "linux" },
  { name: "unknown agent falls back to linux", ua: "SomeCustomShell/1.0", platform: "linux" },
] as const;

describe("platformOf", () => {
  for (const c of CASES) {
    it(c.name, () => {
      expect(platformOf(c.ua)).toBe(c.platform);
    });
  }
});