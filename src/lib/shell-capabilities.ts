import { invoke } from "@tauri-apps/api/core";

/**
 * The shell's capability declaration (T 6.3 / FR-MD-03-A2) — the typed
 * binding over the `get_shell_capabilities` IPC command and the
 * normalizer that keeps a hostile answer from reaching the UI as truth.
 *
 * The declaration is the ONE cross-platform channel for the
 * desktop-exclusive surfaces (the updater lane, the tray, the autostart
 * entry, the native library-root picker): the values are the Rust
 * assembly layer's `cfg(desktop)` gates reported as a DTO (T 6.2's
 * compile surface — the desktop-only plugins), and this module's
 * consumers trim their options against the answer. No consumer ever
 * branches on the platform itself (Phase 5's capability-declaration
 * discipline): a desktop build answers all-capable so its UI renders
 * exactly as it did before the declaration existed, and a mobile build
 * answers all-false so the options crop away.
 *
 * The failure direction is deliberate: an unreadable or drifted answer
 * collapses to the all-capable declaration — a cropped desktop option
 * would be a desktop regression, while a briefly-shown option on a
 * mobile build is merely redundant (its command calls are gated here,
 * too, so nothing is ever invoked that the shell did not assemble).
 */

/** Which desktop-exclusive surfaces this shell assembled. */
export interface ShellCapabilities {
  /** The in-app updater lane (the UpdateBanner and the about section's check button). */
  updater: boolean;
  /** The tray (the close-to-tray settings option, the tray-menu refresh). */
  tray: boolean;
  /** The OS login entry (the autostart switch). */
  autostart: boolean;
  /** The native library-root directory picker. */
  libraryRootPicker: boolean;
}

/** The all-capable declaration: the desktop shell's answer, and the hostile-state collapse. */
export const ALL_SHELL_CAPABILITIES: ShellCapabilities = {
  updater: true,
  tray: true,
  autostart: true,
  libraryRootPicker: true,
};

/** The trimmed declaration: the mobile shell's answer (the matrix's other side). */
export const NO_DESKTOP_SURFACES: ShellCapabilities = {
  updater: false,
  tray: false,
  autostart: false,
  libraryRootPicker: false,
};

function isShellCapabilities(value: unknown): value is ShellCapabilities {
  if (typeof value !== "object" || value === null) return false;
  const candidate = value as { updater?: unknown; tray?: unknown; autostart?: unknown; libraryRootPicker?: unknown };
  return (
    typeof candidate.updater === "boolean" &&
    typeof candidate.tray === "boolean" &&
    typeof candidate.autostart === "boolean" &&
    typeof candidate.libraryRootPicker === "boolean"
  );
}

/**
 * Normalizes one declaration payload. Hostile inputs — a non-object, a
 * missing or wrongly-typed flag — collapse to the all-capable
 * declaration: the trim must never crop a desktop option off a broken
 * read, and the call gates below keep a mobile build from invoking
 * anything the answer did not vouch for.
 */
export function normalizeShellCapabilities(value: unknown): ShellCapabilities {
  return isShellCapabilities(value) ? value : ALL_SHELL_CAPABILITIES;
}

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/**
 * Reads the shell's declaration from the command. Never rejects: an IPC
 * failure or an unusable payload answers the all-capable collapse (the
 * failure direction above); outside the shell (the browser dev preview
 * and the node test lane) the same collapse applies — no platform guess
 * is ever made client-side.
 */
export async function loadShellCapabilities(): Promise<ShellCapabilities> {
  if (!hasTauriBridge()) return ALL_SHELL_CAPABILITIES;
  try {
    return normalizeShellCapabilities(await invoke<unknown>("get_shell_capabilities"));
  } catch (error) {
    console.warn("shell-capabilities: could not read the declaration, assuming all-capable", error);
    return ALL_SHELL_CAPABILITIES;
  }
}

/**
 * The memoized declaration for this page load — one IPC round-trip no
 * matter how many gates consult it (the banner's mount check, the
 * settings sections, the language switch's tray refresh). The promise
 * is created lazily on first call; app-layout's mount warms it before
 * the settings page can render, so the option trim resolves without a
 * visible intermediate state on either shell.
 */
let declaration: Promise<ShellCapabilities> | null = null;

export function shellCapabilities(): Promise<ShellCapabilities> {
  declaration ??= loadShellCapabilities();
  return declaration;
}
