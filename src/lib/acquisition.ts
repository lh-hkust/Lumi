import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

/**
 * Acquisition bindings (T 1.9 / J1): typed wrappers over the smart-bar
 * IPC — the preview trio, the run commands, and the progress event.
 *
 * Mirrors the module-per-concern pattern of `src/settings.ts`: pages
 * import typed functions and domain shapes, never raw `invoke` calls or
 * stringly-typed keys. The DTOs mirror the Rust serde shapes field for
 * field (`ui::acquisition` / `core::acquisition`).
 */

/** The serializable command error: a stable code + a log-side message. */
export interface AppCommandError {
  /** The stable error code — the `errors.<code>` locale key's suffix. */
  code: string;
  /** Log-side detail; user-facing copy always comes from the code. */
  message: string;
}

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** Normalizes an invoke rejection into an {@link AppCommandError}. */
export function toCommandError(value: unknown): AppCommandError {
  if (typeof value === "object" && value !== null && "code" in value) {
    const candidate = value as { code?: unknown; message?: unknown };
    if (typeof candidate.code === "string") {
      return {
        code: candidate.code,
        message: typeof candidate.message === "string" ? candidate.message : "",
      };
    }
  }
  return { code: "unknown", message: String(value) };
}

// ---------------------------------------------------------------------------
// DTOs (Rust serde mirrors)
// ---------------------------------------------------------------------------

/** The preview card's data (J1 step 1): one collected work's metadata. */
export interface PreviewCard {
  /** The claiming platform's id (e.g. `douyin`). */
  platform: string;
  /** The work's platform-side id. */
  work_id: string;
  /** The content shape: `video` / `image_gallery` / `image`. */
  work_type: string;
  /** The work's title, when the platform names it. */
  title: string | null;
  /** The author's display name. */
  author_nickname: string;
  /** The author's platform-side id (douyin: sec_uid). */
  author_id: string;
  /** The author's avatar URL, when reported. */
  author_avatar_url: string | null;
  /** The cover image URL, when reported. */
  cover_url: string | null;
  /** Unix-epoch seconds of publication, when reported. */
  published_at: number | null;
}

/** The content switches (FR-DL-08). */
export interface ContentSwitches {
  video: boolean;
  cover: boolean;
  music: boolean;
  avatar: boolean;
  metadata_json: boolean;
}

/** The batch listing filters (T 2.2): the J2 drawer's count cap and time window. */
export interface ListingFilters {
  /** Stop discovery after this many in-scope works; `null` — no cap. */
  max_works: number | null;
  /** Keep works published at/after this Unix time; `null` — no bound. */
  since: number | null;
  /** Keep works published at/before this Unix time; `null` — no bound. */
  until: number | null;
}

/** The download options snapshot (FR-DL-08/09) — IPC shape. */
export interface DownloadOptions {
  switches: ContentSwitches;
  /** `"highest"` or a named tier label (e.g. `"1080p"`). */
  quality: string;
  naming_template: string;
  /** The batch listing filters (T 2.2); defaults to "no filters". */
  listing: ListingFilters;
}

/** The fresh-install defaults (FR-DL-08-A1), mirrored from Rust. */
export function freshInstallOptions(): DownloadOptions {
  return {
    switches: { video: true, cover: false, music: false, avatar: false, metadata_json: false },
    quality: "highest",
    naming_template: "{date}_{title}_{id}",
    listing: { max_works: null, since: null, until: null },
  };
}

/** One registered file of a finished run (root-relative, `/`-separated). */
export interface StoredFile {
  path: string;
  size: number;
}

/** One run's live phase — the Rust `WorkStatus` mirror. */
export type WorkStatus =
  | { phase: "pending" }
  | { phase: "parsing" }
  | { phase: "fetching" }
  | {
      phase: "downloading";
      file: string;
      index: number;
      count: number;
      downloaded: number;
      total: number | null;
    }
  | { phase: "registering" }
  | { phase: "done"; files: StoredFile[] }
  | { phase: "failed"; code: string };

/** The IPC-shaped parse result of a run. */
export interface ParsedTargetDto {
  platform: string;
  kind: string;
  work_id: string | null;
  author_id: string | null;
  /** The listing identity for collection/music-page variant links (T 2.2). */
  list_id: string | null;
  /** The variant's stable code (`collection` / `music_page`), when any. */
  variant: string | null;
}

/** What the completed download produced. */
export interface WorkOutcome {
  register: string;
  actual_quality: string | null;
  watermarked: boolean;
}

/** One run's full snapshot — the progress event's payload. */
export interface WorkRunSnapshot {
  run_id: number;
  url: string;
  options: DownloadOptions;
  parsed: ParsedTargetDto | null;
  status: WorkStatus;
  outcome: WorkOutcome | null;
}

/** The naming preview's answer (J1 step 2b): the work directory's path. */
export interface NamingPreview {
  relative_path: string;
  full_path: string;
  work_base: string;
}

/** The naming preview's work sample — the preview card's own fields. */
export interface NamingSample {
  platform: string;
  work_id: string;
  title: string | null;
  author_nickname: string;
  author_id: string;
  published_at: number | null;
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/**
 * Previews one pasted link (J1 step 1): parse + collect, no download.
 *
 * Rejects with an {@link AppCommandError} whose `code` maps to the
 * `errors.<code>` copy (J1-E1 `unsupported_link`, J1-E2 `paid_content`,
 * the batch-scope `deferred_target`, …).
 */
export async function previewWork(url: string): Promise<PreviewCard> {
  try {
    return await invoke<PreviewCard>("preview_work", { url });
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Starts one single-work download (J1 step 2a): paste + frozen options
 * snapshot. Resolves with the run id the progress events address.
 */
export async function startSingleWork(url: string, options: DownloadOptions): Promise<number> {
  try {
    return await invoke<number>("start_single_work", { url, options });
  } catch (error) {
    throw toCommandError(error);
  }
}

/** Every retained run's snapshot, ascending by run id. */
export async function listWorkRuns(): Promise<WorkRunSnapshot[]> {
  if (!hasTauriBridge()) return [];
  return invoke<WorkRunSnapshot[]>("list_work_runs");
}

/**
 * Computes the naming preview (J1 step 2b): the real engine's read-only
 * path preview. Rejects with `invalid_naming_template` for a bad
 * template.
 */
export async function previewNaming(
  template: string,
  sample: NamingSample | null,
): Promise<NamingPreview> {
  try {
    return await invoke<NamingPreview>("preview_naming", { template, sample });
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Opens the system file manager on one work directory (the completion
 * toast's open-folder button), root-relative like the snapshot's file
 * paths.
 */
export async function revealPath(relativeDir: string): Promise<void> {
  try {
    await invoke("reveal_path", { relativeDir });
  } catch (error) {
    throw toCommandError(error);
  }
}

/** Subscribes to the `run_progress` domain event; returns the unlisten. */
export function onRunProgress(listener: (snapshot: WorkRunSnapshot) => void): Promise<UnlistenFn> {
  return listen<WorkRunSnapshot>("run_progress", (event) => listener(event.payload));
}
