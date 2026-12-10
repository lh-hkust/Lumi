import { invoke } from "@tauri-apps/api/core";

import { toCommandError } from "@/lib/acquisition";
import type { LibraryQueryDto } from "@/lib/library";

/**
 * Library organize bindings (T U.17a / FR-LB-10 tags + FR-LB-11
 * groups): typed wrappers over the organize IPC — the tag and group
 * listings, the mutations, the membership description, and the key
 * listing behind "select every match".
 *
 * Mirrors `src/lib/library.ts`'s module-per-concern shape: pages import
 * typed functions and domain shapes, never raw `invoke` calls. The DTOs
 * mirror the Rust serde shapes field for field (`ui::organize` /
 * `storage::organize`).
 *
 * Organizing is a pure index operation (INV-LIB-06): nothing here moves
 * a file or touches the Manifest, and deleting a tag or a group never
 * touches an entry.
 */

// ---------------------------------------------------------------------------
// DTOs (Rust serde mirrors)
// ---------------------------------------------------------------------------

/** One library entry's identity — the `(platform, work_id)` key. */
export interface LibraryEntryKey {
  platform: string;
  work_id: string;
}

/** One tag as the filter chips and the manager list it. */
export interface LibraryTagDto {
  id: number;
  name: string;
  entry_count: number;
}

/** One group as the sidebar lists it. */
export interface LibraryGroupDto {
  id: number;
  name: string;
  entry_count: number;
}

/** One entry's organize dimensions, for any set of keys — including
 * entries the grid has not loaded (a "select every match" selection). */
export interface LibraryEntryOrganizeDto extends LibraryEntryKey {
  tags: string[];
  groups: number[];
}

/** The longest tag / group name the engine accepts (characters). */
export const ORGANIZE_NAME_MAX_CHARS = 64;

// ---------------------------------------------------------------------------
// Normalizers (defensive against serde drift — never throw on missing fields)
// ---------------------------------------------------------------------------

function normalizeKey(key: unknown): LibraryEntryKey | null {
  const k = (key ?? {}) as Partial<LibraryEntryKey>;
  return typeof k.platform === "string" && typeof k.work_id === "string"
    ? { platform: k.platform, work_id: k.work_id }
    : null;
}

function normalizeTags(value: unknown): LibraryTagDto[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((item) => {
    const tag = (item ?? {}) as Partial<LibraryTagDto>;
    return typeof tag.id === "number" && typeof tag.name === "string"
      ? [
          {
            id: tag.id,
            name: tag.name,
            entry_count: typeof tag.entry_count === "number" ? tag.entry_count : 0,
          },
        ]
      : [];
  });
}

function normalizeGroups(value: unknown): LibraryGroupDto[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((item) => {
    const group = (item ?? {}) as Partial<LibraryGroupDto>;
    return typeof group.id === "number" && typeof group.name === "string"
      ? [
          {
            id: group.id,
            name: group.name,
            entry_count: typeof group.entry_count === "number" ? group.entry_count : 0,
          },
        ]
      : [];
  });
}

