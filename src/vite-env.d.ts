/// <reference types="vite/client" />

/** The app version inlined by `vite.config.ts` (read from `package.json`). */
declare const __APP_VERSION__: string;

/**
 * The navigation-shell variant inlined by `vite.config.ts` (Phase 6
 * T 6.1): "mobile" | "desktop". Build-time only — the shell selection
 * itself is the Vite alias (nav-shell.mobile.tsx); this constant serves
 * the variant-gated lanes that share source files (the settings page's
 * mobile-only tasks section).
 */
declare const __APP_VARIANT__: "mobile" | "desktop";
