import { useEffect, useState, type Dispatch, type KeyboardEvent, type ReactNode } from "react";
import { useTranslation } from "react-i18next";
import {
  ChevronLeftIcon,
  ChevronRightIcon,
  FolderOpenIcon,
  LoaderCircleIcon,
  ShieldCheckIcon,
  TriangleAlertIcon,
} from "lucide-react";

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
import {
  displayLocation,
  entryDate,
  entryTitle,
  fileStateOf,
  libraryMediaSrc,
  modeKey,
  platformKey,
  presenceOf,
  readLibraryFile,
  typeKey,
  videoFileOf,
  workDirOf,
  type LibraryEntryDto,
  type LibraryFileDto,
  type StoredFilePresence,
} from "@/lib/library";
import { pagesOf, previewOf, type DetailEvent, type DetailState } from "@/lib/library-detail-state";
import type { LibraryGroupDto } from "@/lib/library-organize";
import { cn } from "@/lib/utils";

/**
 * The detail side panel (T U.17b / FR-LB-12, J8 step 2b): the card the
 * user opened, as a sheet sliding in from the right — the preview (a
 * video through the library media scheme, or the gallery's pages), the
 * metadata summary (author, platform, dates, tags, groups), the file
 * location with the open-folder action, and the file list with each
 * file's presence. A file the disk no longer has is the missing state
 * with the reconcile entry (J8-E), never a blank panel.
 *
 * Pure presentation over the `library-detail-state` machine: the parent
 * owns the state and the IPC; this component renders a state and
 * dispatches events. It is the `AppDialog` primitive restyled as a side
 * sheet, so focus trapping, Escape, and the accessible dialog semantics
 * come from the design system rather than hand-rolled markup.
 */

/** One gallery page's load state. */
type PageLoad = { status: "loading" | "failed" } | { status: "ready"; url: string };

export interface LibraryDetailPanelProps {
  /** The panel's state (the parent's reducer). */
  state: DetailState;
  /** Every group, to name the ones the entry belongs to. */
  groups: LibraryGroupDto[];
  /** The library root as the settings hold it, when known — the file
   * location is shown absolute when it is, root-relative otherwise. */
  libraryRoot: string | null;
  /** The panel's events. */
  dispatch: Dispatch<DetailEvent>;
  /** Closes the panel (the close button, Escape, the scrim). */
  onClose: () => void;
  /** Opens the reconcile dialog (FR-LB-08's verify flow). */
  onVerify: () => void;
  /** Opens the work directory in the system file manager; rejects when
   * the directory cannot be opened. */
  onOpenFolder: (directory: string) => Promise<void>; // i18n-check-disable-line
}

