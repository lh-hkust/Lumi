/**
 * The following-selection dialog's state machine (T 3.5 / FR-DL-07 —
 * L3-testable core): the J7 selection flow's own surface — the paged
 * author grid (paged pull + incremental loading), the local search filter, the checked set,
 * the login-expiry banner, and the create action's busy face.
 *
 * Extracted from the page on purpose (the phase's test strategy, the
 * `accounts-state` pattern): every transition is a pure function of
 * events, so the scenario matrix — J7 steps 1–4, the A2/J7-E lane
 * (the second page's login failure keeping the loaded set), the
 * search filter, the load-more walk, the FB-03 create — runs headless
 * in vitest (`src/lib/following-state.test.ts`) while the page stays
 * a thin event-wiring shell (IPC in, events out). The reducer owns no
 * I/O.
 *
 * J7-E's core rule lives here: a pull failure whose code is
 * `login_expired` **keeps every loaded author** (the loaded data is kept — no
 * white screen, no cleared grid), stops the paging walk, and raises
 * the banner; the selection set survives it too (the expansion needs
 * no session — the tasks it creates are public author listings).
 */

import type { FollowedAuthor } from "@/lib/acquisition";

// ---------------------------------------------------------------------------
// The state
// ---------------------------------------------------------------------------

/** The dialog's whole state (one dialog at a time, one account's
 * following list). */
export interface FollowingSelectionState {
  /** The account whose following list is paged (the pull context —
   * also the re-login banner's target). `null` when closed. */
  accountId: string | null;
  /** The account's label (the banner's copy + the toast context). */
  accountLabel: string | null;
  /** Every author loaded so far, in arrival order (J7 steps 1–2 —
   * never cleared by a failure; the E lane keeps them). */
  authors: FollowedAuthor[];
  /** The continuation cursor for the next pull; `null` = the walk
   * ended (or was never started). */
  cursor: string | null;
  /** Whether the initial (first) page is in flight — the FB-02
   * skeleton's own flag (a grid with no authors + loading). */
  opening: boolean;
  /** Whether a later page is in flight — the load-more face (spinner
   * row, the button busy). */
  loadingMore: boolean;
  /** The local search filter over the loaded set (J7 step 2: search). */
  search: string;
  /** The checked set: checked author ids (J7 step 3). Kept across search
   * edits and pull failures. */
  selected: ReadonlySet<string>;
  /** The J7-E banner: a pull failed with `login_expired`. The loaded
   * set stays; the walk stops; the re-login entry offers recovery. */
  loginExpired: boolean;
  /** A non-login pull failure's stable code, when the last pull
   * failed otherwise (network family — inline, retryable by the
   * load-more button). */
  loadError: string | null;
  /** The create action's FB-03 busy face. */
  creating: boolean;
  /** The create's refusal code, inline above the bar. */
  createError: string | null;
}

/** The initial state (closed — no account paged yet). */
export function initialFollowingState(): FollowingSelectionState {
  return {
    accountId: null,
    accountLabel: null,
    authors: [],
    cursor: null,
    opening: false,
    loadingMore: false,
    search: "",
    selected: new Set<string>(),
    loginExpired: false,
    loadError: null,
    creating: false,
    createError: null,
  };
}

// ---------------------------------------------------------------------------
// The events
// ---------------------------------------------------------------------------

/** One dialog event: IPC answers and user actions, in. */
export type FollowingEvent =
  /** J7 step 1: the dialog opened on an account — the first pull
   * starts (the entry's own active gate already ran on the card). */
  | { type: "dialog_opened"; account_id: string; account_label: string }
  /** A pull answered: the page's authors appended, the cursor set. */
  | {
      type: "page_loaded";
      authors: FollowedAuthor[];
      next_cursor: string | null;
    }
  /** A pull failed. `login_expired` raises the J7-E banner and keeps
   * everything; other codes land inline (the load-more retry). */
  | { type: "page_failed"; code: string }
  /** T U.11 — the error card's retry clicked: the last failure's face
   * clears and the first-page pull restarts (the page's own IPC walk;
   * the event carries no cursor — a retry always re-pulls page 1). */
  | { type: "retry_started" }
  /** J7 step 2: the search box changed (local filter). */
  | { type: "search_changed"; value: string }
  /** A load-more pull started (the button's own busy face). */
  | { type: "load_more_started" }
  /** J7 step 3: an author card's checkbox toggled. */
  | { type: "author_toggled"; author_id: string }
  /** J7 step 4: the create action started (FB-03). */
  | { type: "create_started" }
  /** The create answered: N tasks started — the dialog closes (the
   * page navigates to the task center and toasts). */
  | { type: "create_succeeded"; count: number }
  /** The create refused: the code lands inline, the bar un-busies. */
  | { type: "create_failed"; code: string }
  /** The re-login entry clicked: the banner's busy note (the window's
   * own end events refresh the account list; the banner stays until
   * a pull succeeds after recovery). */
  | { type: "relogin_started" }
  /** The dialog closed — the whole state resets. */
  | { type: "dialog_closed" };

// ---------------------------------------------------------------------------
// The reducer
// ---------------------------------------------------------------------------

/** The stable code the login-expiry lane answers (the engine's
 * `AccountLoginExpired` and the adapter's `LoginExpired` share it). */
export const LOGIN_EXPIRED_CODE = "login_expired";

