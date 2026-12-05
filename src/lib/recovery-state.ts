import type { ImportReport, RestoreOffer, VerifyReport } from "@/lib/recovery";

/**
 * The recovery surfaces' pure state machines (T 3.9, the
 * `journey-state` / `library-browse-state` pattern): the J6 restore
 * flow (offer → import → report) and the FR-LB-08 verify flow
 * (verify → report → disposal). The dialogs are thin wiring — IPC in,
 * events out; every behavior is pinned here as events in → state out.
 */

// ---------------------------------------------------------------------------
// The restore flow (J6 steps 1–4)
// ---------------------------------------------------------------------------

/** The restore dialog's phases. */
export type RestorePhase = "hidden" | "offer" | "importing" | "report" | "error";

/** The restore dialog's state. */
export interface RestoreState {
  phase: RestorePhase;
  /** The detection answer behind the welcome fork (J6 step 1). */
  offer: RestoreOffer | null;
  /** The import run's answer (J6 step 3's restore report). */
  report: ImportReport | null;
  /** The import failure's stable code (the inline error copy). */
  errorCode: string | null;
  /** The report page's redownload_missing switch state. */
  redownload: boolean;
  /** Whether the switch's initial read has landed (FB-03: the switch
   * renders its persisted state, not the default, once loaded). */
  redownloadLoaded: boolean;
}

/** The restore dialog's events. */
export type RestoreEvent =
  /** The detection answered: the welcome fork presents (J6 step 1). */
  | { type: "offer-shown"; offer: RestoreOffer }
  /** Restore chosen (the fork's button or the empty-state entry): the
   * import starts (J6 step 2). */
  | { type: "restore-started" }
  /** The import landed (J6 step 3: the report). */
  | { type: "import-resolved"; report: ImportReport }
  /** The import failed (J6-E's surface for a missing/unreadable
   * manifest and disk errors). */
  | { type: "import-failed"; code: string }
  /** Fresh start chosen: the fork closes (the dismissal write is the
   * parent's side effect). */
  | { type: "fresh-started" }
  /** The switch's persisted value landed. */
  | { type: "redownload-loaded"; value: boolean }
  /** The user toggled the switch (the write is the parent's). */
  | { type: "redownload-toggled"; value: boolean }
  /** The dialog closed (J6 step 4: done / dismiss). */
  | { type: "closed" };

/** The initial state: nothing showing. */
export function initialRestoreState(): RestoreState {
  return {
    phase: "hidden",
    offer: null,
    report: null,
    errorCode: null,
    redownload: false,
    redownloadLoaded: false,
  };
}

/** Applies one restore event. Pure: same state + event → same result. */
export function restoreReducer(state: RestoreState, event: RestoreEvent): RestoreState {
  switch (event.type) {
    case "offer-shown":
      // The machine owns the gate: a non-available detection (no
      // manifest, a non-empty library, or the dismissed marker) never
      // presents the fork, whatever the wiring sent.
      if (!event.offer.available) return state;
      return { ...state, phase: "offer", offer: event.offer, errorCode: null };
    case "restore-started":
      return { ...state, phase: "importing", errorCode: null };
    case "import-resolved":
      return { ...state, phase: "report", report: event.report, errorCode: null };
    case "import-failed":
      return { ...state, phase: "error", errorCode: event.code };
    case "fresh-started":
      return { ...initialRestoreState(), redownloadLoaded: state.redownloadLoaded };
    case "redownload-loaded":
      return { ...state, redownload: event.value, redownloadLoaded: true };
    case "redownload-toggled":
      return { ...state, redownload: event.value };
    case "closed":
      // A closed dialog resets: the next open re-detects (the offer's
      // availability may have changed — an import, a registration).
      return initialRestoreState();
  }
}

// ---------------------------------------------------------------------------
// The verify flow (FR-LB-08)
// ---------------------------------------------------------------------------

