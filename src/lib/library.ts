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
}

/** One browse/query request — every field composable (filters AND search). */
export interface LibraryQueryDto {
  platform: string | null;
  author_id: string | null;
  mode: string | null;
  media_type: string | null;
  search: string | null;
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
    return await invoke<LibraryPage>("query_library", { query });
  } catch (error) {
    throw toCommandError(error);
  }
}

/** The filter facets: the distinct platforms and authors with entries. */
export async function libraryFacets(): Promise<LibraryFacets> {
  if (!hasTauriBridge()) return { platforms: [], authors: [] };
  return invoke<LibraryFacets>("library_facets");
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
// The thumbnail cache (the cover lane)
// ---------------------------------------------------------------------------

/**
 * Path → data URL. Covers are kilobytes and immutable (a registered
 * file never changes), so one fetch per path per session is enough —
 * the virtual list unmounts/remounts rows on scroll and must not
 * re-IPC a cover it already showed.
 */
const coverCache = new Map<string, string>();

/** The cached data URL, when the path was fetched before. */
export function cachedCover(path: string): string | null {
  return coverCache.get(path) ?? null;
}

/** Records a fetched file's data URL. */
export function rememberCover(path: string, dataUrl: string): void {
  coverCache.set(path, dataUrl);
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

/** The known platform codes → display-name locale keys. */
const PLATFORM_KEYS = {
  douyin: "library.browse.platform.douyin",
  tiktok: "library.browse.platform.tiktok",
  wechat: "library.browse.platform.wechat",
  fixture: "library.browse.platform.fixture",
} as const;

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
