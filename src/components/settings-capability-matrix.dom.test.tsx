// @vitest-environment jsdom
import { cleanup, render, waitFor } from "@testing-library/react";
import { createElement } from "react";
import { afterAll, afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter } from "react-router";

import zhCN from "@/locales/zh-CN.json";
import {
  AboutSection,
  DownloadSection,
} from "@/components/settings-sections";
import { GeneralSection } from "@/pages/settings-page";
import { ThemeProvider } from "@/theme-provider";
import { NO_DESKTOP_SURFACES, type ShellCapabilities } from "@/lib/shell-capabilities";

// T 6.3 / FR-MD-03-A2 — the capability × UI option matrix, the REAL-DOM
// half (complementary to `src/lib/shell-capabilities.test.ts`'s pure
// tables and the Rust declaration table in `src-tauri/src/ui/settings.rs`):
// a jsdom mount of the live components under each side of the matrix.
// The mobile declaration (all-false) crops every desktop-exclusive
// option — the close-to-tray select and the autostart switch in the
// general section, the library-root picker in the download section, the
// manual check-updates row in the about section — while the desktop
// declaration (all-true, the module's default) keeps every one of them
// rendered exactly as it was before the declaration existed (the PC
// zero-regression side, asserted against the same components).
//
// The declaration is injected by mocking `@/lib/shell-capabilities`'s
// memoized read — the components' real wiring (the
// `useShellCapabilities` hook and its loaded answer) is what renders,
// not a prop bypass, so the trim this suite pins is the trim the app
// ships.

/** The declaration the mocked read answers — flipped per test. */
let declaration: ShellCapabilities;

// The about section's ActivationPanel subscribes to the activation
// event on mount; without the real bridge that subscription rejects,
// which would surface as an unhandled error unrelated to the matrix.
// Mock the event lane to a quiet no-op subscription.
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn().mockResolvedValue(() => undefined),
}));

vi.mock("@/lib/shell-capabilities", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/lib/shell-capabilities")>();
  return {
    ...actual,
    shellCapabilities: () => Promise.resolve(declaration),
  };
});

beforeAll(async () => {
  Object.defineProperty(window, "matchMedia", {
    writable: true,
    value: (query: string) => ({
      matches: false,
      media: query,
      onchange: null,
      addListener: () => undefined,
      removeListener: () => undefined,
      addEventListener: () => undefined,
      removeEventListener: () => undefined,
      dispatchEvent: () => false,
    }),
  });
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

afterEach(() => {
  cleanup();
});

afterAll(() => {
  vi.restoreAllMocks();
});

/** Mounts one node in the providers the sections need. */
function mount(node: React.ReactElement) {
  return render(
    createElement(ThemeProvider, null, createElement(MemoryRouter, { initialEntries: ["/settings"] }, node)),
  );
}

/** Waits until the mounted sections have consumed the current declaration. */
async function settled() {
  // The hooks load the (mocked) declaration on mount; one settle turn
  // lets every section's state land before the assertions read the DOM.
  await waitFor(() => undefined);
}

const DESKTOP_MARKERS = {
  closeBehavior: 'id="settings-close-behavior"',
  autostart: 'id="settings-autostart"',
  pickLibraryRoot: 'data-settings-pick-library-root="true"',
  checkUpdates: 'data-settings-check-updates="true"',
} as const;

describe("the general section's options under each declaration", () => {
  beforeEach(() => {
    declaration = NO_DESKTOP_SURFACES;
  });

  it("mobile declaration: the close-to-tray select and the autostart switch are cropped", async () => {
    const { container } = mount(createElement(GeneralSection));
    await settled();
    expect(container.innerHTML).not.toContain(DESKTOP_MARKERS.closeBehavior);
    expect(container.innerHTML).not.toContain(DESKTOP_MARKERS.autostart);
    // The language select and the clipboard switch stay (the mobile
    // shell's own options — the trim never widens into them).
    expect(container.innerHTML).toContain('id="settings-language"');
    expect(container.innerHTML).toContain('id="settings-clipboard-listen"');
    expect(container.innerHTML).toContain(zhCN.settings.general.clipboard_listen);
  });

  it("desktop declaration (the default load): both options render as before", async () => {
    declaration = { updater: true, tray: true, autostart: true, libraryRootPicker: true };
    const { container } = mount(createElement(GeneralSection));
    await settled();
    expect(container.innerHTML).toContain(DESKTOP_MARKERS.closeBehavior);
    expect(container.innerHTML).toContain(DESKTOP_MARKERS.autostart);
    expect(container.innerHTML).toContain(zhCN.settings.general.close_behavior);
    expect(container.innerHTML).toContain(zhCN.settings.general.autostart);
  });
});

describe("the download section's picker under each declaration", () => {
  beforeEach(() => {
    declaration = NO_DESKTOP_SURFACES;
  });

  it("mobile declaration: the picker button is cropped, the read-only location display stays", async () => {
    const { container } = mount(createElement(DownloadSection));
    await settled();
    expect(container.innerHTML).not.toContain(DESKTOP_MARKERS.pickLibraryRoot);
    expect(container.innerHTML).toContain(zhCN.settings.download.library_directory);
  });

  it("desktop declaration: the picker button renders as before", async () => {
    declaration = { updater: true, tray: true, autostart: true, libraryRootPicker: true };
    const { container } = mount(createElement(DownloadSection));
    await settled();
    expect(container.innerHTML).toContain(DESKTOP_MARKERS.pickLibraryRoot);
    expect(container.innerHTML).toContain(zhCN.settings.download.library_directory_change);
  });
});

describe("the about section's manual check row under each declaration", () => {
  beforeEach(() => {
    declaration = NO_DESKTOP_SURFACES;
  });

  it("mobile declaration: the check-updates button and its line are cropped", async () => {
    const { container } = mount(createElement(AboutSection));
    await settled();
    expect(container.innerHTML).not.toContain(DESKTOP_MARKERS.checkUpdates);
    // The identity card stays — the version and build lines are the
    // section's own content, not an update-lane surface.
    expect(container.innerHTML).toContain('data-settings-about="version"');
  });

  it("desktop declaration: the check-updates button renders as before", async () => {
    declaration = { updater: true, tray: true, autostart: true, libraryRootPicker: true };
    const { container } = mount(createElement(AboutSection));
    await settled();
    expect(container.innerHTML).toContain(DESKTOP_MARKERS.checkUpdates);
    expect(container.innerHTML).toContain(zhCN.update.check.action);
  });
});