/** The verify dialog's phases. */
export type VerifyPhase = "hidden" | "verifying" | "report" | "error";

/** The verify dialog's state. */
export interface VerifyState {
  phase: VerifyPhase;
  /** The reconcile answer (the verify report). */
  report: VerifyReport | null;
  /** A failed verify's stable code (the inline error copy). */
  errorCode: string | null;
  /** Whether the redownload-missing action has run (its notice stays until the
   * next re-verify — the works re-collect at the next task execution,
   * so the report's rows persist by design). */
  redownloadDone: boolean;
  /** The orphan directories already registered (the done rows). */
  registeredDirs: string[];
  /** The directory whose registration is in flight (the busy row). */
  registering: string | null;
  /** Whether the batch registration runs (register-all busy). */
  registerAllBusy: boolean;
  /** The last disposal action's failure code, inline. */
  actionErrorCode: string | null;
}

/** The verify dialog's events. */
export type VerifyEvent =
  /** The verify started (the toolbar button or the re-verify button). */
  | { type: "verify-started" }
  /** The reconcile landed. */
  | { type: "verify-resolved"; report: VerifyReport }
  /** The reconcile failed. */
  | { type: "verify-failed"; code: string }
  /** The redownload switch write landed. */
  | { type: "redownload-resolved" }
  /** One orphan's registration started. */
  | { type: "orphan-register-started"; directory: string }
  /** One orphan's registration landed (any outcome — the row is done). */
  | { type: "orphan-register-resolved"; directory: string }
  /** One orphan's registration failed. */
  | { type: "orphan-register-failed"; directory: string; code: string }
  /** The batch registration started / finished. */
  | { type: "register-all-started" }
  | { type: "register-all-resolved" }
  /** Ignore / close: the report closes, nothing changes (the UI-only
   * disposal). */
  | { type: "closed" };

/** The initial state: nothing showing. */
export function initialVerifyState(): VerifyState {
  return {
    phase: "hidden",
    report: null,
    errorCode: null,
    redownloadDone: false,
    registeredDirs: [],
    registering: null,
    registerAllBusy: false,
    actionErrorCode: null,
  };
}

/** Applies one verify event. Pure: same state + event → same result. */
export function verifyReducer(state: VerifyState, event: VerifyEvent): VerifyState {
  switch (event.type) {
    case "verify-started":
      return {
        ...initialVerifyState(),
        phase: "verifying",
        // The switch notice survives a re-verify: redownload's semantics are
        // "on until the works re-collect", not "per report".
        redownloadDone: state.redownloadDone,
      };
    case "verify-resolved":
      return { ...state, phase: "report", report: event.report, errorCode: null };
    case "verify-failed":
      return { ...state, phase: "error", errorCode: event.code };
    case "redownload-resolved":
      return { ...state, redownloadDone: true, actionErrorCode: null };
    case "orphan-register-started":
      return { ...state, registering: event.directory, actionErrorCode: null };
    case "orphan-register-resolved":
      return {
        ...state,
        registering: null,
        registeredDirs: state.registeredDirs.includes(event.directory)
          ? state.registeredDirs
          : [...state.registeredDirs, event.directory],
      };
    case "orphan-register-failed":
      return { ...state, registering: null, actionErrorCode: event.code };
    case "register-all-started":
      return { ...state, registerAllBusy: true, actionErrorCode: null };
    case "register-all-resolved":
      return { ...state, registerAllBusy: false };
    case "closed":
      return initialVerifyState();
  }
}

// ---------------------------------------------------------------------------
// Derived helpers (the dialog's render decisions)
// ---------------------------------------------------------------------------

/** The orphan groups not yet registered (the actionable rows). */
export function pendingOrphans(state: VerifyState): string[] {
  if (state.report === null) return [];
  return state.report.orphans
    .map((orphan) => orphan.directory)
    .filter((directory) => !state.registeredDirs.includes(directory));
}
