import { invoke } from "@tauri-apps/api/core";

import { toCommandError } from "@/lib/acquisition";

/**
 * The J6 recovery bindings (T 3.9 / FR-LB-06 + FR-LB-08): typed
 * wrappers over the recovery IPC — the restore offer detection, the
 * manifest import, the library verify, and the report page's disposal
 * actions, plus the two settings helpers the dialogs read/write (the
 * T 2.5 `redownload_missing` switch and the fresh-start dismissal).
 *
 * Mirrors the module-per-concern pattern of `src/lib/library.ts`: the
 * DTOs mirror the Rust serde shapes field for field
 * (`ui::recovery` / `storage::import` / `storage::verify`).
 */

// ---------------------------------------------------------------------------
// DTOs (Rust serde mirrors)
// ---------------------------------------------------------------------------

/** The J6 step 1 answer: whether the restore / fresh-start fork should show. */
export interface RestoreOffer {
  available: boolean;
  /** The detected manifest's absolute path, when one exists. */
  manifest_path: string | null;
}

/** One file of the import report's missing list (J6 step 3's missing list). */
export interface MissingFileDto {
  platform: string;
  work_id: string;
  author_name: string;
  path: string;
}

/** One import run's answer (J6 step 3's restore report). */
export interface ImportReport {
  manifest_path: string;
  imported: number;
  skipped: number;
  /** 1-based line numbers that could not become an entry (J6-E). */
  bad_lines: number[];
  matched_files: number;
  missing_files: MissingFileDto[];
}

/** One entry with missing files (FR-LB-08's missing: recorded, no file). */
export interface MissingEntryDto {
  platform: string;
  work_id: string;
  author_name: string;
  files: string[];
}

/** One recorded file whose disk size disagrees (the reportable size difference). */
export interface SizeMismatchDto {
  platform: string;
  work_id: string;
  path: string;
  listed: number;
  found: number;
}

/** One orphan group (file present, no record) — the disposal action's unit. */
export interface OrphanWorkDto {
  directory: string;
  files: string[];
}

/** One verify run's answer (the verify report). */
export interface VerifyReport {
  entries_checked: number;
  files_checked: number;
  missing: MissingEntryDto[];
  size_mismatches: SizeMismatchDto[];
  orphans: OrphanWorkDto[];
}

/** The redownload action's answer: the switch's state after the write. */
export interface RedownloadOutcome {
  enabled: boolean;
}

/** The register-orphan action's outcome (register_work's stable code). */
export type OrphanOutcome = "created" | "skipped" | "conflict";

// ---------------------------------------------------------------------------
// Settings keys (Rust consts mirrored for the dialog helpers)
// ---------------------------------------------------------------------------

/** The T 2.5 fetch-boundary fork's setting key (`options::setting_keys`). */
export const REDOWNLOAD_MISSING_KEY = "download.redownload_missing";

/** The welcome fork's fresh-start marker (`ui::recovery`). */
export const RESTORE_DISMISSED_KEY = "library.restore_dismissed";

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

// ---------------------------------------------------------------------------
// Normalizers (defensive against serde drift — never throw on missing fields)
// ---------------------------------------------------------------------------

/** A missing or malformed list reads as empty. */
function list(value: unknown): unknown[] {
  return Array.isArray(value) ? value : [];
}

/** A string field; anything else reads as empty. */
function text(value: unknown): string {
  return typeof value === "string" ? value : "";
}

/** A byte count; anything else reads as 0. */
function bytes(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : 0;
}

/** Normalizes one missing-entry row. */
function normalizeMissing(value: unknown): MissingEntryDto {
  const entry = (value ?? {}) as Partial<MissingEntryDto>;
  return {
    platform: text(entry.platform),
    work_id: text(entry.work_id),
    author_name: text(entry.author_name),
    files: list(entry.files).filter((file): file is string => typeof file === "string"),
  };
}

/** Normalizes one size-mismatch row. */
function normalizeMismatch(value: unknown): SizeMismatchDto {
  const mismatch = (value ?? {}) as Partial<SizeMismatchDto>;
  return {
    platform: text(mismatch.platform),
    work_id: text(mismatch.work_id),
    path: text(mismatch.path),
    listed: bytes(mismatch.listed),
    found: bytes(mismatch.found),
  };
}

/** Normalizes one orphan group. */
function normalizeOrphan(value: unknown): OrphanWorkDto {
  const orphan = (value ?? {}) as Partial<OrphanWorkDto>;
  return {
    directory: text(orphan.directory),
    files: list(orphan.files).filter((file): file is string => typeof file === "string"),
  };
}

/** Whether a missing-entry row names a work at all. */
function identifiable(entry: { platform: string; work_id: string }): boolean {
  return entry.platform !== "" || entry.work_id !== "";
}

