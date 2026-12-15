import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

import { toCommandError } from "@/lib/acquisition";

/**
 * Library browse bindings (T 2.8 / FR-LB-04 + FR-LB-05): typed wrappers
 * over the browse IPC — the query/facets/thumbnail trio, the
 * `library_entry_created` event, and the small pure helpers the browse
 * UI composes (the cover-file choice, the badge key maps).
 *
 * Mirrors the module-per-concern pattern of `src/lib/acquisition.ts`:
 * pages import typed functions and domain shapes, never raw `invoke`
 * calls. The DTOs mirror the Rust serde shapes field for field
 * (`ui::library` / `storage::library`).
 */

// ---------------------------------------------------------------------------
// DTOs (Rust serde mirrors)
// ---------------------------------------------------------------------------

/** One registered file of a library entry (root-relative, `/`-separated). */
export interface StoredFile {
  path: string;
  size: number;
}

// ---------------------------------------------------------------------------
// DTO normalizers (defensive against serde drift — never throw on missing fields)
// ---------------------------------------------------------------------------

/** Normalizes a raw StoredFile (Rust serde may omit/ null fields on migration drift). */
function normalizeFile(file: unknown): StoredFile {
  const f = (file ?? {}) as Partial<StoredFile>;
  return {
    path: typeof f.path === "string" ? f.path : "",
    size: typeof f.size === "number" ? f.size : 0,
  };
}

/** Normalizes a raw LibraryEntryDto — fills missing/ null fields with safe defaults. */
export function normalizeEntry(entry: unknown): LibraryEntryDto {
  const e = (entry ?? {}) as Partial<LibraryEntryDto>;
  return {
    platform: typeof e.platform === "string" ? e.platform : "",
    work_id: typeof e.work_id === "string" ? e.work_id : "",
    author_name: typeof e.author_name === "string" ? e.author_name : "",
    author_id: e.author_id ?? null,
    title: e.title ?? null,
    description: e.description ?? null,
    published_at: e.published_at ?? null,
    media_type: typeof e.media_type === "string" ? e.media_type : "video",
    mode: e.mode ?? null,
    recorded_at: typeof e.recorded_at === "string" ? e.recorded_at : "",
    files: Array.isArray(e.files) ? e.files.map(normalizeFile) : [],
    tags: Array.isArray(e.tags) ? e.tags.filter((tag) => typeof tag === "string") : [],
    groups: Array.isArray(e.groups)
      ? e.groups.filter((group) => typeof group === "number" && Number.isInteger(group))
      : [],
  };
}

/** Normalizes a raw LibraryPage — the query answer with normalized entries. */
function normalizePage(page: unknown): LibraryPage {
  const p = (page ?? {}) as Partial<LibraryPage>;
  const entries = Array.isArray(p.entries) ? p.entries.map(normalizeEntry) : [];
  return {
    entries,
    total: typeof p.total === "number" ? p.total : entries.length,
    offset: typeof p.offset === "number" ? p.offset : 0,
    limit: typeof p.limit === "number" ? p.limit : 0,
  };
}

/** Normalizes raw LibraryFacets — the filter dropdowns' options. */
function normalizeFacets(facets: unknown): LibraryFacets {
  const f = (facets ?? {}) as Partial<LibraryFacets>;
  return {
    platforms: Array.isArray(f.platforms) ? f.platforms.filter((p) => typeof p === "string") : [],
    authors: Array.isArray(f.authors)
      ? f.authors
          .map((a) => (a ?? {}) as Partial<AuthorFacet>)
          .map((a) => ({
            author_id: typeof a.author_id === "string" ? a.author_id : "",
            author_name: typeof a.author_name === "string" ? a.author_name : "",
          }))
      : [],
  };
}

/** One library entry's browse projection (the card/row data). */
export interface LibraryEntryDto {
  platform: string;
  work_id: string;
  author_name: string;
  author_id: string | null;
  /** `null` for entries that predate the title column (migration 005). */
  title: string | null;
  description: string | null;
  published_at: number | null;
  /** `video` / `image_gallery` / `image`. */
  media_type: string;
  /** `post` / `like` / `collect`, or `null` when unknown. */
  mode: string | null;
  /** Registration time (RFC3339 UTC). */
  recorded_at: string;
  files: StoredFile[];
  /** The names of the tags the entry carries (FR-LB-10), ascending. */
  tags: string[];
  /** The row ids of the groups the entry belongs to (FR-LB-11), ascending. */
  groups: number[];
}

