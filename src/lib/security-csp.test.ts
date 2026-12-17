// The main window's Content-Security-Policy (T D-07 / r3.md:32):
// `tauri.conf.json` carries the CSP string that Tauri injects as a
// `<meta>` tag into the main window's HTML.  The policy restricts every
// source to `'self'` (plus the few lanes the app genuinely needs), so a
// script-injection bug in the renderer cannot exfiltrate library
// metadata or probe the `library-media` scheme from a remote sub-frame.
//
// What the policy allows and why:
//   default-src 'self'           — everything same-origin by default
//   script-src 'self'            — bundled scripts only (Tauri auto-adds
//                                  the dev server in dev mode)
//   style-src 'self' 'unsafe-inline' — Tailwind + component inline styles
//   img-src 'self' data: blob:   — thumbnails, placeholder data URIs,
//                                  and blob-backed images
//   media-src 'self' http://library-media.localhost
//                                — the library-media URI scheme that
//                                  serves local video for FR-LB-12-A1
//   connect-src 'self' ipc: http://ipc.localhost
//                                — Tauri IPC bridge
//   font-src 'self' data:        — bundled and data-URI fonts
//   object-src 'none'            — no plugins (Flash, Java, etc.)
//   frame-src 'none'             — no iframes in the main window
//   base-uri 'self'              — <base> cannot be hijacked

import { readFileSync } from "node:fs";
import { fileURLToPath, URL } from "node:url";

import { describe, expect, it } from "vitest";

type TauriConfig = {
  app?: {
    security?: {
      csp?: string | null;
    };
  };
};

const configPath = fileURLToPath(
  new URL("../../src-tauri/tauri.conf.json", import.meta.url),
);

const config = JSON.parse(readFileSync(configPath, "utf8")) as TauriConfig;

const csp = config.app?.security?.csp ?? null;

describe("main window Content-Security-Policy (T D-07, r3.md:32)", () => {
  it("is set (not null)", () => {
    // `csp: null` means no CSP at all — the pre-D-07 state.
    expect(csp).not.toBeNull();
    expect(typeof csp).toBe("string");
  });

  it("restricts default-src to self", () => {
    expect(csp).toContain("default-src 'self'");
  });

  it("restricts script-src to self (no unsafe-eval, no remote origins)", () => {
    expect(csp).toContain("script-src 'self'");
    // The main window never needs eval — the bridge window's eval runs
    // in a separate webview that loads a remote page and is unaffected
    // by this CSP.
    expect(csp).not.toContain("unsafe-eval");
  });

  it("allows inline styles (React/Tailwind requirement)", () => {
    expect(csp).toContain("style-src 'self' 'unsafe-inline'");
  });

  it("allows the library-media scheme for video playback (FR-LB-12-A1)", () => {
    expect(csp).toContain("media-src 'self' http://library-media.localhost");
  });

  it("allows Tauri IPC origins", () => {
    expect(csp).toContain("connect-src 'self' ipc: http://ipc.localhost");
  });

  it("allows data: and blob: images", () => {
    expect(csp).toContain("img-src 'self' data: blob:");
  });

  it("blocks plugins and iframes", () => {
    expect(csp).toContain("object-src 'none'");
    expect(csp).toContain("frame-src 'none'");
  });

  it("restricts base-uri", () => {
    expect(csp).toContain("base-uri 'self'");
  });
});
