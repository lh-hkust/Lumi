import { describe, expect, it } from "vitest";

import { freshInstallOptions, type ListingProbe } from "@/lib/acquisition";
import { initialPickerState, pickerTrigger } from "@/lib/schedule-picker";
import {
  initialJourneyState,
  journeyReducer,
  type JourneyEvent,
  type JourneyState,
} from "@/lib/journey-state";

// The L3 scenario suite for the J5 schedule-save lane (T 3.8): the
// journey reducer's "scheduled incremental" events over the J2 author
// card — the switch, the picker delegation, and the scheduled save's
// resolve (the toast and the collapse). The J1/J2 files stay
// byte-identical zero-regression guards; this file grows the third
// lane beside them.

/** A fresh-install options state. */
function state(): JourneyState {
  return initialJourneyState(freshInstallOptions());
}

/** Drives the reducer through a scenario, returning the final state. */
function drive(events: JourneyEvent[]): JourneyState {
  return events.reduce(journeyReducer, state());
}

const AUTHOR_URL = "https://www.douyin.com/user/MS4wLjABAAAAexample";

/** A three-mode probe: posts public, likes hidden, collections public. */
function authorProbe(): ListingProbe {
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
  };
}

/** The bar state of an author card with a selected mode. */
function authorCard() {
  return drive([
    { type: "listing-probe-started", url: AUTHOR_URL },
    { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
  ]);
}

// ---------------------------------------------------------------------------
// J5 step 1 — the "scheduled incremental" switch
// ---------------------------------------------------------------------------

describe("J5 step 1: the scheduled-incremental switch", () => {
  it("the author card starts with the switch off (the manual create stands)", () => {
    const final = authorCard();
    expect(final.bar.kind === "author-card" && final.bar.schedule).toBeNull();
  });

  it("checking it expands the picker at its default (interval, 24h)", () => {
    let final = authorCard();
    final = journeyReducer(final, { type: "schedule-toggled" });
    expect(final.bar.kind === "author-card" && final.bar.schedule).toEqual(
      initialPickerState(),
    );
    expect(
      final.bar.kind === "author-card" && final.bar.schedule !== null
        ? pickerTrigger(final.bar.schedule)
        : null,
    ).toEqual({ kind: "interval", secs: 24 * 3600 });
  });

  it("unchecking restores the manual create lane (never regressed)", () => {
    let final = journeyReducer(authorCard(), { type: "schedule-toggled" });
    final = journeyReducer(final, { type: "schedule-toggled" });
    expect(final.bar.kind === "author-card" && final.bar.schedule).toBeNull();
  });
});

// ---------------------------------------------------------------------------
// J5 steps 1–2 — the picker delegation over the journey state
// ---------------------------------------------------------------------------

describe("J5 steps 1–2: the picker events ride the bar's schedule state", () => {
  it("the mode switch resets to the idle default (4h min gap)", () => {
    let final = journeyReducer(authorCard(), { type: "schedule-toggled" });
    final = journeyReducer(final, { type: "schedule-mode-selected", mode: "idle" });
    const schedule = final.bar.kind === "author-card" ? final.bar.schedule : null;
    expect(schedule).toEqual({ mode: "idle", preset: 4 * 3600, customHours: "" });
  });

  it("a preset card selects; the custom input moves the selection off the cards", () => {
    let final = journeyReducer(authorCard(), { type: "schedule-toggled" });
    final = journeyReducer(final, { type: "schedule-preset-selected", secs: 6 * 3600 });
    let schedule = final.bar.kind === "author-card" ? final.bar.schedule : null;
    expect(schedule?.preset).toBe(6 * 3600);
    final = journeyReducer(final, { type: "schedule-custom-input", value: "2" });
    schedule = final.bar.kind === "author-card" ? final.bar.schedule : null;
    expect(schedule?.preset).toBeNull();
    expect(schedule?.customHours).toBe("2");
  });

  it("the picker events are no-ops while the switch is off", () => {
    const final = journeyReducer(authorCard(), {
      type: "schedule-preset-selected",
      secs: 6 * 3600,
    });
    expect(final.bar.kind === "author-card" && final.bar.schedule).toBeNull();
  });
});

// ---------------------------------------------------------------------------
// J5 step 3 — the scheduled save resolves
// ---------------------------------------------------------------------------

describe("J5 step 3: the scheduled save resolves", () => {
  it("the resolve collapses the bar and lands the schedule-saved toast (no run yet)", () => {
    let final = journeyReducer(authorCard(), { type: "schedule-toggled" });
    final = journeyReducer(final, { type: "create-submitted" });
    expect(final.bar.kind === "author-card" && final.bar.creating).toBe(true);
    final = journeyReducer(final, {
      type: "schedule-create-resolved",
      taskId: 42,
      title: "Sample author",
    });
    expect(final.bar.kind).toBe("idle");
    expect(final.toasts).toHaveLength(1);
    expect(final.toasts[0]).toMatchObject({
      toast_id: "schedule-42",
      run_id: null,
      title: "Sample author",
      kind: "schedule-created",
    });
  });

  it("the save's failure keeps the card with the inline reason (retry enabled)", () => {
    let final = journeyReducer(authorCard(), { type: "schedule-toggled" });
    final = journeyReducer(final, { type: "create-submitted" });
    final = journeyReducer(final, { type: "create-failed", code: "invalid_interval" });
    expect(final.bar.kind).toBe("author-card");
    expect(final.bar.kind === "author-card" && final.bar.creating).toBe(false);
    expect(final.bar.kind === "author-card" && final.bar.createError).toBe("invalid_interval");
    // The picker survives the failure (the correction edits it in place).
    expect(final.bar.kind === "author-card" && final.bar.schedule).not.toBeNull();
  });

  it("a resolve without a submit in flight is ignored (stale-answer guard)", () => {
    const final = journeyReducer(authorCard(), {
      type: "schedule-create-resolved",
      taskId: 42,
      title: "Sample author",
    });
    expect(final.toasts).toHaveLength(0);
    expect(final.bar.kind).toBe("author-card");
  });
});