function normalizeOrganize(value: unknown): LibraryEntryOrganizeDto[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((item) => {
    const entry = (item ?? {}) as Partial<LibraryEntryOrganizeDto>;
    const key = normalizeKey(entry);
    return key === null
      ? []
      : [
          {
            ...key,
            tags: Array.isArray(entry.tags) ? entry.tags.filter((t) => typeof t === "string") : [],
            groups: Array.isArray(entry.groups)
              ? entry.groups.filter((g) => typeof g === "number")
              : [],
          },
        ];
  });
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/** Every tag with its live entry count (the filter chips, the manager). */
export async function listLibraryTags(): Promise<LibraryTagDto[]> {
  try {
    return normalizeTags(await invoke<unknown>("list_library_tags"));
  } catch {
    // A failed listing leaves the chips empty — organizing stays
    // available and the next refresh retries.
    return [];
  }
}

/** Every group with its live member count (the sidebar). */
export async function listLibraryGroups(): Promise<LibraryGroupDto[]> {
  try {
    return normalizeGroups(await invoke<unknown>("list_library_groups"));
  } catch {
    return [];
  }
}

/** The tags and groups of the listed entries — any keys, loaded or not. */
export async function describeLibraryEntries(
  entries: LibraryEntryKey[],
): Promise<LibraryEntryOrganizeDto[]> {
  return normalizeOrganize(
    await invoke<unknown>("describe_library_entries", { entries: entries.map(toWireKey) }),
  );
}

/** Puts the tag `name` on every listed entry (the tag is created on first use). */
export async function tagLibraryEntries(
  name: string,
  entries: LibraryEntryKey[],
): Promise<LibraryTagDto> {
  return (
    normalizeTags([
      await invoke<unknown>("tag_library_entries", { name, entries: entries.map(toWireKey) }),
    ])[0] ?? { id: 0, name, entry_count: 0 }
  );
}

/** Takes the tag off every listed entry. */
export async function untagLibraryEntries(
  tagId: number,
  entries: LibraryEntryKey[],
): Promise<void> {
  await invoke("untag_library_entries", { tagId, entries: entries.map(toWireKey) });
}

/** Renames the tag; the entries carrying it keep it under the new name. */
export async function renameLibraryTag(tagId: number, newName: string): Promise<LibraryTagDto> {
  return normalizeTags([await invoke<unknown>("rename_library_tag", { tagId, newName })])[0]!;
}

/** Deletes the tag and every assignment of it; entries and files stay. */
export async function deleteLibraryTag(tagId: number): Promise<void> {
  await invoke("delete_library_tag", { tagId });
}

/** Creates an empty group. */
export async function createLibraryGroup(name: string): Promise<LibraryGroupDto> {
  return normalizeGroups([await invoke<unknown>("create_library_group", { name })])[0]!;
}

/** Renames the group; membership follows the group id. */
export async function renameLibraryGroup(
  groupId: number,
  newName: string,
): Promise<LibraryGroupDto> {
  return normalizeGroups([await invoke<unknown>("rename_library_group", { groupId, newName })])[0]!;
}

/** Deletes the group and its membership rows; every entry and file stays. */
export async function deleteLibraryGroup(groupId: number): Promise<void> {
  await invoke("delete_library_group", { groupId });
}

/** Adds every listed entry to the group. */
export async function addLibraryEntriesToGroup(
  groupId: number,
  entries: LibraryEntryKey[],
): Promise<LibraryGroupDto> {
  return normalizeGroups([
    await invoke<unknown>("add_library_entries_to_group", {
      groupId,
      entries: entries.map(toWireKey),
    }),
  ])[0]!;
}

/** Takes every listed entry out of the group (the group itself stays). */
export async function removeLibraryEntriesFromGroup(
  groupId: number,
  entries: LibraryEntryKey[],
): Promise<LibraryGroupDto> {
  return normalizeGroups([
    await invoke<unknown>("remove_library_entries_from_group", {
      groupId,
      entries: entries.map(toWireKey),
    }),
  ])[0]!;
}

/** Every entry key matching the browse query — the "select every match"
 * source; the same filters the grid is showing. */
export async function queryLibraryKeys(query: LibraryQueryDto): Promise<LibraryEntryKey[]> {
  const keys = await invoke<unknown>("query_library_keys", { query });
  return Array.isArray(keys)
    ? keys.map(normalizeKey).filter((key): key is LibraryEntryKey => key !== null)
    : [];
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/**
 * The stable organize error codes → locale keys (the Rust
 * `OrganizeError::code` mirror). The backend is the authority on every
 * refusal — the UI never pre-decides a duplicate name or a stale entry,
 * so the copy below is reachable exactly when the engine refused. An
 * unknown code (and the storage bucket) falls back to the generic
 * failure copy.
 */
const ORGANIZE_ERROR_KEYS = {
  entry_not_found: "library.organize.errors.entry_not_found",
  tag_not_found: "library.organize.errors.tag_not_found",
  group_not_found: "library.organize.errors.group_not_found",
  empty_selection: "library.organize.errors.empty_selection",
  name_empty: "library.organize.errors.name_empty",
  name_taken: "library.organize.errors.name_taken",
  name_too_long: "library.organize.errors.name_too_long",
  name_invalid: "library.organize.errors.name_invalid",
  disk_error: "library.organize.errors.failed",
  unknown: "library.organize.errors.failed",
} as const;

/** The locale key of an organize refusal's stable code. */
export function organizeErrorKey(
  code: string,
): (typeof ORGANIZE_ERROR_KEYS)[keyof typeof ORGANIZE_ERROR_KEYS] {
  return (
    ORGANIZE_ERROR_KEYS[code as keyof typeof ORGANIZE_ERROR_KEYS] ??
    "library.organize.errors.failed"
  );
}

/** A command's failure as its stable code (the reducer's `errorCode`). */
export function organizeErrorCode(error: unknown): string {
  const command = toCommandError(error);
  return command.code === "unknown" ? "disk_error" : command.code;
}

/** The wire shape of an entry key (the Rust `EntryKey` serde names). */
function toWireKey(key: LibraryEntryKey): LibraryEntryKey {
  return { platform: key.platform, work_id: key.work_id };
}