/** One browse/query request — every field composable (filters AND search). */
export interface LibraryQueryDto {
  platform: string | null;
  author_id: string | null;
  mode: string | null;
  media_type: string | null;
  search: string | null;
  /** The tag names an entry must carry (FR-LB-10); empty = no tag filter. */
  tags: string[];
  /** How several `tags` combine: `any` (the union) or `all` (the intersection). */
  tag_match: "any" | "all";
  /** Browse one group's members by the group id (FR-LB-11); `null` = all. */
  group_id: number | null;
  offset: number;
  limit: number;
}

/** One query's answer: the page plus the total match count. */
export interface LibraryPage {
  entries: LibraryEntryDto[];
  total: number;
  offset: number;
  limit: number;
}

/** One selectable author in the author filter. */
export interface AuthorFacet {
  author_id: string;
  author_name: string;
}

/** The filter dropdowns' option lists. */
export interface LibraryFacets {
  platforms: string[];
  authors: AuthorFacet[];
}

/** One library file's payload (base64) — the thumbnail lane's answer. */
export interface LibraryFileDto {
  path: string;
  mime: string;
  data: string;
}

/** The `library_entry_created` event's payload. */
export interface LibraryEntryCreated {
  platform: string;
  work_id: string;
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** An empty page with the query's echo — the no-bridge answer (dev browser). */
function emptyPage(offset: number, limit: number): LibraryPage {
  return { entries: [], total: 0, offset, limit };
}

/**
 * Queries the library for the browse page: filters, search, pagination.
 * The answer's `total` is the full match count under the same
 * filters/search (the result counter), independent of the page slice.
 */
export async function queryLibrary(query: LibraryQueryDto): Promise<LibraryPage> {
  if (!hasTauriBridge()) return emptyPage(query.offset, query.limit);
  try {
    return normalizePage(await invoke<LibraryPage>("query_library", { query }));
  } catch (error) {
    throw toCommandError(error);
  }
}

/** The filter facets: the distinct platforms and authors with entries. */
export async function libraryFacets(): Promise<LibraryFacets> {
  if (!hasTauriBridge()) return { platforms: [], authors: [] };
  try {
    return normalizeFacets(await invoke<LibraryFacets>("library_facets"));
  } catch {
    return { platforms: [], authors: [] };
  }
}

/**
 * Reads one library file (base64 + MIME) for the card thumbnails — the
 * store's INV-LIB-02 guard rejects paths resolving outside the root.
 */
export async function readLibraryFile(path: string): Promise<LibraryFileDto> {
  try {
    return await invoke<LibraryFileDto>("read_library_file", { relativePath: path });
  } catch (error) {
    throw toCommandError(error);
  }
}

// ---------------------------------------------------------------------------
// The detail panel's bindings (T U.17b / FR-LB-12, J8 step 2b)
// ---------------------------------------------------------------------------

/** One registered file's presence on disk: the detail panel's file list
 * and its missing state (J8-E). */
export interface StoredFilePresence {
  /** The recorded root-relative path, `/`-separated. */
  path: string;
  /** The size the entry recorded, in bytes. */
  listed_size: number;
  /** The size the disk reports; `null` when the file is not on disk. */
  on_disk_size: number | null;
}

/** One entry's detail answer: the fresh entry plus each file's presence. */
export interface LibraryEntryDetailDto {
  entry: LibraryEntryDto;
  files: StoredFilePresence[];
}

/** An entry's identity — the `(platform, work_id)` key the detail reads by. */
export interface LibraryEntryRef {
  platform: string;
  work_id: string;
}

/** Normalizes a raw StoredFilePresence — never throws on a missing field. */
function normalizePresence(file: unknown): StoredFilePresence {
  const f = (file ?? {}) as Partial<StoredFilePresence>;
  return {
    path: typeof f.path === "string" ? f.path : "",
    listed_size: typeof f.listed_size === "number" ? f.listed_size : 0,
    on_disk_size: typeof f.on_disk_size === "number" ? f.on_disk_size : null,
  };
}

/** Normalizes a raw detail answer — the entry through its own normalizer. */
export function normalizeDetail(detail: unknown): LibraryEntryDetailDto {
  const d = (detail ?? {}) as Partial<LibraryEntryDetailDto>;
  return {
    entry: normalizeEntry(d.entry),
    files: Array.isArray(d.files) ? d.files.map(normalizePresence) : [],
  };
}

/**
 * Reads one entry's detail on demand (FR-LB-12-N1: one entry, never the
 * library). A key nothing is registered under rejects with the stable
 * `entry_not_found` code — the panel's "no longer in the library" state.
 */
export async function libraryEntryDetail(key: LibraryEntryRef): Promise<LibraryEntryDetailDto> {
  if (!hasTauriBridge()) {
    // The plain dev browser has no library: the honest answer is the
    // read failure, not an invented entry.
    throw toCommandError({ code: "disk_error", message: "the Tauri bridge is absent" });
  }
  try {
    return normalizeDetail(
      await invoke<LibraryEntryDetailDto>("library_entry_detail", {
        platform: key.platform,
        workId: key.work_id,
      }),
    );
  } catch (error) {
    throw toCommandError(error);
  }
}

/** The library media scheme's name — the `<video>` lane's URI scheme
 * (`ui::library_media` serves it; the gallery keeps `readLibraryFile`). */
export const LIBRARY_MEDIA_SCHEME = "library-media";

/**
 * The URL the panel's `<video>` loads a library video from: the
 * root-relative path, percent-encoded, under the app's own media scheme.
 * The platform split is Tauri's own `convertFileSrc` rule (Windows and
 * Android address a custom scheme as `http://<scheme>.localhost/`;
 * everywhere else as `<scheme>://localhost/`) — the handler decodes the
 * one escaped segment and admits it only through the library's guard.
 */
export function libraryMediaSrc(relativePath: string, windowsHost = isWindowsHost()): string {
  const escaped = encodeURIComponent(relativePath);
  return windowsHost
    ? `http://${LIBRARY_MEDIA_SCHEME}.localhost/${escaped}`
    : `${LIBRARY_MEDIA_SCHEME}://localhost/${escaped}`;
}

/** Whether the webview runs on Windows (the `convertFileSrc` platform test). */
function isWindowsHost(): boolean {
  return typeof navigator !== "undefined" && /Windows/i.test(navigator.userAgent);
}

/** How an entry's files stand on disk — the panel's missing-state call. */
export type DetailPresence =
  /** The presence has not been read yet. */
  | "unknown"
  /** Every recorded file is on disk. */
  | "intact"
  /** Some files are gone, but the preview can still show something. */
  | "partial"
  /** Every previewable file is gone: nothing can be previewed (J8-E). */
  | "missing";

/** One recorded file's state on disk. */
export type DetailFileState = "present" | "missing" | "size-mismatch";

/**
 * Classifies an entry's files (FR-LB-12-A3 / J8-E): `unknown` until the
 * presence is read; `missing` when every file the preview needs is gone
 * — or when the entry has nothing previewable and something is gone;
 * `partial` when something is gone but the preview survives; else
 * `intact`. Pure.
 */
export function presenceOf(
  files: StoredFilePresence[] | null,
  entry: LibraryEntryDto,
): DetailPresence {
  if (files === null) return "unknown";
  const absent = new Set(
    files.filter((file) => file.on_disk_size === null).map((file) => file.path),
  );
  if (absent.size === 0) return "intact";
  const preview = previewFilesOf(entry);
  if (preview.length === 0 || preview.every((path) => absent.has(path))) return "missing";
  return "partial";
}

/**
 * One file's state on disk: missing, present, or present at a size the
 * record disagrees with (a recorded `0` is "never observed", not a
 * claim — the reconcile pass's own rule). Pure.
 */
export function fileStateOf(file: StoredFilePresence): DetailFileState {
  if (file.on_disk_size === null) return "missing";
  if (file.listed_size !== 0 && file.on_disk_size !== file.listed_size) return "size-mismatch";
  return "present";
}

/** The picture files the panel can show (the thumbnail lane's own set). */
const IMAGE_PATTERN = /\.(jpe?g|png|webp|gif)$/i;

/** The video containers the media scheme serves (`ui::library_media`'s list). */
const VIDEO_PATTERN = /\.(mp4|m4v|mov|webm)$/i;

/** A cover file (`{work}_cover.jpg`, the pipeline's cover name). */
const COVER_PATTERN = /_cover\.(jpe?g|png|webp)$/i;

/**
 * The entry's previewable video (FR-LB-12-A1): its first video file in
 * manifest order, else `null`. Pure.
 */
export function videoFileOf(entry: LibraryEntryDto): string | null {
  return entry.files.map((file) => file.path).find((path) => VIDEO_PATTERN.test(path)) ?? null;
}

/**
 * The gallery's pages (FR-LB-12-A2): the entry's picture files in
 * manifest order. The cover is a page only when it is the sole picture
 * — a collected gallery's `_cover.jpg` duplicates its first picture, and
 * the pages must match the pictures the user collected. Pure.
 */
export function galleryFilesOf(entry: LibraryEntryDto): string[] {
  const images = entry.files.map((file) => file.path).filter((path) => IMAGE_PATTERN.test(path));
  const pictures = images.filter((path) => !COVER_PATTERN.test(path));
  return pictures.length > 0 ? pictures : images;
}

/**
 * Which preview the panel shows for an entry: the video when it has one,
 * else the pictures, else nothing. Pure.
 */
export function previewKindOf(entry: LibraryEntryDto): "video" | "gallery" | "none" {
  if (videoFileOf(entry) !== null) return "video";
  return galleryFilesOf(entry).length > 0 ? "gallery" : "none";
}

/**
 * The files the panel previews — what must be on disk for the preview
 * to show anything (the video alone, or every gallery page). Pure.
 */
export function previewFilesOf(entry: LibraryEntryDto): string[] {
  const video = videoFileOf(entry);
  return video === null ? galleryFilesOf(entry) : [video];
}

/**
 * The entry's work directory, root-relative — the target of the panel's
 * open-folder action (J8 step 2b). The directory of its first recorded
 * file; `null` for an entry without files or with a file at the library
 * root itself. Pure.
 */
export function workDirOf(entry: LibraryEntryDto): string | null {
  const first = entry.files[0]?.path ?? "";
  const at = first.lastIndexOf("/");
  return at > 0 ? first.slice(0, at) : null;
}

/**
 * The file location the panel shows: the library root joined to the work
 * directory in the root's own separator style — a Windows root reads as
 * one backslash path, a POSIX root as one slash path. The root-relative
 * directory stands alone when the root is unknown. Pure.
 */
export function displayLocation(libraryRoot: string | null, directory: string): string {
  if (libraryRoot === null) return directory;
  const root = libraryRoot.replace(/[\\/]+$/, "");
  return root.includes("\\")
    ? `${root}\\${directory.replace(/\//g, "\\")}`
    : `${root}/${directory}`;
}

/**
 * The dev fixture lane's standard video sample link (T U.6 / UX-R1-13):
 * the library empty state's paste button fills the smart bar with it so
 * the first-run walkthrough runs the whole J1 journey offline. Debug-only
 * IPC gated by the dev lane env — `null` whenever the lane is off
 * (production, plain dev) or the command is absent (release: not
 * registered), so every failure is silent and the empty state keeps its
 * default paste form. The URL only ever comes from this IPC answer — it
 * is never a TS constant (the artifact gate forbids the lane's host in
 * the bundle).
 */
export async function sampleCollectLink(): Promise<string | null> {
  if (!hasTauriBridge()) return null;
  try {
    const url = await invoke<string | null>("sample_collect_link");
    return typeof url === "string" && url.length > 0 ? url : null;
  } catch {
    // The command exists only in debug builds — release answers the
    // invoke rejection, and any other failure is equally not a sample
    // lane: null keeps the default form.
    return null;
  }
}

/**
 * Subscribes to the `library_entry_created` domain event (the feed
 * behind the auto-appearing card); returns the unlisten.
 */
export function onLibraryEntryCreated(
  listener: (payload: LibraryEntryCreated) => void,
): Promise<UnlistenFn> {
  return listen<LibraryEntryCreated>("library_entry_created", (event) => listener(event.payload));
}

// ---------------------------------------------------------------------------
// The thumbnail cache (the cover lane) — LRU bounded
// ---------------------------------------------------------------------------

/** The maximum number of cached cover data URLs (LRU eviction beyond this). */
const COVER_CACHE_MAX = 200;

/**
 * Path → data URL. Covers are kilobytes and immutable (a registered
 * file never changes), so one fetch per path per session is enough —
 * the virtual list unmounts/remounts rows on scroll and must not
 * re-IPC a cover it already showed.
 *
 * Bounded by LRU eviction (COVER_CACHE_MAX=200): long browsing sessions
 * that scroll past thousands of entries do not accumulate hundreds of
 * MB of base64 strings in the WebView heap. On set, the oldest entry
 * is evicted when the cap is exceeded (Map preserves insertion order
 * in JS, so deleting the first key evicts the oldest).
 */
const coverCache = new Map<string, string>();

/** The cached data URL, when the path was fetched before. */
export function cachedCover(path: string): string | null {
  // Move-to-end on read: recently accessed entries survive eviction.
  const value = coverCache.get(path);
  if (value === undefined) return null;
  coverCache.delete(path);
  coverCache.set(path, value);
  return value;
}

/** Records a fetched file's data URL. */
export function rememberCover(path: string, dataUrl: string): void {
  if (coverCache.has(path)) coverCache.delete(path);
  coverCache.set(path, dataUrl);
  // LRU eviction: drop the oldest entries past the cap.
  while (coverCache.size > COVER_CACHE_MAX) {
    const oldest = coverCache.keys().next();
    if (oldest.done) break;
    coverCache.delete(oldest.value);
  }
}

/**
 * Picks the entry's thumbnail file: the explicit cover
 * (`…_cover.jpg`) when present, else the first image file (a gallery's
 * first picture), else `null` (the placeholder renders). Pure — the
 * component fetches only the chosen path.
 */
export function coverFileOf(entry: LibraryEntryDto): string | null {
  const images = entry.files.filter((file) => /\.(jpe?g|png|webp)$/i.test(file.path));
  const cover = images.find((file) => /_cover\.jpe?g$/i.test(file.path));
  return (cover ?? images[0])?.path ?? null;
}

// ---------------------------------------------------------------------------
// Badge key maps (the typed `t()` literal-key pattern of the pages)
// ---------------------------------------------------------------------------

/** The work types → type-badge locale keys. */
const TYPE_KEYS = {
  video: "library.type.video",
  image_gallery: "library.type.image_gallery",
  image: "library.type.image",
} as const;

/** The locale key of a work-type badge. */
export function typeKey(workType: string): (typeof TYPE_KEYS)[keyof typeof TYPE_KEYS] {
  return TYPE_KEYS[workType as keyof typeof TYPE_KEYS] ?? "library.type.video";
}

/** The list modes → mode-badge locale keys (UL #20's names). */
const MODE_KEYS = {
  post: "library.browse.mode_post",
  like: "library.browse.mode_like",
  collect: "library.browse.mode_collect",
} as const;

/** The locale key of a list-mode badge; `null` for an unknown code. */
export function modeKey(mode: string | null): (typeof MODE_KEYS)[keyof typeof MODE_KEYS] | null {
  if (mode === null) return null;
  return MODE_KEYS[mode as keyof typeof MODE_KEYS] ?? null;
}

/** The known platform codes → display-name locale keys (production set). */
const PLATFORM_KEYS_PROD = {
  douyin: "library.browse.platform.douyin",
  kuaishou: "library.browse.platform.kuaishou",
  tiktok: "library.browse.platform.tiktok",
  wechat: "library.browse.platform.wechat",
  xiaohongshu: "library.browse.platform.xiaohongshu",
} as const;

/** The known platform codes → display-name locale keys (dev set, includes fixture). */
const PLATFORM_KEYS_DEV = {
  douyin: "library.browse.platform.douyin",
  kuaishou: "library.browse.platform.kuaishou",
  tiktok: "library.browse.platform.tiktok",
  wechat: "library.browse.platform.wechat",
  xiaohongshu: "library.browse.platform.xiaohongshu",
  fixture: "library.browse.platform.fixture",
} as const;

/**
 * The platform key map is DEV-gated: in production, `import.meta.env.DEV`
 * is statically replaced with `false`, Vite tree-shakes the DEV branch,
 * and the `fixture` key string never enters the production bundle.
 */
const PLATFORM_KEYS = import.meta.env.DEV ? PLATFORM_KEYS_DEV : PLATFORM_KEYS_PROD;

/** The locale key of a platform's display name; `null` for unknown codes. */
export function platformKey(
  platform: string,
): (typeof PLATFORM_KEYS)[keyof typeof PLATFORM_KEYS] | null {
  return PLATFORM_KEYS[platform as keyof typeof PLATFORM_KEYS] ?? null;
}

/**
 * The entry's display title: the stored title, else the description's
 * first line, else the work id — never an empty string. Pure.
 */
export function entryTitle(entry: LibraryEntryDto): string {
  if (entry.title?.trim()) return entry.title.trim();
  const description = entry.description?.trim();
  if (description) return description.split("\n")[0]!;
  return entry.work_id;
}

/**
 * The entry's display date: the publish date when known, else the
 * registration date, as a localized short date string. Pure.
 */
export function entryDate(entry: LibraryEntryDto): string {
  const seconds = entry.published_at ?? Date.parse(entry.recorded_at) / 1000;
  if (!Number.isFinite(seconds)) return "—";
  return new Date(seconds * 1000).toLocaleDateString();
}