export function LibraryDetailPanel({
  state,
  groups,
  libraryRoot,
  dispatch,
  onClose,
  onVerify,
  onOpenFolder,
}: LibraryDetailPanelProps) {
  const { t } = useTranslation();
  const open = state.status !== "closed";
  const entry = state.entry;
  const preview = previewOf(state);
  const presence = entry ? presenceOf(state.files, entry) : "unknown";
  const mode = entry ? modeKey(entry.mode) : null;
  const platform = entry ? platformKey(entry.platform) : null;

  return (
    <AppDialog open={open} onOpenChange={(next) => (next ? undefined : onClose())}>
      <AppDialogContent
        className="top-0 right-0 bottom-0 left-auto flex h-full w-[26rem] max-w-full translate-x-0 translate-y-0 flex-col gap-0 rounded-none border-y-0 border-r-0 p-0 shadow-elevation-2 sm:h-full sm:max-h-full sm:max-w-[26rem] data-[state=closed]:slide-out-to-right data-[state=closed]:zoom-out-100 data-[state=open]:slide-in-from-right data-[state=open]:zoom-in-100"
        data-detail-panel={preview}
        data-detail-status={state.status}
        data-detail-ready-ms={
          state.readyMs === null ? undefined : String(Math.round(state.readyMs))
        }
      >
        <AppDialogHeader className="px-5 pt-4 pr-10 pb-1">
          <AppDialogTitle className="line-clamp-2 leading-snug" data-detail-title>
            {entry ? entryTitle(entry) : t("library.detail.title")}
          </AppDialogTitle>
          <AppDialogDescription className="sr-only">
            {t("library.detail.description")}
          </AppDialogDescription>
          {entry ? (
            <div className="flex flex-wrap items-center gap-1.5">
              <AppBadge>{t(typeKey(entry.media_type))}</AppBadge>
              {mode ? <AppBadge tone="muted">{t(mode)}</AppBadge> : null}
              {platform ? (
                <span className="text-muted-foreground text-xs">{t(platform)}</span>
              ) : null}
            </div>
          ) : null}
        </AppDialogHeader>

        {entry ? (
          // Keyed by the entry so the per-entry local state (the open-folder
          // notice) resets when another card opens.
          <DetailBody
            key={`${entry.platform}/${entry.work_id}`}
            state={state}
            presence={presence}
            preview={preview}
            groups={groups}
            libraryRoot={libraryRoot}
            dispatch={dispatch}
            onOpenFolder={onOpenFolder}
          />
        ) : null}

        <AppDialogFooter className="border-t px-5 py-3 sm:justify-between">
          {presence === "partial" || presence === "missing" ? (
            <AppButton variant="outline" size="sm" onClick={onVerify} data-detail-verify="true">
              <ShieldCheckIcon className="size-4" aria-hidden="true" />
              {t("library.verify.button")}
            </AppButton>
          ) : (
            <span />
          )}
          <div className="flex gap-2">
            {state.status === "ready" ||
            state.status === "not-found" ||
            state.status === "failed" ? (
              <AppButton
                variant="secondary"
                size="sm"
                onClick={() => dispatch({ type: "recheck-requested", at: performance.now() })}
                data-detail-recheck="true"
              >
                {state.status === "ready" ? t("library.detail.recheck") : t("library.browse.retry")}
              </AppButton>
            ) : null}
            <AppButton variant="outline" size="sm" onClick={onClose}>
              {t("actions.close")}
            </AppButton>
          </div>
        </AppDialogFooter>
      </AppDialogContent>
    </AppDialog>
  );
}