/**
 * Normalizes a raw verify report. The dialog renders the three lists
 * directly, so a report that arrives without them (a truncated payload,
 * a schema drift) must read as "nothing to report" for that list rather
 * than crash the report page.
 */
export function normalizeVerifyReport(value: unknown): VerifyReport {
  const report = (value ?? {}) as Partial<VerifyReport>;
  return {
    entries_checked: bytes(report.entries_checked),
    files_checked: bytes(report.files_checked),
    // A row without any identity (a null or an empty object in the
    // list) is dropped: it names nothing the user could act on.
    missing: list(report.missing).map(normalizeMissing).filter(identifiable),
    size_mismatches: list(report.size_mismatches).map(normalizeMismatch),
    orphans: list(report.orphans)
      .map(normalizeOrphan)
      .filter((group) => group.directory !== ""),
  };
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/**
 * Detects the restore offer (J6 step 1): the library root holds a
 * manifest AND the library is empty AND the fresh-start marker is
 * unset. The browser-preview answer is "nothing to offer".
 */
export async function detectRestoreOffer(): Promise<RestoreOffer> {
  if (!hasTauriBridge()) return { available: false, manifest_path: null };
  try {
    return await invoke<RestoreOffer>("detect_restore_offer");
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Imports one manifest into the library's SQLite (J6 step 2:
 * parse → idempotent import → file check). `manifestPath: null` imports the
 * library root's own manifest — the file the detection step found.
 */
export async function importManifest(manifestPath: string | null): Promise<ImportReport> {
  if (!hasTauriBridge()) {
    return {
      manifest_path: "",
      imported: 0,
      skipped: 0,
      bad_lines: [],
      matched_files: 0,
      missing_files: [],
    };
  }
  try {
    return await invoke<ImportReport>("import_manifest", { manifestPath });
  } catch (error) {
    throw toCommandError(error);
  }
}

/** Runs the reconcile pass (FR-LB-08: the verify report's data). */
export async function verifyLibrary(): Promise<VerifyReport> {
  if (!hasTauriBridge()) {
    return {
      entries_checked: 0,
      files_checked: 0,
      missing: [],
      size_mismatches: [],
      orphans: [],
    };
  }
  try {
    return normalizeVerifyReport(await invoke<unknown>("verify_library"));
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * The report page's redownload-missing disposal: enables the T 2.5
 * `redownload_missing` fork — the missing works re-collect at the next
 * task execution covering them (the documented mechanism; the report
 * page itself never fires a download).
 */
export async function redownloadMissing(): Promise<RedownloadOutcome> {
  if (!hasTauriBridge()) return { enabled: true };
  try {
    return await invoke<RedownloadOutcome>("redownload_missing");
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * The report page's register-orphan disposal: registers one orphan work
 * directory as a library entry through the real registration path.
 */
export async function registerOrphan(directory: string): Promise<OrphanOutcome> {
  if (!hasTauriBridge()) return "skipped";
  try {
    return await invoke<OrphanOutcome>("register_orphan", { directory });
  } catch (error) {
    throw toCommandError(error);
  }
}

/**
 * Reads the persisted `redownload_missing` switch (the report page's
 * initial state); `false` when unset — the documented default. The
 * browser-preview and read-failure answers keep the default (the
 * settings module's warn-not-throw policy).
 */
export async function getRedownloadMissing(): Promise<boolean> {
  if (!hasTauriBridge()) return false;
  try {
    const stored = await invoke<boolean | null>("get_setting_bool", {
      key: REDOWNLOAD_MISSING_KEY,
    });
    return stored ?? false;
  } catch (error) {
    console.warn("recovery: could not read the redownload_missing setting", error);
    return false;
  }
}

/**
 * Persists the `redownload_missing` switch (the report page's toggle —
 * the same row the settings surface owns). Warn-not-throw, like every
 * settings write from the UI.
 */
export async function setRedownloadMissing(value: boolean): Promise<void> {
  if (!hasTauriBridge()) return;
  try {
    await invoke("set_setting_bool", { key: REDOWNLOAD_MISSING_KEY, value });
  } catch (error) {
    console.warn("recovery: could not persist the redownload_missing setting", error);
  }
}

/**
 * Persists the welcome fork's fresh-start marker (J6 step 1: the choice
 * that keeps the still-empty library from re-offering on the next
 * launch). Warn-not-throw.
 */
export async function dismissRestoreFork(): Promise<void> {
  if (!hasTauriBridge()) return;
  try {
    await invoke("set_setting_bool", { key: RESTORE_DISMISSED_KEY, value: true });
  } catch (error) {
    console.warn("recovery: could not persist the fresh-start choice", error);
  }
}
