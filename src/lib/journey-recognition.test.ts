import { describe, expect, it } from "vitest";

import { freshInstallOptions, type ListingProbe, type PreviewCard } from "@/lib/acquisition";
import {
  initialJourneyState,
  journeyReducer,
  recognizedUrl,
  type JourneyEvent,
  type JourneyState,
} from "@/lib/journey-state";

// The U14-A4 scenarios (T U.14 test strategy): the recognition-success
// signal the page records into the paste history — `recognizedUrl` over
// the journey bar states. Only the URLs whose previews resolved into a
// card answer non-null (the J1 work card, the J2 author/variant card);
// the E1 refusal, the E2 paid refusal, the in-flight states, the probe
// failure, and the collapsed bar never enter the history.

const WORK_URL = "https://v.douyin.com/abc123/";
const AUTHOR_URL = "https://www.douyin.com/user/MS4wLjABAAAAexample";

/** A fresh-install options state. */
function state(): JourneyState {
  return initialJourneyState(freshInstallOptions());
}

/** Drives the reducer through a scenario, returning the final state. */
function drive(events: JourneyEvent[]): JourneyState {
  return events.reduce(journeyReducer, state());
}

/** A representative preview card (the J1 resolution's collected metadata). */
function card(): PreviewCard {
  return {
    platform: "douyin",
    work_id: "7123456789012345678",
    work_type: "image_gallery",
    title: "Sample gallery",
    author_nickname: "Author",
    author_id: "sec-uid-1",
    author_avatar_url: null,
    cover_url: null,
    published_at: 1733241600,
  };
}

/** A three-mode author probe (posts/likes/collections, likes refused). */
function authorProbe(): ListingProbe {
  return {
    platform: "douyin",
    reference_id: "MS4wLjABAAAAexample",
    author: {
      author_id: "MS4wLjABAAAAexample",
      nickname: "Sample author",
      avatar_url: null,
      bio: null,
    },
    modes: [
      { kind: "author_posts", refusal: null },
      { kind: "author_likes", refusal: "target_not_public" },
      { kind: "author_collections", refusal: null },
    ],
  };
}

describe("U14-A4: the recognition-success signal (the paste history's record trigger)", () => {
  it("a resolved J1 preview card answers the url", () => {
    const final = drive([
      { type: "preview-started", url: WORK_URL },
      { type: "preview-resolved", url: WORK_URL, card: card() },
    ]);
    expect(final.bar.kind).toBe("previewed");
    expect(recognizedUrl(final.bar)).toBe(WORK_URL);
  });

  it("a resolved J2 author card answers the url", () => {
    const final = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-resolved", url: AUTHOR_URL, probe: authorProbe() },
    ]);
    expect(final.bar.kind).toBe("author-card");
    expect(recognizedUrl(final.bar)).toBe(AUTHOR_URL);
  });

  it("the E1 refusal answers null (rejected URLs never enter the history)", () => {
    const final = drive([
      { type: "preview-started", url: "https://example.com/not-a-link" },
      { type: "preview-failed", url: "https://example.com/not-a-link", code: "unsupported_link" },
    ]);
    expect(final.bar.kind).toBe("rejected");
    expect(recognizedUrl(final.bar)).toBeNull();
  });

  it("the E2 paid refusal answers null (the degraded card is not a re-pasteable success)", () => {
    const final = drive([
      { type: "preview-started", url: WORK_URL },
      { type: "preview-failed", url: WORK_URL, code: "paid_content" },
    ]);
    expect(final.bar.kind).toBe("blocked");
    expect(recognizedUrl(final.bar)).toBeNull();
  });

  it("in-flight and probe-failure states answer null", () => {
    const previewing = drive([{ type: "preview-started", url: WORK_URL }]);
    expect(previewing.bar.kind).toBe("previewing");
    expect(recognizedUrl(previewing.bar)).toBeNull();

    const probing = drive([{ type: "listing-probe-started", url: AUTHOR_URL }]);
    expect(probing.bar.kind).toBe("listing-probing");
    expect(recognizedUrl(probing.bar)).toBeNull();

    const probeFailed = drive([
      { type: "listing-probe-started", url: AUTHOR_URL },
      { type: "listing-probe-failed", url: AUTHOR_URL, code: "network" },
    ]);
    expect(probeFailed.bar.kind).toBe("listing-rejected");
    expect(recognizedUrl(probeFailed.bar)).toBeNull();
  });

  it("the collapsed bar after a collect answers null (the record moment is past)", () => {
    const final = drive([
      { type: "preview-started", url: WORK_URL },
      { type: "preview-resolved", url: WORK_URL, card: card() },
      { type: "collect-started", runId: 1, card: card() },
    ]);
    expect(final.bar.kind).toBe("idle");
    expect(recognizedUrl(final.bar)).toBeNull();
  });

  it("the idle bar answers null", () => {
    expect(recognizedUrl(state().bar)).toBeNull();
  });
});
