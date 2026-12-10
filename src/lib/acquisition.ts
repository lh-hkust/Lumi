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

/** One paste-history entry (T U.14 / UX-R1-08, IA §3): a recognized URL and when it was recognized. */
export interface PasteHistoryEntry {
  /** The recognized URL — the smart bar's quick re-paste value. */
  url: string;
  /** Unix epoch seconds of the recognition that recorded it. */
  at: number;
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
  | {
      /** T 2.3's J2-E payload (T 2.7 renders it): one backoff's wait. */
      phase: "backing_off";
      platform: string;
      /** The wait's full length at its start; the UI counts down locally (FB-01: no per-tick re-emission). */
      remaining_secs: number;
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
  /**
   * The run's display name (T 2.7, review item 1): the author/variant/work
   * title seeded at creation — the run rows' rendered title before the
   * url fallback. Optional because rows created before the field
   * (and the J1 fixtures) never carried one.
   */
  display_name?: string | null;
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
  /**
   * The listing mode layer (T 2.6): the J2 drawer passes the selected
   * mode tab's code (`post` / `like` / `collect`) so the path preview
   * reflects the mode directory; the J1 drawer omits it (the post
   * layer — the single-work default).
   */
  mode?: string | null;
}

// ---------------------------------------------------------------------------
// The J2 batch creation path (T 2.6: probe + create)
// ---------------------------------------------------------------------------

/** The author info card's data (J2 step 1): avatar/nickname/bio. */
export interface AuthorProfile {
  /** The author's platform-side id (douyin: sec_uid). */
  author_id: string;
  /** Display name. */
  nickname: string;
  /** Avatar URL, when the platform reported one. */
  avatar_url: string | null;
  /** The author's bio, when reported. */
  bio: string | null;
}

/** One mode's probe answer (J2 step 2): the kind + its refusal. */
export interface ModeProbe {
  /**
   * The mode's stable code: `author_posts` / `author_likes` /
   * `author_collections` for an author link's three tabs, or the
   * variant's code (`collection` / `music_page`) for the single
   * posts-semantics listing a collection/music-page link names.
   */
  kind: string;
  /** The refusal's stable `errors.<code>` when the mode is not collectable; `null` when it is. */
  refusal: string | null;
}

/**
 * The J2 probe answer (steps 1–2): the platform, the identity the link
 * named, the author profile (best-effort — `null` when the platform
 * did not answer one, and always for variant links), and the per-mode
 * visibility the tabs grey against (capability-trimmed).
 */
export interface ListingProbe {
  platform: string;
  /** The author id (author links) or the variant page's id. */
  reference_id: string;
  author: AuthorProfile | null;
  modes: ModeProbe[];
}

/** One started listing task's answer (J2 step 4): the ids the toast and task center address. */
export interface ListTaskStart {
  task_id: number;
  run_id: number;
}

// ---------------------------------------------------------------------------
// The J7 following-selection path (T 3.5: pull + expansion)
// ---------------------------------------------------------------------------

/** One followed author's card in the following listing (J7 step 1):
 * the avatar/nickname/bio data plus the canonical posts link. */
export interface FollowedAuthor {
  /** The author's card data (avatar/nickname/bio). */
  profile: AuthorProfile;
  /** The canonical link to the author's posts listing — the URL the
   * expansion's `author_posts` task stores. */
  posts_url: string;
}

/** One following-listing page's answer (J7 step 1): the loaded authors
 * plus the continuation cursor the next pull passes back. */
export interface FollowingPage {
  authors: FollowedAuthor[];
  next_cursor: string | null;
}

/** One checked author the expansion creates a task for (J7 step 4):
 * the following card's own data echoed back. */
export interface FollowingAuthorSelection {
  author_id: string;
  display_name: string;
  posts_url: string;
}

// ---------------------------------------------------------------------------
// DTO normalizers (defensive against serde drift on the J7 following lane)
// ---------------------------------------------------------------------------

/** Normalizes a raw AuthorProfile — `nickname ?? ""` prevents render-time TypeError. */
function normalizeAuthorProfile(profile: unknown): AuthorProfile {
  const p = (profile ?? {}) as Partial<AuthorProfile>;
  return {
    author_id: typeof p.author_id === "string" ? p.author_id : "",
    nickname: typeof p.nickname === "string" ? p.nickname : "",
    avatar_url: p.avatar_url ?? null,
    bio: p.bio ?? null,
  };
}

/** Normalizes a raw FollowedAuthor — its profile is normalized; `posts_url ?? ""`. */
function normalizeFollowedAuthor(author: unknown): FollowedAuthor {
  const a = (author ?? {}) as Partial<FollowedAuthor>;
  return {
    profile: normalizeAuthorProfile(a.profile),
    posts_url: typeof a.posts_url === "string" ? a.posts_url : "",
  };
}

/** Normalizes a raw FollowingPage — every author's profile is defensively filled. */
function normalizeFollowingPage(page: unknown): FollowingPage {
  const p = (page ?? {}) as Partial<FollowingPage>;
  const authors = Array.isArray(p.authors) ? p.authors.map(normalizeFollowedAuthor) : [];
  return {
    authors,
    next_cursor: p.next_cursor ?? null,
  };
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
 * snapshot. `displayName` (T 2.7, review item 1) seeds the task row's title —
 * the J1 flow passes the preview card's work title. Resolves with the
 * run id the progress events address.
 */
export async function startSingleWork(
  url: string,
  options: DownloadOptions,
  displayName: string | null,
): Promise<number> {
  try {
    return await invoke<number>("start_single_work", { url, options, displayName });
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Probes one pasted link's listing surface (J2 steps 1–2): the mode
 * visibility the tabs grey against plus the author info card's data.
 * Nothing is persisted on the probe path; a `single_work` link is refused
 * with the `deferred_target` code (the J1 preview is that link's
 * surface).
 */
export async function probeListing(url: string): Promise<ListingProbe> {
  try {
    return await invoke<ListingProbe>("probe_listing", { url });
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Creates and starts one batch listing task (J2 step 4: create the task
 * and enqueue its first run): the URL, the selected mode tab's stable code
 * (`author_posts` / `author_likes` / `author_collections`; a variant
 * link passes `author_posts`), and the options snapshot to freeze (the
 * listing filters ride inside it). `displayName` (T 2.7, review item 1) seeds
 * the task row's title — the probe's author nickname or the variant
 * page's title. Resolves with the task and run ids — the run is
 * already executing (IA-01: toast and leave).
 */
export async function createListTask(
  url: string,
  mode: string,
  options: DownloadOptions | null,
  displayName: string | null,
): Promise<ListTaskStart> {
  try {
    return await invoke<ListTaskStart>("create_list_task", {
      url,
      mode,
      options,
      displayName,
    });
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Creates and starts one **account-bound listing** task (T 3.4, J3
 * step 2 / FR-AC-07-A1): the account-card entry's creation moment.
 * `accountId` names the bound account; `kind` is the stable kind code
 * (`my_likes` / `my_collections`); the options freeze like
 * `createListTask`'s (`null` samples the defaults); `displayName`
 * seeds the task row's title (my-likes/my-favorites + the label).
 *
 * The J3 hard rule runs inside: a bound session that is not active
 * rejects with `login_expired` (the page prompts the re-login, J3-E —
 * never a doomed task).
 */
export async function createAccountTask(
  accountId: string,
  kind: "my_likes" | "my_collections",
  displayName: string | null,
): Promise<ListTaskStart> {
  try {
    return await invoke<ListTaskStart>("create_account_task", {
      accountId,
      kind,
      options: null,
      displayName,
    });
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Pulls one page of the account's following listing (T 3.5, J7 step 1
 * / FR-DL-07): the selection dialog's paged read — the avatar/nickname/bio
 * cards plus the continuation cursor the next call passes back.
 *
 * The session chain runs inside: a not-active bound session — or a
 * platform login-required answer — rejects with `login_expired` (the
 * J7-E banner's signal; the loaded pages stay client-side).
 */
export async function listFollowingPage(
  accountId: string,
  cursor: string | null,
): Promise<FollowingPage> {
  try {
    return normalizeFollowingPage(
      await invoke<FollowingPage>("list_following_page", { accountId, cursor }),
    );
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Creates and starts one `author_posts` task per checked author (T 3.5,
 * J7 step 4 / FR-DL-07-A1: the following_selection expansion). Every
 * task row's `display_name` is the author's name; the options freeze
 * once for the whole batch. The tasks are public author listings — no
 * account binding (the account was the discovery context only).
 *
 * Answers the started tasks' ids — the toast's count and the task
 * center's rows (N checked → N tasks).
 */
export async function createFollowingTasks(
  authors: FollowingAuthorSelection[],
): Promise<ListTaskStart[]> {
  try {
    return await invoke<ListTaskStart[]>("create_following_tasks", { authors });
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

// ---------------------------------------------------------------------------
// The paste history (T U.14 / UX-R1-08, IA §3)
// ---------------------------------------------------------------------------

/**
 * Reads the smart bar's paste history, newest first — the empty focused
 * bar's quick re-paste list. The page treats a rejection as "no
 * history" (the feature is a convenience, never a journey blocker).
 */
export async function getPasteHistory(): Promise<PasteHistoryEntry[]> {
  try {
    return await invoke<PasteHistoryEntry[]>("get_paste_history");
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Records one recognized URL into the history (the dedup float-up and
 * the LRU cap live in Rust — this side stays mechanical). Resolves with
 * the next history so the caller updates its dropdown data without a
 * re-read.
 */
export async function recordPasteHistory(url: string): Promise<PasteHistoryEntry[]> {
  try {
    return await invoke<PasteHistoryEntry[]>("record_paste_history", { url });
  } catch (error) {
    throw toCommandError(error);
  }
}

/** Subscribes to the `run_progress` domain event; returns the unlisten. */
export function onRunProgress(listener: (snapshot: WorkRunSnapshot) => void): Promise<UnlistenFn> {
  return listen<WorkRunSnapshot>("run_progress", (event) => listener(event.payload));
}
