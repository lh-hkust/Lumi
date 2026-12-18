import { Check, Pencil, Trash2 } from "lucide-react";
import { useTranslation } from "react-i18next";

import { AppButton } from "@/components/app/app-button";
import {
  deriveCustomTheme,
  isPresetId,
  presetColorValue,
  sanitizeOverrides,
  type ColorToken,
  type CustomTheme,
  type PresetId,
  type ThemePreference,
} from "@/theme";
import { useTheme } from "@/theme-provider";
import { cn } from "@/lib/utils";

/**
 * The built-in theme picker (M6 T6.3 A3, the approved settings-themes
 * mockup's card grid): three preset cards + the system follower + one
 * card per saved custom theme. Every card carries a layout thumbnail
 * and palette dots rendered purely from the token registry's values —
 * no external images, no hardcoded component colors (the inline styles
 * below ARE the token data, the same values the CSS layer carries).
 */

/** The five token values a thumbnail needs (data, not styling constants). */
export interface PreviewTokens {
  sidebar: string;
  background: string;
  card: string;
  border: string;
  primary: string;
}

/** Read a preset's preview values straight from the registry. */
// eslint-disable-next-line react-refresh/only-export-components -- controller seam beside the view (the SSR/table tests import it)
export function presetPreviewTokens(preset: PresetId): PreviewTokens {
  return {
    sidebar: presetColorValue(preset, "--sidebar"),
    background: presetColorValue(preset, "--background"),
    card: presetColorValue(preset, "--card"),
    border: presetColorValue(preset, "--border"),
    primary: presetColorValue(preset, "--primary"),
  };
}

/** Preview values of a custom theme (hostile DTOs sanitize first). */
// eslint-disable-next-line react-refresh/only-export-components -- controller seam beside the view (the SSR/table tests import it)
export function customPreviewTokens(
  theme: CustomTheme,
): PreviewTokens & { love: string; favorite: string } {
  const base: PresetId = isPresetId(theme.base) ? theme.base : "warm";
  const derived = deriveCustomTheme(base, sanitizeOverrides(theme.overrides));
  const read = (token: ColorToken) => derived.tokens[token];
  return {
    sidebar: read("--sidebar"),
    background: read("--background"),
    card: read("--card"),
    border: read("--border"),
    primary: read("--primary"),
    love: read("--love"),
    favorite: read("--favorite"),
  };
}

/** One thumbnail cell: a card-colored block with the theme's border. */
function Cell({
  tokens,
  height,
  filled,
}: {
  tokens: PreviewTokens;
  height: string;
  filled?: boolean;
}) {
  return (
    <div
      className="rounded-sm"
      style={{
        height,
        background: filled ? tokens.primary : tokens.card,
        border: filled ? undefined : `1px solid ${tokens.border}`,
      }}
    />
  );
}

/**
 * The layout thumbnail: a nav rail beside a content area. `grid` is the
 * card-grid shape (warm/night), `rows` the timeline shape (stream).
 */
export function ThemePreview({
  tokens,
  variant,
}: {
  tokens: PreviewTokens;
  variant: "grid" | "rows";
}) {
  return (
    <div
      aria-hidden="true"
      className="flex h-22 overflow-hidden rounded-md border border-border"
      data-theme-preview={variant}
    >
      <div className="w-[26%]" style={{ background: tokens.sidebar }} />
      <div
        className={cn(
          "flex-1 gap-1 p-1.5",
          variant === "grid" ? "grid grid-cols-2" : "flex flex-col",
        )}
        style={{ background: tokens.background }}
      >
        {variant === "grid" ? (
          <>
            <Cell tokens={tokens} height="1.5rem" />
            <Cell tokens={tokens} height="1.5rem" filled />
            <Cell tokens={tokens} height="1.5rem" />
            <Cell tokens={tokens} height="1.5rem" />
          </>
        ) : (
          <>
            <Cell tokens={tokens} height="1rem" />
            <Cell tokens={tokens} height="0.5rem" filled />
            <Cell tokens={tokens} height="1rem" />
          </>
        )}
      </div>
    </div>
  );
}

/** The system card's split thumbnail: warm on the left, night right. */
function SystemPreview() {
  const warm = presetPreviewTokens("warm");
  const night = presetPreviewTokens("night");
  return (
    <div
      aria-hidden="true"
      className="flex h-22 overflow-hidden rounded-md border border-border"
      data-theme-preview="split"
    >
      {[warm, night].map((tokens, index) => (
        <div
          key={index}
          className="grid flex-1 grid-cols-2 content-start gap-1 p-1.5"
          style={{ background: tokens.background }}
        >
          <Cell tokens={tokens} height="1.5rem" />
          <Cell tokens={tokens} height="1.5rem" filled />
        </div>
      ))}
    </div>
  );
}

/** The palette dots under a card (background / primary / love / favorite). */
function Swatches({ values }: { values: readonly string[] }) {
  return (
    <span aria-hidden="true" className="flex gap-1">
      {values.map((value, index) => (
        <span
          key={index}
          className="size-4 rounded-full border border-border"
          style={{ background: value }}
        />
      ))}
    </span>
  );
}

/** The selected-card check badge (presets/system; pointer-transparent). */
function CheckBadge() {
  return (
    <span className="pointer-events-none absolute right-2 top-2 flex size-4.5 items-center justify-center rounded-full bg-primary text-primary-foreground">
      <Check className="size-3" aria-hidden="true" />
    </span>
  );
}

const CARD_CLASS =
  "relative flex w-full flex-col gap-2 rounded-lg border bg-card p-3 text-left shadow-elevation-1 transition-shadow duration-150 ease-out hover:shadow-elevation-2";

