import { readFileSync } from "node:fs";
import { createElement, type ReactElement } from "react";
import { renderToString } from "react-dom/server";
import { MemoryRouter } from "react-router";
import { beforeAll, describe, expect, it } from "vitest";

import enUS from "@/locales/en-US.json";
import zhCN from "@/locales/zh-CN.json";
import {
  AboutSection,
  AutostartField,
  AutostartFieldView,
  ClipboardListenField,
  ClipboardListenFieldView,
  CloseBehaviorField,
  ContentSectionView,
  DownloadSectionView,
  GuideSection,
  NotificationsSectionView,
  type AutostartFieldViewProps,
  type ClipboardListenFieldViewProps,
  type ContentSectionViewProps,
  type DownloadSectionViewProps,
  type NotificationsSectionViewProps,
} from "@/components/settings-sections";
import {
  INITIAL_AUTOSTART_VALUES,
  INITIAL_CLIPBOARD_LISTEN_VALUES,
  INITIAL_CONTENT_VALUES,
  INITIAL_DOWNLOAD_VALUES,
  INITIAL_NOTIFICATION_VALUES,
  initialAppliedState,
  type AppliedState,
  type AutostartValues,
  type ClipboardListenValues,
  type ContentValues,
  type DownloadValues,
  type NotificationValues,
} from "@/lib/settings-sections";
import { SettingsPage } from "@/pages/settings-page";
import { ThemeProvider } from "@/theme-provider";

/** The version `vite.config.ts` inlines — read from package.json on disk. */
const packageJson = JSON.parse(
  readFileSync(new URL("../../package.json", import.meta.url), "utf8"),
) as { version: string };

// The settings sections' rendered contract (T U.15, U15-A2's render half
// and all of U15-A3), under the repo's SSR smoke pattern (renderToString —
// no jsdom in this environment) against the real locale resources. The
// read/write round trips are the controllers' table tests
// (`src/lib/settings-sections.test.ts`); these pin what the user sees for
// a given state: the lit sections render their real controls, and the
// sections without a settings surface render explanation only — never a
// switch, a select, or an input.

beforeAll(async () => {
  await import("@/i18n");
  const i18next = (await import("i18next")).default;
  await i18next.changeLanguage("zh-CN");
});

/** Renders one element inside the providers the page needs (theme + an in-memory router). */
function render(node: ReactElement, url = "/settings"): string {
  return renderToString(
    createElement(
      ThemeProvider,
      null,
      createElement(MemoryRouter, { initialEntries: [url] }, node),
    ),
  );
}

/** The full opening tag of the element with `id`. */
function tagOf(html: string, id: string): string {
  const at = html.indexOf(`id="${id}"`);
  expect(at, `the element #${id} renders`).toBeGreaterThan(-1);
  return html.slice(html.lastIndexOf("<", at), html.indexOf(">", at) + 1);
}

/** The opening tag of the first element matching the tag-and-attribute probe. */
function firstTag(html: string, probe: RegExp): string {
  const at = html.search(probe);
  expect(at, `an element matching ${probe} renders`).toBeGreaterThan(-1);
  return html.slice(html.lastIndexOf("<", at), html.indexOf(">", at) + 1);
}

/** True when the tag carries the `disabled` attribute (a class name like `disabled:opacity-50` is not the attribute). */
function isDisabled(tag: string): boolean {
  return tag.includes(' disabled=""');
}

/** True when `value` is the selected option (React marks the selected option). */
function isSelected(html: string, value: string): boolean {
  return html.includes(`<option value="${value}" selected=""`);
}

/** Every interactive form control a settings section could offer. */
const INTERACTIVE_CONTROLS =
  /<select|<input|<textarea|role="switch"|role="combobox"|role="slider"|type="checkbox"/g;

const LOADED_DOWNLOAD: AppliedState<DownloadValues> = {
  values: {
    concurrency: 3,
    redownloadMissing: false,
    batteryIdleProtection: true,
    libraryDirectory: "D:\\Media\\Lumi",
    pendingLibraryRoot: null,
  },
  busy: false,
  loaded: true,
  error: null,
};

const LOADED_CONTENT: AppliedState<ContentValues> = {
  values: { ...INITIAL_CONTENT_VALUES, templatePreview: "douyin/sample_author/2026-01-01_w1" },
  busy: false,
  loaded: true,
  error: null,
};

