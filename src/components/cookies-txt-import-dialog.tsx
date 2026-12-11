import { useRef } from "react";
import { useTranslation } from "react-i18next";
import { FileUpIcon, LoaderCircleIcon } from "lucide-react";

import { AppButton } from "@/components/app/app-button";
import {
  AppDialog,
  AppDialogContent,
  AppDialogDescription,
  AppDialogFooter,
  AppDialogHeader,
  AppDialogTitle,
} from "@/components/app/app-dialog";
import type { CookiesTxtDialogState } from "@/lib/accounts-state";
import { cookiesTxtErrorKey } from "@/lib/cookies-txt-copy";

/**
 * The cookies.txt import dialog (T 4.8 / FR-AC-03, the J4 variant): the
 * demoted backup lane's file-import surface. Choosing a file starts the
 * import (the read, the parse, the validation, and the landing belong to
 * the page — this component only forwards the chosen file), so the dialog
 * carries the three-part guidance the paste dialog established (when to
 * use / how to get the file / the security note), the pick entry, the
 * busy face, and the refusal's specific reason inline.
 *
 * State lives in the parent (`AccountsPage`'s reducer); this component is
 * the presentation — state in, intents out. A refusal names its reason
 * by code, and a format refusal additionally lists the malformed line
 * numbers (FR-AC-03: the specific reason) — never any cookie content,
 * which this component never sees.
 *
 * ASSUMPTION: the plain file input opens the platform's native file
 * picker inside the app's WebView (the shell ships no dialog plugin, so
 * no other file picker exists); the L4 capture on the serial window
 * confirms it.
 */

/** Joins the line numbers a format refusal lists. */
function joinLines(lines: readonly number[]): string {
  return lines.join(", ");
}

export interface CookiesTxtImportDialogProps {
  /** The import dialog's state (the parent's reducer). */
  state: CookiesTxtDialogState;
  /** A file was chosen — the page reads and imports it. */
  onFile: (file: File) => void;
  /** The cancel / X / overlay close. */
  onClose: () => void;
}

export function CookiesTxtImportDialog({ state, onFile, onClose }: CookiesTxtImportDialogProps) {
  const { t } = useTranslation();
  const input = useRef<HTMLInputElement | null>(null);
  return (
    <AppDialog open onOpenChange={(open) => (!open && !state.busy ? onClose() : undefined)}>
      <AppDialogContent
        className="max-w-lg"
        data-cookies-txt-dialog="true"
        data-cookies-txt-busy={state.busy ? "true" : "false"}
      >
        <AppDialogHeader>
          <AppDialogTitle>{t("accounts.cookies_txt.title")}</AppDialogTitle>
          <AppDialogDescription>{t("accounts.cookies_txt.description")}</AppDialogDescription>
        </AppDialogHeader>
        {/* The guidance the paste dialog established: when this applies,
            how to get the file, and the security note. */}
        <div
          className="bg-secondary/40 flex flex-col gap-1.5 rounded-lg border p-3 text-xs"
          data-cookies-txt-guidance="true"
        >
          <p className="text-sm font-medium">{t("accounts.cookies_txt.guidance.title")}</p>
          <p className="text-muted-foreground">{t("accounts.cookies_txt.guidance.when")}</p>
          <p className="text-muted-foreground">{t("accounts.cookies_txt.guidance.how")}</p>
          <p className="text-muted-foreground">{t("accounts.cookies_txt.guidance.security")}</p>
        </div>
        {/* The pick entry: a plain file input the native dialog backs
            (the chosen file's text is read in the webview and handed to
            the import command); its path never crosses the bridge. */}
        <input
          ref={input}
          type="file"
          accept=".txt,text/plain"
          className="hidden"
          aria-hidden="true"
          tabIndex={-1}
          data-cookies-txt-input="true"
          onChange={(event) => {
            const file = event.target.files?.[0];
            // Reset so choosing the same file again re-fires the change.
            event.target.value = "";
            if (file) onFile(file);
          }}
        />
        <div className="flex flex-col gap-1.5">
          <AppButton
            variant="secondary"
            size="sm"
            className="self-start"
            disabled={state.busy}
            onClick={() => input.current?.click()}
            data-cookies-txt-pick="true"
          >
            <FileUpIcon className="size-3.5" aria-hidden="true" />
            {t("accounts.cookies_txt.pick")}
          </AppButton>
          {state.fileName ? (
            <p className="text-muted-foreground text-xs" data-cookies-txt-file={state.fileName}>
              {t("accounts.cookies_txt.picked", { name: state.fileName })}
            </p>
          ) : null}
        </div>
        {state.busy ? (
          <p className="text-muted-foreground flex items-center gap-2 text-sm" role="status">
            <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
            {t("accounts.cookies_txt.running")}
          </p>
        ) : null}
        {state.error ? (
          <p
            className="text-destructive text-sm"
            role="alert"
            data-cookies-txt-error={state.error}
            data-cookies-txt-error-lines={state.errorLines.join(",")}
          >
            {t(cookiesTxtErrorKey(state.error, state.errorLines.length > 0), {
              lines: joinLines(state.errorLines),
            })}
          </p>
        ) : null}
        <AppDialogFooter>
          <AppButton
            variant="secondary"
            onClick={onClose}
            disabled={state.busy}
            autoFocus
            data-cookies-txt-cancel="true"
          >
            {t("actions.cancel")}
          </AppButton>
        </AppDialogFooter>
      </AppDialogContent>
    </AppDialog>
  );
}
