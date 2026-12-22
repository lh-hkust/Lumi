import { useCallback, useEffect, useReducer, useState, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import { Link } from "react-router";

import { AppButton, appButtonVariants } from "@/components/app/app-button";
import { AppInput } from "@/components/app/app-input";
import { AppSelect, type AppSelectOption } from "@/components/app/app-select";
import { AppSwitch } from "@/components/app/app-switch";
import { SegmentedControl } from "@/components/app/segmented-control";
import { ThemeEditor } from "@/components/app/theme-editor";
import { ThemePicker } from "@/components/app/theme-picker";
import { checkForUpdates } from "@/lib/update";
import { APP_VERSION, buildScopeKey, isAppVersion } from "@/app-info";
import { ActivationPanel } from "@/components/activation-panel";
import { useActivationStatus } from "@/components/activation-gate";
import { SWITCH_ROWS } from "@/lib/journey-copy";
import { DEFAULT_QUALITY, type ContentSwitchKey } from "@/lib/download-defaults";
import {
  ALL_SHELL_CAPABILITIES,
  shellCapabilities,
  type ShellCapabilities,
} from "@/lib/shell-capabilities";
import {
  INITIAL_AUTOSTART_VALUES,
  INITIAL_CLOSE_BEHAVIOR_VALUES,
  INITIAL_CLIPBOARD_LISTEN_VALUES,
  INITIAL_CONTENT_VALUES,
  INITIAL_DOWNLOAD_VALUES,
  INITIAL_NOTIFICATION_VALUES,
  appliedReducer,
  applyAutostartEnabled,
  applyBatteryIdleProtection,
  applyClipboardListen,
  applyCloseBehavior,
  applyConcurrency,
  applyContentSwitch,
  applyLibraryRoot,
  applyNamingTemplate,
  applyNotificationsEnabled,
  applyQuality,
  applyRedownloadMissing,
  canTurnOffSwitch,
  initialAppliedState,
  loadAutostartValues,
  loadClipboardListenValues,
  loadCloseBehaviorValues,
  loadContentValues,
  loadDownloadValues,
  loadNotificationValues,
  qualityOptions,
  type AppliedState,
  type ApplyOutcome,
  type AutostartValues,
  type ClipboardListenValues,
  type CloseBehaviorValues,
  type ContentValues,
  type DownloadValues,
  type NotificationValues,
  type SettingsErrorCode,
} from "@/lib/settings-sections";
import {
  CLOSE_BEHAVIOR_VALUES,
  CONCURRENCY_OPTIONS,
  DEFAULT_CONCURRENCY,
  isCloseBehavior,
} from "@/settings";
import { REDUCE_MOTION_VALUES, isReduceMotionPreference, type CustomTheme } from "@/theme";
import { useTheme } from "@/theme-provider";

// The settings page's lit-up sections (T U.15, UX-R1-09) and the frame the
// page's sections share. The page (`src/pages/settings-page.tsx`) keeps the
// navigation and its two original sections (general, logs); this module
// holds everything T U.15 added — the download and content sections, the
// about section, the close-behavior field of the general section, and the
// guidance sections for the parts that have no settings surface yet.
//
// Split on purpose (the repo's state-machine / thin-wiring rule): every
// value shown comes from, and every edit goes through, the pure
// controllers in `src/lib/settings-sections.ts` — the read/write round
// trips are table-tested there. Each section is a thin shell over one
// reducer (`useAppliedSection`), and each has a presentational view the
// SSR tests render directly (this test environment has no DOM).

/** The settings error codes → locale keys (the user reads copy, never raw command text). */
const SECTION_ERROR_KEYS = {
  save_failed: "settings.common.save_failed",
  no_content_selected: "errors.no_content_selected",
  invalid_naming_template: "errors.invalid_naming_template",
  required: "settings.content.template_required",
} as const satisfies Record<SettingsErrorCode, string>;

/** The sections that have no settings surface yet: copy and, where a page owns the concern, a link to it. */
const GUIDE_LINKS = {
  account: { to: "/accounts", labelKey: "settings.account.open" },
  schedules: { to: "/schedules", labelKey: "settings.schedules.open" },
  // The tasks entry is the mobile lane's demoted page (Phase 6 T 6.1,
  // D3: the tasks page sits below the tab bar — reachable from the add
  // view's toast link and from here). It renders only in the mobile
  // variant (settings-page gates the section list); the desktop's rail
  // keeps tasks primary, so this entry never shows there.
  tasks: { to: "/tasks", labelKey: "settings.tasks.open" },
} as const;

// ---------------------------------------------------------------------------
// Card frame and field layout shared by every section panel
// ---------------------------------------------------------------------------

/** One section panel: the card every settings section renders inside.
 * `wide` opens the card to max-w-3xl for the appearance grid (M6 T6.3). */
export function SectionCard({
  section,
  wide,
  children,
}: {
  section: string;
  wide?: boolean;
  children: ReactNode;
}) {
  return (
    <section
      data-settings-section={section}
      className={
        wide
          ? "flex w-full max-w-3xl flex-col gap-4 rounded-lg border bg-card p-4 shadow-elevation-1"
          : "flex w-full max-w-xl flex-col gap-4 rounded-lg border bg-card p-4 shadow-elevation-1"
      }
    >
      {children}
    </section>
  );
}

/** One labelled field: the label, an optional hint, and the control. */
export function SettingField({
  labelFor,
  label,
  hint,
  children,
}: {
  labelFor?: string;
  label: string;
  hint?: string;
  children: ReactNode;
}) {
  return (
    <div className="flex flex-col gap-1.5">
      <label htmlFor={labelFor} className="text-sm font-medium">
        {label}
      </label>
      {hint !== undefined && <p className="text-xs text-muted-foreground">{hint}</p>}
      {children}
    </div>
  );
}

/** A labelled capsule switch with its hint on the left and the switch on the right. */
function SwitchField({
  id,
  label,
  hint,
  checked,
  disabled,
  onCheckedChange,
}: {
  id: string;
  label: string;
  hint?: string;
  checked: boolean;
  disabled: boolean;
  onCheckedChange: (checked: boolean) => void;
}) {
  return (
    <div className="flex items-start justify-between gap-4">
      <div className="flex flex-col gap-1.5">
        <label htmlFor={id} className="text-sm font-medium">
          {label}
        </label>
        {hint !== undefined && <p className="text-xs text-muted-foreground">{hint}</p>}
      </div>
      <AppSwitch
        id={id}
        className="mt-0.5"
        checked={checked}
        disabled={disabled}
        onCheckedChange={onCheckedChange}
      />
    </div>
  );
}

/** The last failed edit's reason; renders nothing while the shown values are the user's. */
function ApplyError({ error }: { error: SettingsErrorCode | null }) {
  const { t } = useTranslation();
  if (error === null) return null;
  return (
    <p className="text-xs text-destructive" role="alert">
      {t(SECTION_ERROR_KEYS[error])}
    </p>
  );
}

// ---------------------------------------------------------------------------
// The shell capability declaration (T 6.3 / FR-MD-03-A2)
// ---------------------------------------------------------------------------

/**
 * The shell's capability declaration as component state (T 6.3): starts
 * at the all-capable default (a desktop build renders exactly as it did
 * before the declaration existed — no flash, no missing option) and
 * lands the loaded answer. The app shell warms the memoized promise at
 * mount (`app-layout.tsx`), so the answer is settled before this page
 * renders in practice; the default also covers the node test lane
 * (no bridge → all-capable).
 */
export function useShellCapabilities(): ShellCapabilities {
  const [capabilities, setCapabilities] = useState<ShellCapabilities>(ALL_SHELL_CAPABILITIES);
  useEffect(() => {
    let cancelled = false;
    void shellCapabilities().then((answer) => {
      if (!cancelled) setCapabilities(answer);
    });
    return () => {
      cancelled = true;
    };
  }, []);
  return capabilities;
}

// ---------------------------------------------------------------------------
// The applied-state shell: one reducer per section over the pure controllers
// ---------------------------------------------------------------------------

/** Reads one section's persisted values (the `load*` controllers in `lib/settings-sections`). */
interface SectionLoader<T> {
  (): Promise<T>;
}

/**
 * One section's live state over its `load*` / `apply*` controllers: the
 * persisted values are read on mount, and `commit` runs one edit — the
 * section shows the request until the controller's outcome settles, then
 * the values in effect (and the failure's code, when the edit did not
 * land). The mount read is idempotent; the `disposed` flag keeps a stale
 * run (StrictMode's double mount) from overwriting a newer one.
 */
function useAppliedSection<T>(load: SectionLoader<T>, initial: T) {
  const [state, dispatch] = useReducer(appliedReducer<T>, initial, initialAppliedState);

  useEffect(() => {
    let disposed = false;
    void load().then(
      (values) => {
        if (!disposed) dispatch({ type: "loaded", values });
      },
      (error: unknown) => {
        console.warn("settings-sections: the section's values could not be read", error);
        if (!disposed) dispatch({ type: "loaded", values: initial });
      },
    );
    return () => {
      disposed = true;
    };
  }, [load, initial]);

  const commit = useCallback(
    (optimistic: T, outcome: Promise<ApplyOutcome<T>>): Promise<ApplyOutcome<T>> => {
      dispatch({ type: "apply-started", values: optimistic });
      return outcome.then(
        (result) => {
          dispatch({
            type: "apply-settled",
            values: result.values,
            error: result.ok ? null : result.error,
          });
          return result;
        },
        (error: unknown) => {
          // A controller never rejects; should one, re-read what is in
          // effect rather than guess it.
          console.warn("settings-sections: an apply failed unexpectedly", error);
          return load().then((values): ApplyOutcome<T> => {
            dispatch({ type: "apply-settled", values, error: "save_failed" });
            return { ok: false, values, error: "save_failed" };
          });
        },
      );
    },
    [load],
  );

  return [state, commit] as const;
}

// ---------------------------------------------------------------------------
// The download section: concurrency, redownload-missing, the library location
// ---------------------------------------------------------------------------

export interface DownloadSectionViewProps {
  state: AppliedState<DownloadValues>;
  onConcurrency: (limit: number) => void;
  onRedownloadMissing: (value: boolean) => void;
  onBatteryIdleProtection: (value: boolean) => void;
  onPickLibraryRoot: () => void;
  /**
   * Whether the native directory picker exists on this shell (T 6.3 /
   * FR-MD-03-A2: the capability declaration's flag — a mobile shell
   * has no `rfd` backend and fixes the library root inside the app
   * sandbox). Defaults to available: the desktop render (and the
   * existing tests) keep the picker; a trimmed declaration crops the
   * button, leaving the read-only location display.
   */
  libraryRootPickerAvailable?: boolean;
}

/** The download section's rendered contract (presentational — the tests render it directly). */
export function DownloadSectionView({
  state,
  onConcurrency,
  onRedownloadMissing,
  onBatteryIdleProtection,
  onPickLibraryRoot,
  libraryRootPickerAvailable = true,
}: DownloadSectionViewProps) {
  const { t } = useTranslation();
  const { values, busy, loaded, error } = state;
  const concurrencyOptions: AppSelectOption[] = CONCURRENCY_OPTIONS.map((limit) => ({
    value: String(limit),
    label:
      limit === DEFAULT_CONCURRENCY
        ? t("settings.download.concurrency_default", { limit })
        : String(limit),
  }));
  const directoryUnavailable = loaded && values.libraryDirectory === null;
  const rootPendingRestart =
    values.pendingLibraryRoot !== null &&
    values.libraryDirectory !== null &&
    values.pendingLibraryRoot !== values.libraryDirectory;

  return (
    <SectionCard section="download">
      <h2 className="text-sm font-semibold">{t("settings.sections.download")}</h2>
      <p className="text-sm text-muted-foreground">{t("settings.download.description")}</p>
      <div className="flex flex-col gap-5 pt-1">
        <SettingField
          labelFor="settings-concurrency"
          label={t("settings.download.concurrency")}
          hint={t("settings.download.concurrency_hint")}
        >
          <AppSelect
            id="settings-concurrency"
            className="w-48"
            value={String(values.concurrency)}
            options={concurrencyOptions}
            disabled={busy}
            onChange={(event) => onConcurrency(Number(event.target.value))}
          />
        </SettingField>
        <SwitchField
          id="settings-redownload-missing"
          label={t("settings.download.redownload_missing")}
          hint={t("settings.download.redownload_missing_hint")}
          checked={values.redownloadMissing}
          disabled={busy}
          onCheckedChange={onRedownloadMissing}
        />
        <SwitchField
          id="settings-battery-idle-protection"
          label={t("settings.download.battery_protection")}
          hint={t("settings.download.battery_protection_hint")}
          checked={values.batteryIdleProtection}
          disabled={busy}
          onCheckedChange={onBatteryIdleProtection}
        />
        <SettingField
          label={t("settings.download.library_directory")}
          hint={t("settings.download.library_directory_hint")}
        >
          <div className="flex flex-col gap-2">
            <div className="flex items-center gap-3">
              <AppInput
                className="font-mono text-xs"
                readOnly
                value={values.libraryDirectory ?? ""}
                placeholder={
                  directoryUnavailable ? t("settings.download.library_directory_unavailable") : ""
                }
              />
              {libraryRootPickerAvailable ? (
                <AppButton
                  variant="outline"
                  size="sm"
                  disabled={busy}
                  onClick={onPickLibraryRoot}
                  data-settings-pick-library-root="true"
                >
                  {t("settings.download.library_directory_change")}
                </AppButton>
              ) : null}
            </div>
            {rootPendingRestart && (
              <p className="text-xs text-muted-foreground" role="status">
                {t("settings.download.library_directory_pending_restart")}
              </p>
            )}
          </div>
        </SettingField>
        <ApplyError error={error} />
      </div>
    </SectionCard>
  );
}

/** The download section: the live values read on mount, every edit applied through the controllers. */
export function DownloadSection() {
  const [state, commit] = useAppliedSection(loadDownloadValues, INITIAL_DOWNLOAD_VALUES);
  // T 6.3 (FR-MD-03-A2): the picker crops against the shell's
  // declaration — no platform branch, the DTO's answer decides.
  const capabilities = useShellCapabilities();
  const values = state.values;
  return (
    <DownloadSectionView
      state={state}
      libraryRootPickerAvailable={capabilities.libraryRootPicker}
      onConcurrency={(limit) =>
        void commit({ ...values, concurrency: limit }, applyConcurrency(values, limit))
      }
      onRedownloadMissing={(value) =>
        void commit({ ...values, redownloadMissing: value }, applyRedownloadMissing(values, value))
      }
      onBatteryIdleProtection={(value) =>
        void commit(
          { ...values, batteryIdleProtection: value },
          applyBatteryIdleProtection(values, value),
        )
      }
      onPickLibraryRoot={() => void commit(values, applyLibraryRoot(values))}
    />
  );
}

// ---------------------------------------------------------------------------
// The content section: the global download defaults a new task samples
// ---------------------------------------------------------------------------

export interface ContentSectionViewProps {
  state: AppliedState<ContentValues>;
  /** The naming-template field's text (a draft until it is saved). */
  templateInput: string;
  /** The last save landed — the transient confirmation beside the Save button. */
  justSaved: boolean;
  onSwitch: (key: ContentSwitchKey, value: boolean) => void;
  onQuality: (value: string) => void;
  onTemplateInput: (value: string) => void;
  onTemplateSave: () => void;
}

/** The content section's rendered contract (presentational — the tests render it directly). */
export function ContentSectionView({
  state,
  templateInput,
  justSaved,
  onSwitch,
  onQuality,
  onTemplateInput,
  onTemplateSave,
}: ContentSectionViewProps) {
  const { t } = useTranslation();
  const { values, busy, error } = state;
  const qualityChoices: AppSelectOption[] = qualityOptions(values.quality).map((value) => ({
    value,
    label: value === DEFAULT_QUALITY ? t("library.drawer.quality_highest") : value,
  }));
  // Save is offered once the field differs from the saved template; the
  // engine judges validity on save (an illegal variable is named inline).
  const templateDirty = templateInput.trim() !== values.namingTemplate;

  return (
    <SectionCard section="content">
      <h2 className="text-sm font-semibold">{t("settings.sections.content")}</h2>
      <p className="text-sm text-muted-foreground">{t("settings.content.description")}</p>
      <div className="flex flex-col gap-5 pt-1">
        <div
          role="group"
          aria-labelledby="settings-content-switches-label"
          className="flex flex-col gap-1.5"
        >
          <p id="settings-content-switches-label" className="text-sm font-medium">
            {t("settings.content.switches_label")}
          </p>
          <p className="text-xs text-muted-foreground">{t("settings.content.switches_hint")}</p>
          <div className="flex flex-col gap-2 pt-1">
            {SWITCH_ROWS.map((row) => (
              <div key={row.key} className="flex items-center justify-between gap-4">
                <label htmlFor={`settings-content-${row.key}`} className="text-sm">
                  {t(row.labelKey)}
                </label>
                <AppSwitch
                  id={`settings-content-${row.key}`}
                  checked={values.switches[row.key]}
                  // The last enabled switch cannot be turned off: the
                  // engine refuses a task with nothing to save.
                  disabled={busy || !canTurnOffSwitch(values.switches, row.key)}
                  onCheckedChange={(checked) => onSwitch(row.key, checked)}
                />
              </div>
            ))}
          </div>
        </div>
        <SettingField
          labelFor="settings-quality"
          label={t("settings.content.quality")}
          hint={t("settings.content.quality_hint")}
        >
          <AppSelect
            id="settings-quality"
            className="w-48"
            value={values.quality}
            options={qualityChoices}
            disabled={busy}
            onChange={(event) => onQuality(event.target.value)}
          />
        </SettingField>
        <form
          className="flex flex-col gap-1.5"
          onSubmit={(event) => {
            event.preventDefault();
            onTemplateSave();
          }}
        >
          <SettingField
            labelFor="settings-naming-template"
            label={t("settings.content.template")}
            hint={t("settings.content.template_hint")}
          >
            <div className="flex items-center gap-3">
              <AppInput
                id="settings-naming-template"
                className="w-64 font-mono text-xs"
                autoComplete="off"
                spellCheck={false}
                value={templateInput}
                disabled={busy}
                invalid={error === "invalid_naming_template" || error === "required"}
                onChange={(event) => onTemplateInput(event.target.value)}
              />
              <AppButton type="submit" disabled={busy || !templateDirty}>
                {t("settings.content.save")}
              </AppButton>
              {justSaved && (
                <span className="text-xs text-muted-foreground" role="status">
                  {t("settings.content.saved")}
                </span>
              )}
            </div>
          </SettingField>
          <div className="flex flex-col gap-1 text-xs">
            <span className="text-muted-foreground">{t("library.drawer.naming_preview")}</span>
            {values.templatePreview !== null && (
              <code className="bg-secondary text-secondary-foreground overflow-hidden rounded-md px-2 py-1 font-mono text-ellipsis whitespace-nowrap">
                {values.templatePreview}
              </code>
            )}
          </div>
        </form>
        <ApplyError error={error} />
      </div>
    </SectionCard>
  );
}

/** The content section: the persisted defaults read on mount, every edit applied through the controllers. */
export function ContentSection() {
  const [state, commit] = useAppliedSection(loadContentValues, INITIAL_CONTENT_VALUES);
  const values = state.values;
  const [templateInput, setTemplateInput] = useState(values.namingTemplate);
  const [justSaved, setJustSaved] = useState(false);

  // The template field follows the saved template — the first read, and
  // every successful save (the draft then equals what was saved).
  useEffect(() => {
    setTemplateInput(values.namingTemplate);
  }, [values.namingTemplate]);

  return (
    <ContentSectionView
      state={state}
      templateInput={templateInput}
      justSaved={justSaved}
      onSwitch={(key, value) =>
        void commit(
          { ...values, switches: { ...values.switches, [key]: value } },
          applyContentSwitch(values, key, value),
        )
      }
      onQuality={(quality) => void commit({ ...values, quality }, applyQuality(values, quality))}
      onTemplateInput={(text) => {
        setTemplateInput(text);
        setJustSaved(false);
      }}
      onTemplateSave={() => {
        setJustSaved(false);
        void commit(values, applyNamingTemplate(values, templateInput)).then((outcome) => {
          if (outcome.ok) setJustSaved(true);
        });
      }}
    />
  );
}

// ---------------------------------------------------------------------------
// The general section's close-behavior field (FR-SH-02)
// ---------------------------------------------------------------------------

/** What closing the main window does — the shell reads the choice at every close. */
export function CloseBehaviorField() {
  const [state, commit] = useAppliedSection(loadCloseBehaviorValues, INITIAL_CLOSE_BEHAVIOR_VALUES);
  const { t } = useTranslation();
  const values: CloseBehaviorValues = state.values;
  const options: AppSelectOption[] = CLOSE_BEHAVIOR_VALUES.map((value) => ({
    value,
    label: t(`settings.general.close_behavior_options.${value}`),
  }));

  return (
    <SettingField
      labelFor="settings-close-behavior"
      label={t("settings.general.close_behavior")}
      hint={t("settings.general.close_behavior_hint")}
    >
      <AppSelect
        id="settings-close-behavior"
        className="w-64"
        value={values.closeBehavior}
        options={options}
        disabled={state.busy}
        onChange={(event) => {
          const next = event.target.value;
          if (isCloseBehavior(next)) {
            void commit({ ...values, closeBehavior: next }, applyCloseBehavior(values, next));
          }
        }}
      />
      <ApplyError error={state.error} />
    </SettingField>
  );
}

// ---------------------------------------------------------------------------
// The general section's clipboard-listen field (FR-SH-03)
// ---------------------------------------------------------------------------

export interface ClipboardListenFieldViewProps {
  state: AppliedState<ClipboardListenValues>;
  onListen: (value: boolean) => void;
}

/** The clipboard-listen field's rendered contract (presentational — the tests render it directly). */
export function ClipboardListenFieldView({ state, onListen }: ClipboardListenFieldViewProps) {
  const { t } = useTranslation();
  const { values, busy, error } = state;

  return (
    <div className="flex flex-col gap-1.5">
      <SwitchField
        id="settings-clipboard-listen"
        label={t("settings.general.clipboard_listen")}
        hint={t("settings.general.clipboard_listen_hint")}
        // Strict on purpose: a state that lost its value (a drifted
        // object) renders as off, never as a half-initialized control.
        checked={values.listen === true}
        disabled={busy}
        onCheckedChange={onListen}
      />
      <ApplyError error={error} />
    </div>
  );
}

/** Whether the Rust-side listener watches the clipboard — the switch read on mount, every edit applied through the controller. */
export function ClipboardListenField() {
  const [state, commit] = useAppliedSection(
    loadClipboardListenValues,
    INITIAL_CLIPBOARD_LISTEN_VALUES,
  );
  const values = state.values;
  return (
    <ClipboardListenFieldView
      state={state}
      onListen={(value) =>
        void commit({ ...values, listen: value }, applyClipboardListen(values, value))
      }
    />
  );
}

// ---------------------------------------------------------------------------
// The general section's autostart field (T 4.4, FR-SH-07)
// ---------------------------------------------------------------------------

export interface AutostartFieldViewProps {
  state: AppliedState<AutostartValues>;
  onEnabled: (value: boolean) => void;
}

/** The autostart field's rendered contract (presentational — the tests render it directly). */
export function AutostartFieldView({ state, onEnabled }: AutostartFieldViewProps) {
  const { t } = useTranslation();
  const { values, busy, error } = state;

  return (
    <div className="flex flex-col gap-1.5">
      <SwitchField
        id="settings-autostart"
        label={t("settings.general.autostart")}
        hint={t("settings.general.autostart_hint")}
        // Strict on purpose: a state that lost its value (a drifted
        // object) renders as off, never as a half-initialized control.
        checked={values.enabled === true}
        disabled={busy}
        onCheckedChange={onEnabled}
      />
      <ApplyError error={error} />
    </div>
  );
}

/** Whether the app launches at login — the switch read on mount, every edit applied through the controller. */
export function AutostartField() {
  const [state, commit] = useAppliedSection(loadAutostartValues, INITIAL_AUTOSTART_VALUES);
  const values = state.values;
  return (
    <AutostartFieldView
      state={state}
      onEnabled={(value) =>
        void commit({ ...values, enabled: value }, applyAutostartEnabled(values, value))
      }
    />
  );
}

// ---------------------------------------------------------------------------
// The notifications section: the system-notification switch (T 4.2, FR-SH-12)
// ---------------------------------------------------------------------------

export interface NotificationsSectionViewProps {
  state: AppliedState<NotificationValues>;
  onEnabled: (value: boolean) => void;
}

/** The notifications section's rendered contract (presentational — the tests render it directly). */
export function NotificationsSectionView({ state, onEnabled }: NotificationsSectionViewProps) {
  const { t } = useTranslation();
  const { values, busy, error } = state;

  return (
    <SectionCard section="notifications">
      <h2 className="text-sm font-semibold">{t("settings.sections.notifications")}</h2>
      <p className="text-sm text-muted-foreground">{t("settings.notifications.description")}</p>
      <div className="flex flex-col gap-5 pt-1">
        <SwitchField
          id="settings-notifications-enabled"
          label={t("settings.notifications.enabled")}
          hint={t("settings.notifications.enabled_hint")}
          // Strict on purpose: a state that lost its value (a drifted
          // object) renders as off, never as a half-initialized control.
          checked={values.enabled === true}
          disabled={busy}
          onCheckedChange={onEnabled}
        />
        <p className="text-xs text-muted-foreground">{t("settings.notifications.system_dnd")}</p>
        <p className="text-xs text-muted-foreground">{t("settings.notifications.foreground")}</p>
        <ApplyError error={error} />
      </div>
    </SectionCard>
  );
}

/** The notifications section: the switch read on mount, every edit applied through the controller. */
export function NotificationsSection() {
  const [state, commit] = useAppliedSection(loadNotificationValues, INITIAL_NOTIFICATION_VALUES);
  const values = state.values;
  return (
    <NotificationsSectionView
      state={state}
      onEnabled={(value) =>
        void commit({ ...values, enabled: value }, applyNotificationsEnabled(values, value))
      }
    />
  );
}

// ---------------------------------------------------------------------------
// The about section: the build's identity (static)
// ---------------------------------------------------------------------------

/** The about section: the app's name, what it is, and the build's version and scope. */
export function AboutSection() {
  const { t } = useTranslation();
  const version = isAppVersion(APP_VERSION) ? APP_VERSION : t("settings.about.version_unknown");
  // T 4.6 (FR-SH-09 ACT-02): the build line states the build's scope —
  // the data comes from the activation status API (a dev bundle is
  // always a debug build, preview scope on the Rust side), no longer
  // from a frontend-only two-value channel guess.
  const status = useActivationStatus();
  const channel = t(buildScopeKey(import.meta.env.DEV, status?.buildScope ?? null));
  // T 4.5 (FR-SH-06): the manual update check — one inline answer line,
  // never a modal (the banner above the routed pages carries the
  // follow-up flow).
  // T 6.3 (FR-MD-03-A2): the manual check row crops with the updater
  // capability — a shell without the update lane offers no check button
  // (the lane's calls are gated in lib/update.ts as well, so nothing
  // unreachable is ever invoked).
  const capabilities = useShellCapabilities();
  const [checkLine, setCheckLine] = useState<string | null>(null);
  const [checking, setChecking] = useState(false);
  const onCheckUpdates = useCallback(() => {
    setChecking(true);
    void checkForUpdates()
      .then((check) => {
        setChecking(false);
        if (check.status === "available") {
          setCheckLine(t("update.check.available", { version: check.version ?? "?" }));
        } else {
          setCheckLine(t("update.check.quiet"));
        }
      })
      .catch(() => {
        setChecking(false);
        setCheckLine(t("update.check.quiet"));
      });
  }, [t]);

  return (
    <SectionCard section="about">
      <h2 className="text-sm font-semibold">{t("settings.sections.about")}</h2>
      <p className="text-base font-medium">{t("app.title")}</p>
      <p className="text-sm text-muted-foreground">{t("settings.about.description")}</p>
      <dl className="grid grid-cols-[auto_minmax(0,1fr)] gap-x-6 gap-y-2 pt-1 text-sm">
        <dt className="text-muted-foreground">{t("settings.about.version")}</dt>
        <dd data-settings-about="version">{version}</dd>
        <dt className="text-muted-foreground">{t("settings.about.build")}</dt>
        <dd data-settings-about="build">{channel}</dd>
      </dl>
      {capabilities.updater ? (
        <div className="flex flex-wrap items-center gap-2 pt-1">
          <AppButton
            variant="outline"
            size="sm"
            data-settings-check-updates="true"
            disabled={checking}
            onClick={onCheckUpdates}
          >
            {checking ? t("update.check.checking") : t("update.check.action")}
          </AppButton>
          {checkLine !== null ? (
            <span data-settings-check-updates-line="true" className="text-muted-foreground text-xs">
              {checkLine}
            </span>
          ) : null}
        </div>
      ) : null}
      {/* T 4.6 (FR-SH-09): the activation entry — a block inside "about"
          (FR-SH-11 fixes the page at eight sections). */}
      <ActivationPanel />
    </SectionCard>
  );
}

// ---------------------------------------------------------------------------
// The guidance sections: concerns that have no settings surface yet
// ---------------------------------------------------------------------------

/** The sections that explain where a concern lives instead of offering a control. */
export type GuideSectionId = keyof typeof GUIDE_LINKS;

/**
 * A guidance section (T U.15's "no data surface" ruling): the specific
 * explanation of where the concern is handled — and, when a page owns it,
 * a plain link to that page. It renders no switch, select, or input: a
 * control without a behavior behind it would be a fake one.
 */
export function GuideSection({ id }: { id: GuideSectionId }) {
  const { t } = useTranslation();
  const link = GUIDE_LINKS[id];
  return (
    <SectionCard section={id}>
      <h2 className="text-sm font-semibold">{t(`settings.sections.${id}`)}</h2>
      <p className="text-sm text-muted-foreground">{t(`settings.${id}.description`)}</p>
      {link !== null && (
        <div>
          <Link
            to={link.to}
            className={appButtonVariants({ variant: "outline", size: "sm" })}
            data-settings-guide-link={id}
          >
            {t(link.labelKey)}
          </Link>
        </div>
      )}
    </SectionCard>
  );
}

// ---------------------------------------------------------------------------
// The appearance sections (M6 T6.3): built-in themes, the custom editor,
// and the reduced-motion preference — the approved settings-themes mockup
// ---------------------------------------------------------------------------

/** The reduced-motion three-way choice (design-language §4.2 channel B). */
export function ReduceMotionField() {
  const { t } = useTranslation();
  const { reduceMotion, setReduceMotion } = useTheme();
  return (
    <SettingField
      label={t("settings.appearance.motion_label")}
      hint={t("settings.appearance.motion_hint")}
    >
      <SegmentedControl
        name="reduce-motion"
        ariaLabel={t("settings.appearance.motion_label")}
        value={reduceMotion}
        options={REDUCE_MOTION_VALUES.map((value) => ({
          value,
          label: t(`settings.appearance.motion_option_${value}`),
        }))}
        onChange={(value) => {
          if (isReduceMotionPreference(value)) setReduceMotion(value);
        }}
      />
    </SettingField>
  );
}

/**
 * The native-vibrancy toggle (M7 T7.3, Lead D-3 binary on/off): the switch
 * mirrors the preference; the hint line reports the material state the Rust
 * machine actually landed on (native / css fallback / opaque), so a degraded
 * lane is visible instead of silent.
 */
export function VibrancyField() {
  const { t } = useTranslation();
  const { vibrancyEnabled, setVibrancyEnabled, vibrancyState } = useTheme();
  return (
    <div className="flex flex-col gap-3">
      <SwitchField
        id="vibrancy-enabled"
        label={t("settings.appearance.vibrancy_label")}
        hint={t("settings.appearance.vibrancy_hint")}
        checked={vibrancyEnabled}
        disabled={false}
        onCheckedChange={(checked) => setVibrancyEnabled(checked)}
      />
      <p className="text-xs text-muted-foreground" data-vibrancy-state={vibrancyState}>
        {t(`settings.appearance.vibrancy_state_${vibrancyState}`)}
      </p>
    </div>
  );
}

/**
 * The appearance panel: four cards — the built-in theme grid, the
 * custom-theme editor, the motion preference, and the native-vibrancy
 * toggle (M7 T7.3). The picker's edit action loads a saved definition into
 * the editor.
 */
export function AppearanceSections() {
  const { t } = useTranslation();
  const [editingTheme, setEditingTheme] = useState<CustomTheme | null>(null);
  return (
    <div className="flex w-full flex-col gap-4">
      <SectionCard section="appearance" wide>
        <h2 className="text-sm font-semibold">{t("settings.appearance.presets_title")}</h2>
        <p className="text-sm text-muted-foreground">
          {t("settings.appearance.presets_description")}
        </p>
        <ThemePicker onEditCustom={setEditingTheme} />
      </SectionCard>
      <SectionCard section="appearance-custom" wide>
        <h2 className="text-sm font-semibold">{t("settings.appearance.custom_title")}</h2>
        <p className="text-sm text-muted-foreground">
          {t("settings.appearance.custom_description")}
        </p>
        <ThemeEditor editingTheme={editingTheme} />
      </SectionCard>
      <SectionCard section="appearance-motion">
        <h2 className="text-sm font-semibold">{t("settings.appearance.motion_title")}</h2>
        <p className="text-sm text-muted-foreground">
          {t("settings.appearance.motion_description")}
        </p>
        <ReduceMotionField />
      </SectionCard>
      <SectionCard section="appearance-vibrancy">
        <h2 className="text-sm font-semibold">{t("settings.appearance.vibrancy_title")}</h2>
        <p className="text-sm text-muted-foreground">
          {t("settings.appearance.vibrancy_description")}
        </p>
        <VibrancyField />
      </SectionCard>
    </div>
  );
}