const NOOP = () => undefined;

function downloadView(state: AppliedState<DownloadValues>): string {
  return render(
    createElement(DownloadSectionView, {
      state,
      onConcurrency: NOOP,
      onRedownloadMissing: NOOP,
      onBatteryIdleProtection: NOOP,
      onPickLibraryRoot: NOOP,
    } satisfies DownloadSectionViewProps),
  );
}

function contentView(
  state: AppliedState<ContentValues>,
  overrides: Partial<ContentSectionViewProps> = {},
): string {
  const props: ContentSectionViewProps = {
    state,
    templateInput: state.values.namingTemplate,
    justSaved: false,
    onSwitch: NOOP,
    onQuality: NOOP,
    onTemplateInput: NOOP,
    onTemplateSave: NOOP,
    ...overrides,
  };
  return render(createElement(ContentSectionView, props));
}

/** The Save button's opening tag of a content-section render. */
function saveButton(html: string): string {
  return firstTag(html, /type="submit"/);
}

// ---------------------------------------------------------------------------
// U15-A2 — the download section renders its three real values
// ---------------------------------------------------------------------------

describe("the download section (rendered)", () => {
  it("renders the concurrency select (1–8, the default marked), both switches, and the library location", () => {
    const html = downloadView(LOADED_DOWNLOAD);

    expect(html).toContain('data-settings-section="download"');
    expect(html).toContain(zhCN.settings.sections.download);
    expect(html).toContain(zhCN.settings.download.concurrency);
    expect(html).toContain(zhCN.settings.download.redownload_missing);
    expect(html).toContain(zhCN.settings.download.battery_protection);
    expect(html).toContain(zhCN.settings.download.library_directory);

    const select = tagOf(html, "settings-concurrency");
    expect(select).toContain("<select");
    expect(isDisabled(select)).toBe(false);
    expect(html).toMatch(/<option value="1">1<\/option>/);
    expect(html).toMatch(/<option value="8">8<\/option>/);
    expect(html).toContain(
      `>${zhCN.settings.download.concurrency_default.replace("{{limit}}", "3")}</option>`,
    );
    // The stored limit (3) is the selected option.
    expect(isSelected(html, "3")).toBe(true);

    expect(tagOf(html, "settings-redownload-missing")).toContain('role="switch"');
    expect(tagOf(html, "settings-battery-idle-protection")).toContain('role="switch"');

    // The location is display-only: a read-only field carrying the engine's path.
    const location = firstTag(html, /readOnly=""/);
    expect(location).toContain("<input");
    expect(location).toContain('value="D:\\Media\\Lumi"');
  });

  it("marks the switch's state for assistive technology", () => {
    const on: AppliedState<DownloadValues> = {
      ...LOADED_DOWNLOAD,
      values: { ...LOADED_DOWNLOAD.values, redownloadMissing: true },
    };

    expect(tagOf(downloadView(on), "settings-redownload-missing")).toContain('aria-checked="true"');
    expect(tagOf(downloadView(LOADED_DOWNLOAD), "settings-redownload-missing")).toContain(
      'aria-checked="false"',
    );
  });

  it("renders the battery protection switch's three states (TSK-10: default on, toggled off, hostile)", () => {
    // ① The default (the rule's norm): the guard answers on.
    const html = downloadView(LOADED_DOWNLOAD);
    expect(tagOf(html, "settings-battery-idle-protection")).toContain('aria-checked="true"');
    expect(html).toContain(zhCN.settings.download.battery_protection_hint);

    // ② The exemption: the user turned the protection off.
    const off: AppliedState<DownloadValues> = {
      ...LOADED_DOWNLOAD,
      values: { ...LOADED_DOWNLOAD.values, batteryIdleProtection: false },
    };
    expect(tagOf(downloadView(off), "settings-battery-idle-protection")).toContain(
      'aria-checked="false"',
    );

    // ③ The hostile state: a rejected edit reports inline and keeps
    // showing the values in effect (the switch that is still on).
    const hostile = downloadView({ ...LOADED_DOWNLOAD, error: "save_failed" });
    expect(hostile).toMatch(/role="alert"/);
    expect(hostile).toContain(zhCN.settings.common.save_failed);
    expect(tagOf(hostile, "settings-battery-idle-protection")).toContain('aria-checked="true"');
  });

  it("keeps every control disabled until the values were read, and while an edit is in flight", () => {
    for (const state of [
      initialAppliedState(INITIAL_DOWNLOAD_VALUES),
      { ...LOADED_DOWNLOAD, busy: true },
    ]) {
      const html = downloadView(state);
      expect(isDisabled(tagOf(html, "settings-concurrency"))).toBe(true);
      expect(isDisabled(tagOf(html, "settings-redownload-missing"))).toBe(true);
      expect(isDisabled(tagOf(html, "settings-battery-idle-protection"))).toBe(true);
    }
  });

  it("shows the unavailable note only once the read answered null — never as a loading flash", () => {
    const loading = downloadView(initialAppliedState(INITIAL_DOWNLOAD_VALUES));
    expect(loading).not.toContain(zhCN.settings.download.library_directory_unavailable);

    const unavailable: AppliedState<DownloadValues> = {
      ...LOADED_DOWNLOAD,
      values: { ...LOADED_DOWNLOAD.values, libraryDirectory: null },
    };
    const html = downloadView(unavailable);
    const note = zhCN.settings.download.library_directory_unavailable;
    expect(html).toContain("placeholder=" + JSON.stringify(note));
  });

  it("reports a failed edit inline and keeps showing the values in effect", () => {
    const html = downloadView({ ...LOADED_DOWNLOAD, error: "save_failed" });

    expect(html).toMatch(/role="alert"/);
    expect(html).toContain(zhCN.settings.common.save_failed);
    expect(isSelected(html, "3")).toBe(true);
  });
});

