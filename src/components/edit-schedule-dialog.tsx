import { useReducer } from "react";
import { useTranslation } from "react-i18next";
import { LoaderCircleIcon } from "lucide-react";

import { AppButton } from "@/components/app/app-button";
import {
  AppDialog,
  AppDialogContent,
  AppDialogDescription,
  AppDialogFooter,
  AppDialogHeader,
  AppDialogTitle,
} from "@/components/app/app-dialog";
import { ActivationGatePrompt } from "@/components/activation-gate";
import { SchedulePicker } from "@/components/schedule-picker";
import {
  pickerTrigger,
  pickerStateOfTrigger,
  schedulePickerReducer,
  type SchedulePickerEvent,
} from "@/lib/schedule-picker";
import type { ScheduleRow } from "@/lib/schedules";

/**
 * The schedule edit dialog (FR-SC-07): the same mode-card form as the
 * J2 creation flow (one picker, two mounts) seeded from the row's
 * current trigger. Saving rewrites the trigger and clears the stale
 * projection — the kicked scheduler recomputes `next_run_at` under the
 * new value at once (A1's immediate recompute; the mechanism is the command's
 * kick, the page's action-settle refresh carries the row).
 *
 * The save disables against the picker's own verdict — the custom
 * below-1h value carries TSK-01's reason inline (the UI half of the
 * double restriction; the model layer's `validate_interval` is the
 * other half and answers the same code if a value ever slips past).
 */
export function EditScheduleDialog({
  row,
  busy,
  error,
  onSave,
  onClose,
}: {
  /** The row being edited (the dialog's seed). */
  row: ScheduleRow;
  /** The save is in flight (FB-03 busy). */
  busy: boolean;
  /** The save's failure code, inline. */
  error: string | null;
  /** Save with the resolved trigger. */
  onSave: (kind: "interval" | "idle", secs: number) => void;
  /** Close (cancel, or the dialog's own dismiss affordances). */
  onClose: () => void;
}) {
  const { t } = useTranslation();
  // The picker's local state, seeded from the row's trigger (a preset
  // match selects the card; a non-preset value seeds the custom input).
  const [picker, dispatch] = useReducer(schedulePickerReducer, row.trigger, pickerStateOfTrigger);
  const trigger = pickerTrigger(picker);

  return (
    <AppDialog open onOpenChange={(open) => (!open ? onClose() : undefined)}>
      <AppDialogContent data-schedule-edit-dialog={row.task_id}>
        <AppDialogHeader>
          <AppDialogTitle>{t("schedules.edit_dialog.title")}</AppDialogTitle>
          <AppDialogDescription>
            {t("schedules.edit_dialog.description", { title: row.title })}
          </AppDialogDescription>
        </AppDialogHeader>
        <SchedulePicker
          state={picker}
          onModeSelect={(mode) => dispatch({ type: "mode-selected", mode })}
          onPresetSelect={(secs) => dispatch({ type: "preset-selected", secs })}
          onCustomInput={(value) => dispatch({ type: "custom-input", value })}
        />
        {error ? (
          <p className="text-destructive text-xs" role="alert" data-schedule-edit-error="true">
            <ActivationGatePrompt code={error} />
          </p>
        ) : null}
        <AppDialogFooter>
          <AppButton variant="secondary" onClick={onClose} disabled={busy}>
            {t("actions.cancel")}
          </AppButton>
          <AppButton
            data-schedule-edit-save={row.task_id}
            onClick={() => {
              if (trigger) onSave(trigger.kind, trigger.secs);
            }}
            disabled={trigger === null || busy}
          >
            {busy ? <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" /> : null}
            {t("schedules.edit_dialog.save")}
          </AppButton>
        </AppDialogFooter>
      </AppDialogContent>
    </AppDialog>
  );
}

/** Re-exported for the tests' event typing (the dialog dispatches these). */
export type { SchedulePickerEvent };
