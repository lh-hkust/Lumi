import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowDownToLineIcon } from "lucide-react";

import { AppButton } from "@/components/app/app-button";
import {
  checkForUpdates,
  downloadUpdate,
  installUpdate,
  type UpdateCheck,
  type UpdateErrorCode,
} from "@/lib/update";
import { errorKey } from "@/lib/journey-copy";

/**
 * The update banner (T 4.5 / FR-SH-06): the app's in-app, non-blocking
 * update notice — the in-app non-blocking notice. One line in the shell's content
 * area: an available update states the version, downloads in the
 * background on request, and installs after the jobs-active confirmation
 * (the jobs-active confirmation); every refusal is one sentence from the stable
 * code; a check that cannot reach the source stays quiet (FR-SH-06-H2:
 * the app is unaffected).
 *
 * The banner's state machine (`update-banner-state.ts` holds the pure
 * half, table-tested there): idle → checking → (available → downloading
 * → ready-to-install | up-to-date | quiet). The confirmation's copy:
 * the install refusal `update_jobs_active` carries one sentence plus
 * the "install anyway" action — the user confirms, the app proceeds.
 */

/** The banner's view states. */
export type UpdateBannerView =
  | "idle" // no update knowledge yet (or nothing to say)
  | "available" // a newer version on the channel
  | "downloading" // the background download is in flight
  | "ready" // a verified package is held
  | "refused"; // the last step refused (signature, download, install)

/** What the banner derives its view from (pure — table-friendly). */
export interface UpdateBannerInput {
  check: UpdateCheck | null;
  downloading: boolean;
  ready: UpdateCheck | null;
  refusal: UpdateErrorCode | "unknown" | null;
}

/** Derives the banner's view (pure). `null` while the check is pending. */
export function updateBannerView(input: UpdateBannerInput): UpdateBannerView | null {
  if (input.downloading) return "downloading";
  if (input.refusal !== null) return "refused";
  if (input.ready !== null) return "ready";
  if (input.check === null) return null;
  return input.check.status === "available" ? "available" : "idle";
}

/**
 * The update banner. Checks once on mount (the automatic half of
 * FR-SH-06: the app checks without the user asking); the download
 * itself starts from the user's click and runs in the background;
 * nothing outside the Tauri
 * shell (the browser dev server and the component tests inject their
 * own check results through the `initialCheck` prop).
 */
export function UpdateBanner({
  initialCheck,
  initialDownloading = false,
  initialReady = null,
  initialRefusal = null,
  checkImpl = checkForUpdates,
  downloadImpl = downloadUpdate,
  installImpl = installUpdate,
}: {
  /** The check result the tests inject (the shell's own check races this). */
  initialCheck?: UpdateCheck | null;
  /** Whether a download is already in flight (tests). */
  initialDownloading?: boolean;
  /** An already-held package (tests). */
  initialReady?: UpdateCheck | null;
  /** An already-refused step (tests). */
  initialRefusal?: UpdateErrorCode | "unknown" | null;
  /** The check implementation (tests override). */
  checkImpl?: typeof checkForUpdates;
  /** The download implementation (tests override). */
  downloadImpl?: typeof downloadUpdate;
  /** The install implementation (tests override). */
  installImpl?: typeof installUpdate;
}) {
  const { t } = useTranslation();
  const [check, setCheck] = useState<UpdateCheck | null>(initialCheck ?? null);
  const [downloading, setDownloading] = useState(initialDownloading);
  const [ready, setReady] = useState<UpdateCheck | null>(initialReady);
  const [refusal, setRefusal] = useState<UpdateErrorCode | "unknown" | null>(initialRefusal);
  const [forced, setForced] = useState(false);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => {
      mounted.current = false;
    };
  }, []);

  // The mount check: outside the shell, or with a test-injected check,
  // the own check still runs but loses the race harmlessly.
  useEffect(() => {
    const promise = checkImpl();
    void promise.then((value) => {
      if (mounted.current) setCheck(value);
    });
    void promise.catch(() => undefined);
    return () => {
      mounted.current = false;
    };
  }, [checkImpl]);

  const view = updateBannerView({ check, downloading, ready, refusal });
  if (view === null || view === "idle") return null;

  const onDownload = () => {
    setRefusal(null);
    setDownloading(true);
    void downloadImpl()
      .then((outcome) => {
        if (!mounted.current) return;
        setDownloading(false);
        if (outcome.ok) {
          setReady({ status: "available", version: outcome.value.version, notes: null });
        } else {
          setRefusal(outcome.code);
        }
      })
      .catch(() => {
        if (mounted.current) {
          setDownloading(false);
          setRefusal("unknown");
        }
      });
  };

  const onInstall = () => {
    setRefusal(null);
    void installImpl(forced)
      .then((outcome) => {
        if (!mounted.current) return;
        if (outcome.ok) {
          // A successful install exits the app on Windows; on the
          // remaining paths keep the banner.
          setReady(null);
        } else {
          setRefusal(outcome.code);
        }
      })
      .catch(() => {
        if (mounted.current) setRefusal("unknown");
      });
  };

  const version = ready?.version ?? check?.version ?? null;

  return (
    <div
      className="bg-secondary/40 text-muted-foreground flex flex-wrap items-center gap-2 rounded-lg border px-3 py-2 text-sm"
      role="status"
      data-update-banner={view}
    >
      <ArrowDownToLineIcon className="size-4 shrink-0" aria-hidden="true" />
      {view === "downloading" ? (
        <span data-update-downloading="true">{t("update.banner.downloading")}</span>
      ) : view === "refused" ? (
        <>
          <span data-update-refused={refusal ?? "unknown"}>{t(errorKey(refusal ?? "unknown"))}</span>
          {refusal === "update_jobs_active" ? (
            <>
              {" "}
              <AppButton
                variant="link"
                size="sm"
                className="h-auto px-1 py-0 text-xs"
                data-update-force="true"
                onClick={() => {
                  setForced(true);
                  onInstall();
                }}
              >
                {t("update.banner.install_anyway")}
              </AppButton>
            </>
          ) : null}
        </>
      ) : (
        <>
          <span data-update-version={version ?? "unknown"}>
            {t("update.banner.available", { version: version ?? "?" })}
          </span>
          {view === "available" ? (
            <>
              {" "}
              <AppButton
                variant="link"
                size="sm"
                className="h-auto px-1 py-0 text-xs"
                data-update-download="true"
                onClick={onDownload}
              >
                {t("update.banner.download")}
              </AppButton>
            </>
          ) : null}
          {view === "ready" ? (
            <>
              {" "}
              <AppButton
                variant="link"
                size="sm"
                className="h-auto px-1 py-0 text-xs"
                data-update-install="true"
                onClick={onInstall}
              >
                {t("update.banner.install")}
              </AppButton>
            </>
          ) : null}
        </>
      )}
    </div>
  );
}