// ---------------------------------------------------------------------------
// U15-A2 — the content section renders the global download defaults
// ---------------------------------------------------------------------------

describe("the content section (rendered)", () => {
  it("renders the five content switches under the shared drawer labels", () => {
    const html = contentView(LOADED_CONTENT);

    expect(html).toContain('data-settings-section="content"');
    expect(html).toContain(zhCN.settings.content.description);
    expect(html.match(/role="switch"/g)).toHaveLength(5);
    for (const label of Object.values(zhCN.library.drawer.switches)) {
      expect(html).toContain(label);
    }
    // The fresh-install defaults: only the video switch is on.
    expect(tagOf(html, "settings-content-video")).toContain('aria-checked="true"');
    expect(tagOf(html, "settings-content-cover")).toContain('aria-checked="false"');
  });

  it("the last enabled switch cannot be turned off (it renders disabled) while the others can be turned on", () => {
    const html = contentView(LOADED_CONTENT);

    expect(isDisabled(tagOf(html, "settings-content-video"))).toBe(true);
    expect(isDisabled(tagOf(html, "settings-content-cover"))).toBe(false);
    expect(isDisabled(tagOf(html, "settings-content-music"))).toBe(false);
    expect(html).toContain(zhCN.settings.content.switches_hint);
  });

  it("with a second switch on, the video switch can be turned off again", () => {
    const two: AppliedState<ContentValues> = {
      ...LOADED_CONTENT,
      values: {
        ...LOADED_CONTENT.values,
        switches: { ...INITIAL_CONTENT_VALUES.switches, cover: true },
      },
    };

    expect(isDisabled(tagOf(contentView(two), "settings-content-video"))).toBe(false);
  });

  it("renders the quality select with the highest tier selected and the named tiers offered", () => {
    const html = contentView(LOADED_CONTENT);

    expect(tagOf(html, "settings-quality")).toContain("<select");
    expect(html).toContain(zhCN.library.drawer.quality_highest);
    expect(html).toMatch(/<option value="1080p">1080p<\/option>/);
    expect(isSelected(html, "highest")).toBe(true);
  });

  it("shows a stored tier outside the fixed choices as itself — it is never masked as another", () => {
    const custom: AppliedState<ContentValues> = {
      ...LOADED_CONTENT,
      values: { ...LOADED_CONTENT.values, quality: "4k" },
    };

    const html = contentView(custom);

    expect(html).toContain(`<option value="4k" selected="">4k</option>`);
    expect(isSelected(html, "4k")).toBe(true);
  });

  it("Save is offered only when the field differs from the saved template; the preview shows the saved location", () => {
    const clean = contentView(LOADED_CONTENT);

    expect(tagOf(clean, "settings-naming-template")).toContain('value="{date}_{title}_{id}"');
    expect(isDisabled(saveButton(clean))).toBe(true);
    expect(
      isDisabled(saveButton(contentView(LOADED_CONTENT, { templateInput: "{date}_{id}" }))),
    ).toBe(false);

    expect(clean).toContain(zhCN.library.drawer.naming_preview);
    expect(clean).toContain("douyin/sample_author/2026-01-01_w1");
  });

  it("confirms a successful save beside the button", () => {
    const html = contentView(LOADED_CONTENT, { justSaved: true });

    expect(html).toMatch(/role="status"/);
    expect(html).toContain(zhCN.settings.content.saved);
  });

  it("names the engine's refusal inline when a template was rejected, and nothing is marked saved", () => {
    const html = contentView({ ...LOADED_CONTENT, error: "invalid_naming_template" });

    expect(html).toContain(zhCN.errors.invalid_naming_template);
    expect(tagOf(html, "settings-naming-template")).toContain('aria-invalid="true"');
    expect(html).not.toContain(zhCN.settings.content.saved);
  });
});

