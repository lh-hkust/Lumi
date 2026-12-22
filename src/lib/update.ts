import { invoke } from "@tauri-apps/api/core";

import { shellCapabilities } from "@/lib/shell-capabilities";

/**
 * The update lane's typed bindings (T 4.5 / FR-SH-06): the IPC surface
 * `ui::update` exposes — the manifest check, the background download, the
 * confirmed install — plus the normalizers that keep a hostile payload
 * from reaching the UI as truth (the activation module's pattern).
 *
 * Every function answers a value instead of throwing: a failed step is
 * a state the banner renders, never an unhandled rejection.
 *
 * T 6.3 (FR-MD-03-A2): every step consults the shell's capability
 * declaration before it invokes — a build whose updater lane was not
 * assembled (the mobile shell; the command is `cfg(desktop)`-gated,
 * T 6.2) never sends the call, answering the same quiet states a
 * browser preview does. The desktop build's all-capable declaration
 * keeps its calls exactly as they were.
 */

/** The check's quiet statuses (a state, not an error). */
export const UPDATE_CHECK_STATUSES = ["available", "up_to_date", "no_channel"] as const;

export type UpdateCheckStatus = (typeof UPDATE_CHECK_STATUSES)[number];

/** The check's answer: a status plus, when an update is available, the version and notes. */
export interface UpdateCheck {
  status: UpdateCheckStatus;
  version: string | null;
  notes: string | null;
}

/** The check's answer for every non-available status. */
export const NO_UPDATE: UpdateCheck = Object.freeze({
  status: "up_to_date",
  version: null,
  notes: null,
}) as UpdateCheck;

/** The stable refusal codes of the update commands (`errors.*` suffixes). */
export const UPDATE_ERROR_CODES = [
  "update_no_channel",
  "update_check_failed",
  "update_bad_signature",
  "update_download_failed",
  "update_not_downloaded",
  "update_debug_install",
  "update_jobs_active",
] as const;

export type UpdateErrorCode = (typeof UPDATE_ERROR_CODES)[number];

function isUpdateErrorCode(value: unknown): value is UpdateErrorCode {
  return typeof value === "string" && (UPDATE_ERROR_CODES as readonly string[]).includes(value);
}

export function isUpdateCheckStatus(value: unknown): value is UpdateCheckStatus {
  return (
    typeof value === "string" && (UPDATE_CHECK_STATUSES as readonly string[]).includes(value)
  );
}

/**
 * Normalizes one check payload. Hostile inputs — a non-object, an
 * unknown status, wrong-typed fields — collapse to the up-to-date
 * answer: the banner then says nothing rather than claiming an update
 * it could not read (an `available` whose version is not a string is
 * not an answer either — a version-less announcement is not a claim).
 */
export function normalizeUpdateCheck(value: unknown): UpdateCheck {
  if (typeof value !== "object" || value === null) return NO_UPDATE;
  const candidate = value as { status?: unknown; version?: unknown; notes?: unknown };
  if (!isUpdateCheckStatus(candidate.status)) return NO_UPDATE;
  if (candidate.status === "available") {
    if (typeof candidate.version !== "string") return NO_UPDATE;
    return {
      status: candidate.status,
      version: candidate.version,
      notes: typeof candidate.notes === "string" ? candidate.notes : null,
    };
  }
  return NO_UPDATE;
}

/** One step's outcome: the value, or the refusal's stable code. */
export type StepOutcome<T> = { ok: true; value: T } | { ok: false; code: UpdateErrorCode | "unknown" };

function refusalCode(error: unknown): UpdateErrorCode | "unknown" {
  const code = (error as { code?: unknown } | null)?.code;
  return isUpdateErrorCode(code) ? code : "unknown";
}

/** True when running inside the Tauri shell (IPC bridge present). */
function hasTauriBridge(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/**
 * Checks the build's channel for a newer release (FR-SH-06-A1). Never
 * rejects: outside the shell, on an IPC failure, or on an unusable
 * payload the answer is the up-to-date state: the update lane is
 * strictly non-blocking.
 */
export async function checkForUpdates(): Promise<UpdateCheck> {
  if (!hasTauriBridge()) return NO_UPDATE;
  // T 6.3: no updater lane, no call — the up-to-date answer (the banner
  // stays quiet, the same state an unreachable channel produces).
  if (!(await shellCapabilities()).updater) return NO_UPDATE;
  try {
    return normalizeUpdateCheck(await invoke<unknown>("check_for_updates"));
  } catch (error) {
    console.warn("update: the check failed", error);
    return NO_UPDATE;
  }
}

/** The downloaded-and-verified package's summary. */
export interface UpdateDownload {
  version: string;
  size: number;
}

/**
 * Downloads and verifies the offered update — the background download
 * (started from the user's click; never auto-initiated). A failed verification (or any download failure) arrives
 * as its stable code; nothing is then held for install.
 */
export async function downloadUpdate(): Promise<StepOutcome<UpdateDownload>> {
  if (!hasTauriBridge()) return { ok: false, code: "update_check_failed" };
  if (!(await shellCapabilities()).updater) return { ok: false, code: "update_no_channel" };
  try {
    const value = await invoke<unknown>("download_update");
    const candidate = value as { version?: unknown; size?: unknown } | null;
    if (
      typeof candidate === "object" &&
      candidate !== null &&
      typeof candidate.version === "string" &&
      typeof candidate.size === "number"
    ) {
      return { ok: true, value: { version: candidate.version, size: candidate.size } };
    }
    return { ok: false, code: "unknown" };
  } catch (error) {
    return { ok: false, code: refusalCode(error) };
  }
}

/**
 * Installs the downloaded-and-verified update. `force` is the
 * confirmation the banner collected when collecting jobs were in flight
 * (the jobs-active confirmation). On Windows a successful install exits the app —
 * the command's return is the refusal path's alone.
 */
export async function installUpdate(force: boolean): Promise<StepOutcome<null>> {
  if (!hasTauriBridge()) return { ok: false, code: "update_not_downloaded" };
  if (!(await shellCapabilities()).updater) return { ok: false, code: "update_not_downloaded" };
  try {
    await invoke("install_update", { force });
    return { ok: true, value: null };
  } catch (error) {
    return { ok: false, code: refusalCode(error) };
  }
}
