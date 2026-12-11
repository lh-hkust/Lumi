import { createElement, type ReactElement } from "react";
import { renderToString } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { beforeAll, describe, expect, it } from "vitest";

import enUS from "@/locales/en-US.json";
import zhCN from "@/locales/zh-CN.json";

import {
  ActivationPanel,
  ActivationPanelView,
  type ActivationPanelViewProps,
} from "@/components/activation-panel";
import { UNAVAILABLE_STATUS, type ActivationStatus } from "@/lib/activation";
import { activationReducer, INITIAL_ACTIVATION_PANEL } from "@/lib/activation-state";
import { SettingsPage } from "@/pages/settings-page";
import { ThemeProvider } from "@/theme-provider";

// T 4.6 / FR-SH-09: the settings page's activation entry — its rendered
// contract under the repo's SSR smoke pattern (renderToString against the
// real locale resources), the same way `settings-sections.test.tsx` pins
// the other sections. The read/submit round trips are the machine's table
// tests (`src/lib/activation-state.test.ts`); these pin what the user
// sees for a given state: the empty state, the activated state, and the
// hostile ones (a refused code, an unavailable status) — none of which
// may leave the section blank.

const deviceCode = "5a5a5a5a-5a5a5a5a-5a5a5a5a-5a5a5a5a";

const unactivated: ActivationStatus = {
  state: "unactivated",
  deviceCode,
  activatedAt: null,
  expiresAt: null,
  buildScope: "preview",
  codeScope: null,
};

const activated: ActivationStatus = {
  state: "activated",
  deviceCode,
  activatedAt: 1_700_000_000,
  expiresAt: null,
  buildScope: "preview",
  codeScope: "beta",
};

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

function render(node: ReactElement, url = "/settings"): string {
  return renderToString(
    createElement(
      ThemeProvider,
      null,
      createElement(MemoryRouter, { initialEntries: [url] }, node),
    ),
  );
}

function renderPanel(
  overrides: Partial<ActivationPanelViewProps> = {},
): ReturnType<typeof renderToString> {
  const props: ActivationPanelViewProps = {
    state: { ...INITIAL_ACTIVATION_PANEL, status: unactivated },
    onDraft: () => undefined,
    onSubmit: () => undefined,
    copyStatus: "idle",
    onCopy: () => undefined,
    ...overrides,
  };
  return render(createElement(ActivationPanelView, props));
}

function activatedCopy(): string {
  return zhCN.settings.activation.state.activated;
}

describe("the activation entry: the empty state (unactivated)", () => {
  it("says the device is not activated, shows the device code and the form", () => {
    const html = renderPanel();
    expect(html).toContain(`data-settings-activation="unactivated"`);
    expect(html).toContain(zhCN.settings.activation.state.unactivated);
    expect(html).toContain(`id="settings-activation-device-code"`);
    expect(html).toContain(`value="${deviceCode}"`);
    expect(html).toContain(`id="settings-activation-code"`);
    // A blank field cannot be submitted, and nothing is wrong yet.
    expect(html).toMatch(/<button[^>]*type="submit"[^>]*disabled=""/);
    expect(html).not.toContain('role="alert"');
    // No activation form control is a bare, unlabelled input.
    expect(html).toContain(zhCN.settings.activation.code_label);
    expect(html).toContain(zhCN.settings.activation.device_code_hint);
  });

  it("enables the submit button once a code is typed", () => {
    const html = renderPanel({
      state: activationReducer(
        { ...INITIAL_ACTIVATION_PANEL, status: unactivated },
        { type: "draft", value: "LUMI1.some-code" },
      ),
    });
    expect(html).not.toMatch(/<button[^>]*type="submit"[^>]*disabled=""/);
    expect(html).toContain('value="LUMI1.some-code"');
  });
});

describe("the activation entry: the normal state (activated)", () => {
  it("shows the activated status and its details, and offers no code form", () => {
    const html = renderPanel({
      state: { ...INITIAL_ACTIVATION_PANEL, status: activated },
    });
    expect(html).toContain(`data-settings-activation="activated"`);
    expect(html.split(activatedCopy()).length).toBeGreaterThan(1);
    expect(html).toContain(zhCN.settings.activation.no_expiry);
    expect(html).toContain('data-settings-activation-field="expires-at"');
    expect(html).not.toContain(`id="settings-activation-code"`);
    expect(html).not.toContain('role="alert"');
  });

  it("shows the confirmation right after a successful activation", () => {
    const html = renderPanel({
      state: {
        ...INITIAL_ACTIVATION_PANEL,
        status: activated,
        justActivated: true,
      },
    });
    expect(html).toContain(zhCN.settings.activation.done);
  });
});

