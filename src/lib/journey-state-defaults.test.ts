import { invoke } from "@tauri-apps/api/core";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  createAccountTask,
  createFollowingTasks,
  freshInstallOptions,
  type DownloadOptions,
} from "@/lib/acquisition";
import {
  initialJourneyState,
  journeyReducer,
  type JourneyEvent,
  type JourneyState,
} from "@/lib/journey-state";

// The persisted-defaults seed of the smart bar's session options (T U.15,
// ruling A1). The J1/J2/J5 flows freeze `state.options` into every task
// they create, so the session must start from the `download.*` rows the
// settings page saves. The three cases the ruling names, table-driven on
// the pure reducer:
//   1. an untouched session is seeded;
//   2. a session the user already edited is never overwritten (the
//      `optionsTouched` flag — set by the first drawer edit, never cleared);
//   3. the J3/J7 flows, which pass `null` and let the engine sample the
//      same rows, are untouched by this state.

vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(),
}));

/** What `loadDownloadDefaults` answers when the settings page saved non-default content. */
const PERSISTED: DownloadOptions = {
  switches: {
    video: false,
    cover: true,
    music: true,
    avatar: true,
    metadata_json: true,
  },
  quality: "720p",
  naming_template: "{date}_{author}_{id}",
  listing: { max_works: null, since: null, until: null },
};

function untouched(): JourneyState {
  return initialJourneyState(freshInstallOptions());
}

const seed: JourneyEvent = { type: "defaults-loaded", options: PERSISTED };

/** The user's own edit: the J1 drawer turning the cover switch on. */
const edit: JourneyEvent = {
  type: "options-changed",
  options: {
    ...freshInstallOptions(),
    switches: { ...freshInstallOptions().switches, cover: true },
  },
};

afterEach(() => {
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

describe("1 — an untouched session is seeded with the persisted defaults", () => {
  it("a fresh session starts untouched on the fresh-install snapshot", () => {
    const state = untouched();
    expect(state.optionsTouched).toBe(false);
    expect(state.options).toEqual(freshInstallOptions());
  });

  it("the seed replaces the session options with the persisted defaults", () => {
    const next = journeyReducer(untouched(), seed);

    expect(next.options).toEqual(PERSISTED);
    expect(next.optionsTouched).toBe(false);
    // Nothing else in the journey moves.
    expect(next.input).toBe("");
    expect(next.bar).toEqual({ kind: "idle" });
    expect(next.drawerOpen).toBe(false);
    expect(next.runs).toEqual([]);
  });

  it("the per-task listing filters are never part of the seed", () => {
    const withFilters = journeyReducer(untouched(), {
      type: "options-changed",
      options: { ...freshInstallOptions(), listing: { max_works: 50, since: null, until: null } },
    });
    // Mark the session untouched again by hand: the reducer-level rule is
    // "the session's listing stands" whatever the flag says.
    const session: JourneyState = { ...withFilters, optionsTouched: false };

    const next = journeyReducer(session, seed);

    expect(next.options.listing).toEqual({ max_works: 50, since: null, until: null });
    expect(next.options.switches).toEqual(PERSISTED.switches);
  });
});

describe("2 — a session the user edited is never overwritten", () => {
  it("the first drawer edit marks the session touched", () => {
    expect(journeyReducer(untouched(), edit).optionsTouched).toBe(true);
  });

  it("a late seed leaves an edited session exactly as it is", () => {
    const edited = journeyReducer(untouched(), edit);

    const next = journeyReducer(edited, seed);

    expect(next).toBe(edited);
    expect(next.options.switches).toEqual({ ...freshInstallOptions().switches, cover: true });
    expect(next.options.quality).toBe("highest");
  });

  it("the seed before the edit does not block the edit", () => {
    const seeded = journeyReducer(untouched(), seed);

    const next = journeyReducer(seeded, edit);

    expect(next.optionsTouched).toBe(true);
    expect(next.options.switches.cover).toBe(true);
    expect(next.options.quality).toBe("highest");
  });

  it("the flag survives the journey's own resets — a later seed is still ignored", () => {
    let state = journeyReducer(untouched(), edit);

    // A collect collapses the bar; a fresh paste resets it.
    state = journeyReducer(state, { type: "collect-started", runId: 1, card: null });
    state = journeyReducer(state, { type: "bar-reset" });
    expect(state.optionsTouched).toBe(true);

    expect(journeyReducer(state, seed)).toBe(state);
  });
});

describe("the seed across collects", () => {
  it("an untouched session stays seedable after a collect (the user has not chosen anything yet)", () => {
    let state = journeyReducer(untouched(), {
      type: "collect-started",
      runId: 1,
      card: null,
    });

    state = journeyReducer(state, seed);

    expect(state.options).toEqual(PERSISTED);
  });
});

describe("3 — the J3/J7 flows keep sampling the defaults engine-side", () => {
  it("createAccountTask passes `options: null` — no session options ride along", async () => {
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    vi.mocked(invoke).mockResolvedValue({ task_id: 1, run_id: 1 });

    await createAccountTask("a-1", "my_likes", "my-likes - personal");

    expect(vi.mocked(invoke)).toHaveBeenCalledWith("create_account_task", {
      accountId: "a-1",
      kind: "my_likes",
      options: null,
      displayName: "my-likes - personal",
    });
  });

  it("createFollowingTasks sends the authors only — the engine samples the defaults for the batch", async () => {
    vi.stubGlobal("window", { __TAURI_INTERNALS__: {} });
    vi.mocked(invoke).mockResolvedValue([]);

    await createFollowingTasks([
      { author_id: "a-1", display_name: "Author", posts_url: "https://v.douyin.com/author/a-1/" },
    ]);

    expect(vi.mocked(invoke)).toHaveBeenCalledWith("create_following_tasks", {
      authors: [
        { author_id: "a-1", display_name: "Author", posts_url: "https://v.douyin.com/author/a-1/" },
      ],
    });
  });
});