/** The pure transition: one event in, one state out. */
export function followingReducer(
  state: FollowingSelectionState,
  event: FollowingEvent,
): FollowingSelectionState {
  switch (event.type) {
    case "dialog_opened":
      // The fresh walk: any prior state resets (a re-open re-pulls
      // from page 1).
      return {
        ...initialFollowingState(),
        accountId: event.account_id,
        accountLabel: event.account_label,
        opening: true,
      };

    case "page_loaded": {
      // A page lands: append (incremental loading — the loaded set only grows,
      // including past a banner: a recovered session can keep paging
      // if the user re-logins and the walk continues).
      const authors = [...state.authors, ...event.authors];
      // De-dup by author id (a defensive merge — the platform's own
      // listing should not repeat, but the walk tolerates it).
      const seen = new Set<string>();
      const merged = authors.filter((author) => {
        const id = author.profile.author_id;
        if (seen.has(id)) return false;
        seen.add(id);
        return true;
      });
      return {
        ...state,
        authors: merged,
        cursor: event.next_cursor,
        opening: false,
        loadingMore: false,
        loadError: null,
      };
    }

    case "page_failed": {
      const busyOff = { opening: false, loadingMore: false };
      if (event.code === LOGIN_EXPIRED_CODE) {
        // J7-E: the banner raises, the loaded set and the selection
        // stay (the loaded data is kept — never a white screen), the walk stops
        // (the cursor stays for a post-recovery retry, but the
        // load-more button hides behind the banner's recovery first).
        return { ...state, ...busyOff, loginExpired: true, loadError: null };
      }
      // The retryable family (network et al.): inline, the walk's
      // cursor stays for the retry.
      return { ...state, ...busyOff, loadError: event.code };
    }

    case "retry_started":
      // T U.11's error-card retry: the failure's face clears and the
      // first-page pull restarts. A page-1 failure may carry stale
      // page data from an earlier open — a retry is a fresh walk, so
      // the loaded set resets (the failure state never coexisted with
      // authors anyway; resetting keeps the semantics total). The
      // search box clears with the set it filters.
      return {
        ...state,
        authors: [],
        cursor: null,
        search: "",
        opening: true,
        loadingMore: false,
        loadError: null,
      };

    case "search_changed":
      return { ...state, search: event.value };

    case "load_more_started":
      // The button guards (hasMore && !busy && !banner); the flag is
      // the spinner row's own face.
      return { ...state, loadingMore: true, loadError: null };

    case "author_toggled": {
      const selected = new Set(state.selected);
      if (selected.has(event.author_id)) {
        selected.delete(event.author_id);
      } else {
        selected.add(event.author_id);
      }
      return { ...state, selected };
    }

    case "create_started":
      return { ...state, creating: true, createError: null };

    case "create_succeeded":
      // The page navigates + toasts on this event; the dialog's own
      // state resets to closed.
      return initialFollowingState();

    case "create_failed":
      return { ...state, creating: false, createError: event.code };

    case "relogin_started":
      // The banner's own busy note — no state beyond the banner itself
      // (the window flow's end events land on the page, not here; the
      // next pull after recovery clears nothing by itself).
      return state;

    case "dialog_closed":
      return initialFollowingState();
  }
}

// ---------------------------------------------------------------------------
// The derived views (pure selectors)
// ---------------------------------------------------------------------------

/** The visible grid (J7 step 2: the local search filter over the
 * loaded set — nickname or id contains the query, case-insensitive;
 * an empty query shows everything). */
export function visibleAuthors(state: FollowingSelectionState): FollowedAuthor[] {
  const query = state.search.trim().toLowerCase();
  if (!query) return state.authors;
  return state.authors.filter((author) => {
    const nickname = author.profile.nickname.toLowerCase();
    return nickname.includes(query) || author.profile.author_id.toLowerCase().includes(query);
  });
}

/** The checked set's count (the floating bar's count). */
export function selectedCount(state: FollowingSelectionState): number {
  return state.selected.size;
}

/** The selection entries in grid order — the create payload (the
 * authors the expansion walks, in the order the user saw them). */
export function selectedAuthors(state: FollowingSelectionState): FollowedAuthor[] {
  return state.authors.filter((author) => state.selected.has(author.profile.author_id));
}

/** Whether the FB-02 skeleton shows: the first page in flight with
 * nothing loaded yet (skeleton, not a spinner; data replaces it in place). */
export function showingSkeleton(state: FollowingSelectionState): boolean {
  return state.opening && state.authors.length === 0;
}

/** Whether the load-more control shows: a walk to continue, not busy,
 * and no banner (J7-E stops the walk — recovery comes first). */
export function canLoadMore(state: FollowingSelectionState): boolean {
  return state.cursor !== null && !state.opening && !state.loadingMore && !state.loginExpired;
}

/** T U.11 — whether the pull-failure face shows: a non-login failure
 * (loadError set) on the initial pull (nothing loaded yet). A failure
 * PAST loaded pages keeps the grid (the inline retry family); this
 * face is the "the pull never landed" one the error card owns. */
export function showingLoadFailure(state: FollowingSelectionState): boolean {
  return state.loadError !== null && state.authors.length === 0;
}

/** T U.11 — whether the true-empty face shows: the pull SUCCEEDED
 * (no error, not loading), the walk ended (cursor null), and there
 * are zero authors — a genuinely empty following list, the state the
 * search box stays visible for (search filters what loaded; an empty
 * list has nothing to filter, but the affordance is honest only when
 * the data actually arrived). */
export function showingTrueEmpty(state: FollowingSelectionState): boolean {
  return (
    state.loadError === null &&
    !state.loginExpired &&
    !state.opening &&
    !state.loadingMore &&
    state.cursor === null &&
    state.authors.length === 0
  );
}
