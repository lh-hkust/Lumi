import { describe, expect, it } from "vitest";

import { freshInstallOptions, type ListingProbe } from "@/lib/acquisition";
import {
  enterAction,
  firstSelectableMode,
  initialJourneyState,
  isVariantProbe,
  isTerminalStatus,
  journeyReducer,
  modeOfKind,
  runDisplayName,
  type JourneyEvent,
  type JourneyState,
} from "@/lib/journey-state";

// The L3 scenario suite for the J2 batch journey (T 2.6 test strategy):
// fixture probe answers drive the pure journey state machine — every
// J2 step and the E2 variant are pinned as events in → UI state out.
// The J1 file (`journey-state.test.ts`) stays byte-identical from
// before T 2.6 — its 17 cases are the J1 zero-regression guard; this
// file grows the second form beside them.

/** A fresh-install options state. */
function state(): JourneyState {
  return initialJourneyState(freshInstallOptions());
}

/** Drives the reducer through a scenario, returning the final state. */
function drive(events: JourneyEvent[]): JourneyState {
  return events.reduce(journeyReducer, state());
}

const AUTHOR_URL = "https://www.douyin.com/user/MS4wLjABAAAAexample";
const COLLECTION_URL = "https://www.douyin.com/collection/7300000000000000000";

/** A three-mode probe: posts public, likes hidden (J2-E2), collections
 * public — the E2 screenshot state's own fixture. */
function authorProbe(overrides: Partial<ListingProbe> = {}): ListingProbe {
  return {
    platform: "douyin",
    reference_id: "MS4wLjABAAAAexample",
    author: {
      author_id: "MS4wLjABAAAAexample",
      nickname: "Sample author",
      avatar_url: "https://cdn.mock.example/avatar.jpg",
      bio: "Sample author bio",
    },
    modes: [
      { kind: "author_posts", refusal: null },
      { kind: "author_likes", refusal: "target_not_public" },
      { kind: "author_collections", refusal: null },
    ],
    ...overrides,
  };
}

/** A single-variant probe (collection page): one posts-semantics listing. */
function variantProbe(): ListingProbe {
  return {
    platform: "douyin",
    reference_id: "7300000000000000000",
    author: null,
    modes: [{ kind: "collection", refusal: null }],
  };
}

// ---------------------------------------------------------------------------
// J2 step 1 — the probe resolves into the author card
// ---------------------------------------------------------------------------

describe("J2 step 1: the deferred paste resolves into the author card", () => {
  it("goes listing-probing → author-card with the probe's answer", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
    ]);
    expect(final.bar).toMatchObject({ kind: "author-card", url: AUTHOR_URL });
    expect(final.bar.kind === "author-card" && final.bar.probe.platform).toBe("douyin");
    expect(final.input).toBe(AUTHOR_URL);
    // The default tab: the first selectable mode in tab order (posts).
    expect(final.bar.kind === "author-card" && final.bar.selectedMode).toBe("author_posts");
    // The drawer starts collapsed (no information overload by default).
    expect(final.bar.kind === "author-card" && final.bar.drawerOpen).toBe(false);
  });

  it("carries the author card's own data (avatar/nickname/bio)", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
    ]);
    expect(final.bar.kind === "author-card" && final.bar.probe.author?.nickname).toBe(
      "Sample author",
    );
    expect(final.bar.kind === "author-card" && final.bar.probe.author?.bio).toBe(
      "Sample author bio",
    );
  });

  it("collapses the J1 drawer when the J2 form begins", () => {
    const final = drive([
      { type: "drawer-toggled" },
      { type: "listing-probe-started", url: AUTHOR_URL },
    ]);
    expect(final.drawerOpen).toBe(false);
  });

  it("ignores a stale probe answer after a newer probe", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-started", url: COLLECTION_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
    ]);
    expect(final.bar).toMatchObject({ kind: "listing-probing", url: COLLECTION_URL });
  });

  it("a probe failure lands the inline refusal (listing-rejected)", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-failed", url: AUTHOR_URL, code: "network" },
    ]);
    expect(final.bar).toMatchObject({ kind: "listing-rejected", code: "network" });
  });

  it("a probe answer for a different bar state is inert (the J1 form stays)", () => {
    // The page routes deferred_target answers into the probe; a probe
    // answer racing a fresh J1 paste must not disturb the J1 preview.
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "preview-started", url: "https://v.douyin.com/abc123/" },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
    ]);
    expect(final.bar).toMatchObject({
      kind: "previewing",
      url: "https://v.douyin.com/abc123/",
    });
  });
});

