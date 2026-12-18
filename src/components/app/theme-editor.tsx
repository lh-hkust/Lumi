import { useEffect, useRef, useState, type RefObject } from "react";
import { useTranslation } from "react-i18next";

import { AppButton } from "@/components/app/app-button";
import { AppInput } from "@/components/app/app-input";
import { SegmentedControl } from "@/components/app/segmented-control";
import { ThemePreview, type PreviewTokens } from "@/components/app/theme-picker";
import {
  DENSITY_VALUES,
  PRESETS,
  deriveCustomTheme,
  isPresetId,
  nextCustomThemeId,
  normalizeHue,
  sanitizeCustomTheme,
  sanitizeOverrides,
  type CustomTheme,
  type Density,
  type PresetId,
  type ResolvedTheme,
  type ThemeImportResult,
} from "@/theme";
import { useTheme } from "@/theme-provider";

/**
 * The custom-theme editor (M6 T6.3 A2/A3, the approved settings-themes
 * mockup's editor block): base preset + light/dark + accent/surface hue
 * sliders + radius/density tiers + name, with JSON import/export and
 * save. Every edit re-derives the preview through the same engine the
 * document application uses (themes.md §3.1.1), so what the editor
 * shows is exactly what saving applies.
 *
 * The pure draft helpers below are the controller seam: the SSR tests
 * render the view with hostile drafts, the table tests drive the
 * helpers + the engine directly.
 */

/** The radius tiers the editor offers (rem values inside the spec clamp). */
// eslint-disable-next-line react-refresh/only-export-components -- controller seam beside the view (the SSR/table tests import it)
export const RADIUS_TIERS = [
  { id: "sharp", value: "0.5rem" },
  { id: "standard", value: "0.625rem" },
  { id: "round", value: "0.75rem" },
] as const;

/** Each preset's authored density (themes.md §1 overview row). */
// eslint-disable-next-line react-refresh/only-export-components -- controller seam beside the view (the SSR/table tests import it)
export const PRESET_DENSITY: Record<PresetId, Density> = {
  warm: "comfortable",
  night: "spacious",
  stream: "compact",
};

/** The editor's working state (a draft until it is saved). */
export interface ThemeEditorDraft {
  /** The saved custom id being edited; null = a new theme. */
  id: string | null;
  name: string;
  base: PresetId;
  mode: ResolvedTheme;
  accentHue: number;
  surfaceHue: number;
  radius: string;
  density: Density;
}

/** A fresh draft initialized from one preset's authored values. */
// eslint-disable-next-line react-refresh/only-export-components -- controller seam beside the view (the SSR/table tests import it)
export function draftFromPreset(
  base: PresetId,
  id: string | null = null,
  name = "",
): ThemeEditorDraft {
  const preset = PRESETS[base];
  return {
    id,
    name,
    base,
    mode: preset.mode,
    accentHue: Math.round(preset.colors["--primary"].h),
    surfaceHue: Math.round(preset.colors["--background"].h),
    radius: preset.layout["--radius"],
    density: PRESET_DENSITY[base],
  };
}

/** Load one saved definition into a draft (hostile fields sanitize). */
// eslint-disable-next-line react-refresh/only-export-components -- controller seam beside the view (the SSR/table tests import it)
export function draftFromTheme(theme: CustomTheme): ThemeEditorDraft {
  const clean = sanitizeCustomTheme(theme) ?? sanitizeCustomTheme({ base: "warm" })!;
  const base = clean.base;
  const preset = PRESETS[base];
  const overrides = clean.overrides;
  return {
    id: clean.id || null,
    name: clean.name,
    base,
    mode: overrides.mode ?? preset.mode,
    accentHue: overrides.accentHue ?? Math.round(preset.colors["--primary"].h),
    surfaceHue: overrides.surfaceHue ?? Math.round(preset.colors["--background"].h),
    radius: overrides.radius ?? preset.layout["--radius"],
    density: overrides.density ?? PRESET_DENSITY[base],
  };
}

/** The overrides object a draft stands for (fully specified, spec-shaped). */
// eslint-disable-next-line react-refresh/only-export-components -- controller seam beside the view (the SSR/table tests import it)
export function draftOverrides(draft: ThemeEditorDraft) {
  return {
    mode: draft.mode,
    accentHue: normalizeHue(draft.accentHue),
    surfaceHue: normalizeHue(draft.surfaceHue),
    radius: draft.radius,
    density: draft.density,
  };
}

