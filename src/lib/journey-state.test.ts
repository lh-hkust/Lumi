import { describe, expect, it } from "vitest";

import type { PreviewCard, WorkRunSnapshot } from "@/lib/acquisition";
import {
  formatBytes,
  initialJourneyState,
  isBlockedCode,
  isTerminalStatus,
  journeyReducer,
  progressFraction,
  runDirectory,
  runDisplayName,
  type JourneyEvent,
  type JourneyState,
} from "@/lib/journey-state";

// The L3 scenario suite (T 1.9 test strategy): paste samples drive the
// pure journey state machine — every J1 step and both E cases are
// pinned as events in → UI state out. The page itself is thin wiring
// (IPC in, events out); these tests are the journey's behavior
// contract.

/** A fresh-install options state. */
function state(): JourneyState {
  return initialJourneyState({
    switches: { video: true, cover: false, music: false, avatar: false, metadata_json: false },
    quality: "highest",
    naming_template: "{date}_{title}_{id}",
  });
}

/** Drives the reducer through a scenario, returning the final state. */
function drive(events: JourneyEvent[]): JourneyState {
  return events.reduce(journeyReducer, state());
}

/** A representative preview card (J1 step 1's collected metadata). */
function card(overrides: Partial<PreviewCard> = {}): PreviewCard {
  return {
    platform: "douyin",
    work_id: "7123456789012345678",
    work_type: "image_gallery",
    title: "Sample gallery",
    author_nickname: "Author",
    author_id: "sec-uid-1",
    author_avatar_url: null,
    cover_url: "https://cdn.mock.example/cover.jpg",
    published_at: 1733241600,
    ...overrides,
  };
}

/** A run snapshot builder over the default card. */
function snapshot(
  runId: number,
  status: WorkRunSnapshot["status"],
  url = "https://v.douyin.com/abc123/",
): WorkRunSnapshot {
  return {
    run_id: runId,
    url,
    options: {
      switches: { video: true, cover: false, music: false, avatar: false, metadata_json: false },
      quality: "highest",
      naming_template: "{date}_{title}_{id}",
    },
    parsed: {
      platform: "douyin",
      kind: "single_work",
      work_id: "7123456789012345678",
      author_id: null,
    },
    status,
    outcome: null,
  };
}

const SAMPLE_URL = "https://v.douyin.com/abc123/";

// ---------------------------------------------------------------------------
// J1 step 1 — paste → preview
// ---------------------------------------------------------------------------

describe("J1 step 1: paste resolves into the preview card", () => {
  it("goes previewing → previewed with the collected card", () => {
    const final = drive([
      { type: "preview-started", url: SAMPLE_URL },
      { type: "preview-resolved", url: SAMPLE_URL, card: card() },
    ]);
    expect(final.bar).toMatchObject({ kind: "previewed", url: SAMPLE_URL });
    expect(final.bar.kind === "previewed" && final.bar.card.title).toBe("Sample gallery");
    expect(final.input).toBe(SAMPLE_URL);
  });

  it("ignores a stale preview answer after a newer paste", () => {
    const final = drive([
      { type: "preview-started", url: SAMPLE_URL },
      { type: "preview-started", url: "https://v.douyin.com/second/" },
      // The first url's late answer must not overwrite the newer journey.
      { type: "preview-resolved", url: SAMPLE_URL, card: card() },
    ]);
    expect(final.bar).toMatchObject({ kind: "previewing", url: "https://v.douyin.com/second/" });
  });
});

// ---------------------------------------------------------------------------
// J1-E1 / deferred — refused pastes render inline, never a dialog
// ---------------------------------------------------------------------------

