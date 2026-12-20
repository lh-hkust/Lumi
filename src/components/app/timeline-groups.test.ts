import { describe, expect, it } from "vitest";

import {
  collectedAtOf,
  flattenTimelineRows,
  groupEntriesByCollectedDate,
  monthPartOf,
} from "@/components/app/timeline-groups";
import type { LibraryEntryDto } from "@/lib/library";

// The stream timeline's date grouping (M6 T6.5 A2): pure calendar math
// against a pinned "now", table-driven. Dates are built with local-time
// constructors so the buckets are stable in any runner time zone.

/** A minimal entry carrying only the fields the grouping reads. */
function entry(workId: string, recordedAt: string, publishedAt: number | null = null): LibraryEntryDto {
  return {
    platform: "douyin",
    work_id: workId,
    author_name: "author",
    author_id: null,
    title: null,
    description: null,
    published_at: publishedAt,
    media_type: "video",
    mode: null,
    recorded_at: recordedAt,
    files: [],
    tags: [],
    groups: [],
  };
}

/** Local ms for a calendar date (month is 0-based, as Date's own). */
function at(year: number, month: number, day: number, hour = 12): number {
  return new Date(year, month, day, hour, 0, 0).getTime();
}

// "Now" is Friday 2026-12-18 noon; the week's Monday is 2026-12-14.
const NOW = at(2026, 11, 18);

describe("collectedAtOf", () => {
  it("prefers the registration time", () => {
    const e = entry("w", "2026-12-18T01:00:00Z", 1_700_000_000);
    expect(collectedAtOf(e)).toBe(Date.parse("2026-12-18T01:00:00Z"));
  });
  it("falls back to the publish time when registration does not parse", () => {
    const e = entry("w", "not-a-date", 1_700_000_000);
    expect(collectedAtOf(e)).toBe(1_700_000_000_000);
  });
  it("answers null when neither parses", () => {
    expect(collectedAtOf(entry("w", "", null))).toBeNull();
  });
});

describe("monthPartOf", () => {
  const cases = [
    [1, "early"],
    [10, "early"],
    [11, "mid"],
    [20, "mid"],
    [21, "late"],
    [31, "late"],
  ] as const;
  for (const [day, part] of cases) {
    it(`day ${day} → ${part}`, () => {
      expect(monthPartOf(day)).toBe(part);
    });
  }
});

describe("groupEntriesByCollectedDate: the buckets", () => {
  const cases = [
    { name: "today", recorded: new Date(at(2026, 11, 18, 9)).toISOString(), kind: "today" },
    { name: "yesterday", recorded: new Date(at(2026, 11, 17)).toISOString(), kind: "yesterday" },
    { name: "this week (Monday)", recorded: new Date(at(2026, 11, 14)).toISOString(), kind: "week" },
    { name: "this month early", recorded: new Date(at(2026, 11, 2)).toISOString(), kind: "month-part" },
    { name: "this month mid", recorded: new Date(at(2026, 11, 12)).toISOString(), kind: "month-part" },
    { name: "this month late (future day)", recorded: new Date(at(2026, 11, 25)).toISOString(), kind: "month-part" },
    { name: "another month this year", recorded: new Date(at(2026, 10, 20)).toISOString(), kind: "month" },
    { name: "another year", recorded: new Date(at(2025, 10, 20)).toISOString(), kind: "month-year" },
  ] as const;
  for (const c of cases) {
    it(`${c.name} → ${c.kind}`, () => {
      const groups = groupEntriesByCollectedDate([entry("w", c.recorded)], NOW);
      expect(groups).toHaveLength(1);
      expect(groups[0].bucket.kind).toBe(c.kind);
    });
  }

  it("the month part is carried on the bucket", () => {
    const groups = groupEntriesByCollectedDate(
      [entry("w", new Date(at(2026, 11, 12)).toISOString())],
      NOW,
    );
    expect(groups[0].bucket).toMatchObject({ kind: "month-part", part: "mid" });
  });

  it("unknown dates collect into one group appended last", () => {
    const groups = groupEntriesByCollectedDate(
      [
        entry("u1", ""),
        entry("today", new Date(at(2026, 11, 18)).toISOString()),
        entry("u2", "garbage"),
      ],
      NOW,
    );
    expect(groups.map((g) => g.bucket.kind)).toEqual(["today", "unknown"]);
    expect(groups[1].entries.map((e) => e.work_id)).toEqual(["u1", "u2"]);
  });
});

describe("groupEntriesByCollectedDate: order and merging", () => {
  it("groups appear in first-occurrence order; entries keep input order", () => {
    const groups = groupEntriesByCollectedDate(
      [
        entry("t1", new Date(at(2026, 11, 18, 10)).toISOString()),
        entry("n1", new Date(at(2026, 10, 5)).toISOString()),
        entry("t2", new Date(at(2026, 11, 18, 8)).toISOString()),
        entry("n2", new Date(at(2026, 10, 2)).toISOString()),
      ],
      NOW,
    );
    expect(groups.map((g) => g.bucket.kind)).toEqual(["today", "month"]);
    expect(groups[0].entries.map((e) => e.work_id)).toEqual(["t1", "t2"]);
    expect(groups[1].entries.map((e) => e.work_id)).toEqual(["n1", "n2"]);
  });

  it("the header face is the group's newest entry", () => {
    const groups = groupEntriesByCollectedDate(
      [
        entry("old", new Date(at(2026, 11, 18, 8)).toISOString()),
        entry("new", new Date(at(2026, 11, 18, 20)).toISOString()),
      ],
      NOW,
    );
    expect((groups[0].bucket as { at: number }).at).toBe(at(2026, 11, 18, 20));
  });

  it("an empty library groups to nothing", () => {
    expect(groupEntriesByCollectedDate([], NOW)).toEqual([]);
  });
});

describe("flattenTimelineRows", () => {
  it("interleaves each header with its entries", () => {
    const groups = groupEntriesByCollectedDate(
      [
        entry("t1", new Date(at(2026, 11, 18)).toISOString()),
        entry("n1", new Date(at(2026, 10, 5)).toISOString()),
      ],
      NOW,
    );
    const rows = flattenTimelineRows(groups);
    expect(rows.map((r) => r.kind)).toEqual(["header", "entry", "header", "entry"]);
    expect(rows[1]).toMatchObject({ kind: "entry", entry: { work_id: "t1" } });
  });
});