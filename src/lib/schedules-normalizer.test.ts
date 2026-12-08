import { describe, expect, it } from "vitest";

import { normalizeScheduleRow, normalizeScheduleRun } from "@/lib/schedules";
import type { ScheduleRow, ScheduleRun } from "@/lib/schedules";

describe("normalizeScheduleRow — hostile DTO samples", () => {
  it("fills missing trigger with default {kind:'interval', secs:0}", () => {
    const result = normalizeScheduleRow({ title: "t" });
    expect(result.trigger.kind).toBe("interval");
    expect(result.trigger.secs).toBe(0);
  });

  it("coerces null trigger to safe default", () => {
    const raw = { trigger: null } as unknown as ScheduleRow;
    const result = normalizeScheduleRow(raw);
    expect(result.trigger.kind).toBe("interval");
    expect(result.trigger.secs).toBe(0);
  });

  it("coerces an unknown trigger.kind to 'interval'", () => {
    const raw = { trigger: { kind: "unknown", secs: 3600 } } as unknown as ScheduleRow;
    const result = normalizeScheduleRow(raw);
    expect(result.trigger.kind).toBe("interval");
    expect(result.trigger.secs).toBe(3600);
  });

  it("preserves a valid 'idle' trigger (happy path)", () => {
    const raw = {
      task_id: 1,
      title: "test",
      mode: "author_posts",
      platform: "douyin",
      state: "active",
      trigger: { kind: "idle", secs: 7200 },
      next_run_at: "2024-01-01T00:00:00Z",
      has_active_run: false,
    };
    const result = normalizeScheduleRow(raw);
    expect(result.trigger.kind).toBe("idle");
    expect(result.trigger.secs).toBe(7200);
    expect(result.state).toBe("active");
  });
});

describe("normalizeScheduleRun — hostile DTO samples", () => {
  it("coerces null stats to safe all-zero counters (null stats payload)", () => {
    const raw = { stats: null } as unknown as ScheduleRun;
    const result = normalizeScheduleRun(raw);
    expect(result.stats.discovered).toBe(0);
    expect(result.stats.completed).toBe(0);
    expect(result.stats.skipped).toBe(0);
    expect(result.stats.failed).toBe(0);
    expect(result.stats.rejected).toBe(0);
    expect(result.stats.retries).toBe(0);
  });

  it("coerces undefined stats to safe all-zero counters (undefined stats)", () => {
    const raw = { run_id: 1 } as unknown as ScheduleRun;
    const result = normalizeScheduleRun(raw);
    expect(result.stats.discovered).toBe(0);
    expect(result.stats.completed).toBe(0);
    expect(result.stats.retries).toBe(0);
  });

  it("fills partial stats — missing counters default to 0", () => {
    const raw = {
      run_id: 1,
      stats: { discovered: 10, completed: 5 },
    } as unknown as ScheduleRun;
    const result = normalizeScheduleRun(raw);
    expect(result.stats.discovered).toBe(10);
    expect(result.stats.completed).toBe(5);
    expect(result.stats.skipped).toBe(0);
    expect(result.stats.failed).toBe(0);
  });

  it("defaults null/undefined state to 'queued'", () => {
    const raw = { state: null } as unknown as ScheduleRun;
    const result = normalizeScheduleRun(raw);
    expect(result.state).toBe("queued");
  });

  it("defaults non-string state to 'queued'", () => {
    const raw = { state: 42 } as unknown as ScheduleRun;
    const result = normalizeScheduleRun(raw);
    expect(result.state).toBe("queued");
  });

  it("preserves a valid state string", () => {
    const raw = { state: "running" } as unknown as ScheduleRun;
    const result = normalizeScheduleRun(raw);
    expect(result.state).toBe("running");
  });

  it("fills all scalar fields with safe defaults on null input", () => {
    const result = normalizeScheduleRun(null);
    expect(result.run_id).toBe(0);
    expect(result.state).toBe("queued");
    expect(result.queued_at).toBe("");
    expect(result.stats.discovered).toBe(0);
  });

  it("preserves valid fields (happy path)", () => {
    const raw = {
      run_id: 99,
      state: "done",
      stats: { discovered: 20, completed: 18, skipped: 1, failed: 1, rejected: 0, retries: 2 },
      failure_code: null,
      queued_at: "2024-06-01T00:00:00Z",
      started_at: "2024-06-01T00:01:00Z",
      finished_at: "2024-06-01T00:05:00Z",
    } as unknown as ScheduleRun;
    const result = normalizeScheduleRun(raw);
    expect(result.run_id).toBe(99);
    expect(result.state).toBe("done");
    expect(result.stats.discovered).toBe(20);
    expect(result.stats.retries).toBe(2);
    expect(result.queued_at).toBe("2024-06-01T00:00:00Z");
  });
});
