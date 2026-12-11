import { invoke } from "@tauri-apps/api/core";

import { toCommandError } from "@/lib/acquisition";
import type { LibraryEntryKey } from "@/lib/library-organize";

/**
 * Library cleanup bindings (T 4.8 / FR-LB-09): typed wrappers over the
 * cleanup IPC — removing library entries (single or batch, the files
 * optional) and deleting an orphan group's unregistered files.
 *
 * Mirrors `src/lib/library-organize.ts`'s module-per-concern shape: pages
 * import typed functions and domain shapes, never raw `invoke` calls. The
 * DTOs mirror the Rust serde shapes field for field (`ui::cleanup` /
 * `storage::cleanup`).
 *
 * Removing an entry keeps the Manifest history (the work can come back by
 * re-importing the same Manifest); whether its files go with it is the
 * caller's explicit choice — off by default, the spec's "keep files".
 */

// ---------------------------------------------------------------------------
// DTOs (Rust serde mirrors)
// ---------------------------------------------------------------------------

/** The answer of one entry removal. */
export interface CleanupOutcome {
  /** Library entries removed. */
  removed: number;
  /** Tag and group assignments removed with them. */
  links_removed: number;
  /** Files deleted from disk (`0` when the files were kept). */
  files_deleted: number;
}

/** The answer of one orphan deletion. */
export interface OrphanDeletion {
  /** Unregistered files deleted from disk. */
  files_deleted: number;
}

// ---------------------------------------------------------------------------
// Normalizers (defensive against serde drift — never throw on missing fields)
// ---------------------------------------------------------------------------

function count(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : 0;
}

/** Normalizes a raw removal outcome; a missing count reads as `0`. */
export function normalizeCleanupOutcome(value: unknown): CleanupOutcome {
  const outcome = (value ?? {}) as Partial<CleanupOutcome>;
  return {
    removed: count(outcome.removed),
    links_removed: count(outcome.links_removed),
    files_deleted: count(outcome.files_deleted),
  };
}

/** Normalizes a raw orphan deletion; a missing count reads as `0`. */
export function normalizeOrphanDeletion(value: unknown): OrphanDeletion {
  const deletion = (value ?? {}) as Partial<OrphanDeletion>;
  return { files_deleted: count(deletion.files_deleted) };
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/**
 * Removes library entries in one transaction — single or batch — with
 * their tag / group assignments. `deleteFiles` decides whether their
 * files go with them (the default in the UI is to keep them). A stale
 * key refuses the whole call; nothing is removed partially.
 */
export async function removeLibraryEntries(
  entries: LibraryEntryKey[],
  deleteFiles: boolean,
): Promise<CleanupOutcome> {
  return normalizeCleanupOutcome(
    await invoke<unknown>("remove_library_entries", {
      entries: entries.map((key) => ({ platform: key.platform, work_id: key.work_id })),
      deleteFiles,
    }),
  );
}

/**
 * Deletes the unregistered files of one orphan directory (the verify
 * report's `directory`) — never a recorded file, a `.part` file, or the
 * Manifest.
 */
export async function deleteLibraryOrphan(directory: string): Promise<OrphanDeletion> {
  return normalizeOrphanDeletion(await invoke<unknown>("delete_library_orphan", { directory }));
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

/** The stable cleanup error codes → locale keys (the Rust
 * `CleanupError::code` mirror). The backend is the authority on every
 * refusal; an unknown code falls back to the generic failure copy. */
const CLEANUP_ERROR_KEYS = {
  entry_not_found: "library.cleanup.errors.entry_not_found",
  empty_selection: "library.cleanup.errors.empty_selection",
  file_locked: "library.cleanup.errors.file_locked",
  orphan_invalid: "library.cleanup.errors.orphan_invalid",
  disk_error: "library.cleanup.errors.failed",
  unknown: "library.cleanup.errors.failed",
} as const;

/** The locale key of a cleanup refusal's stable code. */
export function cleanupErrorKey(
  code: string,
): (typeof CLEANUP_ERROR_KEYS)[keyof typeof CLEANUP_ERROR_KEYS] {
  return (
    CLEANUP_ERROR_KEYS[code as keyof typeof CLEANUP_ERROR_KEYS] ?? "library.cleanup.errors.failed"
  );
}

/** A command's failure as its stable code (the reducer's `errorCode`). */
export function cleanupErrorCode(error: unknown): string {
  const command = toCommandError(error);
  return command.code === "unknown" ? "disk_error" : command.code;
}
