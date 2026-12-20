import type { LibraryEntryDto } from "@/lib/library";

/**
 * The stream theme's timeline grouping (M6 T6.5 A2, themes.md §1: the
 * ~600px column grouped by collection date — the immich timeline idea,
 * self-built on the existing VirtualScroller). Pure date math,
 * table-tested beside this module; the component maps buckets to i18n
 * labels and localized dates.
 *
 * Buckets, newest first: today / yesterday / this week (Monday-start) /
 * the current month's early/mid/late thirds / a month of this year / a
 * month of another year / unknown dates last. Entries keep their input order
 * inside a group; groups appear in first-occurrence order (the engine
 * serves newest-registration-first).
 */

export type MonthPart = "early" | "mid" | "late";

export type TimelineBucket =
  | { kind: "today" | "yesterday" | "week"; at: number }
  | { kind: "month-part"; at: number; part: MonthPart }
  | { kind: "month"; at: number }
  | { kind: "month-year"; at: number }
  | { kind: "unknown" };

export interface TimelineGroup {
  bucket: TimelineBucket;
  entries: LibraryEntryDto[];
}

/** One flattened scroller row: a group header or an entry row. */
export type TimelineRow =
  | { kind: "header"; group: TimelineGroup }
  | { kind: "entry"; entry: LibraryEntryDto };

/**
 * The entry's collection timestamp (ms): the registration time
 * (recorded_at, RFC3339 UTC), else the publish time — null when neither
 * parses. Pure.
 */
export function collectedAtOf(entry: LibraryEntryDto): number | null {
  const recorded = Date.parse(entry.recorded_at);
  if (Number.isFinite(recorded)) return recorded;
  if (entry.published_at !== null && Number.isFinite(entry.published_at)) {
    return entry.published_at * 1000;
  }
  return null;
}

/** The local midnight of a timestamp. */
function dayStart(ms: number): number {
  const date = new Date(ms);
  date.setHours(0, 0, 0, 0);
  return date.getTime();
}

/** The Monday-start week boundary of a timestamp (local). */
function weekStart(ms: number): number {
  const date = new Date(dayStart(ms));
  const weekday = (date.getDay() + 6) % 7; // Monday = 0
  date.setDate(date.getDate() - weekday);
  return date.getTime();
}

/** The previous local midnight (DST-safe calendar arithmetic). */
function previousDay(dayMs: number): number {
  const date = new Date(dayMs);
  date.setDate(date.getDate() - 1);
  return date.getTime();
}

/** The month part of a local day: 1–10 early, 11–20 mid, 21+ late. */
export function monthPartOf(day: number): MonthPart {
  if (day <= 10) return "early";
  if (day <= 20) return "mid";
  return "late";
}

/** The bucket key — equal keys land in one group. */
function bucketKey(bucket: TimelineBucket): string {
  if (bucket.kind === "unknown") return "unknown";
  const date = new Date(bucket.at);
  const year = date.getFullYear();
  const month = date.getMonth();
  switch (bucket.kind) {
    case "today":
    case "yesterday":
    case "week":
      return bucket.kind;
    case "month-part":
      return `mp:${year}:${month}:${bucket.part}`;
    case "month":
      return `m:${year}:${month}`;
    case "month-year":
      return `my:${year}:${month}`;
  }
}

/** Classify one timestamp against "now" (local calendar math). */
function bucketOf(at: number, nowMs: number): TimelineBucket {
  const day = dayStart(at);
  const today = dayStart(nowMs);
  if (day === today) return { kind: "today", at };
  if (day === previousDay(today)) return { kind: "yesterday", at };
  if (day >= weekStart(nowMs) && day < today) return { kind: "week", at };
  const date = new Date(at);
  const now = new Date(nowMs);
  if (date.getFullYear() === now.getFullYear() && date.getMonth() === now.getMonth()) {
    return { kind: "month-part", at, part: monthPartOf(date.getDate()) };
  }
  if (date.getFullYear() === now.getFullYear()) return { kind: "month", at };
  return { kind: "month-year", at };
}

/**
 * Group entries by collection date. `nowMs` is an explicit input (the
 * caller passes Date.now(); tests pin it). The unknown group, when any,
 * is appended last; every other group keeps first-occurrence order.
 */
export function groupEntriesByCollectedDate(
  entries: readonly LibraryEntryDto[],
  nowMs: number,
): TimelineGroup[] {
  const groups = new Map<string, TimelineGroup>();
  for (const entry of entries) {
    const at = collectedAtOf(entry);
    const bucket: TimelineBucket = at === null ? { kind: "unknown" } : bucketOf(at, nowMs);
    const key = bucketKey(bucket);
    const existing = groups.get(key);
    if (existing) {
      existing.entries.push(entry);
      // The header's date face is the group's newest entry.
      if (bucket.kind !== "unknown" && at !== null && at > (existing.bucket as { at: number }).at) {
        existing.bucket = { ...bucket, at } as TimelineBucket;
      }
    } else {
      groups.set(key, { bucket, entries: [entry] });
    }
  }
  const ordered = [...groups.values()];
  const unknownIndex = ordered.findIndex((group) => group.bucket.kind === "unknown");
  if (unknownIndex >= 0 && unknownIndex !== ordered.length - 1) {
    const [unknown] = ordered.splice(unknownIndex, 1);
    ordered.push(unknown);
  }
  return ordered;
}

/** Flatten groups into the scroller's row list (header + its entries). */
export function flattenTimelineRows(groups: readonly TimelineGroup[]): TimelineRow[] {
  const rows: TimelineRow[] = [];
  for (const group of groups) {
    rows.push({ kind: "header", group });
    for (const entry of group.entries) rows.push({ kind: "entry", entry });
  }
  return rows;
}