describe("the activation entry: hostile states", () => {
  it("a code bound to another device is refused with its own sentence", () => {
    const html = renderPanel({
      state: {
        ...INITIAL_ACTIVATION_PANEL,
        status: unactivated,
        draft: "LUMI1.foreign-device",
        error: "activation_device_mismatch",
      },
    });
    expect(html).toContain('role="alert"');
    expect(html).toContain('data-settings-activation-error="activation_device_mismatch"');
    expect(html).toContain(zhCN.errors.activation_device_mismatch);
    // Still not activated, the draft is kept, and the field is flagged.
    expect(html).toContain(`data-settings-activation="unactivated"`);
    expect(html).toContain('value="LUMI1.foreign-device"');
    expect(html).toContain('aria-invalid="true"');
  });

  it.each(["activation_invalid_code", "activation_bad_signature", "activation_expired"] as const)(
    "the %s refusal renders its own copy",
    (code) => {
      const html = renderPanel({
        state: { ...INITIAL_ACTIVATION_PANEL, status: unactivated, draft: "x", error: code },
      });
      expect(html).toContain(zhCN.errors[code]);
    },
  );

  it("a blank submit is explained without touching the backend", () => {
    const html = renderPanel({
      state: activationReducer(
        { ...INITIAL_ACTIVATION_PANEL, status: unactivated },
        { type: "submit" },
      ),
    });
    expect(html).toContain(zhCN.settings.activation.code_required);
  });

  it("an unavailable status (the IPC failed) renders a readable note and no form", () => {
    const html = renderPanel({
      state: { ...INITIAL_ACTIVATION_PANEL, status: UNAVAILABLE_STATUS },
    });
    expect(html).toContain(`data-settings-activation="unavailable"`);
    expect(html).toContain(zhCN.settings.activation.state.unavailable);
    expect(html).not.toContain(`id="settings-activation-code"`);
  });

  it("a snapshot that could not be read never claims the device is activated", () => {
    const html = renderPanel({
      state: { ...INITIAL_ACTIVATION_PANEL, status: UNAVAILABLE_STATUS },
    });
    expect(html).not.toContain(`data-settings-activation="activated"`);
  });

  it("an unreadable device identifier explains why no code can be entered", () => {
    const html = renderPanel({
      state: {
        ...INITIAL_ACTIVATION_PANEL,
        status: { ...unactivated, state: "fingerprint_unavailable", deviceCode: null },
      },
    });
    expect(html).toContain(`data-settings-activation="fingerprint_unavailable"`);
    expect(html).toContain(zhCN.settings.activation.state.fingerprint_unavailable);
    expect(html).not.toContain(`id="settings-activation-code"`);
    expect(html).not.toContain(`id="settings-activation-device-code"`);
  });

  it("an expired record keeps the form open so the user can activate again", () => {
    const html = renderPanel({
      state: {
        ...INITIAL_ACTIVATION_PANEL,
        status: { ...unactivated, state: "expired" },
      },
    });
    expect(html).toContain(zhCN.settings.activation.state.expired);
    expect(html).toContain(`id="settings-activation-code"`);
  });

  it("the live panel renders its loading state outside the shell", () => {
    const html = render(createElement(ActivationPanel));
    expect(html).toContain(`data-settings-activation="loading"`);
    expect(html).toContain(zhCN.settings.activation.loading);
  });
});

describe("the activation entry lives in the About section", () => {
  it("the settings page's about section renders the activation block", () => {
    const html = render(createElement(SettingsPage), "/settings?section=about");
    expect(html).toContain(`data-settings-about="version"`);
    expect(html).toContain(`data-settings-activation=`);
  });

  it("the English resources carry the same activation copy", () => {
    for (const key of Object.keys(zhCN.settings.activation.state)) {
      expect(
        enUS.settings.activation.state[key as keyof typeof enUS.settings.activation.state],
      ).toEqual(expect.any(String));
    }
  });
});
