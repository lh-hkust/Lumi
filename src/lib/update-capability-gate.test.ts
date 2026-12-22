// @vitest-environment jsdom
import { beforeEach, describe, expect, it, vi } from "vitest";

import { invoke } from "@tauri-apps/api/core";
import { checkForUpdates, downloadUpdate, installUpdate, NO_UPDATE } from "@/lib/update";
import {
  ALL_SHELL_CAPABILITIES,
  NO_DESKTOP_SURFACES,
  type ShellCapabilities,
} from "@/lib/shell-capabilities";

// T 6.3 / FR-MD-03-A2 — the update lane's call gates: every step consults
// the shell's capability declaration BEFORE it invokes, so a build whose
// updater lane was not assembled (the mobile shell: the commands are
// cfg(desktop)-gated, T 6.2) never sends the call — the exact fix for
// the T 6.2 review's registered console warnings (check_for_updates not
// found on the mobile bundle). The desktop side keeps its calls: the
// all-capable declaration lets every invoke through unchanged.
//
// Both seams are mocked: the bridge presence (window.__TAURI_INTERNALS__)
// and the memoized declaration; the assertions read the invoke mock's
// call log.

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
  invokeMock.mockReset();
  // The lane's own bridge guard: the mocked internals object makes
  // every test an "inside the shell" run, so the declaration gate is
  // the only variable.
  (window as { __TAURI_INTERNALS__?: object }).__TAURI_INTERNALS__ = {};
  return () => {
    delete (window as { __TAURI_INTERNALS__?: object }).__TAURI_INTERNALS__;
  };
});

describe("checkForUpdates under the capability gate", () => {
  it("mobile declaration: answers the quiet no-update without any invoke", async () => {
    declaration = NO_DESKTOP_SURFACES;
    const check = await checkForUpdates();
    expect(check).toBe(NO_UPDATE);
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("desktop declaration: the check invoke goes out unchanged", async () => {
    invokeMock.mockResolvedValue({ status: "up_to_date" });
    const check = await checkForUpdates();
    expect(check).toBe(NO_UPDATE);
    expect(invokeMock).toHaveBeenCalledTimes(1);
    expect(invokeMock).toHaveBeenCalledWith("check_for_updates");
  });
});

describe("downloadUpdate under the capability gate", () => {
  it("mobile declaration: answers the no-channel refusal without any invoke", async () => {
    declaration = NO_DESKTOP_SURFACES;
    const outcome = await downloadUpdate();
    expect(outcome).toEqual({ ok: false, code: "update_no_channel" });
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("desktop declaration: the download invoke goes out unchanged", async () => {
    invokeMock.mockResolvedValue({ version: "1.0.0", size: 123 });
    const outcome = await downloadUpdate();
    expect(outcome).toEqual({ ok: true, value: { version: "1.0.0", size: 123 } });
    expect(invokeMock).toHaveBeenCalledWith("download_update");
  });
});

describe("installUpdate under the capability gate", () => {
  it("mobile declaration: answers the not-downloaded refusal without any invoke", async () => {
    declaration = NO_DESKTOP_SURFACES;
    const outcome = await installUpdate(false);
    expect(outcome).toEqual({ ok: false, code: "update_not_downloaded" });
    expect(invokeMock).not.toHaveBeenCalled();
  });

  it("desktop declaration: the install invoke goes out with the force flag", async () => {
    invokeMock.mockResolvedValue(undefined);
    const outcome = await installUpdate(true);
    expect(outcome).toEqual({ ok: true, value: null });
    expect(invokeMock).toHaveBeenCalledWith("install_update", { force: true });
  });
});