/** The §3.2 definition a draft saves/exports as. */
// eslint-disable-next-line react-refresh/only-export-components -- controller seam beside the view (the SSR/table tests import it)
export function draftToTheme(draft: ThemeEditorDraft, id: string): CustomTheme {
  return {
    schemaVersion: 1,
    id,
    name: draft.name.trim(),
    base: isPresetId(draft.base) ? draft.base : "warm",
    overrides: draftOverrides(draft),
  };
}

/**
 * The hue slider's spectrum track: a generated color wheel (fixed L/C,
 * hue sweep) — visualization data, the same shape the approved mockup
 * uses; theme colors themselves stay in the token layer.
 */
function hueSpectrum(): string {
  const stops = [0, 60, 120, 180, 240, 300, 360].map((h) => `oklch(0.7 0.15 ${h})`);
  return `linear-gradient(90deg, ${stops.join(", ")})`;
}

/** One labelled editor row (the mockup's editor-row shape). */
function EditorRow({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="flex items-center gap-3">
      <span className="w-24 shrink-0 text-xs text-muted-foreground">{label}</span>
      {children}
    </div>
  );
}

/** A hue slider with its degree readout. */
function HueSlider({
  id,
  label,
  value,
  onChange,
}: {
  id: string;
  label: string;
  value: number;
  onChange: (value: number) => void;
}) {
  const safe = Number.isFinite(value) ? Math.min(360, Math.max(0, value)) : 0;
  return (
    <EditorRow label={label}>
      <input
        id={id}
        type="range"
        min={0}
        max={360}
        step={1}
        value={safe}
        aria-label={label}
        data-theme-slider={id}
        className="hue-slider flex-1"
        style={{ background: hueSpectrum() }}
        onChange={(event) => onChange(Number(event.target.value))}
      />
      <span className="w-10 text-right text-xs text-muted-foreground">{`${safe}°`}</span>
    </EditorRow>
  );
}

export type EditorStatusKind = "saved" | "imported" | "exported" | "error";
export interface EditorStatus {
  kind: EditorStatusKind;
}

export interface ThemeEditorViewProps {
  draft: ThemeEditorDraft;
  status: EditorStatus | null;
  /** The exported JSON shown for copying; null hides the panel. */
  exportText: string | null;
  fileInputRef: RefObject<HTMLInputElement | null>;
  onBase: (base: PresetId) => void;
  onMode: (mode: ResolvedTheme) => void;
  onAccentHue: (value: number) => void;
  onSurfaceHue: (value: number) => void;
  onRadius: (value: string) => void;
  onDensity: (value: Density) => void;
  onName: (value: string) => void;
  onImportClick: () => void;
  onImportFile: (file: File) => void;
  onExport: () => void;
  onSave: () => void;
  onNew: () => void;
  onDelete: () => void;
}

