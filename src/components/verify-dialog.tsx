import { useTranslation } from "react-i18next";
import { LoaderCircleIcon, Trash2Icon } from "lucide-react";

import { AppBadge } from "@/components/app/app-badge";
import { AppButton } from "@/components/app/app-button";
import {
  AppDialog,
  AppDialogContent,
  AppDialogDescription,
  AppDialogFooter,
  AppDialogHeader,
  AppDialogTitle,
} from "@/components/app/app-dialog";
import { formatBytes } from "@/lib/journey-state";
import { normalizeVerifyReport } from "@/lib/recovery";
import { pendingOrphans, type VerifyState } from "@/lib/recovery-state";

/**
 * The library verify dialog (T 3.9 / FR-LB-08, J8-E's verify entry's
 * surface): the reconcile report — the summary, the missing list
 * (recorded, no file), the size differences (reportable), the orphan groups
 * (file present, no record) — and the disposal actions: redownload-missing (the T 2.5 switch
 * write — the works re-collect at the next task execution, by design),
 * register-orphan (per-row and batch), and ignore (close) — plus, since
 * T 4.8 (FR-LB-09), the two destructive disposals: remove the missing
 * records and delete an orphan group's files. Both only *request* the
 * IA-05 confirmation (the parent owns it); neither deletes anything from
 * here. State lives in the parent (`LibraryBrowser`); this component is
 * the presentation, the `EditScheduleDialog` pattern.
 */