// ---------------------------------------------------------------------------
// U15-A2 — the general section's close-behavior field and the about section
// ---------------------------------------------------------------------------

describe("the close-behavior field (rendered)", () => {
  it("offers the shell's two behaviors with the default (hide) in effect", () => {
    const html = render(createElement(CloseBehaviorField));

    const select = tagOf(html, "settings-close-behavior");
    expect(select).toContain("<select");
    expect(html).toContain(zhCN.settings.general.close_behavior_options.hide);
    expect(html).toContain(zhCN.settings.general.close_behavior_options.exit);
    expect(isSelected(html, "hide")).toBe(true);
  });
});

describe("the about section (rendered)", () => {
  it("states the app's name, what it is, and the build's version and channel", () => {
    const html = render(createElement(AboutSection));

    expect(html).toContain('data-settings-section="about"');
    expect(html).toContain(zhCN.app.title);
    expect(html).toContain(zhCN.settings.about.description);
    expect(html).toContain(`data-settings-about="version">${packageJson.version}</dd>`);
    // Vitest runs the DEV lane of the bundle — the build line states
    // the build scope (T 4.6 / FR-SH-09 ACT-02), and a dev bundle is
    // always a debug build.
    expect(html).toContain(
      `data-settings-about="build">${zhCN.settings.about.build_scope.dev}</dd>`,
    );
    expect(html).not.toContain(zhCN.settings.about.version_unknown);
  });
});

// ---------------------------------------------------------------------------
// T 4.2 — the notifications section: the system-notification switch
// ---------------------------------------------------------------------------

/** One notifications-section state over the given values and settle outcome. */
function notificationState(
  values: Partial<NotificationValues> | null,
  settle: Partial<Pick<AppliedState<NotificationValues>, "busy" | "loaded" | "error">> = {},
): AppliedState<NotificationValues> {
  return {
    values:
      values === null ? ({} as NotificationValues) : { ...INITIAL_NOTIFICATION_VALUES, ...values },
    busy: false,
    loaded: true,
    error: null,
    ...settle,
  };
}

function notificationsView(state: AppliedState<NotificationValues>): string {
  return render(
    createElement(NotificationsSectionView, {
      state,
      onEnabled: NOOP,
    } satisfies NotificationsSectionViewProps),
  );
}

