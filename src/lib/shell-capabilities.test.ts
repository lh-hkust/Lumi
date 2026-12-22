import { describe, expect, it } from "vitest";

import {
  ALL_SHELL_CAPABILITIES,
  NO_DESKTOP_SURFACES,
  normalizeShellCapabilities,
} from "@/lib/shell-capabilities";

// T 6.3 / FR-MD-03-A2: the shell capability declaration's typed half —
// the normalizer's table (hostile payloads collapse to the all-capable
// declaration, never a crop of the desktop's options), the two matrix
// constants (the desktop shell's all-true answer and the mobile shell's
// all-false one), and the total-inverse invariant between them (every
// flag is one assembly dimension, not per-surface platform conditions).
// The IPC round trip needs the Tauri shell (the Rust-side declaration
// table in `src-tauri/src/ui/settings.rs` pins the command's answer);
// these pin what the renderer decides on a payload.

describe("normalizeShellCapabilities", () => {
  it("keeps a genuine declaration verbatim", () => {
    const genuine = { updater: true, tray: false, autostart: true, libraryRootPicker: false };
    expect(normalizeShellCapabilities(genuine)).toEqual(genuine);
  });

  it("collapses every hostile payload to the all-capable declaration", () => {
    const hostile: unknown[] = [
      null,
      undefined,
      "updater",
      42,
      true,
      {},
      { updater: "yes" },
      { updater: true }, // a drifted partial answer: one boolean is not the declaration
      { updater: 1, tray: 1, autostart: 1, libraryRootPicker: 1 },
      { updater: true, tray: true, autostart: true }, // a missing flag
      { updater: true, tray: true, autostart: true, libraryRootPicker: null },
      [true, true, true, true],
    ];
    for (const payload of hostile) {
      expect(normalizeShellCapabilities(payload)).toBe(ALL_SHELL_CAPABILITIES);
    }
  });

  it("the all-capable collapse is never a crop: every flag is true", () => {
    const collapsed = normalizeShellCapabilities({ updater: false, tray: false });
    expect(collapsed).toEqual(ALL_SHELL_CAPABILITIES);
    expect(Object.values(collapsed).every((flag) => flag === true)).toBe(true);
  });
});

describe("the declaration matrix (FR-MD-03-A2's two sides)", () => {
  it("the desktop declaration: every desktop-exclusive surface", () => {
    expect(ALL_SHELL_CAPABILITIES).toEqual({
      updater: true,
      tray: true,
      autostart: true,
      libraryRootPicker: true,
    });
  });

  it("the mobile declaration: no desktop-exclusive surface", () => {
    expect(NO_DESKTOP_SURFACES).toEqual({
      updater: false,
      tray: false,
      autostart: false,
      libraryRootPicker: false,
    });
  });

  it("the two rows are total inverses (one assembly dimension per flag set)", () => {
    expect(ALL_SHELL_CAPABILITIES).not.toEqual(NO_DESKTOP_SURFACES);
    for (const flag of ["updater", "tray", "autostart", "libraryRootPicker"] as const) {
      expect(ALL_SHELL_CAPABILITIES[flag]).toBe(!NO_DESKTOP_SURFACES[flag]);
    }
  });
});