/** The editor's rendered contract (presentational — hostile drafts must not throw). */
export function ThemeEditorView({
  draft,
  status,
  exportText,
  fileInputRef,
  onBase,
  onMode,
  onAccentHue,
  onSurfaceHue,
  onRadius,
  onDensity,
  onName,
  onImportClick,
  onImportFile,
  onExport,
  onSave,
  onNew,
  onDelete,
}: ThemeEditorViewProps) {
  const { t } = useTranslation();
  // Defensive reads: a hostile draft (missing/typed-wrong fields) still
  // renders a usable editor — every value falls back, nothing throws.
  const base: PresetId = isPresetId(draft?.base) ? draft.base : "warm";
  const mode: ResolvedTheme = draft?.mode === "dark" ? "dark" : "light";
  const density: Density =
    typeof draft?.density === "string" &&
    (DENSITY_VALUES as readonly string[]).includes(draft.density)
      ? draft.density
      : "comfortable";
  const radius =
    typeof draft?.radius === "string" ? draft.radius : PRESETS[base].layout["--radius"];
  const name = typeof draft?.name === "string" ? draft.name : "";

  // The live preview runs the real derivation engine (guard included).
  const derived = deriveCustomTheme(
    base,
    sanitizeOverrides({
      mode,
      accentHue: draft?.accentHue,
      surfaceHue: draft?.surfaceHue,
      radius,
      density,
    }),
  );
  const previewTokens: PreviewTokens = {
    sidebar: derived.tokens["--sidebar"],
    background: derived.tokens["--background"],
    card: derived.tokens["--card"],
    border: derived.tokens["--border"],
    primary: derived.tokens["--primary"],
  };

  const statusKey =
    status === null
      ? null
      : status.kind === "error"
        ? "settings.appearance.editor_import_error"
        : status.kind === "saved"
          ? "settings.appearance.editor_saved"
          : status.kind === "imported"
            ? "settings.appearance.editor_imported"
            : "settings.appearance.editor_export_hint";

  return (
    <div className="flex flex-col gap-4" data-theme-editor="true">
      <div className="flex flex-col gap-3 rounded-lg border border-border bg-card p-4">
        <EditorRow label={t("settings.appearance.editor_base")}>
          <SegmentedControl
            name="base"
            ariaLabel={t("settings.appearance.editor_base")}
            value={base}
            options={(["warm", "night", "stream"] as const).map((id) => ({
              value: id,
              label: t(`settings.appearance.preset_${id}_short`),
            }))}
            onChange={(value) => onBase(value as PresetId)}
          />
          <SegmentedControl
            name="mode"
            ariaLabel={t("settings.appearance.editor_mode")}
            className="ml-auto"
            value={mode}
            options={[
              { value: "light", label: t("settings.appearance.editor_mode_light") },
              { value: "dark", label: t("settings.appearance.editor_mode_dark") },
            ]}
            onChange={(value) => onMode(value as ResolvedTheme)}
          />
        </EditorRow>
        <HueSlider
          id="accent-hue"
          label={t("settings.appearance.editor_accent_hue")}
          value={draft?.accentHue ?? PRESETS[base].colors["--primary"].h}
          onChange={onAccentHue}
        />
        <HueSlider
          id="surface-hue"
          label={t("settings.appearance.editor_surface_hue")}
          value={draft?.surfaceHue ?? PRESETS[base].colors["--background"].h}
          onChange={onSurfaceHue}
        />
        <EditorRow label={t("settings.appearance.editor_radius")}>
          <SegmentedControl
            name="radius"
            ariaLabel={t("settings.appearance.editor_radius")}
            value={radius}
            options={RADIUS_TIERS.map((tier) => ({
              value: tier.value,
              label: t(`settings.appearance.editor_radius_${tier.id}`),
            }))}
            onChange={onRadius}
          />
        </EditorRow>
        <EditorRow label={t("settings.appearance.editor_density")}>
          <SegmentedControl
            name="density"
            ariaLabel={t("settings.appearance.editor_density")}
            value={density}
            options={DENSITY_VALUES.map((value) => ({
              value,
              label: t(`settings.appearance.editor_density_${value}`),
            }))}
            onChange={(value) => onDensity(value as Density)}
          />
        </EditorRow>
        <EditorRow label={t("settings.appearance.editor_name")}>
          <AppInput
            id="theme-name"
            data-theme-name="true"
            className="max-w-64"
            value={name}
            maxLength={40}
            placeholder={t("settings.appearance.editor_name_placeholder")}
            onChange={(event) => onName(event.target.value)}
          />
        </EditorRow>
      </div>

      {/* The derivation preview: exactly what saving would apply. */}
      <div className="flex items-center gap-3" data-theme-editor-preview="true">
        <div className="w-40 shrink-0">
          <ThemePreview tokens={previewTokens} variant={base === "stream" ? "rows" : "grid"} />
        </div>
        <span aria-hidden="true" className="flex gap-1">
          {(
            [
              derived.tokens["--background"],
              derived.tokens["--primary"],
              derived.tokens["--love"],
              derived.tokens["--favorite"],
            ] as const
          ).map((value, index) => (
            <span
              key={index}
              className="size-4 rounded-full border border-border"
              style={{ background: value }}
            />
          ))}
        </span>
        <span className="text-xs text-muted-foreground">
          {t("settings.appearance.editor_preview")}
        </span>
      </div>

      <div className="flex flex-wrap items-center justify-end gap-2">
        <AppButton variant="outline" size="sm" data-theme-import="true" onClick={onImportClick}>
          {t("settings.appearance.editor_import")}
        </AppButton>
        <AppButton variant="outline" size="sm" data-theme-export="true" onClick={onExport}>
          {t("settings.appearance.editor_export")}
        </AppButton>
        <AppButton variant="outline" size="sm" data-theme-new="true" onClick={onNew}>
          {t("settings.appearance.editor_new")}
        </AppButton>
        {draft?.id != null && (
          <AppButton variant="danger" size="sm" data-theme-delete-current="true" onClick={onDelete}>
            {t("settings.appearance.editor_delete")}
          </AppButton>
        )}
        <AppButton size="sm" data-theme-save="true" onClick={onSave}>
          {draft?.id != null
            ? t("settings.appearance.editor_update")
            : t("settings.appearance.editor_save")}
        </AppButton>
      </div>

      {/* The hidden file lane the import button opens. */}
      <input
        ref={fileInputRef}
        type="file"
        accept=".json,application/json"
        className="hidden"
        data-theme-import-input="true"
        onChange={(event) => {
          const file = event.target.files?.[0];
          if (file) onImportFile(file);
          event.target.value = "";
        }}
      />

      {statusKey !== null && (
        <p
          role={status?.kind === "error" ? "alert" : "status"}
          data-theme-editor-status={status?.kind}
          className={
            status?.kind === "error" ? "text-xs text-destructive" : "text-xs text-muted-foreground"
          }
        >
          {t(statusKey)}
        </p>
      )}

      {exportText !== null && (
        <textarea
          readOnly
          rows={8}
          data-theme-export-json="true"
          aria-label={t("settings.appearance.editor_export")}
          className="w-full rounded-md border border-input bg-secondary p-2 font-mono text-xs text-secondary-foreground"
          value={exportText}
          onFocus={(event) => event.target.select()}
        />
      )}
    </div>
  );
}