describe("the notifications section (T 4.2, FR-SH-12)", () => {
  it("normal state: the switch is on by default, labelled, and interactive", () => {
    const html = notificationsView(notificationState({}));

    expect(html).toContain('data-settings-section="notifications"');
    expect(html).toContain(zhCN.settings.sections.notifications);
    expect(html).toContain(zhCN.settings.notifications.description);
    const control = firstTag(html, /id="settings-notifications-enabled"/);
    expect(control).toContain('aria-checked="true"');
    expect(isDisabled(control)).toBe(false);
    expect(html).toContain(zhCN.settings.notifications.enabled_hint);
    expect(html).toContain(zhCN.settings.notifications.system_dnd);
    expect(html).toContain(zhCN.settings.notifications.foreground);
  });

  it("the section tells the user that a sign-in expiry is notified too, in both languages", () => {
    const html = notificationsView(notificationState({}));

    // The Chinese phrase is escaped: this file stays inside the i18n gate.
    expect(zhCN.settings.notifications.enabled_hint).toContain(
      "\u8d26\u53f7\u767b\u5f55\u5931\u6548",
    );
    expect(enUS.settings.notifications.enabled_hint).toContain("sign-in expires");
    expect(html).toContain(zhCN.settings.notifications.enabled_hint);
  });

  it("reflects the stored switch: off when the user turned notifications off", () => {
    const html = notificationsView(notificationState({ enabled: false }));

    expect(firstTag(html, /id="settings-notifications-enabled"/)).toContain('aria-checked="false"');
  });

  it("an in-flight edit disables the switch until the store answers", () => {
    const html = notificationsView(notificationState({}, { busy: true }));

    expect(isDisabled(firstTag(html, /id="settings-notifications-enabled"/))).toBe(true);
  });

  it("hostile state — a failed save reports the failure and shows the value in effect", () => {
    const html = notificationsView(notificationState({ enabled: true }, { error: "save_failed" }));

    expect(html).toContain('role="alert"');
    expect(html).toContain(zhCN.settings.common.save_failed);
    expect(firstTag(html, /id="settings-notifications-enabled"/)).toContain('aria-checked="true"');
  });

  it("hostile state — a state that lost its value renders a usable, unchecked control instead of crashing", () => {
    const html = notificationsView(notificationState(null));

    expect(html).toContain('data-settings-section="notifications"');
    expect(firstTag(html, /id="settings-notifications-enabled"/)).toContain('aria-checked="false"');
    expect(html).not.toContain("settings.notifications");
  });

  it("the page's notifications panel carries the switch", () => {
    expect(render(createElement(SettingsPage), "/settings?section=notifications")).toContain(
      'id="settings-notifications-enabled"',
    );
  });
});

// ---------------------------------------------------------------------------
// T 4.1 — the general section's clipboard-listen switch (FR-SH-03)
// ---------------------------------------------------------------------------

/** One clipboard-listen field state over the given values and settle outcome. */
function clipboardState(
  values: Partial<ClipboardListenValues> | null,
  settle: Partial<Pick<AppliedState<ClipboardListenValues>, "busy" | "loaded" | "error">> = {},
): AppliedState<ClipboardListenValues> {
  return {
    values:
      values === null
        ? ({} as ClipboardListenValues)
        : { ...INITIAL_CLIPBOARD_LISTEN_VALUES, ...values },
    busy: false,
    loaded: true,
    error: null,
    ...settle,
  };
}

function clipboardView(state: AppliedState<ClipboardListenValues>): string {
  return render(
    createElement(ClipboardListenFieldView, {
      state,
      onListen: NOOP,
    } satisfies ClipboardListenFieldViewProps),
  );
}

describe("the general section's clipboard-listen field (T 4.1, FR-SH-03)", () => {
  it("normal state: the switch is on by default, labelled with its hint, and interactive", () => {
    const html = clipboardView(clipboardState({}));

    expect(html).toContain(zhCN.settings.general.clipboard_listen);
    expect(html).toContain(zhCN.settings.general.clipboard_listen_hint);
    const control = firstTag(html, /id="settings-clipboard-listen"/);
    expect(control).toContain('aria-checked="true"');
    expect(isDisabled(control)).toBe(false);
  });

  it("the hint names the foreground rule in both languages (the listener never fights the smart bar)", () => {
    // The Chinese phrase is escaped: this file stays inside the i18n gate.
    expect(zhCN.settings.general.clipboard_listen_hint).toContain("\u524d\u53f0");
    expect(enUS.settings.general.clipboard_listen_hint).toContain("foreground");
  });

  it("reflects the stored switch: off when the user turned listening off", () => {
    const html = clipboardView(clipboardState({ listen: false }));

    expect(firstTag(html, /id="settings-clipboard-listen"/)).toContain('aria-checked="false"');
  });

  it("an in-flight edit disables the switch until the store answers", () => {
    const html = clipboardView(clipboardState({}, { busy: true }));

    expect(isDisabled(firstTag(html, /id="settings-clipboard-listen"/))).toBe(true);
  });

  it("hostile state — a failed save reports the failure and shows the value in effect", () => {
    const html = clipboardView(clipboardState({ listen: true }, { error: "save_failed" }));

    expect(html).toContain('role="alert"');
    expect(html).toContain(zhCN.settings.common.save_failed);
    expect(firstTag(html, /id="settings-clipboard-listen"/)).toContain('aria-checked="true"');
  });

  it("hostile state — a state that lost its value renders a usable, unchecked control instead of crashing", () => {
    const html = clipboardView(clipboardState(null));

    expect(firstTag(html, /id="settings-clipboard-listen"/)).toContain('aria-checked="false"');
  });

  it("the page's general panel carries the switch beside the close behavior", () => {
    const html = render(createElement(SettingsPage), "/settings?section=general");

    expect(html).toContain('id="settings-clipboard-listen"');
    expect(html).toContain('id="settings-close-behavior"');
  });

  it("the standalone field renders the documented default before any read lands (the SSR initial state)", () => {
    const html = render(createElement(ClipboardListenField));

    expect(firstTag(html, /id="settings-clipboard-listen"/)).toContain('aria-checked="true"');
  });
});