// ---------------------------------------------------------------------------
// J2 step 2 — the mode tabs (E2: greyed with the reason)
// ---------------------------------------------------------------------------

describe("J2 step 2: mode selection with the E2 refusals", () => {
  it("selects a public mode tab", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
      { type: "mode-selected", kind: "author_collections" },
    ]);
    expect(final.bar.kind === "author-card" && final.bar.selectedMode).toBe("author_collections");
  });

  it("a refused mode never selects (J2-E2: the tab greys out)", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
      { type: "mode-selected", kind: "author_likes" },
    ]);
    expect(final.bar.kind === "author-card" && final.bar.selectedMode).toBe("author_posts");
  });

  it("an unknown mode code never selects", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
      { type: "mode-selected", kind: "author_posts" },
      { type: "mode-selected", kind: "my_likes" },
    ]);
    expect(final.bar.kind === "author-card" && final.bar.selectedMode).toBe("author_posts");
  });

  it("every mode refused → no default tab (the create stays disabled)", () => {
    const allRefused = authorProbe({
      modes: [
        { kind: "author_posts", refusal: "target_not_public" },
        { kind: "author_likes", refusal: "target_not_public" },
        { kind: "author_collections", refusal: "target_not_public" },
      ],
    });
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: allRefused },
    ]);
    expect(final.bar.kind === "author-card" && final.bar.selectedMode).toBeNull();
  });
});

// ---------------------------------------------------------------------------
// J2 step 3 — the advanced options drawer
// ---------------------------------------------------------------------------

describe("J2 step 3: the advanced options drawer", () => {
  it("toggles open and closed", () => {
    const opened = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
      { type: "batch-drawer-toggled" },
    ]);
    expect(opened.bar.kind === "author-card" && opened.bar.drawerOpen).toBe(true);
    const closed = journeyReducer(opened, { type: "batch-drawer-toggled" });
    expect(closed.bar.kind === "author-card" && closed.bar.drawerOpen).toBe(false);
  });

  it("the drawer edits the session options the create freezes (listing filters)", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
      {
        type: "options-changed",
        options: {
          ...freshInstallOptions(),
          listing: { max_works: 50, since: 1_700_000_000, until: null },
        },
      },
    ]);
    expect(final.options.listing).toEqual({
      max_works: 50,
      since: 1_700_000_000,
      until: null,
    });
  });

  it("a batch drawer toggle is inert outside the J2 card", () => {
    const final = drive([{ type: "batch-drawer-toggled" }]);
    expect(final.bar.kind).toBe("idle");
  });
});

// ---------------------------------------------------------------------------
// J2 step 4 — the create action
// ---------------------------------------------------------------------------