/** The live editor: draft state + the import/export/save round trips. */
export function ThemeEditor({ editingTheme }: { editingTheme: CustomTheme | null }) {
  const { saveCustomTheme, deleteCustomTheme, importCustomTheme } = useTheme();
  const [draft, setDraft] = useState<ThemeEditorDraft>(() => draftFromPreset("warm"));
  const [status, setStatus] = useState<EditorStatus | null>(null);
  const [exportText, setExportText] = useState<string | null>(null);
  const fileInputRef = useRef<HTMLInputElement | null>(null);

  // An edit request from the picker loads that definition into the draft.
  useEffect(() => {
    if (editingTheme) {
      setDraft(draftFromTheme(editingTheme));
      setStatus(null);
      setExportText(null);
    }
  }, [editingTheme]);

  const onImportFile = (file: File) => {
    void file
      .text()
      .then((text) => {
        const result: ThemeImportResult = importCustomTheme(text);
        if (result.ok) {
          setDraft(draftFromTheme(result.theme));
          setStatus({ kind: "imported" });
        } else {
          setStatus({ kind: "error" });
        }
        setExportText(null);
      })
      .catch(() => setStatus({ kind: "error" }));
  };

  const onExport = () => {
    const theme = draftToTheme(draft, draft.id ?? "custom-new");
    const text = JSON.stringify(theme, null, 2);
    setExportText(text);
    setStatus({ kind: "exported" });
    // Best-effort clipboard; the textarea below is the durable surface.
    if (typeof navigator !== "undefined" && navigator.clipboard) {
      navigator.clipboard.writeText(text).catch(() => undefined);
    }
  };

  const onSave = () => {
    const id = draft.id ?? nextCustomThemeId();
    const stored = saveCustomTheme(draftToTheme(draft, id));
    if (stored) {
      setDraft((current) => ({ ...current, id: stored.id }));
      setStatus({ kind: "saved" });
    } else {
      setStatus({ kind: "error" });
    }
  };

  const onNew = () => {
    setDraft(draftFromPreset("warm"));
    setStatus(null);
    setExportText(null);
  };

  const onDelete = () => {
    if (draft.id) deleteCustomTheme(draft.id);
    onNew();
  };

  return (
    <ThemeEditorView
      draft={draft}
      status={status}
      exportText={exportText}
      fileInputRef={fileInputRef}
      onBase={(base) => setDraft((current) => draftFromPreset(base, current.id, current.name))}
      onMode={(mode) => setDraft((current) => ({ ...current, mode }))}
      onAccentHue={(accentHue) => setDraft((current) => ({ ...current, accentHue }))}
      onSurfaceHue={(surfaceHue) => setDraft((current) => ({ ...current, surfaceHue }))}
      onRadius={(radius) => setDraft((current) => ({ ...current, radius }))}
      onDensity={(density) => setDraft((current) => ({ ...current, density }))}
      onName={(name) => setDraft((current) => ({ ...current, name }))}
      onImportClick={() => fileInputRef.current?.click()}
      onImportFile={onImportFile}
      onExport={onExport}
      onSave={onSave}
      onNew={onNew}
      onDelete={onDelete}
    />
  );
}