describe("J1-E1 and the deferred link: refused pastes", () => {
  it("an unrecognized link lands in the rejected state (inline copy)", () => {
    const final = drive([
      { type: "preview-started", url: "https://example.com/nope" },
      { type: "preview-failed", url: "https://example.com/nope", code: "unsupported_link" },
    ]);
    expect(final.bar).toEqual({
      kind: "rejected",
      url: "https://example.com/nope",
      code: "unsupported_link",
    });
    expect(isBlockedCode("unsupported_link")).toBe(false);
  });

  it("a paid work lands in the blocked state (E2: disabled button)", () => {
    const final = drive([
      { type: "preview-started", url: SAMPLE_URL },
      { type: "preview-failed", url: SAMPLE_URL, code: "paid_content" },
    ]);
    expect(final.bar).toEqual({ kind: "blocked", url: SAMPLE_URL, code: "paid_content" });
    expect(isBlockedCode("paid_content")).toBe(true);
    expect(isBlockedCode("drm_content")).toBe(true);
  });

  it("a collection link reports the deferred code verbatim", () => {
    const final = drive([
      { type: "preview-started", url: "https://www.douyin.com/collection/7123" },
      {
        type: "preview-failed",
        url: "https://www.douyin.com/collection/7123",
        code: "deferred_target",
      },
    ]);
    expect(final.bar).toMatchObject({ kind: "rejected", code: "deferred_target" });
  });
});

// ---------------------------------------------------------------------------
// J1 step 2a — Enter collects (the ≤2-interaction judgment)
// ---------------------------------------------------------------------------

describe("J1 step 2a: Enter converts the card into a run", () => {
  it("collect-started collapses the bar and appends the run row", () => {
    const final = drive([
      { type: "preview-started", url: SAMPLE_URL },
      { type: "preview-resolved", url: SAMPLE_URL, card: card() },
      { type: "collect-started", runId: 7, card: card() },
    ]);
    expect(final.bar).toEqual({ kind: "idle" });
    expect(final.input).toBe("");
    expect(final.runs).toHaveLength(1);
    expect(final.runs[0]).toMatchObject({ run_id: 7, url: SAMPLE_URL });
    expect(final.runs[0].card?.title).toBe("Sample gallery");
    expect(final.runs[0].status).toEqual({ phase: "pending" });
  });

  it("a duplicate collect-started for the same run never doubles the row", () => {
    const final = drive([
      { type: "collect-started", runId: 7, card: card() },
      { type: "collect-started", runId: 7, card: card() },
    ]);
    expect(final.runs).toHaveLength(1);
  });

  it("a failed start keeps the paste with the refusal inline", () => {
    const final = drive([
      { type: "preview-started", url: SAMPLE_URL },
      { type: "preview-resolved", url: SAMPLE_URL, card: card() },
      { type: "collect-start-failed", code: "disk_full" },
    ]);
    expect(final.bar).toMatchObject({ kind: "rejected", code: "disk_full" });
    expect(final.runs).toHaveLength(0);
  });
});

// ---------------------------------------------------------------------------
// J1 step 2b — the drawer
// ---------------------------------------------------------------------------

describe("J1 step 2b: the config drawer", () => {
  it("toggles and carries the option edits into the snapshot state", () => {
    const final = drive([
      { type: "drawer-toggled" },
      {
        type: "options-changed",
        options: {
          switches: { video: true, cover: true, music: false, avatar: false, metadata_json: false },
          quality: "720p",
          naming_template: "{id}_{title}",
        },
      },
      {
        type: "naming-resolved",
        preview: {
          relative_path: "douyin/a/post/1_b",
          full_path: "X:/douyin/a/post/1_b",
          work_base: "1_b",
        },
        errorCode: null,
      },
    ]);
    expect(final.drawerOpen).toBe(true);
    expect(final.options.quality).toBe("720p");
    expect(final.options.switches.cover).toBe(true);
    expect(final.namingPreview?.work_base).toBe("1_b");
    expect(final.namingError).toBeNull();
  });

  it("keeps the naming error for an invalid template", () => {
    const final = drive([
      { type: "naming-resolved", preview: null, errorCode: "invalid_naming_template" },
    ]);
    expect(final.namingPreview).toBeNull();
    expect(final.namingError).toBe("invalid_naming_template");
  });
});