describe("J2 step 4: create → busy → toast + bar collapse", () => {
  it("resolves into the task-created toast, a seeded run row, and the idle bar", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
      { type: "create-submitted" },
      { type: "create-resolved", taskId: 7, runId: 12, title: "Sample author" },
    ]);
    // IA-01: the bar collapses — the page is free to leave.
    expect(final.bar.kind).toBe("idle");
    expect(final.input).toBe("");
    expect(final.drawerOpen).toBe(false);
    // The toast: exactly one, the task-created kind, with the title.
    expect(final.toasts).toHaveLength(1);
    expect(final.toasts[0]).toMatchObject({
      toast_id: "task-7",
      run_id: 12,
      title: "Sample author",
      kind: "task-created",
    });
    // The run row is seeded (pending) like the J1 collect seeds its own.
    expect(final.runs).toHaveLength(1);
    expect(final.runs[0]).toMatchObject({ run_id: 12, url: AUTHOR_URL });
    expect(final.runs[0].status.phase).toBe("pending");
    expect(isTerminalStatus(final.runs[0].status)).toBe(false);
  });

  it("the busy state begins at submit (FB-03) and a duplicate submit is inert", () => {
    const submitted = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
      { type: "create-submitted" },
    ]);
    expect(submitted.bar.kind === "author-card" && submitted.bar.creating).toBe(true);
    const double = journeyReducer(submitted, { type: "create-submitted" });
    expect(double).toBe(submitted);
  });

  it("a create failure keeps the card with the inline reason and re-enables retry", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
      { type: "create-submitted" },
      { type: "create-failed", code: "no_content_selected" },
    ]);
    expect(final.bar.kind).toBe("author-card");
    expect(final.bar.kind === "author-card" && final.bar.creating).toBe(false);
    expect(final.bar.kind === "author-card" && final.bar.createError).toBe("no_content_selected");
    // No toast, no run row — nothing was created.
    expect(final.toasts).toHaveLength(0);
    expect(final.runs).toHaveLength(0);
  });

  it("a create-resolved without a submit is inert (never a task-less toast)", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
      { type: "create-resolved", taskId: 9, runId: 15, title: "Sample author" },
    ]);
    expect(final.bar.kind).toBe("author-card");
    expect(final.toasts).toHaveLength(0);
  });

  it("the seeded run row is not duplicated on a repeated resolve", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
      { type: "create-submitted" },
      { type: "create-resolved", taskId: 7, runId: 12, title: "Sample author" },
      { type: "create-resolved", taskId: 7, runId: 12, title: "Sample author" },
    ]);
    expect(final.toasts).toHaveLength(1);
    expect(final.runs).toHaveLength(1);
  });
});

// ---------------------------------------------------------------------------
// The variant link form (collection/music pages)
// ---------------------------------------------------------------------------

describe("variant links: the single posts-semantics mode", () => {
  it("a collection probe renders the variant card (author: null, one mode)", () => {
    const probe = variantProbe();
    expect(isVariantProbe(probe)).toBe(true);
    const final = drive([
      { type: "listing-probe-started", url: COLLECTION_URL },
      { type: "listing-probe-resolved", url: COLLECTION_URL, probe },
    ]);
    expect(final.bar).toMatchObject({ kind: "author-card", url: COLLECTION_URL });
    expect(final.bar.kind === "author-card" && final.bar.probe.author).toBeNull();
    expect(final.bar.kind === "author-card" && final.bar.selectedMode).toBe("collection");
  });

  it("an author probe is not the variant form", () => {
    expect(isVariantProbe(authorProbe())).toBe(false);
  });

  it("a refused variant listing still lands its refusal for the tab", () => {
    const refused = variantProbe();
    refused.modes = [{ kind: "collection", refusal: "target_not_public" }];
    const final = drive([
      { type: "listing-probe-started", url: COLLECTION_URL },
      { type: "listing-probe-resolved", url: COLLECTION_URL, probe: refused },
    ]);
    expect(final.bar.kind === "author-card" && final.bar.selectedMode).toBeNull();
  });
});

// ---------------------------------------------------------------------------
// The mode-layer mapping (the J2 drawer's naming preview)
// ---------------------------------------------------------------------------

describe("modeOfKind: the selected tab's mode layer", () => {
  it("posts and variants map to post; likes to like; collections to collect", () => {
    expect(modeOfKind("author_posts")).toBe("post");
    expect(modeOfKind("collection")).toBe("post");
    expect(modeOfKind("music_page")).toBe("post");
    expect(modeOfKind("author_likes")).toBe("like");
    expect(modeOfKind("author_collections")).toBe("collect");
    expect(modeOfKind(null)).toBe("post");
    expect(modeOfKind("nonsense")).toBe("post");
  });
});

// ---------------------------------------------------------------------------
// The J1 form's zero-regression spot checks (the full suite lives in
// journey-state.test.ts — untouched by T 2.6)
// ---------------------------------------------------------------------------