// ---------------------------------------------------------------------------
// T 4.4 — the general section's autostart switch (FR-SH-07)
// ---------------------------------------------------------------------------

/** One autostart field state over the given values and settle outcome. */
function autostartState(
  values: Partial<AutostartValues> | null,
  settle: Partial<Pick<AppliedState<AutostartValues>, "busy" | "loaded" | "error">> = {},
): AppliedState<AutostartValues> {
  return {
    values:
      values === null ? ({} as AutostartValues) : { ...INITIAL_AUTOSTART_VALUES, ...values },
    busy: false,
    loaded: true,
    error: null,
    ...settle,
  };
}

function autostartView(state: AppliedState<AutostartValues>): string {
  return render(
    createElement(AutostartFieldView, {
      state,
      onEnabled: NOOP,
    } satisfies AutostartFieldViewProps),
  );
}

describe("the general section's autostart field (T 4.4, FR-SH-07)", () => {
  it("normal state: the switch is off by default, labelled with its hint, and interactive", () => {
    const html = autostartView(autostartState({}));

    expect(html).toContain(zhCN.settings.general.autostart);
    expect(html).toContain(zhCN.settings.general.autostart_hint);
    const control = firstTag(html, /id="settings-autostart"/);
    expect(control).toContain('aria-checked="false"');
    expect(isDisabled(control)).toBe(false);
  });

  it("the hint names the silent-tray behaviour and the default in both languages", () => {
    // The Chinese phrases are escaped: this file stays inside the i18n gate.
    expect(zhCN.settings.general.autostart_hint).toContain("\u6258\u76d8");
    expect(zhCN.settings.general.autostart_hint).toContain("\u9ed8\u8ba4\u5173\u95ed");
    expect(enUS.settings.general.autostart_hint).toContain("tray");
    expect(enUS.settings.general.autostart_hint).toContain("Off by default");
  });

  it("reflects the stored switch: on when the user turned autostart on", () => {
    const html = autostartView(autostartState({ enabled: true }));

    expect(firstTag(html, /id="settings-autostart"/)).toContain('aria-checked="true"');
  });

  it("an in-flight edit disables the switch until the lockstep command answers", () => {
    const html = autostartView(autostartState({}, { busy: true }));

    expect(isDisabled(firstTag(html, /id="settings-autostart"/))).toBe(true);
  });

  it("hostile state — a refused registration reports the failure and shows the value in effect", () => {
    const html = autostartView(autostartState({ enabled: false }, { error: "save_failed" }));

    expect(html).toContain('role="alert"');
    expect(html).toContain(zhCN.settings.common.save_failed);
    expect(firstTag(html, /id="settings-autostart"/)).toContain('aria-checked="false"');
  });

  it("hostile state — a state that lost its value renders a usable, unchecked control instead of crashing", () => {
    const html = autostartView(autostartState(null));

    expect(firstTag(html, /id="settings-autostart"/)).toContain('aria-checked="false"');
  });

  it("the page's general panel carries the switch beside the clipboard-listen and close-behavior controls", () => {
    const html = render(createElement(SettingsPage), "/settings?section=general");

    expect(html).toContain('id="settings-autostart"');
    expect(html).toContain('id="settings-clipboard-listen"');
    expect(html).toContain('id="settings-close-behavior"');
  });

  it("the standalone field renders the documented default (off) before any read lands (the SSR initial state)", () => {
    const html = render(createElement(AutostartField));

    expect(firstTag(html, /id="settings-autostart"/)).toContain('aria-checked="false"');
  });
});