function cardBorder(selected: boolean): string {
  return selected ? "border-ring ring-2 ring-ring/40" : "border-border";
}

export interface ThemePickerViewProps {
  /** The active preference (decides which card carries the check). */
  preference: ThemePreference;
  customThemes: readonly CustomTheme[];
  onSelect: (preference: ThemePreference) => void;
  onEditCustom: (theme: CustomTheme) => void;
  onDeleteCustom: (id: string) => void;
}

/** The picker's rendered contract (presentational — the SSR tests render it directly). */
export function ThemePickerView({
  preference,
  customThemes,
  onSelect,
  onEditCustom,
  onDeleteCustom,
}: ThemePickerViewProps) {
  const { t } = useTranslation();
  const presetIds: readonly PresetId[] = ["warm", "night", "stream"];
  // Defensive seam: a hostile list entry (null / missing id) cannot render
  // a card — drop it instead of white-screening the whole grid.
  const renderableCustoms = customThemes.filter(
    (theme): theme is CustomTheme =>
      typeof theme === "object" &&
      theme !== null &&
      typeof theme.id === "string" &&
      theme.id !== "",
  );

  return (
    <div
      className="grid grid-cols-[repeat(auto-fill,minmax(13rem,1fr))] gap-3"
      data-theme-grid="true"
    >
      {presetIds.map((id) => {
        const selected = preference === id;
        const tokens = presetPreviewTokens(id);
        return (
          <div key={id} data-theme-card={id} className="relative">
            <button
              type="button"
              data-theme-select={id}
              aria-pressed={selected}
              className={cn(CARD_CLASS, cardBorder(selected))}
              onClick={() => onSelect(id)}
            >
              <ThemePreview tokens={tokens} variant={id === "stream" ? "rows" : "grid"} />
              <span className="text-sm font-semibold">
                {t(`settings.appearance.preset_${id}_name`)}
              </span>
              <span className="text-xs leading-relaxed text-muted-foreground">
                {t(`settings.appearance.preset_${id}_desc`)}
              </span>
              <Swatches
                values={[
                  tokens.background,
                  tokens.primary,
                  presetColorValue(id, "--love"),
                  presetColorValue(id, "--favorite"),
                ]}
              />
            </button>
            {selected && <CheckBadge />}
          </div>
        );
      })}

      {/* The system follower: split preview, no palette dots of its own. */}
      <div data-theme-card="system" className="relative">
        <button
          type="button"
          data-theme-select="system"
          aria-pressed={preference === "system"}
          className={cn(CARD_CLASS, cardBorder(preference === "system"))}
          onClick={() => onSelect("system")}
        >
          <SystemPreview />
          <span className="text-sm font-semibold">
            {t("settings.appearance.preset_system_name")}
          </span>
          <span className="text-xs leading-relaxed text-muted-foreground">
            {t("settings.appearance.preset_system_desc")}
          </span>
        </button>
        {preference === "system" && <CheckBadge />}
      </div>

      {/* Saved custom themes: apply on click, edit/delete beside the check. */}
      {renderableCustoms.map((theme) => {
        const value: ThemePreference = `custom:${theme.id}`;
        const selected = preference === value;
        const tokens = customPreviewTokens(theme);
        const base: PresetId = isPresetId(theme.base) ? theme.base : "warm";
        return (
          <div key={theme.id} data-theme-card={theme.id} className="relative">
            <button
              type="button"
              data-theme-select={value}
              aria-pressed={selected}
              className={cn(CARD_CLASS, cardBorder(selected))}
              onClick={() => onSelect(value)}
            >
              <ThemePreview tokens={tokens} variant={base === "stream" ? "rows" : "grid"} />
              <span className="flex items-center gap-1.5 text-sm font-semibold">
                {selected && (
                  <Check className="size-3.5 shrink-0 text-primary" aria-hidden="true" />
                )}
                <span className="truncate">
                  {(typeof theme.name === "string" && theme.name) ||
                    t("settings.appearance.editor_unnamed")}
                </span>
              </span>
              <span className="text-xs text-muted-foreground">
                {t("settings.appearance.custom_based_on", {
                  name: t(`settings.appearance.preset_${base}_name`),
                })}
              </span>
              <Swatches
                values={[tokens.background, tokens.primary, tokens.love, tokens.favorite]}
              />
            </button>
            <span className="absolute right-2 top-2 flex gap-1">
              <AppButton
                type="button"
                variant="secondary"
                size="icon"
                className="size-6"
                data-theme-edit={theme.id}
                aria-label={t("settings.appearance.editor_edit")}
                onClick={() => onEditCustom(theme)}
              >
                <Pencil className="size-3" aria-hidden="true" />
              </AppButton>
              <AppButton
                type="button"
                variant="secondary"
                size="icon"
                className="size-6"
                data-theme-delete={theme.id}
                aria-label={t("settings.appearance.editor_delete")}
                onClick={() => onDeleteCustom(theme.id)}
              >
                <Trash2 className="size-3" aria-hidden="true" />
              </AppButton>
            </span>
          </div>
        );
      })}
    </div>
  );
}

/** The live picker: selections route through the theme context (instant + persisted). */
export function ThemePicker({ onEditCustom }: { onEditCustom: (theme: CustomTheme) => void }) {
  const { theme, customThemes, setTheme, deleteCustomTheme } = useTheme();
  return (
    <ThemePickerView
      preference={theme}
      customThemes={customThemes}
      onSelect={setTheme}
      onEditCustom={onEditCustom}
      onDeleteCustom={deleteCustomTheme}
    />
  );
}