/** The scrolling middle: the preview, the metadata, the location, the files. */
function DetailBody({
  state,
  presence,
  preview,
  groups,
  libraryRoot,
  dispatch,
  onOpenFolder,
}: {
  state: DetailState;
  presence: ReturnType<typeof presenceOf>;
  preview: ReturnType<typeof previewOf>;
  groups: LibraryGroupDto[];
  libraryRoot: string | null;
  dispatch: Dispatch<DetailEvent>;
  onOpenFolder: (directory: string) => Promise<void>; // i18n-check-disable-line
}) {
  const { t } = useTranslation();
  const entry = state.entry;
  const [folderFailed, setFolderFailed] = useState(false);
  const pages = pagesOf(state);
  const multiPage = pages.length > 1;

  const onKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
    if (!multiPage) return;
    if (event.key === "ArrowLeft") {
      event.preventDefault();
      dispatch({ type: "page-stepped", delta: -1 });
    } else if (event.key === "ArrowRight") {
      event.preventDefault();
      dispatch({ type: "page-stepped", delta: 1 });
    }
  };

  if (!entry || preview === "not-found" || preview === "failed") {
    return (
      <div
        className="flex flex-1 flex-col gap-3 overflow-y-auto px-5 pt-3 pb-5"
        data-detail-notice={preview}
      >
        {preview === "not-found" ? (
          <>
            <p className="text-sm font-medium">{t("library.detail.not_found_title")}</p>
            <p className="text-muted-foreground text-sm">{t("library.detail.not_found_body")}</p>
          </>
        ) : (
          <>
            <p className="text-destructive flex items-center gap-2 text-sm" role="alert">
              <TriangleAlertIcon className="size-4 shrink-0" aria-hidden="true" />
              {t("library.detail.failed")}
            </p>
            {state.errorCode ? (
              <code
                className="text-muted-foreground text-xs"
                data-detail-error-code={state.errorCode}
              >
                {state.errorCode}
              </code>
            ) : null}
          </>
        )}
      </div>
    );
  }

  const directory = workDirOf(entry);
  const missingCount = state.files?.filter((file) => fileStateOf(file) === "missing").length ?? 0;
  const groupNames = entry.groups
    .map((id) => groups.find((group) => group.id === id)?.name)
    .filter((name): name is string => typeof name === "string");
  const files = state.files === null ? snapshotPresence(entry) : state.files;

  return (
    <div
      className="flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto px-5 pt-3 pb-5"
      onKeyDown={onKeyDown}
    >
      {/* — the preview area — */}
      {preview === "missing" ? (
        <div
          className="border-destructive/40 bg-destructive/5 flex flex-col items-start gap-2 rounded-lg border p-4"
          role="status"
          data-detail-missing="true"
          data-detail-missing-count={missingCount}
        >
          <p className="text-destructive flex items-center gap-2 text-sm font-medium">
            <TriangleAlertIcon className="size-4 shrink-0" aria-hidden="true" />
            {t("library.detail.missing_title")}
          </p>
          <p className="text-muted-foreground text-sm">{t("library.detail.missing_body")}</p>
        </div>
      ) : preview === "video" ? (
        state.videoError && presence !== "unknown" ? (
          <p
            className="text-destructive flex items-start gap-2 text-sm"
            role="alert"
            data-detail-video-error="true"
          >
            <TriangleAlertIcon className="mt-0.5 size-4 shrink-0" aria-hidden="true" />
            {t("library.detail.video_failed")}
          </p>
        ) : (
          <video
            key={videoFileOf(entry) ?? "video"}
            src={videoFileOf(entry) ? libraryMediaSrc(videoFileOf(entry) ?? "") : undefined}
            controls
            preload="metadata"
            playsInline
            aria-label={t("library.detail.preview_video")}
            onError={() => dispatch({ type: "video-failed" })}
            className="bg-secondary aspect-video w-full rounded-md"
            data-detail-video=""
          />
        )
      ) : preview === "gallery" ? (
        <GalleryPreview pages={pages} page={state.page} dispatch={dispatch} />
      ) : (
        <p className="text-muted-foreground bg-secondary/40 rounded-lg border border-dashed p-4 text-sm">
          {t("library.detail.no_preview")}
        </p>
      )}

      {/* — some files gone, the preview still up: say which count — */}
      {presence === "partial" && preview !== "missing" ? (
        <p
          className="border-destructive/40 text-destructive flex items-center gap-2 rounded-lg border px-3 py-2 text-xs"
          role="status"
          data-detail-partial-count={missingCount}
        >
          <TriangleAlertIcon className="size-3.5 shrink-0" aria-hidden="true" />
          {t("library.detail.partial_body", { count: missingCount })}
        </p>
      ) : null}

      {/* — the metadata summary — */}
      <dl className="flex flex-col gap-2 text-sm" data-detail-meta>
        <MetaRow label={t("library.detail.author")}>{entry.author_name}</MetaRow>
        <MetaRow label={t("library.detail.published")}>{entryDate(entry)}</MetaRow>
        <MetaRow label={t("library.detail.collected")}>
          {entryDate({ ...entry, published_at: null })}
        </MetaRow>
        <MetaRow label={t("library.detail.tags")}>
          {entry.tags.length > 0 ? (
            <span className="flex flex-wrap gap-1" data-detail-tags={entry.tags.join(",")}>
              {entry.tags.map((tag) => (
                <AppBadge key={tag} tone="muted">
                  {tag}
                </AppBadge>
              ))}
            </span>
          ) : (
            <span className="text-muted-foreground">{t("library.detail.no_tags")}</span>
          )}
        </MetaRow>
        <MetaRow label={t("library.detail.groups")}>
          {groupNames.length > 0 ? (
            <span className="flex flex-wrap gap-1" data-detail-groups={groupNames.join(",")}>
              {groupNames.map((name) => (
                <AppBadge key={name} tone="muted">
                  {name}
                </AppBadge>
              ))}
            </span>
          ) : (
            <span className="text-muted-foreground">{t("library.detail.no_groups")}</span>
          )}
        </MetaRow>
      </dl>

      {/* — the file location — */}
      <div className="flex flex-col gap-1.5 text-sm">
        <span className="text-muted-foreground text-xs">{t("library.detail.location")}</span>
        <code
          className="bg-secondary text-secondary-foreground overflow-hidden rounded-md px-2 py-1 font-mono text-xs break-all"
          data-detail-location={directory ?? ""}
          title={directory ?? undefined}
        >
          {directory ? displayLocation(libraryRoot, directory) : "—"}
        </code>
        {folderFailed ? (
          <p className="text-destructive text-xs" role="alert" data-detail-folder-failed="true">
            {t("library.detail.open_folder_failed")}
          </p>
        ) : null}
        <div>
          <AppButton
            variant="outline"
            size="sm"
            disabled={directory === null}
            onClick={() => {
              if (directory === null) return;
              setFolderFailed(false);
              // The refusal (the directory moved or deleted) is the
              // notice; a success opens the file manager silently.
              onOpenFolder(directory).catch(() => setFolderFailed(true));
            }}
            data-detail-open-folder="true"
          >
            <FolderOpenIcon className="size-4" aria-hidden="true" />
            {t("library.detail.open_folder")}
          </AppButton>
        </div>
      </div>

      {/* — the file list, each file's presence — */}
      <div className="flex flex-col gap-1.5 text-sm">
        <span className="text-muted-foreground text-xs">
          {t("library.details.files")}
          {state.files === null ? ` · ${t("library.detail.checking")}` : ` (${files.length})`}
        </span>
        <ul className="flex flex-col gap-1" data-detail-files>
          {files.map((file) => {
            const fileState = state.files === null ? "checking" : fileStateOf(file);
            return (
              <li
                key={file.path}
                className={cn(
                  "flex items-center justify-between gap-3 rounded-md border px-2 py-1",
                  fileState === "missing" && "border-destructive/40",
                )}
                data-detail-file={file.path}
                data-file-state={fileState}
              >
                <code className="min-w-0 flex-1 truncate font-mono text-xs" title={file.path}>
                  {file.path.slice(file.path.lastIndexOf("/") + 1)}
                </code>
                {fileState === "missing" ? (
                  <AppBadge tone="danger">{t("library.detail.file_missing")}</AppBadge>
                ) : fileState === "size-mismatch" ? (
                  <>
                    <span className="text-muted-foreground shrink-0 text-xs">
                      {formatBytes(file.on_disk_size ?? 0)}
                    </span>
                    <AppBadge tone="danger">{t("library.detail.file_size_mismatch")}</AppBadge>
                  </>
                ) : fileState === "checking" ? (
                  <span className="text-muted-foreground shrink-0 text-xs">
                    {formatBytes(file.listed_size)}
                  </span>
                ) : (
                  <span className="text-muted-foreground shrink-0 text-xs">
                    {formatBytes(file.on_disk_size ?? 0)}
                  </span>
                )}
              </li>
            );
          })}
        </ul>
      </div>
    </div>
  );
}