// ---------------------------------------------------------------------------
// J1 step 3 — progress, the terminal toast, the recent grid
// ---------------------------------------------------------------------------

describe("J1 step 3: progress lands, done toasts exactly once", () => {
  it("applies byte progress onto the run row", () => {
    const final = drive([
      { type: "collect-started", runId: 7, card: card() },
      {
        type: "progress",
        snapshot: snapshot(7, {
          phase: "downloading",
          file: "1_b.mp4",
          index: 1,
          count: 1,
          downloaded: 262144,
          total: 1048576,
        }),
      },
    ]);
    const run = final.runs[0];
    expect(run.status).toMatchObject({ phase: "downloading", downloaded: 262144 });
    expect(progressFraction(run.status)).toBeCloseTo(0.25);
    expect(!isTerminalStatus(run.status)).toBe(true);
  });

  it("an unknown-total download renders an indeterminate fraction", () => {
    expect(
      progressFraction({
        phase: "downloading",
        file: "x.mp4",
        index: 1,
        count: 1,
        downloaded: 5,
        total: null,
      }),
    ).toBeNull();
  });

  it("done creates the completion toast once and joins the recent grid", () => {
    const done = snapshot(7, {
      phase: "done",
      files: [{ path: "douyin/a/post/1_b/1_b.mp4", size: 1048576 }],
    });
    const final = drive([
      { type: "collect-started", runId: 7, card: card() },
      { type: "progress", snapshot: done },
      { type: "progress", snapshot: done },
    ]);
    expect(final.runs[0].status.phase).toBe("done");
    expect(final.toasts).toHaveLength(1);
    expect(final.toasts[0]).toMatchObject({
      toast_id: "run-7",
      run_id: 7,
      title: "Sample gallery",
    });
    expect(final.toasts[0].dir).toBe("douyin/a/post/1_b");
  });

  it("failed rows keep the stable code for the inline reason and retry", () => {
    const final = drive([
      { type: "collect-started", runId: 8, card: card({ title: "Paid one" }) },
      {
        type: "progress",
        snapshot: snapshot(8, { phase: "failed", code: "network" }, "https://v.douyin.com/x/"),
      },
    ]);
    expect(final.runs[0].status).toEqual({ phase: "failed", code: "network" });
    expect(final.toasts).toHaveLength(0);
    expect(runDisplayName(final.runs[0])).toBe("Paid one");
  });

  it("the display name falls back to the url and the dir needs files", () => {
    const noCard = drive([
      {
        type: "run-snapshot",
        snapshot: snapshot(9, { phase: "registering" }, "https://v.douyin.com/y/"),
      },
    ]);
    expect(runDisplayName(noCard.runs[0])).toBe("https://v.douyin.com/y/");
    expect(runDirectory(noCard.runs[0])).toBeNull();
  });

  it("a dismissed toast leaves the run row intact", () => {
    const final = drive([
      { type: "collect-started", runId: 7, card: card() },
      {
        type: "progress",
        snapshot: snapshot(7, { phase: "done", files: [{ path: "a/b.mp4", size: 1 }] }),
      },
      { type: "toast-dismissed", toastId: "run-7" },
    ]);
    expect(final.toasts).toHaveLength(0);
    expect(final.runs[0].status.phase).toBe("done");
  });
});

// ---------------------------------------------------------------------------
// Formatting helpers (the byte-count copy)
// ---------------------------------------------------------------------------

describe("formatBytes", () => {
  it("formats the byte ladder readably", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(262144)).toBe("256 KB");
    expect(formatBytes(1048576)).toBe("1.0 MB");
    expect(formatBytes(5 * 1024 * 1024 + 300 * 1024)).toBe("5.3 MB");
    expect(formatBytes(3 * 1024 ** 3)).toBe("3.0 GB");
  });
});
