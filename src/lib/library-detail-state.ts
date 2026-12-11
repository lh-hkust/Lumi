import {
  galleryFilesOf,
  normalizeEntry,
  presenceOf,
  previewKindOf,
  type LibraryEntryDetailDto,
  type LibraryEntryDto,
  type StoredFilePresence,
} from "@/lib/library";
import type { LibraryEntryKey } from "@/lib/library-organize";

/**
 * The detail panel's pure state machine (T U.17b / FR-LB-12, the
 * `journey-state` / `library-browse-state` pattern): what the side panel
 * shows for the card the user opened — the entry, the per-file presence,
 * the gallery's current page, and the video's own error face. The
 * component is thin wiring (IPC in, events out); every behavior is
 * pinned here as events in → state out.
 *
 * The panel is fast by construction (FR-LB-12-N1): `opened` carries the
 * card's own entry as the snapshot the panel renders at once, and the
 * one on-demand read only *adds* the file presence and refreshes the
 * entry when it lands.
 */

// ---------------------------------------------------------------------------
// State and events
// ---------------------------------------------------------------------------

/** Where the panel's on-demand read stands. */
export type DetailStatus =
  /** The panel is not showing. */
  | "closed"
  /** The entry is on screen; the file presence is still being read. */
  | "checking"
  /** The entry and its files' presence are on screen. */
  | "ready"
  /** The entry is no longer registered (it left the library behind the UI). */
  | "not-found"
  /** The read failed (a disk error, or no IPC bridge). */
  | "failed";

/** The detail panel's state. */
export interface DetailState {
  /** The entry the panel shows; `null` while closed. */
  key: LibraryEntryKey | null;
  /** What the panel renders: the card's snapshot, then the fresh answer. */
  entry: LibraryEntryDto | null;
  /** Each file's presence; `null` until the on-demand read lands. */
  files: StoredFilePresence[] | null;
  /** Where the on-demand read stands. */
  status: DetailStatus;
  /** A failed read's stable code (the log side); the copy is fixed. */
  errorCode: string | null;
  /** The gallery's current page, zero-based. */
  page: number;
  /** The video element reported a media error for the entry on screen. */
  videoError: boolean;
  /**
   * The request counter — the stale-answer guard. Every read request
   * moves it; an answer quoting any other value belongs to a request the
   * panel has moved past and is ignored. It never resets (not even on
   * close), so a late answer can never land on a later panel that
   * happens to reuse its number.
   */
  requestSeq: number;
  /** When the read on screen started (`performance.now()` clock): the
   * panel's opening, or the latest re-check; `null` until it opens. */
  openedAt: number | null;
  /** How long that read took to land, in milliseconds (FR-LB-12-N1's
   * live reading); `null` until it lands. */
  readyMs: number | null;
}

/** The detail panel's events. */
export type DetailEvent =
  /** The user opened a card: the panel shows the card's entry at once
   * and starts the on-demand read (`at` is the open time). */
  | { type: "opened"; key: LibraryEntryKey; entry: LibraryEntryDto; at: number }
  /** The on-demand read landed (`seq` names its request, `at` the time). */
  | { type: "resolved"; detail: LibraryEntryDetailDto; seq: number; at: number }
  /** The read found nothing registered under the key. */
  | { type: "not-found"; seq: number }
  /** The read failed. */
  | { type: "failed"; code: string; seq: number }
  /** The user asked to read the files' presence again (after a reconcile
   * or a restore, for instance): the panel keeps what it shows, and the
   * ready-time reading measures this read (`at` is its start). */
  | { type: "recheck-requested"; at: number }
  /** The gallery jumped to a page (clamped to the pages there are). */
  | { type: "page-set"; page: number }
  /** The gallery moved one page (`-1` / `+1`, stopping at the ends). */
  | { type: "page-stepped"; delta: number }
  /** The video element could not play the entry's video. */
  | { type: "video-failed" }
  /** The panel closed. */
  | { type: "closed" };