/** The entry's recorded files as rows whose presence is still unread —
 * what the file list shows until the on-demand read lands. */
function snapshotPresence(entry: LibraryEntryDto): StoredFilePresence[] {
  return entry.files.map((file) => ({
    path: file.path,
    listed_size: file.size,
    on_disk_size: null,
  }));
}

/** One metadata row: the label and its value. */
function MetaRow({ label, children }: { label: string; children: ReactNode }) {
  return (
    <div className="grid grid-cols-[5.5rem_1fr] items-start gap-2">
      <dt className="text-muted-foreground">{label}</dt>
      <dd className="min-w-0 break-words">{children}</dd>
    </div>
  );
}

/** The gallery (FR-LB-12-A2): one page at a time, in manifest order. */
function GalleryPreview({
  pages,
  page,
  dispatch,
}: {
  pages: string[];
  page: number;
  dispatch: Dispatch<DetailEvent>;
}) {
  const { t } = useTranslation();
  const path = pages[page] ?? null;
  const load = usePageImage(path);
  const atStart = page <= 0;
  const atEnd = page >= pages.length - 1;

  return (
    <div
      className="flex flex-col gap-2"
      data-detail-gallery=""
      data-detail-page={`${page + 1}/${pages.length}`}
    >
      <div className="bg-secondary flex aspect-[3/4] max-h-72 items-center justify-center overflow-hidden rounded-md">
        {load.status === "ready" ? (
          <img
            src={load.url}
            alt=""
            className="max-h-72 w-auto object-contain"
            data-detail-page-image=""
          />
        ) : load.status === "failed" ? (
          <p
            className="text-muted-foreground px-4 text-center text-xs"
            role="status"
            data-detail-page-failed={page + 1}
          >
            {t("library.detail.image_failed", { index: page + 1 })}
          </p>
        ) : (
          <p className="text-muted-foreground flex items-center gap-1.5 text-xs" role="status">
            <LoaderCircleIcon className="size-4 animate-spin" aria-hidden="true" />
            {t("library.detail.image_loading")}
          </p>
        )}
      </div>
      <div className="flex items-center justify-between gap-2">
        <AppButton
          variant="ghost"
          size="icon"
          className="size-7"
          disabled={atStart}
          aria-label={t("library.detail.page_prev")}
          onClick={() => dispatch({ type: "page-stepped", delta: -1 })}
          data-detail-page-prev="true"
        >
          <ChevronLeftIcon />
        </AppButton>
        <span className="text-muted-foreground text-xs whitespace-nowrap">
          {t("library.detail.gallery_page", { index: page + 1, count: pages.length })}
        </span>
        <AppButton
          variant="ghost"
          size="icon"
          className="size-7"
          disabled={atEnd}
          aria-label={t("library.detail.page_next")}
          onClick={() => dispatch({ type: "page-stepped", delta: 1 })}
          data-detail-page-next="true"
        >
          <ChevronRightIcon />
        </AppButton>
      </div>
    </div>
  );
}