describe("J1 coexistence: the two forms never read each other's state", () => {
  it("a J1 preview proceeds unchanged beside the J2 events", () => {
    const card = {
      platform: "douyin",
      work_id: "7123456789012345678",
      work_type: "image_gallery",
      title: "Sample gallery",
      author_nickname: "Author",
      author_id: "sec-uid-1",
      author_avatar_url: null,
      cover_url: "https://cdn.mock.example/cover.jpg",
      published_at: 1733241600,
    };
    const final = drive([
      { type: "preview-started", url: "https://v.douyin.com/abc123/" },
      { type: "preview-resolved", url: "https://v.douyin.com/abc123/", card },
      { type: "collect-started", runId: 1, card },
    ]);
    expect(final.bar.kind).toBe("idle");
    expect(final.runs[0].card?.title).toBe("Sample gallery");
    // The J1 completion toast keeps its own kind (collected).
    const done = journeyReducer(final, {
      type: "progress",
      snapshot: {
        run_id: 1,
        url: "https://v.douyin.com/abc123/",
        options: freshInstallOptions(),
        parsed: null,
        status: { phase: "done", files: [{ path: "douyin/a/post/1_b/1_b.mp4", size: 10 }] },
        outcome: null,
      },
    });
    expect(done.toasts[0].kind).toBe("collected");
  });

  it("firstSelectableMode answers the first public mode in tab order", () => {
    expect(firstSelectableMode(authorProbe())).toBe("author_posts");
    expect(
      firstSelectableMode(
        authorProbe({
          modes: [
            { kind: "author_posts", refusal: "target_not_public" },
            { kind: "author_likes", refusal: null },
            { kind: "author_collections", refusal: null },
          ],
        }),
      ),
    ).toBe("author_likes");
  });
});

// ---------------------------------------------------------------------------
// T 2.7 — the batch run's completion convergence (review item 3) + the
// Enter guard (review item 6) + the seeded display name (review item 1)
// ---------------------------------------------------------------------------

/** A batch run's terminal snapshot (the listing walk's settle face). */
function batchDoneSnapshot(runId: number, parsedKind = "author_posts") {
  return {
    run_id: runId,
    url: AUTHOR_URL,
    display_name: "Sample author" as string | null,
    options: freshInstallOptions(),
    parsed: {
      platform: "douyin",
      kind: parsedKind,
      work_id: null,
      author_id: "MS4wLjABAAAAexample",
      list_id: null,
      variant: null,
    },
    status: { phase: "done" as const, files: [] },
    outcome: null,
  };
}

describe("review item 3: a batch run's terminal lands no J1 completion toast", () => {
  it("the create-seeded batch run reaching done produces no collected toast", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
      { type: "mode-selected", kind: "author_posts" },
      { type: "create-submitted" },
      {
        type: "create-resolved",
        taskId: 1,
        runId: 7,
        title: "Sample author",
      },
      { type: "progress", snapshot: batchDoneSnapshot(7) },
    ]);
    // The task-created toast (J2 step 4) is the batch journey's toast.
    expect(final.toasts).toHaveLength(1);
    expect(final.toasts[0].kind).toBe("task-created");
    expect(final.runs.find((run) => run.run_id === 7)?.batch).toBe(true);
  });

  it("a run arriving purely through events (a page remount mid-run) converges the same way", () => {
    // list_work_runs seeds the row from a snapshot (no create event),
    // then the terminal lands — the parsed list kind names the batch.
    const final = drive([
      { type: "run-snapshot", snapshot: batchDoneSnapshot(9, "author_likes") },
      {
        type: "progress",
        snapshot: {
          ...batchDoneSnapshot(9, "author_likes"),
          status: {
            phase: "done" as const,
            files: [{ path: "douyin/a/like/1_b/1_b.mp4", size: 10 }],
          },
        },
      },
    ]);
    expect(final.toasts).toHaveLength(0); // no collected toast for a batch run
    expect(final.runs.find((run) => run.run_id === 9)?.batch).toBe(true);
  });

  it("the J1 single-work terminal still toasts (the contrast guard)", () => {
    const card = {
      platform: "douyin",
      work_id: "7123456789012345678",
      work_type: "video" as const,
      title: "Sample work",
      author_nickname: "Author",
      author_id: "sec-uid-1",
      author_avatar_url: null,
      cover_url: null,
      published_at: null,
    };
    const final = drive([
      { type: "collect-started", runId: 3, card },
      {
        type: "progress",
        snapshot: {
          run_id: 3,
          url: "https://v.douyin.com/video/7123456789012345678",
          options: freshInstallOptions(),
          parsed: null,
          status: {
            phase: "done" as const,
            files: [{ path: "douyin/a/post/1_b/1_b.mp4", size: 10 }],
          },
          outcome: null,
        },
      },
    ]);
    expect(final.toasts).toHaveLength(1);
    expect(final.toasts[0].kind).toBe("collected");
  });
});

