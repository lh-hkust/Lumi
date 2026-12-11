import { useTranslation } from "react-i18next";

import { AppInput } from "@/components/app/app-input";
import { NeedsActivationMark } from "@/components/activation-gate";
import { pickerInvalid, pickerPresets, type SchedulePickerState } from "@/lib/schedule-picker";
import { cn } from "@/lib/utils";

/**
 * The schedule picker (T 3.8, J5 steps 1–2): the two mode cards
 * (fixed interval / idle hours, single-select), the preset cards (every 1h/6h/12h/24h
 * — or the idle min-gap presets), and the custom input with TSK-01's
 * floor as the UI half of the double restriction — a below-1h custom
 * value blocks the save and carries the reason (FR-SC-02-A2).
 *
 * One form, two mounts: the J2 batch card's "scheduled incremental" expansion (the
 * creation flow) and the schedules page's edit dialog (FR-SC-07). The
 * state and validation live in the pure `lib/schedule-picker` core;
 * this component is rendering only.
 */

export interface SchedulePickerProps {
  /** The picker's state (the parent owns it — the pure reducer applies events). */
  state: SchedulePickerState;
  /** A mode card was clicked (J5 step 1). */
  onModeSelect: (mode: "interval" | "idle") => void;
  /** A preset card was clicked (J5 step 2). */
  onPresetSelect: (secs: number) => void;
  /** The custom input changed. */
  onCustomInput: (value: string) => void;
}

export function SchedulePicker({
  state,
  onModeSelect,
  onPresetSelect,
  onCustomInput,
}: SchedulePickerProps) {
  const { t } = useTranslation();
  const invalid = pickerInvalid(state);
  const presets = pickerPresets(state.mode);
  const idle = state.mode === "idle";

  return (
    <div className="flex flex-col gap-2" data-schedule-picker="true">
      {/* T 4.6 (FR-SH-09, A5): a scheduled trigger needs activation —
          the marker rides on the picker (both its mounts: the J2
          creation lane and the edit dialog) while the gate is closed. */}
      <NeedsActivationMark dataAttr="schedule-picker" />
      {/* — the mode cards (J5 step 1): fixed interval / idle hours, single-select — */}
      <div className="flex gap-1.5" role="radiogroup" aria-label={t("schedules.picker.mode")}>
        <PickerCard
          selected={state.mode === "interval"}
          dataAttr="interval"
          onClick={() => onModeSelect("interval")}
        >
          {t("schedules.mode.card_interval")}
        </PickerCard>
        <PickerCard
          selected={state.mode === "idle"}
          dataAttr="idle"
          onClick={() => onModeSelect("idle")}
        >
          {t("schedules.mode.card_idle")}
        </PickerCard>
      </div>

      {/* — the parameter row (J5 step 2): preset cards + custom input — */}
      <div className="flex flex-col gap-1.5">
        <p className="text-muted-foreground text-xs font-medium">
          {idle ? t("schedules.picker.min_gap") : t("schedules.picker.every")}
        </p>
        <div
          className="flex flex-wrap gap-1.5"
          role="radiogroup"
          aria-label={t("schedules.picker.presets")}
        >
          {presets.map((secs) => (
            <button
              key={secs}
              type="button"
              role="radio"
              aria-checked={state.preset === secs}
              data-schedule-preset={secs}
              onClick={() => onPresetSelect(secs)}
              className={cn(
                "rounded-md border px-2.5 py-1 text-xs font-medium transition-colors",
                state.preset === secs
                  ? "bg-primary text-primary-foreground border-primary"
                  : "bg-background text-foreground hover:bg-accent",
              )}
            >
              {t("schedules.picker.preset", { hours: secs / 3600 })}
            </button>
          ))}
        </div>
        <label className="text-muted-foreground flex items-center gap-2 text-xs">
          <span className="shrink-0">{t("schedules.picker.custom")}</span>
          <AppInput
            data-schedule-custom="true"
            type="number"
            inputMode="decimal"
            min={1}
            step="0.5"
            placeholder={t("schedules.picker.custom_placeholder")}
            value={state.customHours}
            invalid={invalid === "below-min" || invalid === "not-a-number"}
            onChange={(event) => onCustomInput(event.target.value)}
            className="h-7 w-24"
          />
          <span className="shrink-0">{t("schedules.picker.hours_unit")}</span>
        </label>
        {/* TSK-01's UI-half reason (FR-SC-02-A2): the below-1h floor —
            the save button (rendered by the parent) disables against the
            pure verdict. */}
        {invalid === "below-min" ? (
          <p className="text-destructive text-xs" role="alert" data-schedule-custom-invalid="true">
            {t("schedules.picker.min_reason")}
          </p>
        ) : null}
        {invalid === "not-a-number" && state.customHours.trim() !== "" ? (
          <p className="text-destructive text-xs" role="alert">
            {t("schedules.picker.number_reason")}
          </p>
        ) : null}
      </div>

      {/* — the idle explanation (J5 step 2b): read-only, the TSK-08
          judgment the idle-hours card rides on (advanced parameters stay
          collapsed — the only parameter is the min-gap row above). — */}
      {idle ? (
        <p className="bg-secondary/40 text-muted-foreground rounded-md px-2 py-1.5 text-xs">
          {t("schedules.picker.idle_note")}
        </p>
      ) : null}
    </div>
  );
}

/** One selectable card (the mode cards and the preset rows share the shape). */
function PickerCard({
  selected,
  dataAttr,
  onClick,
  children,
}: {
  selected: boolean;
  dataAttr: string;
  onClick: () => void;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      role="radio"
      aria-checked={selected}
      data-schedule-mode-card={dataAttr}
      onClick={onClick}
      className={cn(
        "flex-1 rounded-md border px-3 py-2 text-xs font-medium transition-colors",
        selected
          ? "bg-primary text-primary-foreground border-primary"
          : "bg-background text-foreground hover:bg-accent",
      )}
    >
      {children}
    </button>
  );
}