/** The initial state: nothing showing. */
export function initialDetailState(): DetailState {
  return {
    key: null,
    entry: null,
    files: null,
    status: "closed",
    errorCode: null,
    page: 0,
    videoError: false,
    requestSeq: 0,
    openedAt: null,
    readyMs: null,
  };
}

// ---------------------------------------------------------------------------
// The reducer
// ---------------------------------------------------------------------------

/** Applies one event. Pure: same state + event → same result. */
export function detailReducer(state: DetailState, event: DetailEvent): DetailState {
  switch (event.type) {
    case "opened":
      return {
        key: event.key,
        entry: event.entry,
        files: null,
        status: "checking",
        errorCode: null,
        page: 0,
        videoError: false,
        requestSeq: state.requestSeq + 1,
        openedAt: event.at,
        readyMs: null,
      };
    case "resolved": {
      if (event.seq !== state.requestSeq || state.status === "closed") return state;
      const entry = normalizeEntry(event.detail.entry);
      return {
        ...state,
        entry,
        files: event.detail.files,
        status: "ready",
        errorCode: null,
        // A fresh answer may carry fewer pages than the snapshot did.
        page: clampPage(state.page, galleryFilesOf(entry).length),
        readyMs: state.openedAt === null ? null : Math.max(0, event.at - state.openedAt),
      };
    }
    case "not-found":
      if (event.seq !== state.requestSeq || state.status === "closed") return state;
      return { ...state, status: "not-found", errorCode: null };
    case "failed":
      if (event.seq !== state.requestSeq || state.status === "closed") return state;
      return { ...state, status: "failed", errorCode: event.code };
    case "recheck-requested":
      if (state.status === "closed" || state.status === "checking") return state;
      return {
        ...state,
        status: "checking",
        errorCode: null,
        requestSeq: state.requestSeq + 1,
        openedAt: event.at,
        readyMs: null,
      };
    case "page-set":
      return withPage(state, event.page);
    case "page-stepped":
      return withPage(state, state.page + event.delta);
    case "video-failed":
      if (state.status === "closed") return state;
      return { ...state, videoError: true };
    case "closed":
      // The counter survives the close (see `requestSeq`); the rest resets.
      return { ...initialDetailState(), requestSeq: state.requestSeq };
  }
}

/** Moves the gallery to `page`, clamped to the pages the entry has. */
function withPage(state: DetailState, page: number): DetailState {
  const pages = state.entry ? galleryFilesOf(state.entry).length : 0;
  if (pages === 0) return state;
  const next = clampPage(page, pages);
  return next === state.page ? state : { ...state, page: next };
}

/** Clamps a page index into `0..pages - 1` (0 for a pageless entry). */
function clampPage(page: number, pages: number): number {
  if (!Number.isFinite(page) || pages <= 0) return 0;
  return Math.min(Math.max(Math.trunc(page), 0), pages - 1);
}

// ---------------------------------------------------------------------------
// Derived helpers (the panel's render decisions)
// ---------------------------------------------------------------------------

/** What the panel's preview area shows. */
export type DetailPreview =
  /** The entry left the library. */
  | "not-found"
  /** The read failed. */
  | "failed"
  /** No previewable file is on disk (J8-E's missing state). */
  | "missing"
  /** A playable video. */
  | "video"
  /** A gallery (one page or more). */
  | "gallery"
  /** The entry has no media file to preview. */
  | "none";

/** The preview the panel shows for a state. Pure. */
export function previewOf(state: DetailState): DetailPreview {
  switch (state.status) {
    case "closed":
      return "none";
    case "not-found":
      return "not-found";
    case "failed":
      return "failed";
  }
  const entry = state.entry;
  if (!entry) return "none";
  if (presenceOf(state.files, entry) === "missing") return "missing";
  return previewKindOf(entry);
}

/** The entry's pages as the panel shows them: the picture paths, in order. */
export function pagesOf(state: DetailState): string[] {
  return state.entry ? galleryFilesOf(state.entry) : [];
}