describe("review item 1: the seeded display name rides the run rows", () => {
  it("the create seeds it on the run row; snapshots fill it for event-arrived rows", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
      { type: "create-submitted" },
      { type: "create-resolved", taskId: 1, runId: 7, title: "Sample author" },
      { type: "run-snapshot", snapshot: batchDoneSnapshot(9) },
    ]);
    expect(final.runs.find((run) => run.run_id === 7)?.display_name).toBe("Sample author");
    expect(final.runs.find((run) => run.run_id === 9)?.display_name).toBe("Sample author");
  });

  it("runDisplayName prefers the card, then the seed, then the url", () => {
    const seeded = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
      { type: "create-submitted" },
      { type: "create-resolved", taskId: 1, runId: 7, title: "Sample author" },
    ]);
    const row = seeded.runs.find((run) => run.run_id === 7)!;
    expect(runDisplayName(row)).toBe("Sample author");
    const unnamed = { ...row, display_name: null, card: null };
    expect(runDisplayName(unnamed)).toBe(AUTHOR_URL);
  });
});

describe("review item 6: the Enter guard (the J2 card never re-walks the probe)", () => {
  /** A state with the author card up for AUTHOR_URL. */
  function authorCardState(): JourneyState {
    return drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
    ]);
  }

  it("Enter on the author card (same url) triggers the create, not a re-probe", () => {
    const state = authorCardState();
    expect(enterAction(state, AUTHOR_URL)).toBe("create");
  });

  it("Enter on the author card with a NEW input previews the new link", () => {
    const state = authorCardState();
    expect(enterAction(state, COLLECTION_URL)).toBe("preview");
  });

  it("Enter while the probe is in flight (same url) does nothing — no flicker", () => {
    const state = drive([{ type: "listing-probe-started", url: AUTHOR_URL }]);
    expect(enterAction(state, AUTHOR_URL)).toBe("none");
  });

  it("Enter on a refused probe (same url) retries the probe directly — no J1 walk", () => {
    const state = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-failed", url: AUTHOR_URL, code: "network" },
    ]);
    expect(enterAction(state, AUTHOR_URL)).toBe("reprobe");
  });

  it("the J1 rule stands: Enter on a previewed link collects; anything else previews", () => {
    const card = {
      platform: "douyin",
      work_id: "7123456789012345678",
      work_type: "video" as const,
      title: "Sample work",
      author_nickname: "Author",
      author_id: "sec-uid-1",
      author_avatar_url: null,
      cover_url: null,
      published_at: null,
    };
    const previewed = drive([
      { type: "preview-started", url: "https://v.douyin.com/video/7123456789012345678" },
      { type: "preview-resolved", url: "https://v.douyin.com/video/7123456789012345678", card },
    ]);
    expect(enterAction(previewed, "https://v.douyin.com/video/7123456789012345678")).toBe(
      "collect",
    );
    expect(enterAction(previewed, "https://v.douyin.com/video/999")).toBe("preview");
    expect(enterAction(initialJourneyState(freshInstallOptions()), "https://v.douyin.com/x")).toBe(
      "preview",
    );
    expect(enterAction(initialJourneyState(freshInstallOptions()), "  ")).toBe("none");
  });
});
