// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";

import { invoke } from "@tauri-apps/api/core";
import { LANGUAGE_SETTING_KEY, setLanguage } from "@/i18n";
import {
  ALL_SHELL_CAPABILITIES,
  NO_DESKTOP_SURFACES,
  type ShellCapabilities,
} from "@/lib/shell-capabilities";

// T 6.3 / FR-MD-03-A2 — the language pipeline's tray-refresh gate: the
// tray menu rebuild (refresh_tray_menu) follows the persisted language
// write ONLY on a shell that assembled the tray. The mobile declaration
// crops the call (the command is cfg(desktop)-gated there — the fix for
// the T 6.2 review's registered console warning on the mobile bundle),
// while the desktop declaration keeps the write-then-refresh pair
// exactly as it was.
//
// Both seams are mocked: the invoke lane and the memoized capability
// declaration. The i18next singleton changes language for real (the
// pipeline's first step); the assertions read the invoke mock's log.

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

vi.mock("@/lib/shell-capabilities", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/shell-capabilities")>();
  return {
    ...actual,
    shellCapabilities: () => Promise.resolve(declaration),
  };
});

/** The declaration the mocked read answers — flipped per test. */
let declaration: ShellCapabilities;

/** The invoke mock, typed for the call-log assertions. */
const invokeMock = vi.mocked(invoke);

beforeEach(() => {
  declaration = ALL_SHELL_CAPABILITIES;
  invokeMock.mockReset().mockResolvedValue(undefined);
  // The pipeline's own bridge guard: the mocked internals object makes
  // every test an "inside the shell" run, so the declaration gate is the
  // only variable.
  (window as { __TAURI_INTERNALS__?: object }).__TAURI_INTERNALS__ = {};
  return () => {
    delete (window as { __TAURI_INTERNALS__?: object }).__TAURI_INTERNALS__;
  };
});

describe("setLanguage's tray refresh under the capability gate", () => {
  it("mobile declaration: the language write lands, the tray refresh never fires", async () => {
    declaration = NO_DESKTOP_SURFACES;
    await setLanguage("en-US");
    expect(invokeMock).toHaveBeenCalledTimes(1);
    expect(invokeMock).toHaveBeenCalledWith("set_setting", {
      key: LANGUAGE_SETTING_KEY,
      value: "en-US",
    });
  });

  it("desktop declaration: the write-then-refresh pair goes out unchanged", async () => {
    declaration = ALL_SHELL_CAPABILITIES;
    await setLanguage("zh-CN");
    expect(invokeMock).toHaveBeenCalledTimes(2);
    expect(invokeMock).toHaveBeenCalledWith("set_setting", {
      key: LANGUAGE_SETTING_KEY,
      value: "zh-CN",
    });
    expect(invokeMock).toHaveBeenCalledWith("refresh_tray_menu");
  });
});
