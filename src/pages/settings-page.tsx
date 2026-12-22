import { useCallback, useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { NavLink, useSearchParams } from "react-router";

import { AppButton, appButtonVariants } from "@/components/app/app-button";
import { AppInput } from "@/components/app/app-input";
import { AppSelect, type AppSelectOption } from "@/components/app/app-select";
import {
  AboutSection,
  AppearanceSections,
  AutostartField,
  ClipboardListenField,
  CloseBehaviorField,
  ContentSection,
  DownloadSection,
  GuideSection,
  NotificationsSection,
  SectionCard,
  SettingField,
  useShellCapabilities,
} from "@/components/settings-sections";
import { DEFAULT_LANGUAGE, SUPPORTED_LANGUAGES, isSupportedLanguage, setLanguage } from "@/i18n";
import {
  getLogDirectory,
  getLogRetentionDays,
  isValidLogRetentionDays,
  setLogRetentionDays,
} from "@/settings";
import { cn } from "@/lib/utils";

// The settings page (T 0.8 / FR-SH-11, extended by M6 T6.3): nine
// sections. This module keeps the navigation plus its two original
// sections (general, logs); the sections T U.15 lit up — download,
// content, about, the general section's close-behavior field — and the
// guidance sections for the concerns without a settings surface live in
// `src/components/settings-sections.tsx` (with the shared card frame).
// M6 T6.3 moved the theme choice out of general into the appearance
// section (preset cards + custom editor + reduced motion).
// Section selection is URL state (#/settings?section=logs) so the
// navigation is deep-linkable and survives re-renders; the section list
// itself is plain data with i18n label keys.

/** Section ids in navigation order (FR-SH-11's eight + M6 appearance). */
const SECTION_ORDER = [
  "general",
  "appearance",
  "download",
  "content",
  "account",
  "schedules",
  "notifications",
  "logs",
  "about",
] as const;

/**
 * The mobile-only guidance sections (Phase 6 T 6.1, the D3 mapping):
 * tasks/account/schedules live below the tab bar on mobile — the
 * settings guidance sections are their second-level entries. Gated at
 * BUILD time through the variant constant (vite.config.ts's
 * __APP_VARIANT__): the desktop list stays byte-identical (PC zero
 * regression), and the desktop bundle never even carries the entry
 * (the condition folds at build).
 */
const MOBILE_ONLY_SECTIONS = ["tasks"] as const;

type SectionId = (typeof SECTION_ORDER)[number] | (typeof MOBILE_ONLY_SECTIONS)[number];

/**
 * The section list the nav renders (variant-gated; pure so the gating
 * is table-tested — the desktop list is the unchanged nine, mobile
 * appends the demoted tasks entry).
 */
export function settingsSectionOrder(variant: "mobile" | "desktop"): readonly SectionId[] {
  return variant === "mobile" ? [...SECTION_ORDER, ...MOBILE_ONLY_SECTIONS] : [...SECTION_ORDER];
}

/** The section list this build's nav renders. */
const NAV_SECTION_ORDER: readonly SectionId[] = settingsSectionOrder(__APP_VARIANT__);

/** One entry per section: the i18n key for its nav label and heading. */
const SECTION_LABEL_KEYS = {
  general: "settings.sections.general",
  appearance: "settings.sections.appearance",
  download: "settings.sections.download",
  content: "settings.sections.content",
  account: "settings.sections.account",
  schedules: "settings.sections.schedules",
  notifications: "settings.sections.notifications",
  logs: "settings.sections.logs",
  about: "settings.sections.about",
  tasks: "settings.sections.tasks",
} as const satisfies Record<SectionId, string>;

function isSectionId(value: string | null): value is SectionId {
  return value !== null && (NAV_SECTION_ORDER as readonly string[]).includes(value);
}

// ---------------------------------------------------------------------------
// Section navigation
// ---------------------------------------------------------------------------

function SectionNavItem({ id, active }: { id: SectionId; active: boolean }) {
  const { t } = useTranslation();
  return (
    <NavLink
      to={{ pathname: "/settings", search: `?section=${id}` }}
      // Active state is derived from the parsed section param: NavLink's
      // own matching compares pathname only (search never participates),
      // so every /settings link would count as active here — and its
      // aria-current default ("page") would then claim every item as the
      // current page. Inactive items therefore pass an explicit "false"
      // (a valid aria-current value), and the highlight comes from our
      // own comparison.
      className={cn(
        appButtonVariants({ variant: "ghost" }),
        "w-full justify-start",
        active && "bg-accent",
      )}
      aria-current={active ? "page" : "false"}
    >
      {t(SECTION_LABEL_KEYS[id])}
    </NavLink>
  );
}

// ---------------------------------------------------------------------------
// General section: language (applies immediately and persists through the
// setLanguage pipeline, tray included) and, since T U.15, the window-close
// behavior (FR-SH-02). The theme choice lives in the appearance section
// since M6 T6.3.
// ---------------------------------------------------------------------------

/** Exported for the capability-matrix suite (T 6.3 / FR-MD-03-A2): the
 * section the dom test mounts under each side of the declaration. */
export function GeneralSection() {
  const { t, i18n } = useTranslation();
  const capabilities = useShellCapabilities();
  const currentLanguage = isSupportedLanguage(i18n.resolvedLanguage)
    ? i18n.resolvedLanguage
    : DEFAULT_LANGUAGE;

  const languageOptions: readonly AppSelectOption[] = SUPPORTED_LANGUAGES.map((language) => ({
    value: language,
    label: t(`settings.language_options.${language}`),
  }));

  return (
    <SectionCard section="general">
      <h2 className="text-sm font-semibold">{t(SECTION_LABEL_KEYS.general)}</h2>
      <p className="text-sm text-muted-foreground">{t("settings.general.description")}</p>
      <div className="flex flex-col gap-5 pt-1">
        <SettingField
          labelFor="settings-language"
          label={t("settings.language")}
          hint={t("settings.general.language_hint")}
        >
          <AppSelect
            id="settings-language"
            className="w-48"
            value={currentLanguage}
            options={languageOptions}
            onChange={(event) => {
              const next = event.target.value;
              if (isSupportedLanguage(next)) void setLanguage(next);
            }}
          />
        </SettingField>
        {/* T 6.3 (FR-MD-03-A2): the `capabilities` declaration crops the
            `tray` (`CloseBehaviorField`) and `autostart` (`AutostartField`)
            rows — see `useShellCapabilities`'s docs (the mobile `NO_DESKTOP_SURFACES`
            vs desktop `ALL_SHELL_CAPABILITIES` matrix). */}
        {capabilities.tray ? <CloseBehaviorField /> : null}
        <ClipboardListenField />
        {capabilities.autostart ? <AutostartField /> : null}
      </div>
    </SectionCard>
  );
}

// ---------------------------------------------------------------------------
// Logs section: retention days (validated input + typed IPC save) and the
// read-only log directory display
// ---------------------------------------------------------------------------

/** Parses the retention input; null when it is not an integer in range. */
function parseRetentionInput(value: string): number | null {
  const trimmed = value.trim();
  if (!/^\d+$/.test(trimmed)) return null;
  const parsed = Number.parseInt(trimmed, 10);
  return isValidLogRetentionDays(parsed) ? parsed : null;
}

function LogsSection() {
  const { t } = useTranslation();

  // The input is text state (every keystroke stays visible and validation
  // is pure JS); the persisted value is number state. A type="number"
  // input would swallow invalid keystrokes into "" and accept "e"/"-",
  // which is worse for a strict 1–365 integer field.
  const [retentionInput, setRetentionInput] = useState("");
  const [persistedDays, setPersistedDays] = useState<number | null>(null);
  const [directory, setDirectory] = useState<string | null | undefined>(undefined);
  const [justSaved, setJustSaved] = useState(false);

  // Load once: read the persisted retention days and the log directory.
  // StrictMode double-mounting in dev runs this twice; the reads are
  // idempotent, and the cancelled flag keeps the stale run from
  // overwriting state after the second one settles.
  useEffect(() => {
    let cancelled = false;
    void (async () => {
      const [days, dir] = await Promise.all([getLogRetentionDays(), getLogDirectory()]);
      if (cancelled) return;
      setPersistedDays(days);
      setRetentionInput(String(days));
      setDirectory(dir);
    })();
    return () => {
      cancelled = true;
    };
  }, []);

  const parsedDays = parseRetentionInput(retentionInput);
  const retentionInvalid = retentionInput.trim() !== "" && parsedDays === null;
  const canSave = parsedDays !== null && persistedDays !== null && parsedDays !== persistedDays;

  const handleSave = useCallback(async () => {
    if (parsedDays === null || !canSave) return;
    await setLogRetentionDays(parsedDays);
    // Read back through the store: a failed write reverts the field to
    // the actually-persisted value instead of pretending success.
    const readBack = await getLogRetentionDays();
    setPersistedDays(readBack);
    setRetentionInput(String(readBack));
    setJustSaved(readBack === parsedDays);
  }, [canSave, parsedDays]);

  return (
    <SectionCard section="logs">
      <h2 className="text-sm font-semibold">{t(SECTION_LABEL_KEYS.logs)}</h2>
      <p className="text-sm text-muted-foreground">{t("settings.logs.description")}</p>
      <div className="flex flex-col gap-5 pt-1">
        <SettingField
          labelFor="settings-retention-days"
          label={t("settings.logs.retention_days")}
          hint={t("settings.logs.retention_days_hint")}
        >
          <div className="flex items-center gap-3">
            <AppInput
              id="settings-retention-days"
              className="w-24"
              inputMode="numeric"
              autoComplete="off"
              value={retentionInput}
              invalid={retentionInvalid}
              onChange={(event) => {
                setRetentionInput(event.target.value);
                setJustSaved(false);
              }}
            />
            <AppButton disabled={!canSave} onClick={() => void handleSave()}>
              {t("settings.logs.save")}
            </AppButton>
            {justSaved && (
              <span className="text-xs text-muted-foreground">{t("settings.logs.saved")}</span>
            )}
          </div>
          {retentionInvalid && (
            <p className="text-xs text-destructive">{t("settings.logs.retention_days_invalid")}</p>
          )}
        </SettingField>
        <SettingField label={t("settings.logs.directory")} hint={t("settings.logs.directory_hint")}>
          <AppInput
            className="font-mono text-xs"
            readOnly
            value={directory ?? ""}
            placeholder={directory === null ? t("settings.logs.directory_unavailable") : ""}
          />
        </SettingField>
      </div>
    </SectionCard>
  );
}

// ---------------------------------------------------------------------------
// Page
// ---------------------------------------------------------------------------

export function SettingsPage() {
  const { t } = useTranslation();
  const [searchParams] = useSearchParams();
  const rawSection = searchParams.get("section");
  const section: SectionId = isSectionId(rawSection) ? rawSection : "general";

  return (
    <section className="flex flex-1 flex-col gap-4 p-6">
      <header>
        <h1 className="text-xl font-semibold tracking-tight">{t("pages.settings.title")}</h1>
        <p className="text-sm text-muted-foreground">{t("pages.settings.description")}</p>
      </header>
      <div className="flex min-h-0 flex-1 items-start gap-6" data-settings-layout="true">
        <nav aria-label={t("pages.settings.title")} className="flex w-44 shrink-0 flex-col gap-1">
          {NAV_SECTION_ORDER.map((id) => (
            <SectionNavItem key={id} id={id} active={section === id} />
          ))}
        </nav>
        <div className="min-w-0 flex-1">
          {section === "general" ? (
            <GeneralSection />
          ) : section === "appearance" ? (
            <AppearanceSections />
          ) : section === "logs" ? (
            <LogsSection />
          ) : section === "download" ? (
            <DownloadSection />
          ) : section === "content" ? (
            <ContentSection />
          ) : section === "notifications" ? (
            <NotificationsSection />
          ) : section === "about" ? (
            <AboutSection />
          ) : (
            // The remaining two are the guidance sections (content and
            // notifications have their own branches above; the compiler
            // keeps this exhaustive).
            <GuideSection id={section} />
          )}
        </div>
      </div>
    </section>
  );
}