export function VerifyDialog({
  state,
  onVerify,
  onRedownload,
  onRegisterOrphan,
  onRegisterAll,
  onRemoveMissing,
  onDeleteOrphan,
  onClose,
}: {
  /** The verify flow's state (the parent's reducer). */
  state: VerifyState;
  /** (Re-)run the reconcile (the toolbar button or the re-verify). */
  onVerify: () => void;
  /** Redownload-missing: the redownload_missing switch write. */
  onRedownload: () => void;
  /** Register one orphan directory. */
  onRegisterOrphan: (directory: string) => void;
  /** Register all: the batch over the pending rows. */
  onRegisterAll: (directories: string[]) => void;
  /** Request the removal of the report's missing records (opens the
   * IA-05 confirmation — T 4.8). */
  onRemoveMissing: () => void;
  /** Request the deletion of one orphan group's files (opens the IA-05
   * confirmation — T 4.8). */
  onDeleteOrphan: (directory: string, fileCount: number) => void;
  /** Ignore / close. */
  onClose: () => void;
}) {
  const { t } = useTranslation();
  if (state.phase === "hidden") return null;
  // The report is normalized here too: the wiring already normalizes the
  // command's answer, and a state object that reaches this component by
  // another path (a hostile payload) must still render as "nothing to
  // report" rather than crash the page.
  const report = state.report ? normalizeVerifyReport(state.report) : null;
  // The pending groups read off the normalized report, never the raw one.
  const pending = report ? pendingOrphans({ ...state, report }) : [];
  const clean =
    report !== null &&
    report.missing.length === 0 &&
    report.size_mismatches.length === 0 &&
    report.orphans.length === 0;

  return (
    <AppDialog open onOpenChange={(open) => (!open ? onClose() : undefined)}>
      <AppDialogContent className="max-w-lg" data-verify-dialog="true">
        {state.phase === "verifying" ? (
          <>
            <AppDialogHeader>
              <AppDialogTitle>{t("library.verify.title")}</AppDialogTitle>
              <AppDialogDescription>{t("library.verify.running")}</AppDialogDescription>
            </AppDialogHeader>
            <div className="text-muted-foreground flex items-center gap-2 text-sm" role="status">
              <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
              {t("library.verify.running")}
            </div>
          </>
        ) : null}

        {state.phase === "error" ? (
          <>
            <AppDialogHeader>
              <AppDialogTitle>{t("library.verify.title")}</AppDialogTitle>
            </AppDialogHeader>
            <p className="text-destructive text-sm" role="alert">
              {t("library.verify.errors.failed")}
            </p>
            <AppDialogFooter>
              <AppButton variant="secondary" onClick={onClose}>
                {t("actions.cancel")}
              </AppButton>
              <AppButton onClick={onVerify}>{t("library.verify.retry")}</AppButton>
            </AppDialogFooter>
          </>
        ) : null}

        {state.phase === "report" && report ? (
          <>
            <AppDialogHeader>
              <AppDialogTitle>{t("library.verify.title")}</AppDialogTitle>
              <AppDialogDescription>
                {clean
                  ? t("library.verify.summary_ok", {
                      entries: report.entries_checked,
                      files: report.files_checked,
                    })
                  : t("library.verify.summary", {
                      entries: report.entries_checked,
                      files: report.files_checked,
                      missing: report.missing.length,
                      orphans: report.orphans.length,
                      sizes: report.size_mismatches.length,
                    })}
              </AppDialogDescription>
            </AppDialogHeader>

            <div className="flex max-h-80 flex-col gap-3 overflow-y-auto text-sm">
              {/* — the redownload notice (H1's action landed: the switch is on,
                  the works re-collect at the next task execution) — */}
              {state.redownloadDone ? (
                <p className="text-muted-foreground text-xs" data-verify-redownload-notice="true">
                  {t("library.verify.redownload_done", { count: report.missing.length })}
                </p>
              ) : null}

              {/* — missing: recorded, no file — */}
              {report.missing.length > 0 ? (
                <div className="flex flex-col gap-1" data-verify-missing="true">
                  <p className="font-medium">
                    {t("library.verify.missing_title", { count: report.missing.length })}
                  </p>
                  <ul className="text-muted-foreground flex flex-col gap-1 text-xs">
                    {report.missing.map((entry) => (
                      <li key={`${entry.platform}/${entry.work_id}`}>
                        {t("library.verify.missing_row", {
                          author: entry.author_name,
                          id: entry.work_id,
                          count: entry.files.length,
                        })}
                        <ul className="pl-3">
                          {entry.files.map((file) => (
                            <li key={file}>{file}</li>
                          ))}
                        </ul>
                      </li>
                    ))}
                  </ul>
                  {/* T 4.8: the missing records' disposal — remove them
                      (the records; the files are already gone). The click
                      only asks for the IA-05 confirmation. */}
                  <AppButton
                    variant="ghost"
                    size="sm"
                    className="text-muted-foreground self-start"
                    disabled={state.registerAllBusy}
                    onClick={onRemoveMissing}
                    data-verify-remove-missing="true"
                  >
                    <Trash2Icon className="size-3.5" aria-hidden="true" />
                    {t("library.verify.remove_missing")}
                  </AppButton>
                </div>
              ) : null}

              {/* — size differences: reportable — */}
              {report.size_mismatches.length > 0 ? (
                <div className="flex flex-col gap-1" data-verify-sizes="true">
                  <p className="font-medium">
                    {t("library.verify.size_title", { count: report.size_mismatches.length })}
                  </p>
                  <ul className="text-muted-foreground flex flex-col gap-1 text-xs">
                    {report.size_mismatches.map((mismatch) => (
                      <li key={`${mismatch.platform}/${mismatch.work_id}/${mismatch.path}`}>
                        {t("library.verify.size_row", {
                          id: mismatch.work_id,
                          path: mismatch.path,
                          listed: formatBytes(mismatch.listed),
                          found: formatBytes(mismatch.found),
                        })}
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}

              {/* — orphans: file present, no record + the register disposal — */}
              {report.orphans.length > 0 ? (
                <div className="flex flex-col gap-1" data-verify-orphans="true">
                  <p className="font-medium">
                    {t("library.verify.orphan_title", { count: report.orphans.length })}
                  </p>
                  <ul className="flex flex-col gap-1.5">
                    {report.orphans.map((orphan) => {
                      const registered = state.registeredDirs.includes(orphan.directory);
                      const busy = state.registering === orphan.directory;
                      return (
                        <li
                          key={orphan.directory}
                          className="flex items-center justify-between gap-2"
                        >
                          <div className="text-muted-foreground min-w-0 flex-1 text-xs">
                            <p className="truncate">{orphan.directory}</p>
                            <p>
                              {t("library.verify.orphan_files", { count: orphan.files.length })}
                            </p>
                          </div>
                          <div className="flex shrink-0 items-center gap-1">
                            {registered ? (
                              <AppBadge tone="muted" data-verify-registered={orphan.directory}>
                                {t("library.verify.orphan_registered")}
                              </AppBadge>
                            ) : (
                              <AppButton
                                variant="outline"
                                size="sm"
                                disabled={busy || state.registerAllBusy}
                                onClick={() => onRegisterOrphan(orphan.directory)}
                                data-verify-register={orphan.directory}
                              >
                                {busy ? (
                                  <LoaderCircleIcon
                                    className="size-4 animate-spin"
                                    aria-hidden="true"
                                  />
                                ) : null}
                                {t("library.verify.orphan_register")}
                              </AppButton>
                            )}
                            {/* T 4.8: the orphan's disposal — delete its
                              unregistered files (the IA-05 confirmation
                              is the parent's). A registered group has
                              nothing left to delete. */}
                            {registered ? null : (
                              <AppButton
                                variant="ghost"
                                size="sm"
                                className="text-muted-foreground"
                                disabled={state.registerAllBusy}
                                onClick={() =>
                                  onDeleteOrphan(orphan.directory, orphan.files.length)
                                }
                                data-verify-delete={orphan.directory}
                              >
                                <Trash2Icon className="size-3.5" aria-hidden="true" />
                                {t("library.verify.orphan_delete")}
                              </AppButton>
                            )}
                          </div>
                        </li>
                      );
                    })}
                  </ul>
                  {pending.length > 1 ? (
                    <AppButton
                      variant="outline"
                      size="sm"
                      className="self-start"
                      disabled={state.registerAllBusy || state.registering !== null}
                      onClick={() => onRegisterAll(pending)}
                      data-verify-register-all="true"
                    >
                      {state.registerAllBusy ? (
                        <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
                      ) : null}
                      {t("library.verify.orphan_register_all", { count: pending.length })}
                    </AppButton>
                  ) : null}
                </div>
              ) : null}

              {state.actionErrorCode ? (
                <p
                  className="text-destructive text-xs"
                  role="alert"
                  data-verify-action-error="true"
                >
                  {t("library.verify.errors.orphan_failed")}
                </p>
              ) : null}
            </div>

            <AppDialogFooter>
              <AppButton variant="secondary" onClick={onClose} disabled={state.registerAllBusy}>
                {t("library.verify.ignore")}
              </AppButton>
              <AppButton variant="outline" onClick={onVerify} disabled={state.registerAllBusy}>
                {t("library.verify.rerun")}
              </AppButton>
              {report.missing.length > 0 && !state.redownloadDone ? (
                <AppButton
                  onClick={onRedownload}
                  disabled={state.registerAllBusy}
                  data-verify-redownload="true"
                >
                  {t("library.verify.redownload")}
                </AppButton>
              ) : null}
            </AppDialogFooter>
          </>
        ) : null}
      </AppDialogContent>
    </AppDialog>
  );
}
