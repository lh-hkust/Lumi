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
import type { RestoreState } from "@/lib/recovery-state";

/**
 * The J6 restore dialog (T 3.9 / FR-LB-06): the first-launch welcome
 * fork (restore / fresh start), the importing state, and the restore report
 * (import counts + bad-line numbers + the missing list + the redownload_missing switch).
 * State lives in the parent (`LibraryBrowser` — the browse's owner,
 * where the empty-library detection triggers); this component is the
 * presentation, the `EditScheduleDialog` pattern: props in, callbacks
 * out, no IPC of its own.
 */

/** The restore dialog's stable error codes → locale keys. */
const ERROR_KEYS = {
  manifest_missing: "library.restore.errors.manifest_missing",
  manifest_error: "library.restore.errors.manifest_error",
  disk_error: "errors.disk_error",
} as const;

/** The locale key of a restore error code (unknown → disk copy). */
function restoreErrorKey(code: string): (typeof ERROR_KEYS)[keyof typeof ERROR_KEYS] {
  return ERROR_KEYS[code as keyof typeof ERROR_KEYS] ?? "errors.disk_error";
}

export function RestoreDialog({
  state,
  onRestore,
  onFreshStart,
  onRedownloadToggle,
  onClose,
}: {
  /** The restore flow's state (the parent's reducer). */
  state: RestoreState;
  /** Restore chosen: the import starts (J6 step 2). */
  onRestore: () => void;
  /** Fresh start chosen: the dismissal write + close (J6 step 1). */
  onFreshStart: () => void;
  /** The redownload_missing switch toggled (the write is the parent's). */
  onRedownloadToggle: (value: boolean) => void;
  /** Close (done / dismiss — the parent refreshes on a completed report). */
  onClose: () => void;
}) {
  const { t } = useTranslation();
  if (state.phase === "hidden") return null;
  const manifestPath = state.offer?.manifest_path ?? state.report?.manifest_path ?? "";

  return (
    <AppDialog open onOpenChange={(open) => (!open ? onClose() : undefined)}>
      <AppDialogContent data-restore-dialog="true">
        {state.phase === "offer" ? (
          <>
            <AppDialogHeader>
              <AppDialogTitle>{t("library.restore.welcome_title")}</AppDialogTitle>
              <AppDialogDescription>
                {t("library.restore.welcome_body", { path: manifestPath })}
              </AppDialogDescription>
            </AppDialogHeader>
            <AppDialogFooter>
              <AppButton
                variant="secondary"
                onClick={onFreshStart}
                data-restore-fresh="true"
              >
                {t("library.restore.fresh_start")}
              </AppButton>
              <AppButton onClick={onRestore} data-restore-confirm="true">
                {t("library.restore.restore_now")}
              </AppButton>
            </AppDialogFooter>
          </>
        ) : null}

        {state.phase === "importing" ? (
          <>
            <AppDialogHeader>
              <AppDialogTitle>{t("library.restore.importing_title")}</AppDialogTitle>
              <AppDialogDescription>
                {t("library.restore.importing_body")}
              </AppDialogDescription>
            </AppDialogHeader>
            <div
              className="text-muted-foreground flex items-center gap-2 text-sm"
              role="status"
            >
              <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
              {t("library.restore.importing_body")}
            </div>
          </>
        ) : null}

        {state.phase === "report" && state.report ? (
          <>
            <AppDialogHeader>
              <AppDialogTitle>{t("library.restore.report_title")}</AppDialogTitle>
              <AppDialogDescription>{t("library.restore.report_body")}</AppDialogDescription>
            </AppDialogHeader>
            <div className="flex flex-col gap-3 text-sm" data-restore-report="true">
              {/* — the counts (J6 step 3: imported N / matched M / missing K) — */}
              <div className="flex flex-col gap-1">
                <p data-restore-imported={state.report.imported}>
                  {t("library.restore.report_imported", { count: state.report.imported })}
                </p>
                {state.report.skipped > 0 ? (
                  <p className="text-muted-foreground">
                    {t("library.restore.report_skipped", { count: state.report.skipped })}
                  </p>
                ) : null}
                <p data-restore-matched={state.report.matched_files}>
                  {t("library.restore.report_matched", { count: state.report.matched_files })}
                </p>
              </div>

              {/* — the bad lines (J6-E / FR-LB-06-A2: the numbers in the report) — */}
              {state.report.bad_lines.length > 0 ? (
                <p
                  className="text-muted-foreground text-xs"
                  data-restore-bad-lines={state.report.bad_lines.join(",")}
                >
                  {t("library.restore.report_bad_lines", {
                    count: state.report.bad_lines.length,
                    lines: state.report.bad_lines.join(", "),
                  })}
                </p>
              ) : null}

              {/* — the missing list (J6 step 3) — */}
              {state.report.missing_files.length > 0 ? (
                <div className="flex flex-col gap-1" data-restore-missing="true">
                  <p className="font-medium">
                    {t("library.restore.report_missing_title", {
                      count: state.report.missing_files.length,
                    })}
                  </p>
                  <ul className="text-muted-foreground max-h-32 overflow-y-auto text-xs">
                    {state.report.missing_files.map((file) => (
                      <li key={`${file.platform}/${file.work_id}/${file.path}`}>
                        {t("library.restore.report_missing_row", {
                          author: file.author_name,
                          path: file.path,
                        })}
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}

              {/* — the redownload switch (J6 step 3) — */}
              {state.report.missing_files.length > 0 ? (
                <div className="flex items-start gap-2">
                  <AppSwitch
                    id="restore-redownload"
                    checked={state.redownload}
                    disabled={!state.redownloadLoaded}
                    onCheckedChange={(checked) => onRedownloadToggle(checked)}
                    data-restore-redownload="true"
                  />
                  <div className="flex flex-col">
                    <label htmlFor="restore-redownload" className="text-sm">
                      {t("library.restore.redownload_label")}
                    </label>
                    <p className="text-muted-foreground text-xs">
                      {t("library.restore.redownload_hint")}
                    </p>
                  </div>
                </div>
              ) : null}
            </div>
            <AppDialogFooter>
              <AppButton onClick={onClose} data-restore-done="true">
                {t("library.restore.done")}
              </AppButton>
            </AppDialogFooter>
          </>
        ) : null}

        {state.phase === "error" ? (
          <>
            <AppDialogHeader>
              <AppDialogTitle>{t("library.restore.error_title")}</AppDialogTitle>
            </AppDialogHeader>
            <p className="text-destructive text-sm" role="alert" data-restore-error="true">
              {t(restoreErrorKey(state.errorCode ?? "disk_error"))}
            </p>
            <AppDialogFooter>
              <AppButton variant="secondary" onClick={onClose}>
                {t("actions.cancel")}
              </AppButton>
            </AppDialogFooter>
          </>
        ) : null}
      </AppDialogContent>
    </AppDialog>
  );
}
