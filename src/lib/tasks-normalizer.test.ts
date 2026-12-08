import { describe, expect, it } from "vitest";

import { normalizeTaskRunRow, normalizeTaskRunStats } from "@/lib/tasks";
import type { TaskRunRow } from "@/lib/tasks";

describe("normalizeTaskRunStats — hostile DTO samples", () => {
  it("coerces null stats to all-zero counters", () => {
    const result = normalizeTaskRunStats(null);
    expect(result.discovered).toBe(0);
    expect(result.completed).toBe(0);
    expect(result.skipped).toBe(0);
    expect(result.failed).toBe(0);
    expect(result.rejected).toBe(0);
    expect(result.retries).toBe(0);
  });

  it("coerces undefined stats to all-zero counters", () => {
    const result = normalizeTaskRunStats(undefined);
    expect(result.discovered).toBe(0);
    expect(result.completed).toBe(0);
  });

  it("fills partial stats — missing fields default to 0, present fields preserved", () => {
    const raw = { discovered: 10, completed: 5 } as unknown as Record<string, unknown>;
    const result = normalizeTaskRunStats(raw);
    expect(result.discovered).toBe(10);
    expect(result.completed).toBe(5);
    expect(result.skipped).toBe(0);
    expect(result.failed).toBe(0);
    expect(result.rejected).toBe(0);
    expect(result.retries).toBe(0);
  });

  it("coerces non-number fields to 0", () => {
    const raw = { discovered: "abc", completed: null, skipped: true };
    const result = normalizeTaskRunStats(raw);
    expect(result.discovered).toBe(0);
    expect(result.completed).toBe(0);
    expect(result.skipped).toBe(0);
  });
});

describe("normalizeTaskRunRow — hostile DTO samples", () => {
  it("coerces null stats to safe all-zero counters (null stats payload)", () => {
    const raw = { stats: null } as unknown as TaskRunRow;
    const result = normalizeTaskRunRow(raw);
    expect(result.stats.discovered).toBe(0);
    expect(result.stats.completed).toBe(0);
    expect(result.stats.skipped).toBe(0);
    expect(result.stats.failed).toBe(0);
    expect(result.stats.rejected).toBe(0);
    expect(result.stats.retries).toBe(0);
  });

  it("coerces undefined stats to safe all-zero counters (undefined stats)", () => {
    const raw = { run_id: 1 } as unknown as TaskRunRow;
    const result = normalizeTaskRunRow(raw);
    expect(result.stats.discovered).toBe(0);
    expect(result.stats.completed).toBe(0);
    expect(result.stats.retries).toBe(0);
  });

  it("fills partial stats — missing counters default to 0", () => {
    const raw = {
      run_id: 1,
      stats: { discovered: 10, completed: 5 },
    } as unknown as TaskRunRow;
    const result = normalizeTaskRunRow(raw);
    expect(result.stats.discovered).toBe(10);
    expect(result.stats.completed).toBe(5);
    expect(result.stats.skipped).toBe(0);
    expect(result.stats.failed).toBe(0);
  });

  it("degrades null live to null", () => {
    const raw = { live: null } as unknown as TaskRunRow;
    const result = normalizeTaskRunRow(raw);
    expect(result.live).toBeNull();
  });

  it("degrades malformed live (non-object) to null", () => {
    const raw = { live: "oops" } as unknown as TaskRunRow;
    const result = normalizeTaskRunRow(raw);
    expect(result.live).toBeNull();
  });

  it("degrades live without a string phase to null", () => {
    const raw = { live: { phase: 42 } } as unknown as TaskRunRow;
    const result = normalizeTaskRunRow(raw);
    expect(result.live).toBeNull();
  });

  it("preserves a valid live phase object", () => {
    const raw = {
      run_id: 1,
      stats: { discovered: 1, completed: 1, skipped: 0, failed: 0, rejected: 0, retries: 0 },
      live: { phase: "downloading", file: "x.mp4", index: 0, count: 1, downloaded: 0, total: 100 },
    } as unknown as TaskRunRow;
    const result = normalizeTaskRunRow(raw);
    expect(result.live).not.toBeNull();
    expect(result.live?.phase).toBe("downloading");
  });

  it("fills all scalar fields with safe defaults on null input", () => {
    const result = normalizeTaskRunRow(null);
    expect(result.run_id).toBe(0);
    expect(result.title).toBe("");
    expect(result.state).toBe("queued");
    expect(result.stats.discovered).toBe(0);
    expect(result.live).toBeNull();
  });

  it("preserves valid fields (happy path)", () => {
    const raw = {
      run_id: 42,
      task_id: 7,
      title: "test run",
      mode: "author_posts",
      platform: "douyin",
      account_id: "sec_uid_1",
      state: "running",
      stats: { discovered: 10, completed: 5, skipped: 2, failed: 2, rejected: 1, retries: 3 },
      live: { phase: "fetching" },
      failure_code: null,
      queued_at: "2024-01-01T00:00:00Z",
      started_at: "2024-01-01T00:01:00Z",
      finished_at: null,
    } as unknown as TaskRunRow;
    const result = normalizeTaskRunRow(raw);
    expect(result.run_id).toBe(42);
    expect(result.title).toBe("test run");
    expect(result.state).toBe("running");
    expect(result.stats.discovered).toBe(10);
    expect(result.stats.retries).toBe(3);
    expect(result.live?.phase).toBe("fetching");
  });
});