// ---------------------------------------------------------------------------
// U15-A3 — the sections without a settings surface: explanation only
// ---------------------------------------------------------------------------

describe("the guidance sections (U15-A3: no fake controls)", () => {
  const guides = ["account", "schedules"] as const;

  it.each(guides)(
    'the "%s" section renders its specific explanation and no interactive control',
    (id) => {
      const html = render(createElement(GuideSection, { id }));

      expect(html).toContain(`data-settings-section="${id}"`);
      expect(html).toContain(zhCN.settings.sections[id]);
      expect(html).toContain(zhCN.settings[id].description);
      expect(html.match(INTERACTIVE_CONTROLS)).toBeNull();
    },
  );

  it("the positive control: the assertion above does detect a real control", () => {
    expect(
      downloadView(LOADED_DOWNLOAD).match(INTERACTIVE_CONTROLS)?.length,
    ).toBeGreaterThanOrEqual(3);
    expect(contentView(LOADED_CONTENT).match(INTERACTIVE_CONTROLS)?.length).toBeGreaterThanOrEqual(
      7,
    );
  });

  it("account and schedules link to the pages that own the concern", () => {
    const account = render(createElement(GuideSection, { id: "account" }));
    expect(account).toContain('href="/accounts"');
    expect(account).toContain(zhCN.settings.account.open);

    const schedules = render(createElement(GuideSection, { id: "schedules" }));
    expect(schedules).toContain('href="/schedules"');
    expect(schedules).toContain(zhCN.settings.schedules.open);
  });

  it("every explanation is its own sentence — the guides never share a generic note", () => {
    const descriptions = guides.map((id) => zhCN.settings[id].description);
    expect(new Set(descriptions).size).toBe(guides.length);
  });

  it("the generic placeholder sentence is gone from both locales", () => {
    expect("placeholder_note" in zhCN.settings).toBe(false);
    expect("placeholder_note" in enUS.settings).toBe(false);
  });
});

// ---------------------------------------------------------------------------
// The page: every section of the navigation renders its own panel
// ---------------------------------------------------------------------------

describe("the settings page (FR-SH-11-H1's eight sections, render half)", () => {
  it.each([
    ["general", "general"],
    ["download", "download"],
    ["content", "content"],
    ["account", "account"],
    ["schedules", "schedules"],
    ["notifications", "notifications"],
    ["logs", "logs"],
    ["about", "about"],
  ] as const)("?section=%s renders the %s panel", (section, panel) => {
    const html = render(createElement(SettingsPage), `/settings?section=${section}`);

    expect(html).toContain(`data-settings-section="${panel}"`);
    // The navigation lists all nine desktop sections on every panel
    // (settings.sections.tasks is the mobile-only entry — T 6.1's D3
    // demotion; settings-sections-t61.test.tsx pins that lane).
    const desktopSectionLabels = (
      ["general", "appearance", "download", "content", "account", "schedules", "notifications", "logs", "about"] as const
    ).map((id) => zhCN.settings.sections[id]);
    for (const label of desktopSectionLabels) {
      expect(html).toContain(label);
    }
    expect(html).not.toContain("settings.placeholder_note");
  });

  it("no guidance section renders the retired generic sentence (escaped: this file stays inside the i18n gate)", () => {
    const retired = [
      "\u8be5\u5206\u533a\u7684\u8bbe\u7f6e\u9879\u5c06\u5728\u540e\u7eed\u7248\u672c\u63d0\u4f9b\u3002",
      "Settings for this section arrive in a later version.",
    ];
    for (const section of ["content", "account", "schedules", "notifications"] as const) {
      const html = render(createElement(SettingsPage), `/settings?section=${section}`);
      for (const sentence of retired) {
        expect(html).not.toContain(sentence);
      }
    }
  });

  it("the general panel carries the close-behavior control", () => {
    expect(render(createElement(SettingsPage), "/settings?section=general")).toContain(
      'id="settings-close-behavior"',
    );
  });
});
