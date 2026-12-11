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
import { AppSwitch } from "@/components/app/app-switch";
import { cleanupErrorKey } from "@/lib/library-cleanup";
import type { LibraryCleanupState } from "@/lib/library-cleanup-state";

/**
 * The library cleanup confirmation (T 4.8 / FR-LB-09, IA-05): the second,
 * explicit step before every destructive cleanup. State lives in the
 * parent (`LibraryBrowser`'s cleanup reducer); this component is the
 * presentation — state in, intents out.
 *
 * IA-05 asks two things of a destructive confirmation, and both are
 * here: the copy names the affected scope (how many works, or which
 * folder and how many files), and it states exactly what happens to the
 * files — kept where they are, or deleted and unrecoverable. The
 * "also delete the files" switch is the FR-LB-09 choice; it opens off
 * (the spec's default: keep the files) and the scope copy follows it.
 * Cancel takes the focus, so confirming is always a deliberate act.
 */

/** The dialog's title key, by what it is about. */
function titleKey(
  dialog: NonNullable<LibraryCleanupState["dialog"]>,
):
  | "library.cleanup.dialog.title"
  | "library.cleanup.dialog.missing_title"
  | "library.cleanup.dialog.orphan_title" {
  if (dialog.type === "orphan") return "library.cleanup.dialog.orphan_title";
  return dialog.source === "missing"
    ? "library.cleanup.dialog.missing_title"
    : "library.cleanup.dialog.title";
}

/** The scope copy key: what is removed, and what happens to the files. */
function descriptionKey(
  dialog: NonNullable<LibraryCleanupState["dialog"]>,
):
  | "library.cleanup.dialog.description_keep"
  | "library.cleanup.dialog.description_delete"
  | "library.cleanup.dialog.missing_description_keep"
  | "library.cleanup.dialog.missing_description_delete"
  | "library.cleanup.dialog.orphan_description" {
  if (dialog.type === "orphan") return "library.cleanup.dialog.orphan_description";
  if (dialog.source === "missing") {
    return dialog.deleteFiles
      ? "library.cleanup.dialog.missing_description_delete"
      : "library.cleanup.dialog.missing_description_keep";
  }
  return dialog.deleteFiles
    ? "library.cleanup.dialog.description_delete"
    : "library.cleanup.dialog.description_keep";
}

export interface LibraryCleanupDialogProps {
  /** The cleanup state (the parent's reducer). */
  state: LibraryCleanupState;
  /** The "also delete the files" switch moved. */
  onToggleDeleteFiles: (value: boolean) => void;
  /** The destructive confirm — the only path to the cleanup commands. */
  onConfirm: () => void;
  /** The cancel / X / overlay close. */
  onClose: () => void;
}

export function LibraryCleanupDialog({
  state,
  onToggleDeleteFiles,
  onConfirm,
  onClose,
}: LibraryCleanupDialogProps) {
  const { t } = useTranslation();
  const dialog = state.dialog;
  if (dialog === null) return null;
  const entries = dialog.type === "entries" ? dialog : null;
  const count = entries ? entries.keys.length : dialog.type === "orphan" ? dialog.fileCount : 0;
  return (
    <AppDialog open onOpenChange={(open) => (!open && !state.busy ? onClose() : undefined)}>
      <AppDialogContent
        className="max-w-sm"
        data-cleanup-dialog={dialog.type}
        data-cleanup-count={count}
        data-cleanup-source={entries?.source}
        data-cleanup-delete-files={entries?.deleteFiles ? "true" : "false"}
      >
        <AppDialogHeader>
          <AppDialogTitle>{t(titleKey(dialog))}</AppDialogTitle>
          {/* IA-05: the scope — how many works, or which folder and how
              many files — and what happens to the files. */}
          <AppDialogDescription data-cleanup-scope="true">
            {t(descriptionKey(dialog), {
              count,
              directory: dialog.type === "orphan" ? dialog.directory : undefined,
            })}
          </AppDialogDescription>
        </AppDialogHeader>
        {entries ? (
          <div className="flex items-start justify-between gap-3">
            <div className="flex flex-col">
              <label htmlFor="cleanup-delete-files" className="text-sm">
                {t("library.cleanup.dialog.delete_files")}
              </label>
              <p className="text-muted-foreground text-xs">
                {t("library.cleanup.dialog.delete_files_hint")}
              </p>
            </div>
            {/* FR-LB-09's choice: the files stay unless this is on. */}
            <AppSwitch
              id="cleanup-delete-files"
              checked={entries.deleteFiles}
              disabled={state.busy}
              onCheckedChange={onToggleDeleteFiles}
              data-cleanup-delete-files-switch="true"
            />
          </div>
        ) : null}
        {state.errorCode ? (
          <p className="text-destructive text-sm" role="alert" data-cleanup-error={state.errorCode}>
            {t(cleanupErrorKey(state.errorCode))}
          </p>
        ) : null}
        <AppDialogFooter>
          <AppButton
            variant="secondary"
            onClick={onClose}
            disabled={state.busy}
            autoFocus
            data-cleanup-cancel="true"
          >
            {t("actions.cancel")}
          </AppButton>
          <AppButton
            variant="danger"
            onClick={onConfirm}
            disabled={state.busy}
            data-cleanup-confirm="true"
          >
            {state.busy ? (
              <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
            ) : null}
            {t(
              dialog.type === "orphan"
                ? "library.cleanup.dialog.orphan_confirm"
                : "library.cleanup.dialog.confirm",
            )}
          </AppButton>
        </AppDialogFooter>
      </AppDialogContent>
    </AppDialog>
  );
}