/**
 * Loads one gallery page through the thumbnail lane (`readLibraryFile`,
 * the INV-LIB-02-guarded read) into a blob URL — the bytes live once in
 * the browser's blob store rather than as a base64 string in the DOM.
 * The URL is revoked when the page unmounts; nothing is cached, so
 * paging through large galleries never accumulates decoded strings.
 */
function usePageImage(path: string | null): PageLoad {
  const [load, setLoad] = useState<PageLoad>({ status: "loading" });
  useEffect(() => {
    if (path === null) {
      setLoad({ status: "failed" });
      return;
    }
    let disposed = false;
    let url: string | null = null;
    setLoad({ status: "loading" });
    readLibraryFile(path)
      .then((file) => {
        if (disposed) return;
        url = blobUrlOf(file);
        setLoad({ status: "ready", url });
      })
      .catch(() => {
        if (!disposed) setLoad({ status: "failed" });
      });
    return () => {
      disposed = true;
      if (url !== null) URL.revokeObjectURL(url);
    };
  }, [path]);
  return load;
}

/** Decodes one read file's base64 into a blob URL. */
function blobUrlOf(file: LibraryFileDto): string {
  const binary = atob(file.data);
  const bytes = new Uint8Array(binary.length);
  for (let index = 0; index < binary.length; index += 1) {
    bytes[index] = binary.charCodeAt(index);
  }
  return URL.createObjectURL(new Blob([bytes], { type: file.mime }));
}
